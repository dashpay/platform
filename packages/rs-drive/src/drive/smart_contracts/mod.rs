//! What Drive keeps about contracts that have code (protocol version 17): which version runs,
//! the code of every version, the credits contracts hold, the receipts of their calls, the calls
//! they scheduled and the polls the evonodes decide about them. [`paths`] draws where.
//!
//! The documents and the tokens of such a contract are ordinary ones, stored where those of
//! every contract are.
//!
//! The methods of one kind of record are versioned together
//! (`drive.methods.smart_contract`).

#[cfg(feature = "server")]
mod code;
#[cfg(feature = "server")]
mod credits;
#[cfg(feature = "server")]
mod insert_smart_contracts_tree;
#[cfg(feature = "server")]
mod jobs;
#[cfg(feature = "server")]
mod lifetime;
/// Paths and keys
pub mod paths;
#[cfg(feature = "server")]
mod polls;
#[cfg(feature = "server")]
mod receipts;
#[cfg(feature = "server")]
mod records;
#[cfg(feature = "server")]
mod state;
#[cfg(feature = "server")]
mod storage_payer;
#[cfg(all(feature = "server", any(test, feature = "structure")))]
pub(crate) mod structure;
#[cfg(all(feature = "server", test))]
pub(crate) mod tests;
#[cfg(feature = "server")]
mod wipe;

#[cfg(feature = "server")]
pub use jobs::DueContractJob;

/// Runs the generation of a method the protocol version selects for its kind of record.
#[cfg(feature = "server")]
macro_rules! smart_contract_dispatch {
    ($platform_version:expr, $kind:ident, $method:literal, $v0:expr) => {
        match $platform_version.drive.methods.smart_contract.$kind {
            Some(0) => $v0,
            Some(version) => Err($crate::error::Error::Drive(
                $crate::error::drive::DriveError::UnknownVersionMismatch {
                    method: $method.to_string(),
                    known_versions: vec![0],
                    received: version,
                },
            )),
            None => Err($crate::error::Error::Drive(
                $crate::error::drive::DriveError::VersionNotActive {
                    method: $method.to_string(),
                    known_versions: vec![0],
                },
            )),
        }
    };
}
#[cfg(feature = "server")]
pub(crate) use smart_contract_dispatch;
