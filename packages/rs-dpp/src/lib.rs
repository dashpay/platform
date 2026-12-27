#![cfg_attr(docsrs, feature(doc_cfg))]
// Coding conventions .
#![forbid(unsafe_code)]
//#![deny(missing_docs)]
#![allow(dead_code)]
// `ProtocolError` is the Err type of hundreds of fns here; boxing it
// would add indirection to every return. Removing the allow needs a
// crate-wide error refactor.
#![allow(clippy::result_large_err)]
// Covers static-dispatch async trait methods; dyn-safe traits like
// `Signer` still use `#[async_trait]` at their own declaration.
#![allow(async_fn_in_trait)]

extern crate core;

pub use dashcore;

#[cfg(feature = "core_key_wallet")]
pub use key_wallet;

#[cfg(feature = "core_key_wallet_manager")]
pub use key_wallet_manager;

#[cfg(feature = "core_spv")]
pub use dash_spv;

#[cfg(feature = "core_rpc_client")]
pub use dashcore_rpc;

#[cfg(feature = "client")]
pub use dash_platform_protocol::DashPlatformProtocol;
pub use errors::*;

/// Whether this build of dpp has its `validation` feature. A client's build, on dpp's default
/// features, does not, and some behaviour differs between the two: which transitions
/// `StateTransition::deserialize_from_bytes_untrusted_in_version` holds to their active
/// version range, for one. Cargo builds dpp once for every crate in a build,
/// with the features any of them asks for, so a crate cannot tell from its own manifest which
/// build it got; it can ask this.
pub const BUILT_WITH_VALIDATION: bool = cfg!(feature = "validation");

/// Whether this build of dpp has its `legacy-schema-validation` feature: the schema checks of
/// protocol versions 1 to 14, which held a document type's schema and its documents to JSON
/// Schema. A node's build has it, to decide and to replay the blocks of those versions. A
/// build with `validation` and without it, as a client's is, gives no verdict there on a
/// document (`DataContract::validate_document` and `validate_document_properties`) or on a
/// contract built under full validation: each returns `ProtocolError::NotSupported`. A
/// system contract still loads there, without full validation. As with
/// [`BUILT_WITH_VALIDATION`], a crate cannot tell from its own manifest which build it got;
/// it can ask this.
pub const BUILT_WITH_LEGACY_SCHEMA_VALIDATION: bool = cfg!(feature = "legacy-schema-validation");

pub mod data_contract;
pub mod document;
pub mod identifier;
pub mod identity;
pub mod metadata;
#[cfg(feature = "state-transitions")]
pub mod state_transition;
pub mod util;
pub mod version;

pub mod errors;

pub mod validation;

#[cfg(feature = "client")]
pub mod dash_platform_protocol;

pub mod bls;

#[cfg(feature = "fixtures-and-mocks")]
pub mod tests;

pub mod asset_lock;
pub mod balances;
pub mod block;
/// Core subsidy
pub mod core_subsidy;
pub mod fee;
pub mod nft;
pub mod prefunded_specialized_balance;
/// Reduced platform state stored in replicated state for state sync reconstruction
pub mod reduced_platform_state;
pub mod serialization;
#[cfg(any(
    feature = "message-signing",
    feature = "message-signature-verification"
))]
pub mod signing;
#[cfg(feature = "system_contracts")]
pub mod system_data_contracts;

pub mod tokens;

pub mod voting;

#[cfg(feature = "core-types")]
pub mod core_types;

pub mod address_funds;
pub mod contract_group;
pub mod decision_proposal;
pub mod group;
pub mod moderation_charter;
pub mod shielded;
pub mod withdrawal;

pub use async_trait;

#[cfg(feature = "bls-signatures")]
pub use bls::native_bls;
pub use bls::BlsModule;

pub mod prelude {

    pub use crate::data_contract::DataContract;
    #[cfg(feature = "extended-document")]
    pub use crate::document::ExtendedDocument;
    pub use crate::errors::ProtocolError;
    pub use crate::identifier::Identifier;
    pub use crate::identity::state_transition::asset_lock_proof::AssetLockProof;
    pub use crate::identity::Identity;
    pub use crate::identity::IdentityPublicKey;
    #[cfg(feature = "validation")]
    pub use crate::validation::ConsensusValidationResult;

    pub type EpochInterval = u16;

    pub type BlockHeight = u64;

    pub type FeeMultiplier = u64;

    pub type BlockHeightInterval = u64;

    pub type CoreBlockHeight = u32;
    pub type TimestampMillis = u64;

    pub type TimestampMillisInterval = u64;

    pub type StartAtIncluded = bool;

    pub type TimestampIncluded = bool;
    pub type Revision = u64;

    /// Identity nonces are split 24 bits are for the recent documents, 40 bits are for the identity.
    pub type IdentityNonce = u64;

    /// The Key of type none is only 32 bits, which means an address can be used up to 4 billion times.
    pub type AddressNonce = u32;

    pub type SenderKeyIndex = u32;
    pub type RecipientKeyIndex = u32;

    /// The index of the user's key that is used to derive keys that will be used to encrypt the contact's user id in encToUserId and the private data.
    pub type RootEncryptionKeyIndex = u32;

    /// The index at which to derive the root encryption key.
    pub type DerivationEncryptionKeyIndex = u32;

    /// UserFeeIncrease is the additional percentage of the processing fee.
    /// A 1 here means we pay 1% more in processing fees. A 100 means we pay 100% more.
    pub type UserFeeIncrease = u16;
}

pub use bincode;
pub use bincode::enc::Encode;
#[cfg(feature = "data-contracts")]
pub use data_contracts;
#[cfg(feature = "ed25519-dalek")]
pub use ed25519_dalek;
pub use platform_serialization;
pub use platform_serialization::de::{BorrowDecode, Decode, DefaultBorrowDecode, DefaultDecode};
pub use platform_value;
