use crate::error::execution::ExecutionError;
use crate::error::Error;
use derive_more::From;
use dpp::consensus::signature::{BasicECDSAError, SignatureError};
use dpp::platform_value::{BinaryData, Bytes32};
use dpp::state_transition::address_funding_from_asset_lock_transition::AddressFundingFromAssetLockTransition;
use dpp::state_transition::identity_create_transition::IdentityCreateTransition;
use dpp::state_transition::identity_topup_transition::IdentityTopUpTransition;
use dpp::state_transition::shield_from_asset_lock_transition::ShieldFromAssetLockTransition;
use dpp::state_transition::signable_bytes_hasher::SignableBytesHasher;
use dpp::state_transition::{StateTransition, StateTransitionSingleSigned};
use dpp::util::ecdsa::verify_hash_signature;
use dpp::validation::SimpleConsensusValidationResult;
use dpp::version::PlatformVersion;

/// The message used for both the asset lock signature and its replay tag.
/// In split form the hash excludes the witness hash, but the fee includes it.
pub enum AssetLockSigningMessage {
    /// The legacy signable bytes, hashed lazily.
    Legacy(Vec<u8>),
    /// The double SHA-256 of the signed part and the transaction length to charge.
    Split {
        /// The replay tag.
        hash: Bytes32,
        /// The size of the transaction without the sidecar.
        transaction_len: usize,
    },
}

impl From<Vec<u8>> for AssetLockSigningMessage {
    fn from(bytes: Vec<u8>) -> Self {
        Self::Legacy(bytes)
    }
}

impl AssetLockSigningMessage {
    pub(crate) fn legacy_bytes(self) -> Result<Vec<u8>, Error> {
        match self {
            Self::Legacy(bytes) => Ok(bytes),
            Self::Split { .. } => Err(Error::Execution(ExecutionError::VersionNotActive {
                method: "split asset lock transform".to_string(),
                known_versions: vec![1],
            })),
        }
    }

    pub(crate) fn into_hasher_and_fee_length(self) -> (SignableBytesHasher, usize) {
        match self {
            Self::Legacy(bytes) => {
                let len = bytes.len();
                (SignableBytesHasher::Bytes(bytes), len)
            }
            Self::Split {
                hash,
                transaction_len,
            } => (SignableBytesHasher::PreHashed(hash), transaction_len),
        }
    }
}

/// The witness-free transition whose asset lock output execution is consuming.
#[derive(From, PartialEq)]
pub enum AssetLockTransitionRef<'a> {
    /// Creates an identity.
    IdentityCreate(&'a IdentityCreateTransition),
    /// Funds an existing identity.
    IdentityTopUp(&'a IdentityTopUpTransition),
    /// Funds one or more addresses.
    AddressFunding(&'a AddressFundingFromAssetLockTransition),
    /// Funds the shielded pool.
    Shield(&'a ShieldFromAssetLockTransition),
}

impl<'a> AssetLockTransitionRef<'a> {
    pub(in crate::execution::validation::state_transition) fn from_transition(
        transition: &'a StateTransition,
    ) -> Option<Self> {
        match transition {
            StateTransition::IdentityCreate(st) => Some(st.into()),
            StateTransition::IdentityTopUp(st) => Some(st.into()),
            StateTransition::AddressFundingFromAssetLock(st) => Some(st.into()),
            StateTransition::ShieldFromAssetLock(st) => Some(st.into()),
            _ => None,
        }
    }
}

/// Verifies the signature made with the one-time key of the asset lock that funds a state
/// transition.
pub trait AssetLockSignatureAuthorization {
    /// Valid, or the refusal without a fee of a signature over `signable_bytes_hash` that does
    /// not verify with the key whose hash is `public_key_hash`: the key of the asset lock output
    /// that execution read. `executed` is the execution input's witness-free transition; a
    /// difference against the bound transition returns `CorruptedCodeExecution`.
    /// `signable_bytes_hash` is the hash execution computed of the signable bytes of the
    /// transition it reads, so the signature authorizes that transition and nothing else.
    fn authorize_asset_lock_signature(
        &self,
        executed: AssetLockTransitionRef<'_>,
        signable_bytes_hash: &[u8],
        public_key_hash: &[u8],
        platform_version: &PlatformVersion,
    ) -> Result<SimpleConsensusValidationResult, Error>;
}

/// Verifies `signature` as generation 0 of the transforms of the transitions funded by an
/// asset lock does, refusing it with the same error.
fn verify_asset_lock_signature(
    signature: &BinaryData,
    signable_bytes_hash: &[u8],
    public_key_hash: &[u8],
    platform_version: &PlatformVersion,
) -> Result<SimpleConsensusValidationResult, Error> {
    match verify_hash_signature(
        signable_bytes_hash,
        signature.as_slice(),
        public_key_hash,
        platform_version,
    )? {
        Ok(()) => Ok(SimpleConsensusValidationResult::new()),
        Err(error) => Ok(SimpleConsensusValidationResult::new_with_error(
            SignatureError::BasicECDSAError(BasicECDSAError::new(error.to_string())).into(),
        )),
    }
}

impl AssetLockSignatureAuthorization for IdentityCreateTransition {
    fn authorize_asset_lock_signature(
        &self,
        _executed: AssetLockTransitionRef<'_>,
        signable_bytes_hash: &[u8],
        public_key_hash: &[u8],
        platform_version: &PlatformVersion,
    ) -> Result<SimpleConsensusValidationResult, Error> {
        verify_asset_lock_signature(
            self.signature(),
            signable_bytes_hash,
            public_key_hash,
            platform_version,
        )
    }
}

impl AssetLockSignatureAuthorization for IdentityTopUpTransition {
    fn authorize_asset_lock_signature(
        &self,
        _executed: AssetLockTransitionRef<'_>,
        signable_bytes_hash: &[u8],
        public_key_hash: &[u8],
        platform_version: &PlatformVersion,
    ) -> Result<SimpleConsensusValidationResult, Error> {
        verify_asset_lock_signature(
            self.signature(),
            signable_bytes_hash,
            public_key_hash,
            platform_version,
        )
    }
}

impl AssetLockSignatureAuthorization for AddressFundingFromAssetLockTransition {
    fn authorize_asset_lock_signature(
        &self,
        _executed: AssetLockTransitionRef<'_>,
        signable_bytes_hash: &[u8],
        public_key_hash: &[u8],
        platform_version: &PlatformVersion,
    ) -> Result<SimpleConsensusValidationResult, Error> {
        verify_asset_lock_signature(
            self.signature(),
            signable_bytes_hash,
            public_key_hash,
            platform_version,
        )
    }
}

impl AssetLockSignatureAuthorization for ShieldFromAssetLockTransition {
    /// Verified as generation 1 of the transform of a shield from asset lock verifies it, with
    /// its error. Its signable bytes hold the witness of its shielded bundle, so
    /// `signable_bytes_hash` is the hash the execution input holds of them.
    fn authorize_asset_lock_signature(
        &self,
        _executed: AssetLockTransitionRef<'_>,
        signable_bytes_hash: &[u8],
        public_key_hash: &[u8],
        platform_version: &PlatformVersion,
    ) -> Result<SimpleConsensusValidationResult, Error> {
        verify_asset_lock_signature(
            self.signature(),
            signable_bytes_hash,
            public_key_hash,
            platform_version,
        )
    }
}

impl AssetLockSignatureAuthorization for StateTransition {
    /// The legacy form: verifies the asset lock signature of the kinds funded by an asset lock.
    fn authorize_asset_lock_signature(
        &self,
        executed: AssetLockTransitionRef<'_>,
        signable_bytes_hash: &[u8],
        public_key_hash: &[u8],
        platform_version: &PlatformVersion,
    ) -> Result<SimpleConsensusValidationResult, Error> {
        match self {
            StateTransition::IdentityCreate(transition) => transition
                .authorize_asset_lock_signature(
                    executed,
                    signable_bytes_hash,
                    public_key_hash,
                    platform_version,
                ),
            StateTransition::IdentityTopUp(transition) => transition
                .authorize_asset_lock_signature(
                    executed,
                    signable_bytes_hash,
                    public_key_hash,
                    platform_version,
                ),
            StateTransition::AddressFundingFromAssetLock(transition) => transition
                .authorize_asset_lock_signature(
                    executed,
                    signable_bytes_hash,
                    public_key_hash,
                    platform_version,
                ),
            StateTransition::ShieldFromAssetLock(transition) => transition
                .authorize_asset_lock_signature(
                    executed,
                    signable_bytes_hash,
                    public_key_hash,
                    platform_version,
                ),
            _ => Err(Error::Execution(ExecutionError::CorruptedCodeExecution(
                "only a transition funded by an asset lock is asked for an asset lock signature",
            ))),
        }
    }
}
