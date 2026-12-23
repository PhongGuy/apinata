//! A capped heap for the JavaScript engine. [`capped`] returns an allocator that refuses any
//! request past a byte cap and a [`HeapGuard`] that counts the refusals, so a caller can tell a
//! memory-limit failure from a script's own `throw null`.
//!
//! Every operation is delegated to the engine's own Rust allocator. [`CappedAllocator`] exists
//! only to be handed to the engine's runtime constructors, so this crate is internal to Apinata.

#![deny(missing_docs)]

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};

use rquickjs::allocator::{Allocator, RustAllocator};

/// An allocator for one engine runtime that holds its live bytes under a cap.
pub struct CappedAllocator {
    inner: RustAllocator,
    cap: usize,
    used: Arc<AtomicUsize>,
    refusals: Arc<AtomicUsize>,
}

/// The caller's view of a [`CappedAllocator`]: its cap, its live bytes and its refusals.
#[derive(Clone, Debug)]
pub struct HeapGuard {
    cap: usize,
    used: Arc<AtomicUsize>,
    refusals: Arc<AtomicUsize>,
}

/// The smallest cap [`capped`] applies, about twice what a trivial script needs with every host
/// function installed. The engine crashes when it cannot allocate its own runtime.
pub const MIN_CAP: usize = 2 << 20;

/// An allocator that refuses requests past `cap` bytes, and the guard that watches it. A `cap`
/// below [`MIN_CAP`], 0 included, is raised to it.
pub fn capped(cap: usize) -> (CappedAllocator, HeapGuard) {
    let cap = cap.max(MIN_CAP);
    let used = Arc::new(AtomicUsize::new(0));
    let refusals = Arc::new(AtomicUsize::new(0));
    let guard = HeapGuard {
        cap,
        used: Arc::clone(&used),
        refusals: Arc::clone(&refusals),
    };
    let allocator = CappedAllocator {
        inner: RustAllocator,
        cap,
        used,
        refusals,
    };
    (allocator, guard)
}

impl HeapGuard {
    /// The most bytes the allocator lets the engine hold at once.
    pub fn cap(&self) -> usize {
        self.cap
    }

    /// The bytes the engine holds now, block headers included.
    pub fn used(&self) -> usize {
        self.used.load(Relaxed)
    }

    /// Whether the allocator has refused a request since it was made.
    pub fn refused(&self) -> bool {
        self.refusals() > 0
    }

    /// How many requests the allocator has refused, so a caller can tell a new refusal from an
    /// earlier one.
    pub fn refusals(&self) -> usize {
        self.refusals.load(Relaxed)
    }
}

/// Bytes the engine's Rust allocator keeps in front of every block it hands out.
const HEADER: usize = 8;

impl CappedAllocator {
    /// Admits a request that adds `extra` bytes, or records a refusal.
    fn admit(&self, extra: usize) -> bool {
        let fits = self.used.load(Relaxed).saturating_add(extra) <= self.cap;
        if !fits {
            self.refusals.fetch_add(1, Relaxed);
        }
        fits
    }

    /// Charges a block the allocator just made; a null block costs nothing.
    fn charge(&self, ptr: *mut u8) -> *mut u8 {
        if !ptr.is_null() {
            // SAFETY: `ptr` is a live block the inner allocator just returned.
            let size = unsafe { RustAllocator::usable_size(ptr) };
            self.used.fetch_add(size + HEADER, Relaxed);
        }
        ptr
    }

    /// Returns the charge of a block that is about to be freed or moved.
    fn release(&self, bytes: usize) {
        let _ = self
            .used
            .try_update(Relaxed, Relaxed, |used| Some(used.saturating_sub(bytes)));
    }
}

// SAFETY: every non-null block comes unmodified from `RustAllocator`, so its size, alignment and
// `usable_size` are that allocator's own. A refusal returns null and leaves the old block live,
// and the counters never affect a pointer.
unsafe impl Allocator for CappedAllocator {
    fn alloc(&mut self, size: usize) -> *mut u8 {
        if !self.admit(size) {
            return std::ptr::null_mut();
        }
        let block = self.inner.alloc(size);
        self.charge(block)
    }

    fn calloc(&mut self, count: usize, size: usize) -> *mut u8 {
        // The inner allocator panics on an overflowing size, which must never cross into C.
        let Some(total) = count.checked_mul(size) else {
            self.refusals.fetch_add(1, Relaxed);
            return std::ptr::null_mut();
        };
        if !self.admit(total) {
            return std::ptr::null_mut();
        }
        let block = self.inner.calloc(count, size);
        self.charge(block)
    }

    unsafe fn dealloc(&mut self, ptr: *mut u8) {
        // SAFETY: the engine frees only live blocks this allocator made, each once.
        let size = unsafe { RustAllocator::usable_size(ptr) };
        self.release(size + HEADER);
        // SAFETY: as above; the block is not touched after this.
        unsafe { self.inner.dealloc(ptr) }
    }

    unsafe fn realloc(&mut self, ptr: *mut u8, new_size: usize) -> *mut u8 {
        if ptr.is_null() {
            return self.alloc(new_size);
        }
        // SAFETY: the engine resizes only live blocks this allocator made.
        let old = unsafe { RustAllocator::usable_size(ptr) };
        // Only growth is capped; shrinking always succeeds so the engine can give memory back.
        if new_size > old && !self.admit(new_size - old) {
            return std::ptr::null_mut();
        }
        // SAFETY: as above; on success the old block is gone and only the result is used.
        let moved = unsafe { self.inner.realloc(ptr, new_size) };
        if moved.is_null() {
            return moved;
        }
        self.release(old + HEADER);
        self.charge(moved)
    }

    unsafe fn usable_size(ptr: *mut u8) -> usize {
        // SAFETY: the engine asks only about live blocks this allocator made.
        unsafe { RustAllocator::usable_size(ptr) }
    }
}

#[cfg(test)]
mod tests {
    use rquickjs::{AsyncRuntime, Context, Runtime};

    use super::*;

    #[test]
    fn a_block_is_charged_its_rounded_size_and_header_until_freed() {
        let (mut heap, guard) = capped(1 << 20);
        let block = heap.alloc(100);
        assert!(!block.is_null(), "the block is made");
        assert_eq!(
            guard.used(),
            104 + 8,
            "100 rounds to 104, plus the 8 byte header"
        );
        // SAFETY: `block` came from `heap` and is freed once.
        unsafe { heap.dealloc(block) };
        assert_eq!(guard.used(), 0, "freeing returns the whole charge");
        assert!(!guard.refused(), "nothing was refused");
    }

    #[test]
    fn realloc_moves_the_charge_when_growing_and_shrinking() {
        let (mut heap, guard) = capped(1 << 20);
        let block = heap.alloc(16);
        assert_eq!(guard.used(), 24, "16 bytes plus the header");
        // SAFETY: `block` came from `heap`; each realloc result replaces it.
        let block = unsafe { heap.realloc(block, 1000) };
        assert!(!block.is_null(), "growing under the cap succeeds");
        assert_eq!(guard.used(), 1008, "1000 bytes plus the header");
        // SAFETY: as above.
        let block = unsafe { heap.realloc(block, 8) };
        assert_eq!(guard.used(), 16, "8 bytes plus the header");
        // SAFETY: as above, freed once.
        unsafe { heap.dealloc(block) };
        assert_eq!(guard.used(), 0, "freeing returns the whole charge");
    }

    #[test]
    fn a_request_past_the_cap_is_refused_and_recorded() {
        let (mut heap, guard) = capped(MIN_CAP);
        let small = heap.alloc(64);
        assert!(!small.is_null(), "a request under the cap succeeds");
        assert!(!guard.refused(), "an admitted request sets no flag");
        assert!(
            heap.alloc(MIN_CAP).is_null(),
            "a request past the cap is refused"
        );
        assert!(guard.refused(), "the refusal is recorded");
        assert_eq!(guard.refusals(), 1, "each refusal counts once");
        assert_eq!(guard.used(), 72, "the refused request is not charged");
        // SAFETY: `small` came from `heap` and is freed once.
        unsafe { heap.dealloc(small) };
    }

    #[test]
    fn a_realloc_past_the_cap_is_refused_and_keeps_the_block() {
        let (mut heap, guard) = capped(MIN_CAP);
        let block = heap.alloc(16);
        // SAFETY: `block` came from `heap`; a refused realloc leaves it in place.
        let grown = unsafe { heap.realloc(block, MIN_CAP + 16) };
        assert!(grown.is_null(), "growing past the cap is refused");
        assert!(guard.refused(), "the refusal is recorded");
        assert_eq!(guard.used(), 24, "the old block keeps its charge");
        // SAFETY: the refused realloc left `block` owned by us; freed once.
        unsafe { heap.dealloc(block) };
        assert_eq!(guard.used(), 0, "freeing returns the whole charge");
    }

    #[test]
    fn calloc_zeroes_and_charges_and_refuses_an_overflowing_count() {
        let (mut heap, guard) = capped(1 << 20);
        let block = heap.calloc(4, 8);
        assert!(!block.is_null(), "the zeroed block is made");
        // SAFETY: `block` holds at least 32 bytes.
        let bytes = unsafe { std::slice::from_raw_parts(block, 32) };
        assert!(bytes.iter().all(|b| *b == 0), "the block is zeroed");
        assert_eq!(guard.used(), 40, "32 bytes plus the header");
        assert!(
            heap.calloc(usize::MAX, 2).is_null(),
            "an overflowing size is refused"
        );
        assert!(guard.refused(), "the overflow counts as a refusal");
        // SAFETY: `block` came from `heap` and is freed once.
        unsafe { heap.dealloc(block) };
    }

    #[test]
    fn a_cap_below_the_floor_is_raised_to_it() {
        for cap in [0, 1, 32_768, MIN_CAP - 1, MIN_CAP] {
            assert_eq!(capped(cap).1.cap(), MIN_CAP, "{cap}");
        }
        assert_eq!(
            capped(MIN_CAP + 1).1.cap(),
            MIN_CAP + 1,
            "a larger cap is kept"
        );
    }

    #[test]
    fn zero_size_requests_follow_the_engine_allocator() {
        let (mut heap, guard) = capped(1 << 20);
        let empty = heap.alloc(0);
        assert!(!empty.is_null(), "a zero-size block is still a block");
        assert_eq!(guard.used(), 8, "a zero-size block is charged its header");
        assert!(
            heap.calloc(0, 8).is_null(),
            "a zero-count calloc makes nothing"
        );
        assert_eq!(guard.used(), 8, "and charges nothing");
        assert!(!guard.refused(), "neither is a refusal");
        // SAFETY: `empty` came from `heap` and is freed once.
        unsafe { heap.dealloc(empty) };
        assert_eq!(guard.used(), 0, "freeing returns the header");
    }

    #[test]
    fn an_engine_runtime_runs_on_the_heap_and_stops_at_its_cap() {
        let (heap, guard) = capped(4 << 20);
        let rt = Runtime::new_with_alloc(heap).unwrap();
        let ctx = Context::full(&rt).unwrap();
        ctx.with(|c| c.eval::<(), _>("[1, 2, 3].map((n) => n * 2)").unwrap());
        assert!(guard.used() > 0, "the engine allocates through the heap");
        assert!(!guard.refused(), "an ordinary script stays under the cap");
        let grown = ctx.with(|c| {
            c.eval::<(), _>("const a = []; while (true) a.push(new Array(1000).fill(1.5));")
                .is_err()
        });
        assert!(grown, "the allocation loop fails");
        assert!(guard.refused(), "the failure came from the cap");
    }

    #[test]
    fn an_async_runtime_takes_the_heap_and_stays_send() {
        fn assert_send<T: Send>(_: &T) {}
        let (heap, _guard) = capped(4 << 20);
        let rt = AsyncRuntime::new_with_alloc(heap).unwrap();
        assert_send(&rt);
    }
}
