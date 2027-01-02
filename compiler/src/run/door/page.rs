/// What a page's script calls: this library as a WebAssembly module.
///
/// The page asks for room with `alloc`, writes the name of the part and its input there, one
/// after the other, and calls `step`. The answer starts with its length, in four bytes. `done`
/// says that it was read.
#[cfg(all(target_arch = "wasm32", feature = "page"))]
mod mz_page {
    use core::cell::Cell;
    use std::vec::Vec;

    /// Bytes that this module and its page both read.
    struct Held(Cell<Vec<u8>>);

    // SAFETY: a WebAssembly module has one thread.
    unsafe impl Sync for Held {}

    /// The room the page writes in, until `step` takes it.
    static GIVEN: Held = Held(Cell::new(Vec::new()));
    /// The answer the page is reading, until `done`.
    static ANSWER: Held = Held(Cell::new(Vec::new()));

    impl Held {
        /// Holds these bytes, and says where they are.
        fn hold(&self, mut bytes: Vec<u8>) -> *mut u8 {
            let at = bytes.as_mut_ptr();
            self.0.set(bytes);
            at
        }
    }

    /// Room for `len` bytes. Room that was given before and not used is gone.
    #[unsafe(no_mangle)]
    pub extern "C" fn alloc(len: usize) -> *mut u8 {
        GIVEN.hold(std::vec![0; len])
    }

    /// One step. The name of the part is the first `part` bytes at `at`, and its input the rest.
    /// `at` and `len` are what `alloc` gave and was asked for, and nothing else is read.
    #[unsafe(no_mangle)]
    pub extern "C" fn step(at: *const u8, len: usize, part: usize) -> *const u8 {
        let given = GIVEN.0.take();
        let (name, input) = given.split_at_checked(part).unwrap_or_default();
        let text = |bytes| core::str::from_utf8(bytes).unwrap_or_default();
        let answer = if given.as_ptr() != at || given.len() != len {
            super::refused("this is not the room that was given")
        } else {
            super::step(text(name), text(input))
        };
        let mut out = Vec::with_capacity(answer.len() + 4);
        out.extend_from_slice(&(answer.len() as u32).to_le_bytes());
        out.extend_from_slice(answer.as_bytes());
        ANSWER.hold(out)
    }

    /// The answer was read.
    #[unsafe(no_mangle)]
    pub extern "C" fn done() {
        ANSWER.0.take();
    }
}
