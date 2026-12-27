//! Itosiki PDFで足したもの。垂直同期のたびに窓を起こすかを決める。

use std::{
    sync::{
        LazyLock,
        atomic::{AtomicU64, Ordering},
    },
    time::{Duration, Instant},
};

/// 絵を求められてから起こし続ける時間。続けて求められる動きを途切れさせない
const LINGER: u64 = 200;
/// タッチパッドに指が触れてから起こし続ける時間。動き出すのは、起こして調べないと分からない
const TOUCH: u64 = 2000;
/// 何も求められていない窓を起こす間隔。求め損ねても、これだけ待てば描かれる
const IDLE: u64 = 250;
/// 見える窓が1つも無いとき、垂直同期に足して待つ時間
pub(crate) const ALL_HIDDEN: Duration = Duration::from_millis(50);

static START: LazyLock<Instant> = LazyLock::new(Instant::now);

pub(crate) fn now() -> u64 {
    START.elapsed().as_millis() as u64
}

/// 画面のスレッドが求め、垂直同期のスレッドが読む
pub(crate) struct FrameDemand {
    until: AtomicU64,
}

impl FrameDemand {
    pub(crate) fn new() -> Self {
        Self { until: AtomicU64::new(now() + LINGER) }
    }

    pub(crate) fn ask(&self) {
        self.until.fetch_max(now() + LINGER, Ordering::Relaxed);
    }

    pub(crate) fn touched(&self) {
        self.until.fetch_max(now() + TOUCH, Ordering::Relaxed);
    }

    /// `last`は、前に起こした時刻
    pub(crate) fn should_wake(&self, now: u64, last: u64, presentable: bool) -> bool {
        let asked = presentable && now <= self.until.load(Ordering::Relaxed);
        asked || now.saturating_sub(last) >= IDLE
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wakes_while_asked_and_rarely_otherwise() {
        let demand = FrameDemand { until: AtomicU64::new(1000) };
        assert!(demand.should_wake(1000, 990, true));
        assert!(!demand.should_wake(1001, 990, true));
        assert!(demand.should_wake(990 + IDLE, 990, true));
        // 見えない窓は、求められても間隔どおり
        assert!(!demand.should_wake(900, 890, false));
        assert!(demand.should_wake(890 + IDLE, 890, false));
    }

    #[test]
    fn a_short_ask_does_not_cut_a_long_one() {
        let demand = FrameDemand { until: AtomicU64::new(0) };
        demand.touched();
        let until = demand.until.load(Ordering::Relaxed);
        demand.ask();
        assert_eq!(demand.until.load(Ordering::Relaxed), until);
    }
}
