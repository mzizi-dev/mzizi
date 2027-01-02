
/// What a page's script calls: this library as a WebAssembly module.
///
/// The page asks for room with `alloc`, writes the name of the part and its input there, one
/// after the other, and calls `step`. The answer starts with its length, in four bytes. `done`
/// says that it was read.
#[cfg(all(target_arch = "wasm32", feature = "page"))]
mod module {
    use std::boxed::Box;
    use std::vec::Vec;

    /// The answer the page is reading: where it is, and how long.
    static ANSWER: [core::sync::atomic::AtomicUsize; 2] = [
        core::sync::atomic::AtomicUsize::new(0),
        core::sync::atomic::AtomicUsize::new(0),
    ];
    use core::sync::atomic::Ordering::Relaxed;

    fn boxed(len: usize) -> Box<[u8]> {
        let mut room = Vec::with_capacity(len);
        room.resize(len, 0);
        room.into_boxed_slice()
    }

    /// Room for `len` bytes.
    #[unsafe(no_mangle)]
    pub extern "C" fn alloc(len: usize) -> *mut u8 {
        Box::into_raw(boxed(len)).cast()
    }

    /// One step. The name of the part is the first `part` bytes at `at`, and its input the rest.
    ///
    /// # Safety
    ///
    /// `at` came from [`alloc`] with this length, was filled, and is given once.
    #[unsafe(no_mangle)]
    pub unsafe extern "C" fn step(at: *mut u8, len: usize, part: usize) -> *const u8 {
        // SAFETY: the page promises that it is ours, this long, and given once.
        let given = unsafe { Box::from_raw(core::ptr::slice_from_raw_parts_mut(at, len)) };
        let (name, input) = given.split_at(part.min(len));
        let text = |bytes| core::str::from_utf8(bytes).unwrap_or_default();
        let answer = if text(name) == super::NAME {
            super::step(text(input))
        } else {
            super::refused("this module has the rules of another part")
        };
        let mut out = Vec::with_capacity(answer.len() + 4);
        out.extend_from_slice(&(answer.len() as u32).to_le_bytes());
        out.extend_from_slice(answer.as_bytes());
        done();
        let out = Box::into_raw(out.into_boxed_slice());
        ANSWER[0].store(out.cast::<u8>() as usize, Relaxed);
        ANSWER[1].store(answer.len() + 4, Relaxed);
        out.cast()
    }

    /// The answer was read.
    #[unsafe(no_mangle)]
    pub extern "C" fn done() {
        let (at, len) = (ANSWER[0].swap(0, Relaxed), ANSWER[1].load(Relaxed));
        if at != 0 {
            // SAFETY: `step` left it here, and it is taken once.
            drop(unsafe { Box::from_raw(core::ptr::slice_from_raw_parts_mut(at as *mut u8, len)) });
        }
    }
}
