use thiserror::Error;

use crate::consensus::basic::state_transition::InvalidStateTransitionTypeError;
use crate::consensus::signature::{
    InvalidSignaturePublicKeySecurityLevelError, PublicKeyIsDisabledError,
    UncompressedPublicKeyNotAllowedError,
};
use crate::consensus::ConsensusError;
use crate::data_contract::errors::*;
use crate::document::errors::*;

#[cfg(any(
    feature = "state-transition-validation",
    feature = "state-transition-signing"
))]
use crate::state_transition::errors::InvalidIdentityPublicKeyTypeError;

#[cfg(feature = "state-transitions")]
use crate::state_transition::errors::StateTransitionError;

#[cfg(any(
    all(feature = "state-transitions", feature = "validation"),
    feature = "state-transition-validation",
    feature = "state-transition-signing",
    feature = "state-transition-validation"
))]
use crate::state_transition::errors::WrongPublicKeyPurposeError;

#[cfg(feature = "state-transition-validation")]
use crate::state_transition::errors::{
    InvalidSignaturePublicKeyError, PublicKeyMismatchError, PublicKeySecurityLevelNotMetError,
    StateTransitionIsNotSignedError,
};
use crate::{
    CompatibleProtocolVersionIsNotDefinedError, DashPlatformProtocolInitError,
    InvalidVectorSizeError, NonConsensusError, SerdeParsingError,
};

use dashcore::consensus::encode::Error as DashCoreError;

use crate::tokens::errors::TokenError;
use crate::version::FeatureVersion;
use platform_value::{Error as ValueError, Identifier, Value};
use platform_version::error::PlatformVersionError;

#[allow(clippy::large_enum_variant)]
#[derive(Error, Debug)]
pub enum ProtocolError {
    #[error("Identifier Error: {0}")]
    IdentifierError(String),
    #[error("String Decode Error {0}")]
    StringDecodeError(String),
    #[error("Public key data is not set")]
    EmptyPublicKeyDataError,
    #[error("Payload reached a {max_size_kbytes}KB limit")]
    MaxEncodedBytesReachedError {
        max_size_kbytes: usize,
        size_hit: usize,
    },
    #[error("Encoding Error - {0}")]
    EncodingError(String),
    #[error("Decoding Error - {0}")]
    DecodingError(String),
    #[error("File not found Error - {0}")]
    FileNotFound(String),

    /// Platform expected some specific versions
    #[error(
    "dpp received not allowed version on {method}, allowed versions: {allowed_versions:?}, received: {received}"
    )]
    UnsupportedVersionMismatch {
        /// method
        method: String,
        /// the allowed versions for this method
        allowed_versions: Vec<FeatureVersion>,
        /// requested core height
        received: FeatureVersion,
    },

    /// Platform expected some specific versions
    #[error(
        "dpp unknown version on {method}, known versions: {known_versions:?}, received: {received}"
    )]
    UnknownVersionMismatch {
        /// method
        method: String,
        /// the allowed versions for this method
        known_versions: Vec<FeatureVersion>,
        /// requested core height
        received: FeatureVersion,
    },
    #[error("current platform version not initialized")]
    CurrentProtocolVersionNotInitialized,
    #[error("unknown version error {0}")]
    UnknownVersionError(String),
    #[error("unknown protocol version error {0}")]
    UnknownProtocolVersionError(String),
    #[error("Not included or invalid protocol version")]
    NoProtocolVersionError,
    #[error("Parsing error: {0}")]
    ParsingError(String),

    #[error(transparent)]
    ParsingJsonError(#[from] serde_json::Error),

    #[error(transparent)]
    Error(#[from] anyhow::Error),

    #[error("Invalid key contract bounds error {0}")]
    InvalidKeyContractBoundsError(String),

    #[error("unknown storage key requirements {0}")]
    UnknownStorageKeyRequirements(String),

    #[error("unknown contested index resolution {0}")]
    UnknownContestedIndexResolution(String),

    #[error(transparent)]
    DataContractError(#[from] DataContractError),

    /// A contract a client holds is not whole at the protocol version it is written or
    /// registered at. Never raised by a node.
    #[error(transparent)]
    DataContractNotWholeError(#[from] DataContractNotWholeError),

    /// A serialized document holds bytes past the last property of the document type it is read
    /// with. When the bytes are a stored document's, the contract has gained properties since
    /// the reader's version of it: a contract update adds properties and never removes one.
    /// Raised only where a client reads documents under a decoded-value budget
    /// (`Document::from_bytes_bounded`), never by a node.
    #[error(
        "the document holds properties that the version of data contract {contract_id} it is \
         read with does not know; refetch the contract"
    )]
    DocumentHoldsUnknownProperties {
        /// The contract to refetch.
        contract_id: Identifier,
    },

    #[cfg(feature = "state-transitions")]
    #[error(transparent)]
    StateTransitionError(#[from] StateTransitionError),

    #[error("Invalid State Transition Type: {0}")]
    InvalidStateTransitionType(String),

    #[error(transparent)]
    PlatformVersionError(#[from] PlatformVersionError),

    #[error(transparent)]
    ConsensusError(Box<ConsensusError>),

    #[error(transparent)]
    Document(Box<DocumentError>),

    #[error(transparent)]
    Token(Box<TokenError>),

    #[error("Generic Error: {0}")]
    Generic(String),

    /// External signer (e.g. Swift Keychain-backed
    /// `MnemonicResolverCoreSigner`) reported a failure or returned a
    /// non-conformant result. This is a distinct surface from
    /// [`Self::Generic`] so callers (FFI layer, retry policies) can
    /// distinguish a signer-side failure from a generic protocol
    /// invariant.
    ///
    /// Examples of failures that surface here:
    /// - The signer's `sign_ecdsa` future returned an error (resolver
    ///   miss, derivation failure, invalid mnemonic, etc.).
    /// - The signer returned a signature whose recovery id does not
    ///   match the returned public key (invariant violation by a
    ///   non-conformant signer — distinct from a soft failure, but
    ///   surfaced uniformly here so the FFI layer doesn't need to
    ///   pattern-match on signer-specific shapes).
    #[error("External signer error: {0}")]
    ExternalSignerError(String),

    #[error("Address witness verification error: {0}")]
    AddressWitnessError(String),

    #[error("Shielded transaction build error: {0}")]
    ShieldedBuildError(String),

    /// A private document type's `entrySize` is smaller than its largest payload needs in the
    /// standard private document envelope. The chain registers such a type, but clients refuse to.
    #[error(
        "private document type {document_type_name} takes entries of {entry_size} bytes, fewer than \
         the {minimum_entry_size} its largest payload needs in the private document envelope"
    )]
    PrivateDocumentEntrySizeTooSmall {
        document_type_name: String,
        entry_size: u32,
        minimum_entry_size: u32,
    },

    /// A property of a private document type sets no largest value, so no entry size holds every
    /// payload of the type.
    #[error(
        "property {property_name} of private document type {document_type_name} sets no largest \
         value, so no entry size holds every payload"
    )]
    UnboundedPrivateDocumentProperty {
        document_type_name: String,
        property_name: String,
    },

    #[error("Not supported Error: {0}")]
    NotSupported(String),

    #[cfg(feature = "message-signing")]
    #[error("Invalid signing type error: {0}")]
    InvalidSigningKeyTypeError(String),

    // State Transition Errors
    #[cfg(any(
        feature = "state-transition-validation",
        feature = "state-transition-signing"
    ))]
    #[error(transparent)]
    InvalidIdentityPublicKeyTypeError(InvalidIdentityPublicKeyTypeError),
    #[cfg(feature = "state-transition-validation")]
    #[error(transparent)]
    StateTransitionIsNotSignedError(StateTransitionIsNotSignedError),
    #[cfg(feature = "state-transition-validation")]
    #[error(transparent)]
    PublicKeySecurityLevelNotMetError(PublicKeySecurityLevelNotMetError),
    #[cfg(any(
        all(feature = "state-transitions", feature = "validation"),
        feature = "state-transition-validation",
        feature = "state-transition-signing",
        feature = "state-transition-validation"
    ))]
    #[error(transparent)]
    WrongPublicKeyPurposeError(WrongPublicKeyPurposeError),
    #[cfg(feature = "state-transition-validation")]
    #[error(transparent)]
    PublicKeyMismatchError(PublicKeyMismatchError),
    #[cfg(feature = "state-transition-validation")]
    #[error(transparent)]
    InvalidSignaturePublicKeyError(InvalidSignaturePublicKeyError),

    #[error(transparent)]
    NonConsensusError(#[from] NonConsensusError),

    #[error(transparent)]
    CompatibleProtocolVersionIsNotDefinedError(#[from] CompatibleProtocolVersionIsNotDefinedError),

    #[error(transparent)]
    InvalidDocumentTypeError(InvalidDocumentTypeError),

    #[error(transparent)]
    DataContractNotPresentError(DataContractNotPresentError),

    #[error(transparent)]
    InvalidSignaturePublicKeySecurityLevelError(InvalidSignaturePublicKeySecurityLevelError),

    #[error(transparent)]
    InvalidStateTransitionTypeError(InvalidStateTransitionTypeError),

    #[error(transparent)]
    PublicKeyIsDisabledError(PublicKeyIsDisabledError),

    #[error(transparent)]
    UncompressedPublicKeyNotAllowedError(UncompressedPublicKeyNotAllowedError),

    #[error(transparent)]
    IdentityNotPresentError(IdentityNotPresentError),

    /// Error
    #[error("overflow error: {0}")]
    Overflow(&'static str),

    #[error("divide by zero error: {0}")]
    DivideByZero(&'static str),

    /// Error
    #[error("missing key: {0}")]
    DesiredKeyWithTypePurposeSecurityLevelMissing(String),

    /// Value error
    #[error("value error: {0}")]
    ValueError(#[from] ValueError),

    /// Value error
    #[error("platform serialization error: {0}")]
    PlatformSerializationError(String),

    /// Value error
    #[error("platform deserialization error: {0}")]
    PlatformDeserializationError(String),

    /// Dash core error
    #[error("dash core error: {0}")]
    DashCoreError(#[from] DashCoreError),

    #[error("Invalid Identity: {errors:?}")]
    InvalidIdentityError {
        errors: Vec<ConsensusError>,
        raw_identity: Value,
    },

    #[error("votes error {0}")]
    VoteError(String),

    #[error("Public key generation error {0}")]
    PublicKeyGenerationError(String),

    #[error("group member not found in contract: {0}")]
    GroupMemberNotFound(String),

    #[error("group not found in contract: {0}")]
    GroupNotFound(String),

    #[error("corrupted code execution: {0}")]
    CorruptedCodeExecution(String),

    #[error("corrupted serialization: {0}")]
    CorruptedSerialization(String),

    #[error("critical corrupted credits code execution: {0}")]
    CriticalCorruptedCreditsCodeExecution(String),

    #[error(transparent)]
    InvalidVectorSizeError(InvalidVectorSizeError),

    /// Invalid CBOR error
    #[error("invalid cbor error: {0}")]
    InvalidCBOR(String),

    /// BLS signature error
    #[cfg(feature = "bls-signatures")]
    #[error(transparent)]
    BlsError(#[from] crate::bls::BlsError),

    #[error("Private key wrong size: expected 32, got {got}")]
    PrivateKeySizeError { got: u32 },

    /// A private key that is not the size its key type takes, for a key type whose private
    /// key is not 32 bytes: an ML-KEM key's is its 64 byte seed.
    #[error("Private key wrong size for its key type: expected {expected}, got {got}")]
    PrivateKeyWrongSizeError { expected: u32, got: u32 },

    #[error("Private key invalid error: {0}")]
    InvalidBLSPrivateKeyError(String),

    #[error("Signature wrong size: expected 96, got {got}")]
    BlsSignatureSizeError { got: u32 },

    /// Error when trying to add two different types of `RewardDistributionMoment`.
    #[error("Attempted to add incompatible types of RewardDistributionMoment: {0}")]
    AddingDifferentTypes(String),

    #[error("invalid distribution step error: {0}")]
    InvalidDistributionStep(&'static str),

    #[error("missing epoch info: {0}")]
    MissingEpochInfo(String),

    #[error("Invalid BatchedTransitionAction variant: expected {expected}, found {found}")]
    InvalidBatchedTransitionActionVariant {
        expected: &'static str,
        found: &'static str,
    },
    #[error(
        "Invalid verification wrong number of elements: needed {needed}, using {using}, {msg}"
    )]
    InvalidVerificationWrongNumberOfElements {
        needed: u16,
        using: u16,
        msg: &'static str,
    },
}

impl From<&str> for ProtocolError {
    fn from(v: &str) -> ProtocolError {
        ProtocolError::Generic(String::from(v))
    }
}

impl From<String> for ProtocolError {
    fn from(v: String) -> ProtocolError {
        Self::from(v.as_str())
    }
}

impl From<ConsensusError> for ProtocolError {
    fn from(e: ConsensusError) -> Self {
        ProtocolError::ConsensusError(Box::new(e))
    }
}

impl From<DocumentError> for ProtocolError {
    fn from(e: DocumentError) -> Self {
        ProtocolError::Document(Box::new(e))
    }
}

impl From<TokenError> for ProtocolError {
    fn from(e: TokenError) -> Self {
        ProtocolError::Token(Box::new(e))
    }
}

impl From<SerdeParsingError> for ProtocolError {
    fn from(e: SerdeParsingError) -> Self {
        ProtocolError::ParsingError(e.to_string())
    }
}

impl From<DashPlatformProtocolInitError> for ProtocolError {
    fn from(e: DashPlatformProtocolInitError) -> Self {
        ProtocolError::Generic(e.to_string())
    }
}

impl From<InvalidVectorSizeError> for ProtocolError {
    fn from(err: InvalidVectorSizeError) -> Self {
        Self::InvalidVectorSizeError(err)
    }
}
