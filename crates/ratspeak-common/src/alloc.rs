//! An allocator that wipes small blocks before freeing or moving them, so no
//! key, PIN or phrase survives in freed memory whoever held it: a dependency's
//! buffer, a moved value, a grown `Vec`. Larger blocks (message bodies,
//! attachments) go back as they are and grow in place; code that keeps a
//! secret in one wipes it itself (`Zeroizing`). Every process that handles
//! secrets installs it with `#[global_allocator]`.

use std::alloc::{GlobalAlloc, Layout, System};

/// The largest block wiped. Keys, PINs and phrases are far smaller;
/// `secret_residue` holds every block code outside this repository frees a
/// secret in to it.
pub const WIPE_LIMIT: usize = 4096;

pub struct ZeroizingAllocator<A = System>(pub A);

// SAFETY: every block comes from `A` and goes back to it; a block is wiped
// while its caller still owns it.
unsafe impl<A: GlobalAlloc> GlobalAlloc for ZeroizingAllocator<A> {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        unsafe { self.0.alloc(layout) }
    }

    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        unsafe { self.0.alloc_zeroed(layout) }
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        unsafe {
            if layout.size() <= WIPE_LIMIT {
                wipe(ptr, layout.size());
            }
            self.0.dealloc(ptr, layout);
        }
    }

    // The inner `realloc` may move a block without wiping it, so a small
    // block moves here; a large one keeps the inner `realloc`, which can grow
    // it in place instead of holding it twice.
    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        unsafe {
            if layout.size() > WIPE_LIMIT {
                return self.0.realloc(ptr, layout, new_size);
            }
            let new = self
                .0
                .alloc(Layout::from_size_align_unchecked(new_size, layout.align()));
            if !new.is_null() {
                std::ptr::copy_nonoverlapping(ptr, new, layout.size().min(new_size));
                self.dealloc(ptr, layout);
            }
            new
        }
    }
}

/// Volatile, so the writes cannot be dropped as dead before the free.
unsafe fn wipe(ptr: *mut u8, len: usize) {
    unsafe {
        let head = ptr.align_offset(8).min(len);
        for index in 0..head {
            ptr.add(index).write_volatile(0);
        }
        let words = (len - head) / 8;
        let wide = ptr.add(head).cast::<u64>();
        for index in 0..words {
            wide.add(index).write_volatile(0);
        }
        for index in head + words * 8..len {
            ptr.add(index).write_volatile(0);
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicUsize, Ordering};

    use super::*;

    /// Counts blocks that reach it with anything but zeroes in them, and its
    /// own `realloc` calls.
    #[derive(Default)]
    struct Check {
        unwiped: AtomicUsize,
        reallocs: AtomicUsize,
    }

    impl Check {
        fn unwiped(&self) -> usize {
            self.unwiped.load(Ordering::Relaxed)
        }

        fn reallocs(&self) -> usize {
            self.reallocs.load(Ordering::Relaxed)
        }
    }

    unsafe impl GlobalAlloc for Check {
        unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
            unsafe { System.alloc(layout) }
        }

        unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
            let block = unsafe { std::slice::from_raw_parts(ptr, layout.size()) };
            if block.iter().any(|byte| *byte != 0) {
                self.unwiped.fetch_add(1, Ordering::Relaxed);
            }
            unsafe { System.dealloc(ptr, layout) }
        }

        unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
            self.reallocs.fetch_add(1, Ordering::Relaxed);
            unsafe { System.realloc(ptr, layout, new_size) }
        }
    }

    #[test]
    fn freed_and_moved_small_blocks_are_wiped() {
        let allocator = ZeroizingAllocator(Check::default());
        for (size, align) in [(1, 1), (7, 1), (64, 8), (100, 4), (WIPE_LIMIT / 3, 16)] {
            let layout = Layout::from_size_align(size, align).unwrap();
            unsafe {
                let block = allocator.alloc(layout);
                std::ptr::write_bytes(block, 0xa5, size);
                let grown = allocator.realloc(block, layout, size * 3);
                assert_eq!(*grown.add(size - 1), 0xa5, "a move keeps the contents");
                let grown_layout = Layout::from_size_align(size * 3, align).unwrap();
                std::ptr::write_bytes(grown, 0x5a, size * 3);
                let shrunk = allocator.realloc(grown, grown_layout, size);
                assert_eq!(*shrunk, 0x5a);
                allocator.dealloc(shrunk, layout);
            }
        }
        assert_eq!(allocator.0.unwiped(), 0);
        assert_eq!(allocator.0.reallocs(), 0, "a small block moves itself");
    }

    // Past the limit a block is freed and grown by the inner allocator.
    #[test]
    fn large_blocks_go_back_as_they_are() {
        let allocator = ZeroizingAllocator(Check::default());
        let at_limit = Layout::from_size_align(WIPE_LIMIT, 8).unwrap();
        let over = Layout::from_size_align(WIPE_LIMIT + 1, 8).unwrap();
        unsafe {
            let block = allocator.alloc(at_limit);
            std::ptr::write_bytes(block, 0xa5, WIPE_LIMIT);
            allocator.dealloc(block, at_limit);
            assert_eq!(allocator.0.unwiped(), 0, "the limit is wiped");

            let block = allocator.alloc(over);
            std::ptr::write_bytes(block, 0xa5, over.size());
            allocator.dealloc(block, over);
            assert_eq!(allocator.0.unwiped(), 1);

            let block = allocator.alloc(over);
            std::ptr::write_bytes(block, 0xa5, over.size());
            let grown = allocator.realloc(block, over, 4 * over.size());
            assert_eq!(
                *grown.add(over.size() - 1),
                0xa5,
                "a move keeps the contents"
            );
            assert_eq!(allocator.0.reallocs(), 1);
            allocator.dealloc(grown, Layout::from_size_align(4 * over.size(), 8).unwrap());
        }
    }
}
