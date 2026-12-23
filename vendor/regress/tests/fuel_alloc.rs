//! FUEL: a stack that cannot be allocated ends the search like the stack limit, never the process.
#![cfg(feature = "utf16")]
use regress::{Exhausted, Regex, SearchLimits};
use std::alloc::{GlobalAlloc, Layout, System};
use std::sync::atomic::{AtomicUsize, Ordering};

/// Refuses any allocation larger than `LARGEST`.
struct Refusing;
static LARGEST: AtomicUsize = AtomicUsize::new(usize::MAX);

unsafe impl GlobalAlloc for Refusing {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        if layout.size() > LARGEST.load(Ordering::Relaxed) {
            return core::ptr::null_mut();
        }
        unsafe { System.alloc(layout) }
    }
    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        unsafe { System.dealloc(ptr, layout) }
    }
}

#[global_allocator]
static ALLOCATOR: Refusing = Refusing;

#[test]
fn an_allocation_failure_is_the_stack_limit() {
    let subject: Vec<u16> = "ab".repeat(50_000).encode_utf16().collect();
    for p in ["^(?:a|b)*$", "(?!(?:a|b)*x)"] {
        let re = Regex::new(p).unwrap();
        let mut limits = SearchLimits {
            fuel: 1 << 40,
            stack: 1 << 21,
        };
        LARGEST.store(1 << 20, Ordering::Relaxed);
        let got = re.find_from_ucs2_limited(&subject, 0, &mut limits);
        LARGEST.store(usize::MAX, Ordering::Relaxed);
        assert_eq!(got.map(|m| m.is_some()), Err(Exhausted::Stack), "{p}");
    }
}
