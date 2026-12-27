//! A map whose values are created once, even if several threads ask for them at the same time.

use rustc_hash::{FxBuildHasher, FxHashMap};
use std::hash::{BuildHasher, Hash};
use std::sync::{Arc, Mutex, OnceLock, PoisonError};

/// Enough that threads rarely wait for each other just to look something up.
const SHARDS: usize = 64;

type Shard<K, V> = Mutex<FxHashMap<K, Arc<OnceLock<V>>>>;

/// A map shared between threads. A thread that needs a value which another thread is already
/// creating waits for it instead of creating it again.
#[derive(Debug)]
pub struct SharedMap<K, V>(Box<[Shard<K, V>]>);

impl<K, V> Default for SharedMap<K, V> {
    fn default() -> Self {
        Self((0..SHARDS).map(|_| Mutex::default()).collect())
    }
}

impl<K: Eq + Hash, V: Clone> SharedMap<K, V> {
    /// Return the value for `key`, creating it with `make` if there is none yet.
    ///
    /// `make` must not ask for the same key again.
    pub fn get_or_insert_with(&self, key: K, make: impl FnOnce() -> V) -> V {
        // The low bits of the hash are the ones that the map inside of the shard uses.
        let shard = (FxBuildHasher.hash_one(&key) >> 32) as usize % SHARDS;
        let cell = {
            let mut shard = self.0[shard]
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            let cell = shard.entry(key).or_default();

            if let Some(value) = cell.get() {
                return value.clone();
            }

            cell.clone()
        };

        cell.get_or_init(make).clone()
    }
}
