//! The functions a module imports from the host, and the names it may not use.
//!
//! An entry, a function the host calls, has the type `(length: i32)`: how many bytes its
//! arguments take, which [`READ`] copies in.
//!
//! A module imports nothing else. Every typed operation goes through [`CALL`], so adding an
//! operation adds a [`HostRequest`](crate::host::HostRequest), never an import.

/// The module name every import is made from.
pub const MODULE: &str = "dash";

/// `call(request: i32, length: i32) -> i32`: performs one encoded
/// [`HostRequest`](crate::host::HostRequest) and returns the length of its encoded
/// [`HostResponse`](crate::host::HostResponse), which [`READ`] copies out.
///
/// A request the host refuses ends the whole outer invocation. The guest never observes it.
pub const CALL: &str = "call";

/// `read(target: i32)`: copies the pending bytes to the guest's memory. On entry they are the
/// arguments; after a [`CALL`] they are its response.
pub const READ: &str = "read";

/// `ret(value: i32, length: i32)`: sets the bytes the entry returns. The last call wins.
pub const RETURN: &str = "ret";

/// `reject(code: i32, message: i32, length: i32)`: ends the outer invocation with an error the
/// contract chose. It does not return.
pub const REJECT: &str = "reject";

/// The name a module exports its memory under.
pub const MEMORY: &str = "memory";

/// The prefix of the names instrumentation adds. A module that uses it is refused.
pub const RESERVED_PREFIX: &str = "__dashvm";

/// The exported counter of computation units left, added by instrumentation.
pub const UNITS_GLOBAL: &str = "__dashvm_units";

/// The exported counter of logical stack bytes left, added by instrumentation.
pub const STACK_GLOBAL: &str = "__dashvm_stack";

/// The exported counter of activation frames left, added by instrumentation.
pub const FRAMES_GLOBAL: &str = "__dashvm_frames";

/// The exported table of the lines of its memory the module used last, added by instrumentation. The
/// host empties it whenever other code ran.
pub const LINES_MEMORY: &str = "__dashvm_lines";
