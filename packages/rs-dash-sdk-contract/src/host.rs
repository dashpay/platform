//! The one door between a contract and Platform.
//!
//! In a module, a request goes to the node. In a native test, it goes to the host the test
//! [installed](native::with_host).

use crate::error::{Error, Result};
use dashvm_abi::host::{HostRequest, HostResponse};

/// Asks the host for something. A request it refuses never returns: it ends the transaction.
pub fn ask(request: &HostRequest) -> HostResponse {
    transport::ask(request)
}

/// Asks for something the host answers with nothing.
pub(crate) fn tell(request: &HostRequest) -> Result<()> {
    match ask(request) {
        HostResponse::Done => Ok(()),
        _ => Err(Error::HOST),
    }
}

#[cfg(target_arch = "wasm32")]
#[allow(unsafe_code)]
pub(crate) mod transport {
    use crate::error::Error;
    use alloc::vec::Vec;
    use dashvm_abi::codec::{decode, encode};
    use dashvm_abi::host::{HostRequest, HostResponse};

    mod imports {
        #[link(wasm_import_module = "dash")]
        extern "C" {
            pub fn call(request: *const u8, length: usize) -> usize;
            pub fn read(target: *mut u8);
            pub fn ret(value: *const u8, length: usize);
            pub fn reject(code: u32, message: *const u8, length: usize) -> !;
        }
    }

    /// The bytes the host holds for this module: the arguments of the running entry, or the
    /// answer to the last request.
    pub struct Incoming(usize);

    impl Incoming {
        /// # Safety
        /// The host has just announced `length` bytes, by running an export or by answering a
        /// request, and they are read before anything else is asked of it.
        pub unsafe fn announced(length: usize) -> Self {
            Self(length)
        }

        pub(crate) fn read(self) -> Vec<u8> {
            let mut bytes = Vec::with_capacity(self.0);
            // SAFETY: the host writes exactly the bytes it announced, which the vector has room
            // for.
            unsafe {
                imports::read(bytes.as_mut_ptr());
                bytes.set_len(self.0);
            }
            bytes
        }
    }

    pub fn ask(request: &HostRequest) -> HostResponse {
        let Ok(request) = encode(request) else {
            reject(&Error::UNEXPECTED_VALUE)
        };
        // SAFETY: the pointer and the length are those of a live vector, and the answer is read
        // at once.
        let answer = unsafe { Incoming::announced(imports::call(request.as_ptr(), request.len())) };
        decode(&answer.read()).unwrap_or_else(|_| reject(&Error::HOST))
    }

    pub fn answer(bytes: &[u8]) {
        // SAFETY: the pointer and the length are those of a live slice.
        unsafe { imports::ret(bytes.as_ptr(), bytes.len()) }
    }

    pub fn reject(error: &Error) -> ! {
        let message = shorten(&error.message);
        // SAFETY: the pointer and the length are those of a live string.
        unsafe { imports::reject(error.code, message.as_ptr(), message.len()) }
    }

    /// The host refuses a longer message, and would report that instead of the error.
    fn shorten(message: &str) -> &str {
        &message[..message.floor_char_boundary(MAX_MESSAGE_BYTES)]
    }

    const MAX_MESSAGE_BYTES: usize = 256;
}

#[cfg(not(target_arch = "wasm32"))]
use native as transport;

/// The host of a native test.
#[cfg(not(target_arch = "wasm32"))]
pub mod native {
    use dashvm_abi::host::{HostRequest, HostResponse};
    use std::cell::RefCell;

    type Host = Box<dyn FnMut(&HostRequest) -> HostResponse>;

    thread_local! {
        static HOST: RefCell<Option<Host>> = const { RefCell::new(None) };
    }

    /// Runs `test` with `host` answering what it asks for. A host that refuses something panics.
    pub fn with_host<T>(
        host: impl FnMut(&HostRequest) -> HostResponse + 'static,
        test: impl FnOnce() -> T,
    ) -> T {
        struct Restore(Option<Host>);

        impl Drop for Restore {
            fn drop(&mut self) {
                HOST.with(|host| *host.borrow_mut() = self.0.take());
            }
        }

        let _restore = Restore(HOST.with(|slot| slot.borrow_mut().replace(Box::new(host))));
        test()
    }

    pub(super) fn ask(request: &HostRequest) -> HostResponse {
        HOST.with(|host| match host.borrow_mut().as_mut() {
            Some(host) => host(request),
            None => panic!("no host answers {request:?}: run the test in `with_host`"),
        })
    }
}
