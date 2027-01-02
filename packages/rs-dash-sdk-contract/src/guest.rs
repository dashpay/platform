//! What a module without the standard library needs: an allocator and a panic handler.

#![allow(unsafe_code)]

use crate::error::Error;
use crate::host::transport::reject;
use core::alloc::{GlobalAlloc, Layout};
use core::arch::wasm32::{memory_grow, memory_size};
use core::cell::Cell;
use core::panic::PanicInfo;
use core::ptr::null_mut;

const PAGE_BYTES: usize = 65_536;

extern "C" {
    /// The first byte after the static data and the stack, which the linker sets.
    static __heap_base: u8;
}

/// Hands out memory from the bottom up, and takes back only what it handed out last.
///
/// An instance lives for one transaction, so the memory of the rest is given back with the
/// instance. The code is small and its cost does not depend on what was allocated before.
struct Bump {
    next: Cell<usize>,
    end: Cell<usize>,
}

// SAFETY: a module runs on one thread, and no entry point runs inside the allocator.
unsafe impl Sync for Bump {}

#[global_allocator]
static ALLOCATOR: Bump = Bump {
    next: Cell::new(0),
    end: Cell::new(0),
};

impl Bump {
    fn reserve(&self, start: usize, size: usize) -> Option<()> {
        let next = start.checked_add(size)?;
        if next > self.end.get() {
            let pages = (next - self.end.get()).div_ceil(PAGE_BYTES);
            let before = memory_grow(0, pages);
            if before == usize::MAX {
                return None;
            }
            // Memory only grows here, so the new pages continue the old ones.
            self.end.set((before + pages) * PAGE_BYTES);
        }
        self.next.set(next);
        Some(())
    }

    fn start(&self) -> usize {
        if self.next.get() == 0 {
            self.next.set(&raw const __heap_base as usize);
            self.end.set(memory_size(0) * PAGE_BYTES);
        }
        self.next.get()
    }

    fn is_last(&self, pointer: *mut u8, layout: Layout) -> bool {
        pointer as usize + layout.size() == self.next.get()
    }
}

// SAFETY: every block lies above the static data, inside the memory, and is handed out once until
// it is the last one and given back.
unsafe impl GlobalAlloc for Bump {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        let start = self.start().next_multiple_of(layout.align());
        match self.reserve(start, layout.size()) {
            Some(()) => start as *mut u8,
            None => null_mut(),
        }
    }

    unsafe fn dealloc(&self, pointer: *mut u8, layout: Layout) {
        if self.is_last(pointer, layout) {
            self.next.set(pointer as usize);
        }
    }

    unsafe fn realloc(&self, pointer: *mut u8, layout: Layout, size: usize) -> *mut u8 {
        if self.is_last(pointer, layout) {
            return match self.reserve(pointer as usize, size) {
                Some(()) => pointer,
                None => null_mut(),
            };
        }
        if size <= layout.size() {
            return pointer;
        }
        // SAFETY: the caller keeps the contract of `realloc`, which covers both calls, and the
        // new block does not overlap the old one.
        unsafe {
            let target = self.alloc(Layout::from_size_align_unchecked(size, layout.align()));
            if !target.is_null() {
                target.copy_from_nonoverlapping(pointer, layout.size());
            }
            target
        }
    }
}

#[panic_handler]
fn panic(info: &PanicInfo) -> ! {
    #[cfg(feature = "describe")]
    {
        use alloc::string::ToString;
        reject(&Error {
            message: info.message().to_string().into(),
            ..Error::PANIC
        })
    }
    #[cfg(not(feature = "describe"))]
    {
        // The message is not formatted, which keeps the formatting code out of the module.
        let _ = info;
        reject(&Error::PANIC)
    }
}
