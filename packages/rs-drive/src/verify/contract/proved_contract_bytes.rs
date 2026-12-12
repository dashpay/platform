use crate::error::proof::ProofError;
use crate::error::Error;
use crate::verify::bounded_decode::decode_proof_data_contract;
use dpp::data_contract::accessors::v0::DataContractV0Getters;
use dpp::prelude::{DataContract, Identifier};
use platform_version::version::PlatformVersion;

/// The bytes of a contract a proof carries, checked against the root the proof computes to and
/// not read: no contract is built from them yet.
///
/// A proof says what state holds only once its root is the one the network signed. A verifier
/// that returns this type (`Drive::verify_contract_bytes` and the others named `_bytes`) hands
/// the bytes back beside the root, so a caller checks the signature on the root first and builds
/// the contract after, from bytes a node stored:
///
/// 1. verify the proof, which gives the root and these bytes;
/// 2. check that the root is the signed one;
/// 3. build the contract ([`Self::into_contract`]).
///
/// The verifiers that return a [`DataContract`] build it before they return, so before their
/// caller can check the root. They stay for a caller that checks the root elsewhere, as one
/// handing it on to other code does.
///
/// The build is the bounded one a proof's contract is always read with, whether or not the
/// root was checked: this type does not know.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProvedContractBytes(Vec<u8>);

impl ProvedContractBytes {
    /// The bytes of a contract a proof carries.
    pub(in crate::verify) fn new(bytes: Vec<u8>) -> Self {
        Self(bytes)
    }

    /// The bytes a verifier gave ([`Self::into_bytes`]), held apart from this type since, as a
    /// binding that hands them across a language boundary holds them: back as the bytes of a
    /// proved contract, to build the contract from. Whoever held them answers for their being
    /// the bytes a verifier gave under a root that was then checked, which this type cannot
    /// know. The build is the bounded one either way.
    pub fn from_bytes_a_verifier_gave(bytes: Vec<u8>) -> Self {
        Self(bytes)
    }

    /// The bytes as the proof carries them: those a node stores the contract in.
    pub fn as_bytes(&self) -> &[u8] {
        &self.0
    }

    /// The bytes as the proof carries them, owned.
    pub fn into_bytes(self) -> Vec<u8> {
        self.0
    }

    /// Builds the contract, reading the bytes as a node's stored contract at
    /// `platform_version`.
    pub fn into_contract(self, platform_version: &PlatformVersion) -> Result<DataContract, Error> {
        decode_proof_data_contract(&self.0, platform_version)
    }

    /// Builds the contract and gives it with the bytes it was read from.
    pub fn into_contract_with_bytes(
        self,
        platform_version: &PlatformVersion,
    ) -> Result<(DataContract, Vec<u8>), Error> {
        let contract = decode_proof_data_contract(&self.0, platform_version)?;
        Ok((contract, self.0))
    }

    /// Builds the contract and holds it to the id of the subtree the proof carries it under,
    /// as a page of contracts read by range is keyed by.
    pub fn into_contract_proved_under(
        self,
        contract_id: Identifier,
        platform_version: &PlatformVersion,
    ) -> Result<DataContract, Error> {
        let contract = self.into_contract(platform_version)?;
        if contract.id() != contract_id {
            return Err(Error::Proof(ProofError::CorruptedProof(
                "a proved contract does not carry the id of the subtree it was proved under"
                    .to_string(),
            )));
        }
        Ok(contract)
    }
}
