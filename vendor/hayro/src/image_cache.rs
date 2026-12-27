//! Decoded and resampled images, shared between render threads.

use crate::image::Prepared;
use hayro_interpret::{ImageData, LumaData};
use rustc_hash::FxHashMap;
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, PoisonError};

/// The stream key of an image, plus the scale (as bits) for resampled ones.
pub(crate) type Key = (u128, Option<(u32, u32, bool)>);

#[derive(Clone)]
pub(crate) enum Stored {
    Source(Arc<(ImageData, Option<LumaData>)>),
    Prepared(Arc<Prepared>),
}

impl Stored {
    fn bytes(&self) -> usize {
        match self {
            Self::Source(source) => {
                let color = match &source.0 {
                    ImageData::Rgb(d) => d.data.len(),
                    ImageData::Luma(d) => d.data.len(),
                };
                color + source.1.as_ref().map_or(0, |a| a.data.len())
            }
            Self::Prepared(prepared) => prepared.bytes(),
        }
    }
}

#[derive(Default)]
struct Entry {
    cell: Arc<OnceLock<Option<Stored>>>,
    bytes: usize,
    used: u64,
}

#[derive(Default)]
struct State {
    entries: FxHashMap<Key, Entry>,
    clock: u64,
    bytes: usize,
}

/// A size-bounded cache of images from one PDF. Threads that need an image which another thread is
/// already decoding wait for it instead of decoding it again.
pub struct ImageCache {
    limit: usize,
    state: Mutex<State>,
}

impl ImageCache {
    /// Create a cache that keeps up to `limit` bytes of pixels, dropping the least recently used.
    pub fn new(limit: usize) -> Self {
        Self {
            limit,
            state: Mutex::new(State::default()),
        }
    }

    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub(crate) fn get_or_insert_with(
        &self,
        key: Key,
        make: impl FnOnce() -> Option<Stored>,
    ) -> Option<Stored> {
        let cell = {
            let mut state = self.lock();
            state.clock += 1;
            let clock = state.clock;
            let entry = state.entries.entry(key).or_default();
            entry.used = clock;
            entry.cell.clone()
        };
        let mut made = false;
        let value = cell
            .get_or_init(|| {
                made = true;
                make()
            })
            .clone();
        if made && let Some(value) = &value {
            self.account(key, &cell, value.bytes());
        }
        value
    }

    fn account(&self, key: Key, cell: &Arc<OnceLock<Option<Stored>>>, bytes: usize) {
        let mut state = self.lock();
        // The entry may have been dropped, or even replaced, in the meantime.
        match state.entries.get_mut(&key) {
            Some(entry) if Arc::ptr_eq(&entry.cell, cell) => entry.bytes = bytes,
            _ => return,
        }
        state.bytes += bytes;
        while state.bytes > self.limit {
            let filled = state.entries.iter().filter(|(_, e)| e.bytes > 0);
            let Some(oldest) = filled.min_by_key(|(_, e)| e.used).map(|(k, _)| *k) else {
                break;
            };
            state.bytes -= state.entries.remove(&oldest).map_or(0, |e| e.bytes);
        }
    }
}
