use crate::drive::Drive;
use crate::error::drive::DriveError;
use crate::error::Error;
use crate::verify::contract::ProvedContractBytes;
use crate::verify::RootHash;
use dpp::data_contract::DataContract;
use dpp::version::PlatformVersion;

mod v0;

impl Drive {
    /// Verifies that the contract is included in the proof.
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
    /// Returns a `Result` with a tuple of `RootHash` and `Option<DataContract>`. The `Option<DataContract>`
    /// represents the verified contract if it exists.
    ///
    /// # Errors
    ///
    /// Returns an `Error` if:
    ///
    /// - The proof is corrupted.
    /// - The GroveDb query fails.
    pub fn verify_contract(
        proof: &[u8],
        contract_known_keeps_history: Option<bool>,
        is_proof_subset: bool,
        in_multiple_contract_proof_form: bool,
        contract_id: [u8; 32],
        platform_version: &PlatformVersion,
    ) -> Result<(RootHash, Option<DataContract>), Error> {
        match platform_version
            .drive
            .methods
            .verify
            .contract
            .verify_contract
        {
            0 => Drive::verify_contract_v0(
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

    /// Verifies that the contract is included in the proof, as [`Self::verify_contract`] does,
    /// and gives its bytes, not read.
    ///
    /// [`Self::verify_contract`] builds the contract before it returns, so before its caller
    /// can check the root hash against a signed one. A caller that checks the root itself
    /// calls this, checks the root, and builds the contract after
    /// ([`ProvedContractBytes::into_contract`]): nothing is built from a proof the network
    /// did not sign.
    ///
    /// The parameters are those of [`Self::verify_contract`], and the same generation of the
    /// method verifies. Where `contract_known_keeps_history` is `None`, the proof is tried
    /// for a contract that does not keep its history and then for one that does, on whether
    /// it carries the contract.
    pub fn verify_contract_bytes(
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
            .verify_contract
        {
            0 => Drive::verify_contract_bytes_v0(
                proof,
                contract_known_keeps_history,
                is_proof_subset,
                in_multiple_contract_proof_form,
                contract_id,
                platform_version,
            ),
            // The generation read is that of `verify_contract`, so an unknown one is
            // reported under its name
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
    fn test_verify_contract_unknown_version() {
        let mut platform_version = PlatformVersion::latest().clone();
        platform_version
            .drive
            .methods
            .verify
            .contract
            .verify_contract = 255;

        let result = Drive::verify_contract(&[], None, false, false, [0u8; 32], &platform_version);

        assert!(
            matches!(result, Err(Error::Drive(DriveError::UnknownVersionMismatch { method, known_versions, received }))
                if method == "verify_contract" && known_versions == vec![0] && received == 255
            )
        );
    }
}
