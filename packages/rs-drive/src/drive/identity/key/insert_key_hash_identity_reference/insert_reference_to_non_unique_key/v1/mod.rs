use crate::drive::Drive;
use crate::error::drive::DriveError;
use crate::error::Error;
use crate::fees::op::LowLevelDriveOperation::FunctionOperation;
use crate::fees::op::{FunctionOp, HashFunction, LowLevelDriveOperation};
use crate::util::estimated_layers::EstimatedLayers;
use dpp::identity::identity_public_key::accessors::v0::IdentityPublicKeyGettersV0;
use dpp::identity::IdentityPublicKey;
use dpp::version::drive_versions::DriveVersion;
use grovedb::TransactionArg;

impl Drive {
    /// Insert a public key hash reference that contains an identity id. v1 is v0, and also
    /// returns the operation that pays for hashing the key.
    ///
    /// v0 builds that operation and then returns only the operations of the insert, so the
    /// fee never counted the hash. That cost nobody anything while every key a state
    /// transition registered through here carried its 20 byte hash as its data
    /// (ECDSA_HASH160, BIP13_SCRIPT_HASH, EDDSA_25519_HASH160): nothing was hashed. From
    /// protocol version 16 an ML_KEM_768 key (1,184 bytes), an ML_KEM_1024 key (1,568) and an
    /// ML_DSA_65_HASH256 key (32) are found by a hash the node computes from their data, and a
    /// key of those types pays for it here, by the bytes hashed. A key whose data is the hash
    /// pays nothing for a hash, as before.
    ///
    /// The operation is returned when the costs are estimated and when the insert is applied,
    /// so both count it.
    ///
    /// A key that block execution adds to a masternode identity is listed through here too, a
    /// BLS12_381 operator key among them, whose hash is computed, so the operation is returned
    /// for it as well. Block execution charges nobody for those writes and drops their fee.
    pub(super) fn insert_reference_to_non_unique_key_operations_v1(
        &self,
        identity_id: [u8; 32],
        identity_key: &IdentityPublicKey,
        estimated_costs_only_with_layer_info: &mut Option<EstimatedLayers>,
        transaction: TransactionArg,
        drive_version: &DriveVersion,
    ) -> Result<Vec<LowLevelDriveOperation>, Error> {
        let mut drive_operations = self.insert_reference_to_non_unique_key_operations_v0(
            identity_id,
            identity_key,
            estimated_costs_only_with_layer_info,
            transaction,
            drive_version,
        )?;

        if identity_key.key_type().public_key_hash_is_computed() {
            // v0 took the key's hash above, which refuses data that is not the size of its
            // key type, so the length is that of a key and fits.
            let hashed_bytes = u16::try_from(identity_key.data().len()).map_err(|_| {
                Error::Drive(DriveError::CorruptedCodeExecution(
                    "key data hashed for its reference is longer than a key",
                ))
            })?;
            drive_operations.push(FunctionOperation(FunctionOp::new_with_byte_count(
                HashFunction::Sha256RipeMD160,
                hashed_bytes,
            )));
        }

        Ok(drive_operations)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::util::test_helpers::setup::setup_drive_with_initial_state_structure;
    use dpp::block::block_info::BlockInfo;
    use dpp::fee::fee_result::FeeResult;
    use dpp::identity::accessors::IdentityGettersV0;
    use dpp::identity::identity_public_key::v0::IdentityPublicKeyV0;
    use dpp::identity::{Identity, KeyType, Purpose, SecurityLevel};
    use dpp::version::PlatformVersion;

    /// The key types that are not unique whose hash is computed from the key's data, with the
    /// credits hashing one costs: 6,000 for the hash and 5,000 for each 64 byte block of the
    /// data, of which there are 19, 25 and 1.
    const COMPUTED_HASH_KEY_TYPES: [(KeyType, u64); 3] = [
        (KeyType::ML_KEM_768, 101_000),
        (KeyType::ML_KEM_1024, 131_000),
        (KeyType::ML_DSA_65_HASH256, 11_000),
    ];

    /// The key types that are not unique whose data is the hash the key is found by.
    const HASH_AS_DATA_KEY_TYPES: [KeyType; 3] = [
        KeyType::ECDSA_HASH160,
        KeyType::BIP13_SCRIPT_HASH,
        KeyType::EDDSA_25519_HASH160,
    ];

    /// A key of `key_type` with data of the type's size. Drive checks the size alone; what the
    /// data has to be is checked where a key is registered.
    fn key(key_type: KeyType) -> IdentityPublicKey {
        IdentityPublicKeyV0 {
            id: 100,
            purpose: Purpose::ENCRYPTION,
            security_level: SecurityLevel::MEDIUM,
            contract_bounds: None,
            key_type,
            read_only: false,
            data: vec![0x65; key_type.default_size()].into(),
            disabled_at: None,
        }
        .into()
    }

    fn hash_operations(operations: &[LowLevelDriveOperation]) -> Vec<&FunctionOp> {
        operations
            .iter()
            .filter_map(|operation| match operation {
                FunctionOperation(function) => Some(function),
                _ => None,
            })
            .collect()
    }

    /// The operations of the reference of `key_type`'s key, estimated and as applied.
    fn reference_operations(
        key_type: KeyType,
        platform_version: &PlatformVersion,
    ) -> [Vec<LowLevelDriveOperation>; 2] {
        let drive = setup_drive_with_initial_state_structure(Some(platform_version));
        [Some(Default::default()), None].map(|mut estimated_layers| {
            drive
                .insert_reference_to_non_unique_key_operations(
                    [1; 32],
                    &key(key_type),
                    &mut estimated_layers,
                    None,
                    &platform_version.drive,
                )
                .expect("expected the operations of the reference")
        })
    }

    /// The fee of adding `key_type`'s key to an identity, estimated (`apply` false) or applied.
    fn fee_of_adding(
        key_type: KeyType,
        apply: bool,
        platform_version: &PlatformVersion,
    ) -> FeeResult {
        let drive = setup_drive_with_initial_state_structure(Some(platform_version));
        let identity = Identity::random_identity(3, Some(6511), platform_version)
            .expect("expected a random identity");
        drive
            .add_new_identity(
                identity.clone(),
                false,
                &BlockInfo::default(),
                true,
                None,
                platform_version,
            )
            .expect("expected to add the identity");
        drive
            .add_new_non_unique_keys_to_identity(
                identity.id().to_buffer(),
                vec![key(key_type)],
                &BlockInfo::default(),
                apply,
                None,
                platform_version,
            )
            .expect("expected to add the key")
    }

    #[test]
    fn should_return_the_hash_of_a_key_whose_hash_is_computed_in_the_estimate_and_when_applied() {
        let platform_version = PlatformVersion::latest();
        for (key_type, _) in COMPUTED_HASH_KEY_TYPES {
            let expected = FunctionOp::new_with_byte_count(
                HashFunction::Sha256RipeMD160,
                key_type.default_size() as u16,
            );
            for (operations, mode) in reference_operations(key_type, platform_version)
                .iter()
                .zip(["estimated", "applied"])
            {
                assert_eq!(
                    hash_operations(operations),
                    [&expected],
                    "{key_type}, {mode}"
                );
            }
        }
    }

    #[test]
    fn should_return_no_hash_for_a_key_whose_data_is_its_hash() {
        let platform_version = PlatformVersion::latest();
        for key_type in HASH_AS_DATA_KEY_TYPES {
            for (operations, mode) in reference_operations(key_type, platform_version)
                .iter()
                .zip(["estimated", "applied"])
            {
                assert!(hash_operations(operations).is_empty(), "{key_type}, {mode}");
            }
        }
    }

    /// Protocol version 15 selects generation 0, which returns no hash for any key. No
    /// transition carries an ML-KEM or ML_DSA_65_HASH256 key there; the method is asked
    /// directly to show the generation is as it was.
    #[test]
    fn should_return_no_hash_at_protocol_version_15() {
        let platform_version = PlatformVersion::get(15).expect("expected protocol version 15");
        for key_type in COMPUTED_HASH_KEY_TYPES
            .map(|(key_type, _)| key_type)
            .into_iter()
            .chain(HASH_AS_DATA_KEY_TYPES)
        {
            for (operations, mode) in reference_operations(key_type, platform_version)
                .iter()
                .zip(["estimated", "applied"])
            {
                assert!(hash_operations(operations).is_empty(), "{key_type}, {mode}");
            }
        }
    }

    /// Generation 1 adds the hash to what generation 0 returns and changes nothing else: with
    /// only this method set back to generation 0, adding a key costs the price of its hash
    /// less in processing and the same in storage, and a key whose data is its hash costs the
    /// same either way. Estimated and applied alike.
    #[test]
    fn should_charge_the_price_of_the_hash_and_nothing_else() {
        let platform_version = PlatformVersion::latest();
        let mut generation_0 = platform_version.clone();
        generation_0
            .drive
            .methods
            .identity
            .keys
            .insert_key_hash_identity_reference
            .insert_reference_to_non_unique_key = 0;

        let cases = COMPUTED_HASH_KEY_TYPES.into_iter().chain(
            HASH_AS_DATA_KEY_TYPES
                .into_iter()
                .map(|key_type| (key_type, 0)),
        );
        for (key_type, hash_price) in cases {
            for apply in [false, true] {
                let before = fee_of_adding(key_type, apply, &generation_0);
                let after = fee_of_adding(key_type, apply, platform_version);
                assert_eq!(
                    after.processing_fee,
                    before.processing_fee + hash_price,
                    "{key_type}, apply {apply}"
                );
                assert_eq!(
                    after.storage_fee, before.storage_fee,
                    "{key_type}, apply {apply}"
                );
            }
        }
    }
}
