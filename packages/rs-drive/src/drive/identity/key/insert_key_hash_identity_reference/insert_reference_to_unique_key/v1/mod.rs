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
    /// fee never counted the hash, for any key of a unique type on any protocol version
    /// before 16. The hash of every such key is computed from its data: 33 bytes (or 65) for
    /// an ECDSA_SECP256K1 key and up to 2,001 for an ML_DSA_65_ECDSA_P384 key. From protocol
    /// version 16 a key pays for it here, by the bytes hashed, as a key of a type that is
    /// not unique does in `insert_reference_to_non_unique_key` 1.
    ///
    /// The rule is the one that method has: a key whose hash is computed from its data
    /// (`KeyType::public_key_hash_is_computed`) pays for the hash. Every unique key type is
    /// one of those today.
    ///
    /// The operation is returned when the costs are estimated and when the insert is applied,
    /// so both count it.
    pub(super) fn insert_reference_to_unique_key_operations_v1(
        &self,
        identity_id: [u8; 32],
        identity_key: &IdentityPublicKey,
        estimated_costs_only_with_layer_info: &mut Option<EstimatedLayers>,
        transaction: TransactionArg,
        drive_version: &DriveVersion,
    ) -> Result<Vec<LowLevelDriveOperation>, Error> {
        let mut drive_operations = self.insert_reference_to_unique_key_operations_v0(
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

    /// The unique key types, with the credits hashing one costs: 6,000 for the hash and 5,000
    /// for each 64 byte block of the data, of which there are 1 (33, 48, 32 and 49 bytes), 31
    /// (1,952 bytes), 32 (2,001 bytes) and 21 (1,312 bytes).
    const UNIQUE_KEY_TYPES: [(KeyType, u64); 7] = [
        (KeyType::ECDSA_SECP256K1, 11_000),
        (KeyType::BLS12_381, 11_000),
        (KeyType::SLH_DSA_SHA2_128S, 11_000),
        (KeyType::ECDSA_P384, 11_000),
        (KeyType::ML_DSA_65, 161_000),
        (KeyType::ML_DSA_65_ECDSA_P384, 166_000),
        (KeyType::ML_DSA_44, 111_000),
    ];

    /// A key of `key_type` with `data`. Drive checks the size alone; what the data has to be
    /// is checked where a key is registered.
    fn key_with_data(key_type: KeyType, data: Vec<u8>) -> IdentityPublicKey {
        IdentityPublicKeyV0 {
            id: 100,
            purpose: Purpose::AUTHENTICATION,
            security_level: SecurityLevel::HIGH,
            contract_bounds: None,
            key_type,
            read_only: false,
            data: data.into(),
            disabled_at: None,
        }
        .into()
    }

    /// The generator point of secp256k1, compressed (33 bytes) and uncompressed (65 bytes).
    /// The hash of an ECDSA_SECP256K1 key is taken of a point that decodes, so its data cannot
    /// be filler bytes.
    const SECP256K1_POINT_COMPRESSED: &str =
        "0279be667ef9dcbbac55a06295ce870b07029bfcdb2dce28d959f2815b16f81798";
    const SECP256K1_POINT_UNCOMPRESSED: &str = "0479be667ef9dcbbac55a06295ce870b07029bfcdb2dce28d959f2815b16f81798483ada7726a3c4655da4fbfc0e1108a8fd17b448a68554199c47d08ffb10d4b8";

    /// A key of `key_type` with data of the type's size.
    fn key(key_type: KeyType) -> IdentityPublicKey {
        let data = match key_type {
            KeyType::ECDSA_SECP256K1 => {
                hex::decode(SECP256K1_POINT_COMPRESSED).expect("expected hex")
            }
            _ => vec![0x65; key_type.default_size()],
        };
        key_with_data(key_type, data)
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

    /// The operations of the reference of `key`, estimated and as applied.
    fn reference_operations(
        key: &IdentityPublicKey,
        platform_version: &PlatformVersion,
    ) -> [Vec<LowLevelDriveOperation>; 2] {
        let drive = setup_drive_with_initial_state_structure(Some(platform_version));
        [Some(Default::default()), None].map(|mut estimated_layers| {
            drive
                .insert_reference_to_unique_key_operations(
                    [1; 32],
                    key,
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
        let identity = Identity::random_identity(3, Some(6594), platform_version)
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
            .add_new_unique_keys_to_identity(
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
    fn should_return_the_hash_of_a_unique_key_in_the_estimate_and_when_applied() {
        let platform_version = PlatformVersion::latest();
        for (key_type, _) in UNIQUE_KEY_TYPES {
            let expected = FunctionOp::new_with_byte_count(
                HashFunction::Sha256RipeMD160,
                key_type.default_size() as u16,
            );
            for (operations, mode) in reference_operations(&key(key_type), platform_version)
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

    /// An ECDSA_SECP256K1 key may be registered uncompressed, 65 bytes, which is one 64 byte
    /// block more to hash than the 33 bytes of a compressed one.
    #[test]
    fn should_return_the_hash_of_an_uncompressed_ecdsa_key_by_its_65_bytes() {
        let platform_version = PlatformVersion::latest();
        let uncompressed = key_with_data(
            KeyType::ECDSA_SECP256K1,
            hex::decode(SECP256K1_POINT_UNCOMPRESSED).expect("expected hex"),
        );
        assert_eq!(uncompressed.data().len(), 65);
        let expected = FunctionOp::new_with_byte_count(HashFunction::Sha256RipeMD160, 65);
        for (operations, mode) in reference_operations(&uncompressed, platform_version)
            .iter()
            .zip(["estimated", "applied"])
        {
            assert_eq!(hash_operations(operations), [&expected], "{mode}");
        }
        assert_ne!(
            expected,
            FunctionOp::new_with_byte_count(HashFunction::Sha256RipeMD160, 33)
        );
    }

    /// Protocol version 15 selects generation 0, which returns no hash for any key. No
    /// transition carries a key of the post-quantum types there; the method is asked directly
    /// to show the generation is as it was.
    #[test]
    fn should_return_no_hash_at_protocol_version_15() {
        let platform_version = PlatformVersion::get(15).expect("expected protocol version 15");
        for (key_type, _) in UNIQUE_KEY_TYPES {
            for (operations, mode) in reference_operations(&key(key_type), platform_version)
                .iter()
                .zip(["estimated", "applied"])
            {
                assert!(hash_operations(operations).is_empty(), "{key_type}, {mode}");
            }
        }
    }

    /// Generation 1 adds the hash to what generation 0 returns and changes nothing else: with
    /// only this method set back to generation 0, adding a key costs the price of its hash
    /// less in processing and the same in storage. Estimated and applied alike.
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
            .insert_reference_to_unique_key = 0;

        for (key_type, hash_price) in UNIQUE_KEY_TYPES {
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

    /// The list above is every unique key type: a unique type added later has to be priced
    /// here too.
    #[test]
    fn should_cover_every_unique_key_type() {
        let unique: Vec<KeyType> = KeyType::all_key_types()
            .into_iter()
            .filter(KeyType::is_unique_key_type)
            .collect();
        let covered: Vec<KeyType> = UNIQUE_KEY_TYPES
            .into_iter()
            .map(|(key_type, _)| key_type)
            .collect();
        assert_eq!(unique.len(), covered.len());
        for key_type in unique {
            assert!(covered.contains(&key_type), "{key_type}");
            assert!(key_type.public_key_hash_is_computed(), "{key_type}");
        }
    }
}
