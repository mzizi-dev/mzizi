/// What a page's script calls: this library as a WebAssembly module.
///
/// The page asks for room with `alloc`, writes the name of the part and its input there, one
/// after the other, and calls `step`. The answer starts with its length, in four bytes. `done`
/// says that it was read.
#[cfg(all(target_arch = "wasm32", feature = "page"))]
mod module {
    use core::cell::RefCell;
    use std::vec::Vec;

    std::thread_local! {
        /// The room the page writes in, until `step` takes it.
        static GIVEN: RefCell<Vec<u8>> = const { RefCell::new(Vec::new()) };
        /// The answer the page is reading, until `done`.
        static ANSWER: RefCell<Vec<u8>> = const { RefCell::new(Vec::new()) };
    }

    /// Room for `len` bytes. Room that was given before and not used is gone.
    #[unsafe(no_mangle)]
    pub extern "C" fn alloc(len: usize) -> *mut u8 {
        GIVEN.with_borrow_mut(|room| {
            *room = std::vec![0; len];
            room.as_mut_ptr()
        })
    }

    /// One step. The name of the part is the first `part` bytes at `at`, and its input the rest.
    /// `at` and `len` are what `alloc` gave and was asked for, and nothing else is read.
    #[unsafe(no_mangle)]
    pub extern "C" fn step(at: *const u8, len: usize, part: usize) -> *const u8 {
        let given = GIVEN.take();
        let (name, input) = given.split_at(part.min(given.len()));
        let text = |bytes| core::str::from_utf8(bytes).unwrap_or_default();
        let answer = if given.as_ptr() != at || given.len() != len {
            super::refused("this is not the room that was given")
        } else if text(name) == super::NAME {
            super::step(text(input))
        } else {
            super::refused("this module has the rules of another part")
        };
        ANSWER.with_borrow_mut(|out| {
            *out = Vec::with_capacity(answer.len() + 4);
            out.extend_from_slice(&(answer.len() as u32).to_le_bytes());
            out.extend_from_slice(answer.as_bytes());
            out.as_ptr()
        })
    }

    /// The answer was read.
    #[unsafe(no_mangle)]
    pub extern "C" fn done() {
        ANSWER.take();
    }
}
