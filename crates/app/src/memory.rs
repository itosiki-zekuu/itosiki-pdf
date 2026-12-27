//! 大きなメモリの使い回し。
//!
//! ページの絵は1枚で数MBになる。OSから毎回もらい直すと、初めて触るたびにOSが中身を0で埋めるので、
//! その時間が描く時間に近くなる。返された物を少しだけ取っておき、同じ大きさを頼まれたら渡す。

use std::alloc::{GlobalAlloc, Layout, System};
use std::sync::{Mutex, PoisonError};

/// これ以上の大きさを使い回す。大きさはこの倍数に、境界は`ALIGN`にそろえる
const UNIT: usize = 1 << 20;
const ALIGN: usize = 16;
/// 取っておく数と量（バイト）
const BLOCKS: usize = 32;
const BYTES: usize = 256 << 20;

pub struct Reuse(Mutex<Free>);

struct Free {
    /// 位置と大きさ。古い順
    blocks: [(usize, usize); BLOCKS],
    count: usize,
    bytes: usize,
}

impl Reuse {
    pub const fn new() -> Self {
        Self(Mutex::new(Free { blocks: [(0, 0); BLOCKS], count: 0, bytes: 0 }))
    }

    fn with<T>(&self, f: impl FnOnce(&mut Free) -> T) -> T {
        f(&mut self.0.lock().unwrap_or_else(PoisonError::into_inner))
    }

    fn take(&self, large: Layout) -> Option<*mut u8> {
        self.with(|free| {
            // 新しい物ほど、CPUのキャッシュに残っている
            let index = free.blocks[..free.count].iter().rposition(|&(_, size)| size == large.size())?;
            Some(free.remove(index).0)
        })
    }
}

impl Free {
    fn remove(&mut self, index: usize) -> (*mut u8, usize) {
        let (address, size) = self.blocks[index];
        self.blocks.copy_within(index + 1..self.count, index);
        self.count -= 1;
        self.bytes -= size;
        (std::ptr::with_exposed_provenance_mut(address), size)
    }

    fn has_room(&self, size: usize) -> bool {
        self.count < BLOCKS && self.bytes + size <= BYTES
    }
}

/// 使い回す大きさなら、実際に確保する形。`layout`が同じなら、いつも同じ答えになる
fn large(layout: Layout) -> Option<Layout> {
    if !(UNIT..=BYTES).contains(&layout.size()) || layout.align() > ALIGN {
        return None;
    }
    Layout::from_size_align(layout.size().next_multiple_of(UNIT), ALIGN).ok()
}

// SAFETY: `large`に当てはまる物は、確保・変更・解放のどれも`large`の返す形で`System`に頼み、ほかはそのまま頼む。
// 取っておくのは解放された物だけで、渡すときに一覧から外すので、2か所が同じ場所を持つことはない
unsafe impl GlobalAlloc for Reuse {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        match large(layout) {
            Some(layout) => self.take(layout).unwrap_or_else(|| unsafe { System.alloc(layout) }),
            None => unsafe { System.alloc(layout) },
        }
    }

    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        let Some(actual) = large(layout) else { return unsafe { System.alloc_zeroed(layout) } };
        match self.take(actual) {
            Some(block) => {
                unsafe { block.write_bytes(0, layout.size()) };
                block
            }
            None => unsafe { System.alloc_zeroed(actual) },
        }
    }

    unsafe fn dealloc(&self, block: *mut u8, layout: Layout) {
        let Some(layout) = large(layout) else { return unsafe { System.dealloc(block, layout) } };
        loop {
            let old = self.with(|free| {
                if !free.has_room(layout.size()) {
                    return Some(free.remove(0));
                }
                free.blocks[free.count] = (block.expose_provenance(), layout.size());
                free.count += 1;
                free.bytes += layout.size();
                None
            });
            let Some((old, size)) = old else { return };
            unsafe { System.dealloc(old, Layout::from_size_align_unchecked(size, ALIGN)) };
        }
    }

    unsafe fn realloc(&self, block: *mut u8, layout: Layout, size: usize) -> *mut u8 {
        let new = unsafe { Layout::from_size_align_unchecked(size, layout.align()) };
        match (large(layout), large(new)) {
            (Some(old), Some(new)) if old == new => block,
            (Some(old), Some(new)) => unsafe { System.realloc(block, old, new.size()) },
            (None, None) => unsafe { System.realloc(block, layout, size) },
            _ => unsafe {
                let moved = self.alloc(new);
                if !moved.is_null() {
                    moved.copy_from_nonoverlapping(block, layout.size().min(size));
                    self.dealloc(block, layout);
                }
                moved
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::prelude::v1::test;

    fn layout(size: usize) -> Layout {
        Layout::from_size_align(size, 1).unwrap()
    }

    #[test]
    fn hands_out_a_freed_block_again() {
        let memory = Reuse::new();
        unsafe {
            let first = memory.alloc(layout(3 * UNIT - 5));
            first.write_bytes(7, 3 * UNIT - 5);
            memory.dealloc(first, layout(3 * UNIT - 5));
            // 切り上げた大きさが同じなら同じ物。0を頼まれたら0にする
            let second = memory.alloc_zeroed(layout(3 * UNIT - 9));
            assert_eq!(second, first);
            assert!(std::slice::from_raw_parts(second, 3 * UNIT - 9).iter().all(|&b| b == 0));
            // 使っている間は、ほかへ渡さない
            let third = memory.alloc(layout(3 * UNIT));
            assert_ne!(third, second);
            memory.dealloc(second, layout(3 * UNIT - 9));
            memory.dealloc(third, layout(3 * UNIT));
        }
        assert_eq!(memory.with(|free| (free.count, free.bytes)), (2, 6 * UNIT));
    }

    #[test]
    fn keeps_the_contents_when_the_size_changes() {
        let memory = Reuse::new();
        let sizes = [10, UNIT - 1, UNIT, UNIT + 1, 5 * UNIT, 5 * UNIT - 1, 2 * UNIT, 100, BYTES + 1, UNIT];
        unsafe {
            let mut block = memory.alloc(layout(sizes[0]));
            block.write_bytes(9, 10);
            for pair in sizes.windows(2) {
                block = memory.realloc(block, layout(pair[0]), pair[1]);
                assert!(std::slice::from_raw_parts(block, 10).iter().all(|&b| b == 9));
            }
            memory.dealloc(block, layout(UNIT));
        }
    }

    #[test]
    fn gives_back_the_oldest_when_full() {
        let memory = Reuse::new();
        let blocks: Vec<_> = (0..BLOCKS + 3).map(|_| unsafe { memory.alloc(layout(UNIT)) }).collect();
        for block in &blocks {
            unsafe { memory.dealloc(*block, layout(UNIT)) };
        }
        assert_eq!(memory.with(|free| (free.count, free.bytes)), (BLOCKS, BLOCKS * UNIT));
        assert_eq!(memory.take(large(layout(UNIT)).unwrap()), blocks.last().copied());
    }
}
