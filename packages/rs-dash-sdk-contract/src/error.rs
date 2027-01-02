//! Why a contract refuses a call.

use alloc::borrow::Cow;
use core::fmt;

/// The outcome of a function that may refuse its call.
pub type Result<T> = core::result::Result<T, Error>;

/// A refusal of the contract itself. Returned by an entry, it ends the whole transaction: no
/// change stays, the caller pays for the work and sees `code` and `message`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Error {
    /// What a program tells this refusal by. A contract uses codes below
    /// [`Error::FIRST_RESERVED_CODE`].
    pub code: u32,
    /// What a person reads.
    pub message: Cow<'static, str>,
}

impl Error {
    /// The first code this crate keeps for its own errors.
    pub const FIRST_RESERVED_CODE: u32 = 0xffff_0000;

    /// The arguments are not those of the method.
    pub const ARGUMENTS: Self = Self::reserved(0, "the arguments do not fit the method");
    /// A document, or something else a method needs, does not exist.
    pub const NOT_FOUND: Self = Self::reserved(1, "not found");
    /// A number does not fit its type.
    pub const ARITHMETIC: Self = Self::reserved(2, "a number is out of range");
    /// The caller may not do this.
    pub const UNAUTHORIZED: Self = Self::reserved(3, "the caller may not do this");
    /// The code panicked.
    pub const PANIC: Self = Self::reserved(4, "the contract panicked");
    /// A stored document, or an answer of another contract, has another shape than expected.
    pub const UNEXPECTED_VALUE: Self = Self::reserved(5, "a value has an unexpected type");
    /// A document was changed in a way only Platform may change it.
    pub const HOST_MANAGED: Self = Self::reserved(6, "Platform sets the id of a document");
    /// The host answered something else than what was asked.
    pub const HOST: Self = Self::reserved(7, "the host gave an unexpected answer");

    /// An error of the contract.
    pub const fn new(code: u32, message: &'static str) -> Self {
        Self {
            code,
            message: Cow::Borrowed(message),
        }
    }

    const fn reserved(code: u32, message: &'static str) -> Self {
        Self::new(Self::FIRST_RESERVED_CODE + code, message)
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{} (code {})", self.message, self.code)
    }
}

impl core::error::Error for Error {}

/// Returns an error from the function unless a condition holds.
#[macro_export]
macro_rules! ensure {
    ($condition:expr, $error:expr $(,)?) => {
        if !$condition {
            return ::core::result::Result::Err(::core::convert::Into::into($error));
        }
    };
}
