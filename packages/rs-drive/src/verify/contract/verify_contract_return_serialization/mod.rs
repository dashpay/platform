use crate::drive::Drive;
use crate::error::drive::DriveError;
use crate::error::Error;
use crate::verify::contract::ProvedContractBytes;
use crate::verify::RootHash;
use dpp::data_contract::DataContract;
use dpp::version::PlatformVersion;

mod v0;

// Type aliases to simplify complex return types
type ContractBytes = Vec<u8>;
type VerifiedContractWithBytes = Option<(DataContract, ContractBytes)>;
type VerifyContractReturn = (RootHash, VerifiedContractWithBytes);

impl Drive {
    /// Verifies that the contract is included in the proof and returns the serialized form as well for easy storage.
    ///
    /// # Parameters
    ///
    /// - `proof`: A byte slice representing the proof to be verified.
    /// - `contract_known_keeps_history`: An optional boolean indicating whether the contract keeps a history.
    /// - `is_proof_subset`: A boolean indicating whether to verify a subset of a larger proof.
    /// - `in_multiple_contract_proof_form`: If the contract proof was made by proving many contracts, the form
    ///   of the proof will be different. We will be querying the contract id with a translation to 0 for non
    ///   historical and 0/0 for historical contracts. When you query a single contract you query directly on the item
    ///   0 under the contract id you care about.
    /// - `contract_id`: The contract's unique identifier.
    /// - `platform_version`: the platform version,
    ///
    /// # Returns
    ///
    /// Returns a `Result` with a tuple of `RootHash` and `Option<(DataContract, Vec<u8>)>`. The `Option<(DataContract, Vec<u8>)>`
    /// represents the verified contract, and it's serialization if it exists.
    ///
    /// # Errors
    ///
    /// Returns an `Error` if:
    ///
    /// - The proof is corrupted.
    /// - The GroveDb query fails.
    pub fn verify_contract_return_serialization(
        proof: &[u8],
        contract_known_keeps_history: Option<bool>,
        is_proof_subset: bool,
        in_multiple_contract_proof_form: bool,
        contract_id: [u8; 32],
        platform_version: &PlatformVersion,
    ) -> Result<VerifyContractReturn, Error> {
        match platform_version
            .drive
            .methods
            .verify
            .contract
            .verify_contract_return_serialization
        {
            0 => Drive::verify_contract_return_serialization_v0(
                proof,
                contract_known_keeps_history,
                is_proof_subset,
                in_multiple_contract_proof_form,
                contract_id,
                platform_version,
            ),
            version => Err(Error::Drive(DriveError::UnknownVersionMismatch {
                method: "verify_contract".to_string(),
                known_versions: vec![0],
                received: version,
            })),
        }
    }

    /// Verifies that the contract is included in the proof, as
    /// [`Self::verify_contract_return_serialization`] does, and gives its bytes, not read: a
    /// caller checks the root against a signed one before it builds the contract from them
    /// ([`ProvedContractBytes::into_contract_with_bytes`]).
    ///
    /// The parameters are those of [`Self::verify_contract_return_serialization`], and the
    /// same generation of that method verifies: a caller that read a contract with its bytes
    /// through it keeps its selector, which is not that of [`Self::verify_contract`].
    pub fn verify_contract_return_serialization_bytes(
        proof: &[u8],
        contract_known_keeps_history: Option<bool>,
        is_proof_subset: bool,
        in_multiple_contract_proof_form: bool,
        contract_id: [u8; 32],
        platform_version: &PlatformVersion,
    ) -> Result<(RootHash, Option<ProvedContractBytes>), Error> {
        match platform_version
            .drive
            .methods
            .verify
            .contract
            .verify_contract_return_serialization
        {
            // Generation 0 verifies as generation 0 of `verify_contract` does
            0 => Drive::verify_contract_bytes_v0(
                proof,
                contract_known_keeps_history,
                is_proof_subset,
                in_multiple_contract_proof_form,
                contract_id,
                platform_version,
            ),
            // The name the building verifier reports this selector under
            version => Err(Error::Drive(DriveError::UnknownVersionMismatch {
                method: "verify_contract".to_string(),
                known_versions: vec![0],
                received: version,
            })),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::error::drive::DriveError;

    #[test]
    fn test_verify_contract_return_serialization_unknown_version() {
        let mut platform_version = PlatformVersion::latest().clone();
        platform_version
            .drive
            .methods
            .verify
            .contract
            .verify_contract_return_serialization = 255;

        let result = Drive::verify_contract_return_serialization(
            &[],
            None,
            false,
            false,
            [0u8; 32],
            &platform_version,
        );

        assert!(
            matches!(result, Err(Error::Drive(DriveError::UnknownVersionMismatch { method, known_versions, received }))
                if method == "verify_contract" && known_versions == vec![0] && received == 255
            )
        );

        // The verifier that builds nothing reads the same selector, not `verify_contract`'s
        let result = Drive::verify_contract_return_serialization_bytes(
            &[],
            None,
            false,
            false,
            [0u8; 32],
            &platform_version,
        );
        assert!(
            matches!(result, Err(Error::Drive(DriveError::UnknownVersionMismatch { method, known_versions, received }))
                if method == "verify_contract" && known_versions == vec![0] && received == 255
            )
        );
        let mut another_selector = PlatformVersion::latest().clone();
        another_selector
            .drive
            .methods
            .verify
            .contract
            .verify_contract = 255;
        let result = Drive::verify_contract_return_serialization_bytes(
            &[],
            None,
            false,
            false,
            [0u8; 32],
            &another_selector,
        );
        assert!(
            !matches!(
                result,
                Err(Error::Drive(DriveError::UnknownVersionMismatch { .. }))
            ),
            "the selector of `verify_contract` is not read"
        );
    }
}
