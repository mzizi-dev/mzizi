
/// The memory of a module with no standard library: a pointer that moves forward, and back to the
/// start once every piece was given back, which is after each step.
#[cfg(all(target_arch = "wasm32", feature = "page"))]
mod mz_memory {
    use core::alloc::{GlobalAlloc, Layout};
    use core::arch::wasm32::{memory_grow, memory_size};
    use core::sync::atomic::{AtomicUsize, Ordering::Relaxed};

    const PAGE: usize = 65_536;

    /// Where the next memory comes from, zero before the first, and how many pieces are in use.
    struct Forward {
        next: AtomicUsize,
        used: AtomicUsize,
    }

    #[global_allocator]
    static MEMORY: Forward = Forward {
        next: AtomicUsize::new(0),
        used: AtomicUsize::new(0),
    };

    unsafe extern "C" {
        /// The end of the module's own data, from the linker.
        static __heap_base: u8;
    }

    // SAFETY: each answer is past the one before it and inside memory the module has, and the
    // start is used again only once every piece was given back. A WebAssembly module has one
    // thread.
    unsafe impl GlobalAlloc for Forward {
        unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
            let from = match self.next.load(Relaxed) {
                0 => &raw const __heap_base as usize,
                at => at,
            };
            let at = from.next_multiple_of(layout.align());
            let Some(end) = at.checked_add(layout.size()) else {
                return core::ptr::null_mut();
            };
            let short = end.saturating_sub(memory_size(0) * PAGE);
            if short > 0 && memory_grow(0, short.div_ceil(PAGE)) == usize::MAX {
                return core::ptr::null_mut();
            }
            self.next.store(end, Relaxed);
            self.used.fetch_add(1, Relaxed);
            at as *mut u8
        }

        unsafe fn dealloc(&self, _: *mut u8, _: Layout) {
            if self.used.fetch_sub(1, Relaxed) == 1 {
                self.next.store(0, Relaxed);
            }
        }
    }

    /// A trap stops the module, and the page carries on with the markup it already has.
    #[panic_handler]
    fn stop(_: &core::panic::PanicInfo<'_>) -> ! {
        core::arch::wasm32::unreachable()
    }
}
