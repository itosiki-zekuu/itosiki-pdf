//! ページをめくる速さ。
//!
//! 続けて速くめくっている間は、粗い絵で間に合わせる。どのページを先に用意するかも、
//! めくる向きと速さ、1枚描くのにかかる時間から決める。

use std::time::{Duration, Instant};

/// これより短い間隔で続けてめくったら、速いとみなす。止まったとみなすまでの時間も同じ
pub const QUICK: Duration = Duration::from_millis(130);
/// 一度にこれより多く動いたら、行き先は読めない（スクロールバーのドラッグなど）
const LEAP: usize = 3;

#[derive(Default)]
pub struct Pace {
    at: Option<Instant>,
    /// 最後に動いたページ数。負なら前へ
    step: isize,
    /// 1ページあたりの時間と、1枚描き終えるまでの時間（秒）
    every: f32,
    took: f32,
    fast: bool,
}

impl Pace {
    pub fn turned(&mut self, now: Instant, step: isize) {
        let gap = self.at.replace(now).map(|at| now.duration_since(at)).filter(|gap| *gap <= QUICK);
        let every = gap.map(|gap| (gap.as_secs_f32() / step.unsigned_abs().max(1) as f32).max(1e-3));
        self.every = match every {
            Some(every) if self.fast => self.every * 0.7 + every * 0.3,
            Some(every) => every,
            None => 0.,
        };
        (self.fast, self.step) = (gap.is_some(), step);
    }

    pub fn stop(&mut self) {
        (self.at, self.fast) = (None, false);
    }

    pub fn fast(&self) -> bool {
        self.fast
    }

    pub fn back(&self) -> bool {
        self.step < 0
    }

    /// 1枚描き終えた。順番待ちも含めた時間
    pub fn took(&mut self, time: Duration) {
        let time = time.as_secs_f32();
        self.took = if self.took == 0. { time } else { self.took * 0.7 + time * 0.3 };
    }

    /// 1枚描く間にめくられるページ数。行き先が読めなければ None
    fn passing(&self) -> Option<f32> {
        (self.fast && self.step.unsigned_abs() <= LEAP).then(|| self.took / self.every)
    }

    /// 今のページを今から描いても、できる頃には通り過ぎている
    pub fn late(&self) -> bool {
        self.passing().is_some_and(|n| n >= 1.)
    }

    /// 先に用意しておくのが間に合わない速さか。行き先が読めないときも含む
    pub fn behind(&self) -> bool {
        self.fast && self.passing().is_none_or(|n| n >= 1.)
    }

    /// 速くめくっている間に、先に用意するページ。描き終わる頃に着く所から選び、
    /// 全部は間に合わなければ等間隔に飛ばす。`jobs`は同時に描ける枚数
    pub fn ahead(&self, page: usize, count: usize, jobs: usize, far: usize) -> impl Iterator<Item = usize> + use<> {
        let passing = self.passing();
        let n = passing.unwrap_or_default();
        let stride = ((n / jobs as f32).ceil() as usize).clamp(1, far);
        let first = (n.ceil() as usize).clamp(1, far);
        let last = if passing.is_some() { (first + stride * jobs).min(far) } else { 0 };
        let back = self.back();
        (first..=last)
            .filter_map(move |d| if back { page.checked_sub(d) } else { Some(page + d).filter(|p| *p < count) })
            .filter(move |p| p % stride == 0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `every`ミリ秒ごとに`step`ずつ、5回めくったところ
    fn turning(every: u64, step: isize, took: u64) -> Pace {
        let (mut pace, start) = (Pace::default(), Instant::now());
        (0..5).for_each(|i| pace.turned(start + Duration::from_millis(every * i), step));
        pace.took(Duration::from_millis(took));
        pace
    }

    fn ahead(pace: &Pace, page: usize) -> Vec<usize> {
        pace.ahead(page, 100, 3, 24).collect()
    }

    #[test]
    fn only_quick_turns_are_fast() {
        let mut pace = Pace::default();
        pace.turned(Instant::now(), 500);
        assert!(!pace.fast(), "1回だけのジャンプは普通に描く");
        assert!(!turning(200, 1, 5).fast());
        let mut pace = turning(40, 1, 5);
        assert!(pace.fast());
        pace.stop();
        pace.turned(Instant::now(), 1);
        assert!(!pace.fast(), "止まった後の1回目は速くない");
    }

    #[test]
    fn prepares_pages_that_will_be_ready_on_arrival() {
        let pace = turning(40, 1, 10);
        assert_eq!((ahead(&pace, 10), pace.late()), (vec![11, 12, 13, 14], false));
        assert_eq!(ahead(&turning(40, -1, 10), 2), [1, 0], "向きに合わせ、端で止まる");
        // 1枚描く間に6ページ進むなら、6ページ先から2ページおき
        let pace = turning(40, 1, 240);
        assert_eq!((ahead(&pace, 10), pace.late()), (vec![16, 18, 20, 22], true));
        assert_eq!(ahead(&pace, 11), [18, 20, 22], "1ページ進んでも、選ぶページは変わらない");
        assert!(ahead(&turning(40, 20, 10), 10).is_empty(), "大きく飛んでいる間は先を読まない");
        assert!(turning(40, 20, 10).behind() && !turning(40, 1, 10).behind());
    }
}
