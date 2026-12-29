//! Stops a process that uses too much memory. It is switched on only in the process that draws a page
//! of a PDF, see `receipt_pdf`: a small file can unpack to any size, and Rust has no limit for it.

use std::alloc::{GlobalAlloc, Layout, System};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering::Relaxed};

/// More than a page scanned in colour at 600 dpi needs.
const MAX_BYTES: usize = 1 << 30;

static LIMITED: AtomicBool = AtomicBool::new(false);
/// Bytes in use since the limit was switched on.
static USED: AtomicUsize = AtomicUsize::new(0);

#[global_allocator]
static ALLOCATOR: LimitedAllocator = LimitedAllocator;

/// The allocator of the system, which also counts when the limit is on.
struct LimitedAllocator;

/// End this process when it uses more than `MAX_BYTES` from now on.
pub(crate) fn limit_memory() {
    LIMITED.store(true, Relaxed);
}

fn count(added: usize) {
    if LIMITED.load(Relaxed) {
        let used = USED.fetch_add(added, Relaxed).wrapping_add(added);
        // Freeing what was allocated before the limit makes the count negative.
        if added > MAX_BYTES || (used > MAX_BYTES && used <= isize::MAX as usize) {
            std::process::exit(1);
        }
    }
}

fn uncount(freed: usize) {
    if LIMITED.load(Relaxed) {
        USED.fetch_sub(freed, Relaxed);
    }
}

// SAFETY: every call goes to `System` as it came. Counting neither allocates nor panics.
unsafe impl GlobalAlloc for LimitedAllocator {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        count(layout.size());
        System.alloc(layout)
    }

    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        count(layout.size());
        System.alloc_zeroed(layout)
    }

    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        count(new_size);
        uncount(layout.size());
        System.realloc(ptr, layout, new_size)
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        uncount(layout.size());
        System.dealloc(ptr, layout);
    }
}
