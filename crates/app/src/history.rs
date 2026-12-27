//! 元に戻す・やり直すための控え。

/// 残しておく数
const KEEP: usize = 200;

/// `undo`か`redo`
pub type Step<T> = fn(&mut History<T>, T) -> Option<T>;

pub struct History<T> {
    past: Vec<T>,
    future: Vec<T>,
}

impl<T> Default for History<T> {
    fn default() -> Self {
        Self { past: Vec::new(), future: Vec::new() }
    }
}

impl<T> History<T> {
    /// 変える前の内容を控える。新しく変えたら、やり直しはできなくなる
    pub fn push(&mut self, before: T) {
        if self.past.len() >= KEEP {
            self.past.remove(0);
        }
        self.past.push(before);
        self.future.clear();
    }

    /// 1つ前の内容。`now`は、やり直すために控える
    pub fn undo(&mut self, now: T) -> Option<T> {
        let before = self.past.pop()?;
        self.future.push(now);
        Some(before)
    }

    /// 元に戻す前の内容
    pub fn redo(&mut self, now: T) -> Option<T> {
        let after = self.future.pop()?;
        self.past.push(now);
        Some(after)
    }

    pub fn can_undo(&self) -> bool {
        !self.past.is_empty()
    }

    pub fn can_redo(&self) -> bool {
        !self.future.is_empty()
    }

    pub fn iter_mut(&mut self) -> impl Iterator<Item = &mut T> {
        self.past.iter_mut().chain(&mut self.future)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn goes_back_and_forth() {
        let mut h = History::default();
        assert_eq!(h.undo(0), None);
        h.push(0);
        h.push(1);
        assert_eq!((h.undo(2), h.undo(1), h.undo(0)), (Some(1), Some(0), None));
        assert_eq!((h.redo(0), h.redo(1), h.redo(2)), (Some(1), Some(2), None));
        assert_eq!(h.undo(2), Some(1));
        // 戻した所から変えたら、先の内容は捨てる
        h.push(1);
        assert!(!h.can_redo());
        assert_eq!(h.undo(9), Some(1));
    }

    #[test]
    fn oldest_is_dropped() {
        let mut h = History::default();
        (0..KEEP + 5).for_each(|i| h.push(i));
        assert_eq!(h.iter_mut().count(), KEEP);
        assert_eq!(h.iter_mut().next(), Some(&mut 5));
    }
}
