//! 仕事を全部のコアに分ける。

use std::sync::{Mutex, PoisonError};
use std::thread;

pub fn threads() -> usize {
    thread::available_parallelism().map_or(1, usize::from)
}

/// `items`の1つずつを手の空いたスレッドに渡し、元の順に結果を並べる。`new`はスレッドごとの作業場所を作る
pub fn map<T: Send, L, R: Send>(
    items: Vec<T>,
    threads: usize,
    new: impl Fn() -> L + Sync,
    f: impl Fn(&mut L, T) -> R + Sync,
) -> Vec<R> {
    let threads = threads.min(items.len());
    if threads <= 1 {
        let mut local = new();
        return items.into_iter().map(|item| f(&mut local, item)).collect();
    }
    let mut results: Vec<Option<R>> = items.iter().map(|_| None).collect();
    let jobs = Mutex::new(items.into_iter().zip(&mut results));
    let work = || {
        let mut local = new();
        loop {
            // 鍵は、次の1つを取る間だけ持つ
            let next = jobs.lock().unwrap_or_else(PoisonError::into_inner).next();
            let Some((item, result)) = next else { break };
            *result = Some(f(&mut local, item));
        }
    };
    thread::scope(|scope| {
        for _ in 1..threads {
            scope.spawn(work);
        }
        work();
    });
    drop(jobs);
    results.into_iter().flatten().collect()
}

#[cfg(test)]
mod tests {
    #[test]
    fn keeps_the_order() {
        for threads in [0, 1, 7, 200] {
            let made = super::map((0..100).collect(), threads, || 1, |one, i: i32| i * 2 + *one);
            assert!(made.iter().copied().eq((0..100).map(|i| i * 2 + 1)));
        }
    }
}
