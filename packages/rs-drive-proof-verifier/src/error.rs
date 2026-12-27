use crate::block_proof::BlockProofError;
use dapi_grpc::platform::v0::{Proof, ResponseMetadata};
use dpp::prelude::Identifier;
use dpp::ProtocolError;
use drive::error::proof::ProofError;
use drive::grovedb::Error as GroveError;
use drive::query::PathQuery;

/// Errors
#[derive(Debug, thiserror::Error)]
#[allow(missing_docs)]
pub enum Error {
    /// Not initialized
    #[error("not initialized: call initialize() first")]
    NotInitialized,

    #[error("already initialized: initialize() can be called only once")]
    AlreadyInitialized,

    /// Drive error
    #[error("dash drive: {error}")]
    DriveError { error: String },

    /// GroveDB error, often for issues with proofs
    #[error("grovedb: {error}")]
    GroveDBError {
        proof_bytes: Vec<u8>,
        path_query: Option<PathQuery>,
        height: u64,
        time_ms: u64,
        error: String,
    },

    /// Dash Protocol error
    #[error("dash protocol: {error}")]
    ProtocolError { error: String },

    /// Empty response metadata
    #[error("empty response metadata")]
    EmptyResponseMetadata,

    /// Empty version
    #[error("empty version")]
    EmptyVersion,

    /// No proof in response
    #[error("no proof in result")]
    NoProofInResult,

    /// GroveDB proof envelope older than Drive's
    /// `MINIMUM_GROVEDB_PROOF_ENVELOPE_VERSION`; the payload is refused before
    /// Drive verifies it.
    #[error(
        "unsupported GroveDB proof envelope version {version} in the {proof}: at least version {minimum} is required"
    )]
    UnsupportedGroveDBProofVersion {
        /// Which proof was being read: "proof", "predecessor proof", "forward proof"
        proof: &'static str,
        version: u32,
        minimum: u32,
    },

    /// Requested object not found
    #[error("requested object not found")]
    NotFound,

    /// Decode protobuf error
    #[error("decode request: {error}")]
    RequestError { error: String },

    /// Decode protobuf response error
    #[error("decode response: {error}")]
    ResponseDecodeError { error: String },

    /// Error when preparing result
    #[error("result encoding: {error}")]
    ResultEncodingError { error: String },

    /// The proof and its signature verified, but the verified result cannot be returned as
    /// the requested type: for example several documents for a single-document fetch, or a
    /// total that does not fit its integer type.
    ///
    /// Every honest node proves the same result, so asking another node cannot help; the
    /// request has to change. Raise it only after the proof and signature verified, never
    /// for a result computed from parts of the response that are not verified yet.
    #[error("unusable verified result: {reason}")]
    UnusableVerifiedResult { reason: String },

    /// The proof and its signature verified, but a document it proves holds properties that the
    /// contract it is verified with does not know: the client's contract is out of date.
    ///
    /// Every honest node proves the same document, so asking another node cannot help; the
    /// contract has to be fetched again. Raise it only after the proof and signature
    /// verified: a document from a root no quorum signed may be made up.
    #[error(
        "data contract {contract_id} is out of date: a verified document holds properties that \
         the version of the contract it is verified with does not know"
    )]
    StaleDataContract {
        /// The contract to fetch again.
        contract_id: Identifier,
    },

    /// Cannot generate signature digest for data
    #[error("cannot generate signature digest for data: {error}")]
    SignDigestFailed { error: String },

    /// Error during signature verification
    #[error("error during signature verification: {error}")]
    SignatureVerificationError { error: String },

    /// Signature format is invalid
    #[error("invalid signature format: {error}")]
    InvalidSignatureFormat { error: String },

    /// Public key is invalid
    #[error("invalid public key: {error}")]
    InvalidPublicKey { error: String },

    /// Invalid signature
    #[error("invalid signature: {error}")]
    InvalidSignature { error: String },

    /// Callback error
    #[error("unexpected callback error: {error}, reason: {reason}")]
    UnexpectedCallbackError { error: String, reason: String },

    /// A document query answer names a protocol version other than the one
    /// it is verified with. Document queries are rebuilt with the verifier's
    /// protocol version, so the answer is not verified.
    #[error(
        "response metadata names protocol version {signed}, but this query is verified with protocol version {verifier}"
    )]
    ProofProtocolVersionMismatch {
        /// Protocol version in the response metadata
        signed: u32,
        /// Protocol version of the verifier's rules
        verifier: u32,
    },

    /// The block whose seed is asked for ran at a protocol version newer than this build
    /// knows, which may tie a seed to its block in another way. No node is at fault, and none
    /// can help.
    #[error(
        "the seed of a block is not supported at this protocol version: the block ran at {block}, and this build knows versions up to {supported}"
    )]
    BlockSeedNotSupported {
        /// Protocol version of the block
        block: u32,
        /// Newest protocol version this build knows
        supported: u32,
    },

    /// Invalid version of object in response
    #[error("invalid version of message")]
    InvalidVersion(#[from] dpp::version::PlatformVersionError),

    /// Context provider is not set
    #[error("context provider is not set")]
    ContextProviderNotSet,

    /// Context provider error
    #[error("context provider error: {0}")]
    ContextProviderError(#[from] dash_context_provider::ContextProviderError),

    /// The context provider could not supply the public key of the quorum
    /// that signed the proof. The quorum fields come from the response, which
    /// is not verified yet; they say which key to look for, not that the
    /// quorum exists.
    #[error(
        "quorum key unavailable for quorum {quorum_type}:{}: {error}",
        hex::encode(.quorum_hash)
    )]
    QuorumKeyUnavailable {
        /// Quorum type named by the proof
        quorum_type: u32,
        /// Quorum hash named by the proof
        quorum_hash: [u8; 32],
        /// Core chain locked height from the response metadata
        core_chain_locked_height: u32,
        /// Why the provider could not supply the key
        #[source]
        error: dash_context_provider::ContextProviderError,
    },

    /// A Tenderdash block proof does not hold, or the answer it came with says something
    /// about the block that the proof does not bear out.
    #[error("invalid block proof: {0}")]
    InvalidBlockProof(#[from] BlockProofError),
}

/// How the error of a GroveDB proof envelope that could not be decoded starts.
pub(crate) const UNDECODABLE_GROVEDB_PROOF_ENVELOPE: &str = "invalid GroveDB proof envelope";

impl Error {
    /// Whether the GroveDB proof of an answer came in an envelope this build could not
    /// decode, as the envelope of a GroveDB version newer than the build knows does. Every
    /// other [`Error::ResponseDecodeError`] concerns the response around the proof, such as
    /// a field it lacks or a quorum hash of the wrong length.
    pub fn is_undecodable_grovedb_proof_envelope(&self) -> bool {
        matches!(
            self,
            Error::ResponseDecodeError { error }
                if error.starts_with(UNDECODABLE_GROVEDB_PROOF_ENVELOPE)
        )
    }
}

impl From<drive::error::Error> for Error {
    fn from(error: drive::error::Error) -> Self {
        match error {
            drive::error::Error::Proof(ProofError::UnsupportedGroveDBProofEnvelopeVersion {
                proof,
                version,
                minimum,
            }) => Self::UnsupportedGroveDBProofVersion {
                proof,
                version,
                minimum,
            },
            error => Self::DriveError {
                error: error.to_string(),
            },
        }
    }
}

impl From<ProtocolError> for Error {
    fn from(error: ProtocolError) -> Self {
        Self::ProtocolError {
            error: error.to_string(),
        }
    }
}

pub(crate) trait MapGroveDbError<O> {
    fn map_drive_error(self, proof: &Proof, metadata: &ResponseMetadata) -> Result<O, Error>;
}

impl<O> MapGroveDbError<O> for Result<O, drive::error::Error> {
    fn map_drive_error(self, proof: &Proof, metadata: &ResponseMetadata) -> Result<O, Error> {
        match self {
            Ok(o) => Ok(o),

            Err(drive::error::Error::GroveDB(grove_err)) => {
                // If InvalidProof error is returned, extract the path query from it
                let maybe_query = match grove_err.as_ref() {
                    GroveError::InvalidProof(path_query, ..) => Some(path_query.clone()),
                    _ => None,
                };

                Err(Error::GroveDBError {
                    proof_bytes: proof.grovedb_proof.clone(),
                    path_query: maybe_query,
                    height: metadata.height,
                    time_ms: metadata.time_ms,
                    error: grove_err.to_string(),
                })
            }

            Err(other) => Err(other.into()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::verify::require_supported_grovedb_proof_bytes;

    /// An envelope this build cannot decode is told apart from the other response decode
    /// errors, which concern the response around the proof.
    #[test]
    fn should_tell_an_undecodable_grovedb_proof_envelope_from_other_decode_errors() {
        let envelope = require_supported_grovedb_proof_bytes(&[0xff; 16])
            .expect_err("these bytes are no GroveDB proof envelope");
        assert!(
            envelope.is_undecodable_grovedb_proof_envelope(),
            "{envelope:?}"
        );

        let around_the_proof = Error::ResponseDecodeError {
            error: "invalid quorum hash length".to_string(),
        };
        assert!(!around_the_proof.is_undecodable_grovedb_proof_envelope());
        assert!(!Error::NoProofInResult.is_undecodable_grovedb_proof_envelope());
    }
    use drive::grovedb::{Error as GroveError, Query, SizedQuery};

    /// Helper: build a minimal `Proof` with the given grovedb_proof bytes.
    fn test_proof(grovedb_proof: Vec<u8>) -> Proof {
        Proof {
            grovedb_proof,
            quorum_hash: vec![0u8; 32],
            signature: vec![0u8; 96],
            round: 1,
            block_id_hash: vec![0u8; 32],
            quorum_type: 1,
        }
    }

    /// Helper: build a minimal `ResponseMetadata`.
    fn test_metadata(height: u64, time_ms: u64) -> ResponseMetadata {
        ResponseMetadata {
            height,
            core_chain_locked_height: 1,
            epoch: 0,
            time_ms,
            protocol_version: 1,
            chain_id: "test-chain".to_string(),
        }
    }

    /// Helper: build a simple `PathQuery`.
    fn test_path_query() -> PathQuery {
        let query = Query::new();
        let sized = SizedQuery::new(query, Some(10), None);
        PathQuery::new(vec![vec![1, 2, 3]], sized)
    }

    #[test]
    fn test_map_drive_error_ok_passes_through() {
        let result: Result<u64, drive::error::Error> = Ok(42u64);
        let proof = test_proof(vec![0xAA, 0xBB]);
        let metadata = test_metadata(100, 5000);

        let mapped = result.map_drive_error(&proof, &metadata);
        assert_eq!(mapped.unwrap(), 42u64);
    }

    #[test]
    fn test_map_drive_error_grovedb_invalid_proof() {
        let pq = test_path_query();
        let grove_err = GroveError::InvalidProof(pq.clone(), "bad proof data".to_string());
        let drive_err = drive::error::Error::GroveDB(Box::new(grove_err));
        let result: Result<u64, drive::error::Error> = Err(drive_err);

        let proof_bytes = vec![0xDE, 0xAD];
        let proof = test_proof(proof_bytes.clone());
        let metadata = test_metadata(42, 9999);

        let mapped = result.map_drive_error(&proof, &metadata);
        let err = mapped.unwrap_err();

        match err {
            Error::GroveDBError {
                proof_bytes: pb,
                path_query: maybe_pq,
                height,
                time_ms,
                error,
            } => {
                assert_eq!(pb, proof_bytes, "proof_bytes should match the input proof");
                assert!(
                    maybe_pq.is_some(),
                    "path_query should be Some for InvalidProof"
                );
                assert_eq!(
                    maybe_pq.unwrap(),
                    pq,
                    "path_query should match the original"
                );
                assert_eq!(height, 42);
                assert_eq!(time_ms, 9999);
                assert!(
                    error.contains("bad proof data"),
                    "error message should contain the original message, got: {error}"
                );
            }
            other => panic!("expected GroveDBError, got: {other:?}"),
        }
    }

    #[test]
    fn test_map_drive_error_grovedb_other() {
        let grove_err = GroveError::InternalError("something broke".to_string());
        let drive_err = drive::error::Error::GroveDB(Box::new(grove_err));
        let result: Result<u64, drive::error::Error> = Err(drive_err);

        let proof = test_proof(vec![0x01]);
        let metadata = test_metadata(10, 2000);

        let mapped = result.map_drive_error(&proof, &metadata);
        let err = mapped.unwrap_err();

        match err {
            Error::GroveDBError {
                path_query, error, ..
            } => {
                assert!(
                    path_query.is_none(),
                    "path_query should be None for non-InvalidProof GroveDB errors"
                );
                assert!(
                    error.contains("something broke"),
                    "error message should be preserved, got: {error}"
                );
            }
            other => panic!("expected GroveDBError, got: {other:?}"),
        }
    }

    #[test]
    fn test_map_drive_error_non_grovedb() {
        let drive_err = drive::error::Error::Drive(
            drive::error::drive::DriveError::CorruptedCodeExecution("test drive error"),
        );
        let result: Result<u64, drive::error::Error> = Err(drive_err);

        let proof = test_proof(vec![]);
        let metadata = test_metadata(1, 1);

        let mapped = result.map_drive_error(&proof, &metadata);
        let err = mapped.unwrap_err();

        match err {
            Error::DriveError { error } => {
                assert!(
                    error.contains("test drive error"),
                    "error message should contain the original text, got: {error}"
                );
            }
            other => panic!("expected DriveError, got: {other:?}"),
        }
    }

    #[test]
    fn test_from_protocol_error() {
        let protocol_err = ProtocolError::IdentifierError("bad id".to_string());
        let err: Error = protocol_err.into();

        match err {
            Error::ProtocolError { error } => {
                assert!(
                    error.contains("bad id"),
                    "error message should contain the original text, got: {error}"
                );
            }
            other => panic!("expected ProtocolError, got: {other:?}"),
        }
    }

    #[test]
    fn test_from_drive_error() {
        let drive_err = drive::error::Error::Drive(
            drive::error::drive::DriveError::CorruptedCodeExecution("from conversion test"),
        );
        let err: Error = drive_err.into();

        match err {
            Error::DriveError { error } => {
                assert!(
                    error.contains("from conversion test"),
                    "error message should contain the original text, got: {error}"
                );
            }
            other => panic!("expected DriveError, got: {other:?}"),
        }
    }
}
