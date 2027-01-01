//! Which WebAssembly modules a DashVM contract may consist of, and how they are metered.
//!
//! The node, the build tools and the test harness all admit a module here, so they agree on
//! what is deployable without linking the engine, Drive or ABCI. Admission is a list of what is
//! allowed: an instruction, import or section the list does not name is refused, whatever the
//! engine would accept.
//!
//! [`prepare_module`] also instruments a module. The computation, the logical stack and the
//! frames a call uses are counted by instructions added to the module itself, so the counts are
//! the same on every processor, with every engine and whether or not the module was compiled
//! before. Nothing the engine measures reaches consensus.

#![forbid(unsafe_code)]
#![deny(missing_docs)]

mod bundle;
mod error;
mod instrument;
mod lines;
mod merges;
mod operators;
mod profile;
mod protocol;

pub use bundle::{is_valid_name, prepare_bundle, validate_manifest, PreparedBundle};
pub use error::{BundleError, ModuleError};
pub use instrument::{prepare_module, PreparedModule};
pub use lines::line_table_bytes;
pub use profile::Profile;
pub use protocol::AVAILABLE_CAPABILITIES;
pub use sha2;
