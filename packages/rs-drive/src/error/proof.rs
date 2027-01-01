use dpp::platform_value::Identifier;
use grovedb::query_result_type::Path;

/// Proof errors
#[derive(Debug, thiserror::Error)]
pub enum ProofError {
    /// Too many elements error
    #[error("too many elements error: {0}")]
    TooManyElements(&'static str),

    /// Wrong element count error
    #[error("wrong element count error expected: {expected} got: {got}")]
    WrongElementCount {
        /// The expected count
        expected: usize,
        /// The count we got
        got: usize,
    },

    /// Overflow error
    #[error("overflow error: {0}")]
    Overflow(&'static str),

    /// An incoherent result is akin to a corrupted code execution, the proof returned is said to
    /// be valid, however data it possesses isn't what was asked for.
    #[error("corrupted error: {0}")]
    CorruptedProof(String),

    /// The proof returned is said to be valid, data is what we asked for, but is not what was
    /// expected, for example if we updated a contract, but we are getting back the old contract
    #[error("incorrect proof error: {0}")]
    IncorrectProof(String),

    /// The proof returned is said to be valid, data is what we asked for, but is not what was
    /// expected, for example we ask for token balance, and we get that the token does not exist.
    /// UnexpectedResultProof is most likely is a User error.
    /// IncorrectProof is most likely a system error.
    #[error("unexpected result in proof error: {0}")]
    UnexpectedResultProof(String),

    /// The transition we are trying to prove was executed is invalid
    #[error("invalid transition error: {0}")]
    InvalidTransition(String),

    /// The transition we are trying to prove has an unknown contract
    #[error("unknown contract in documents batch transition error: {0}")]
    UnknownContract(String),

    /// The metadata we got back from platform is incorrect
    #[error("invalid metadata: {0}")]
    InvalidMetadata(String),

    /// We are trying to callback to retrieve a contract, but there was an error
    #[error("the contract could not be retrieved during verification: {0}")]
    ErrorRetrievingContract(String),

    /// We are missing a context requirement
    #[error("missing context requirement error: {0}")]
    MissingContextRequirement(String),

    /// Incomplete proof error
    #[error("incomplete proof error: {0}")]
    IncompleteProof(&'static str),

    /// Incorrect value size
    #[error("incorrect value size error: {0}")]
    IncorrectValueSize(&'static str),

    /// Incorrect element path error
    #[error("incorrect element path error")]
    IncorrectElementPath {
        /// The expected path
        expected: Path,
        /// The actual path
        actual: Path,
    },

    /// The bytes do not start with a decodable GroveDB proof envelope discriminant.
    #[error("invalid GroveDB proof envelope in the {proof}: {reason}")]
    InvalidGroveDBProofEnvelope {
        /// Which proof was being read: "proof", "predecessor proof", "forward proof"
        proof: &'static str,
        /// The decoder's own error
        reason: String,
    },

    /// The GroveDB proof envelope is older than
    /// `verify::grovedb_proof_envelope::MINIMUM_GROVEDB_PROOF_ENVELOPE_VERSION`, so its
    /// payload is refused before Drive verifies it.
    #[error(
        "unsupported GroveDB proof envelope version {version} in the {proof}: at least version {minimum} is required"
    )]
    UnsupportedGroveDBProofEnvelopeVersion {
        /// Which proof was being read: "proof", "predecessor proof", "forward proof"
        proof: &'static str,
        /// The envelope version found in the bytes
        version: u32,
        /// The lowest envelope version clients accept
        minimum: u32,
    },

    /// A proof verified to a sum past the 64 bits a sum result carries. `root_hash` is the
    /// root the proof reconstructs: once the signature over the block authenticates it, every
    /// honest node proves the same sum, so the refusal is the request's, not the node's.
    #[error("the proved sum does not fit the 64 bits a sum result carries")]
    SumPastResultWidth {
        /// The root the proof reconstructs.
        root_hash: [u8; 32],
    },

    /// A proof verified to a valid GroveDB root, but decoding its proved documents exceeded
    /// the client decoded-value budget. `root_hash` is the root the proof reconstructs: once
    /// the signature over the block authenticates it, every honest node proves the same
    /// response, so the refusal is the request's, not the node's.
    #[error("decoded value budget exceeded: {reason}")]
    DecodedValueBudgetExceeded {
        /// The root the proof reconstructs.
        root_hash: [u8; 32],
        /// Details from the underlying decoded-value budget check.
        reason: String,
    },

    /// A proof verified to a valid GroveDB root, but a document it proves holds properties that
    /// the contract the client verifies with does not know. `root_hash` is the root the proof
    /// reconstructs: once the signature over the block authenticates it, the document is in
    /// state and every honest node proves it, so the client's contract is out of date. Until
    /// then a node may have made the document up.
    #[error(
        "a proved document holds properties that the version of data contract {contract_id} it \
         is verified with does not know"
    )]
    DocumentHoldsUnknownProperties {
        /// The root the proof reconstructs.
        root_hash: [u8; 32],
        /// The contract to refetch.
        contract_id: Identifier,
    },

    /// A proof verified to a valid GroveDB root, and what it proves can be read only with data
    /// contracts the client does not hold. The proof names them, not the request. `root_hash`
    /// is the root the proof reconstructs: once the signature over the block authenticates it,
    /// the state names these contracts and every honest node proves the same, so the gap is the
    /// client's. Until then a node may have made the contracts up.
    #[error(
        "the proved state is read with data contracts the client does not hold: {}",
        .contract_ids.iter().map(|id| format!("{id}")).collect::<Vec<_>>().join(", ")
    )]
    DataContractsNotHeld {
        /// The root the proof reconstructs.
        root_hash: [u8; 32],
        /// The contracts to fetch, each once.
        contract_ids: Vec<Identifier>,
    },
}
#[allow(dead_code)]
#[deprecated(note = "This function is marked as unused.")]
#[allow(deprecated)]
fn get_error_code(error: &ProofError) -> u32 {
    match error {
        ProofError::TooManyElements(_) => 6000,
        ProofError::WrongElementCount { .. } => 6001,
        ProofError::Overflow(_) => 6002,
        ProofError::CorruptedProof(_) => 6003,
        ProofError::IncompleteProof(_) => 6004,
        ProofError::IncorrectValueSize(_) => 6005,
        ProofError::IncorrectElementPath { .. } => 6006,
        ProofError::IncorrectProof(_) => 6007,
        ProofError::InvalidTransition(_) => 6008,
        ProofError::UnknownContract(_) => 6009,
        ProofError::ErrorRetrievingContract(_) => 6010,
        ProofError::InvalidMetadata(_) => 6011,
        ProofError::MissingContextRequirement(_) => 6012,
        ProofError::UnexpectedResultProof(_) => 6013,
        ProofError::InvalidGroveDBProofEnvelope { .. } => 6014,
        ProofError::UnsupportedGroveDBProofEnvelopeVersion { .. } => 6015,
        ProofError::SumPastResultWidth { .. } => 6016,
        ProofError::DecodedValueBudgetExceeded { .. } => 6017,
        ProofError::DocumentHoldsUnknownProperties { .. } => 6018,
        ProofError::DataContractsNotHeld { .. } => 6019,
    }
}
