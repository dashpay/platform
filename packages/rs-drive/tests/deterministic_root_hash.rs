//! Deterministic Root Hash Tests

#[cfg(test)]
mod tests {
    use grovedb_path::SubtreePath;

    use std::option::Option::None;

    use grovedb::{Element, Transaction};

    use drive::util::storage_flags::StorageFlags;

    use drive::drive::{Drive, RootTree};

    use dpp::block::block_info::BlockInfo;
    use dpp::system_data_contracts::{load_system_data_contract, SystemDataContract};
    use dpp::version::PlatformVersion;
    use drive::util::test_helpers::setup::setup_drive;

    /// Tests that the root hash is being calculated correctly after inserting empty subtrees into
    /// the root tree and the DPNS contract.
    fn test_root_hash_with_batches(
        drive: &Drive,
        db_transaction: &Transaction,
        platform_version: &PlatformVersion,
    ) {
        // [1644293142180] INFO (35 on bf3bb2a2796a): createTree
        //     path: []
        //     pathHash: "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
        //     key: "00"
        //     value: "0000000000000000000000000000000000000000000000000000000000000000"
        //     valueHash: "66687aadf862bd776c8fc18b8e9f8e20089714856ee233b3902a591d0d5f2925"
        //     useTransaction: true
        //     type: "tree"
        //     method: "insert"
        //     appHash: "0000000000000000000000000000000000000000000000000000000000000000"

        drive
            .grove
            .insert(
                SubtreePath::empty(),
                Into::<&[u8; 1]>::into(RootTree::Identities),
                Element::empty_tree(),
                None,
                Some(db_transaction),
                &platform_version.drive.grove_version,
            )
            .unwrap()
            .expect("should insert tree");

        let app_hash = drive
            .grove
            .root_hash(Some(db_transaction), &platform_version.drive.grove_version)
            .unwrap()
            .expect("should return app hash");

        assert_eq!(
            hex::encode(app_hash),
            "1e4cda5099f53c9accd6e68321b93519ee998fa2ec754002b0e0f1407953bc58"
        );

        //[1644293142181] INFO (35 on bf3bb2a2796a): createTree
        //     path: []
        //     pathHash: "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
        //     key: "02"
        //     value: "0000000000000000000000000000000000000000000000000000000000000000"
        //     valueHash: "66687aadf862bd776c8fc18b8e9f8e20089714856ee233b3902a591d0d5f2925"
        //     useTransaction: true
        //     type: "tree"
        //     method: "insert"
        //     appHash: "f5a5fd42d16a20302798ef6ed309979b43003d2320d9f0e8ea9831a92759fb4b"

        drive
            .grove
            .insert(
                SubtreePath::empty(),
                Into::<&[u8; 1]>::into(RootTree::UniquePublicKeyHashesToIdentities),
                Element::empty_tree(),
                None,
                Some(db_transaction),
                &platform_version.drive.grove_version,
            )
            .unwrap()
            .expect("should insert tree");

        let app_hash = drive
            .grove
            .root_hash(Some(db_transaction), &platform_version.drive.grove_version)
            .unwrap()
            .expect("should return app hash");

        assert_eq!(
            hex::encode(app_hash),
            "f48c73a70469df637f0683b8341479c8561aceb7ebeb2c95200f5788a7387cd6"
        );

        // [1644293142181] INFO (35 on bf3bb2a2796a): createTree
        //     path: []
        //     pathHash: "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
        //     key: "01"
        //     value: "0000000000000000000000000000000000000000000000000000000000000000"
        //     valueHash: "66687aadf862bd776c8fc18b8e9f8e20089714856ee233b3902a591d0d5f2925"
        //     useTransaction: true
        //     type: "tree"
        //     method: "insert"
        //     appHash: "7a0501f5957bdf9cb3a8ff4966f02265f968658b7a9c62642cba1165e86642f5"

        drive
            .grove
            .insert(
                SubtreePath::empty(),
                Into::<&[u8; 1]>::into(RootTree::DataContractDocuments),
                Element::empty_tree(),
                None,
                Some(db_transaction),
                &platform_version.drive.grove_version,
            )
            .unwrap()
            .expect("should insert tree");

        let app_hash = drive
            .grove
            .root_hash(Some(db_transaction), &platform_version.drive.grove_version)
            .unwrap()
            .expect("should return app hash");

        assert_eq!(
            hex::encode(app_hash),
            "4238e5fe09b99e0f7ea2a4bcea60efd37cf2638743883da547e8fbe254427073"
        );

        // [1644293142182] INFO (35 on bf3bb2a2796a): createTree
        //     path: []
        //     pathHash: "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
        //     key: "03"
        //     value: "0000000000000000000000000000000000000000000000000000000000000000"
        //     valueHash: "66687aadf862bd776c8fc18b8e9f8e20089714856ee233b3902a591d0d5f2925"
        //     useTransaction: true
        //     type: "tree"
        //     method: "insert"
        //     appHash: "db56114e00fdd4c1f85c892bf35ac9a89289aaecb1ebd0a96cde606a748b5d71"

        drive
            .grove
            .insert(
                SubtreePath::empty(),
                Into::<&[u8; 1]>::into(RootTree::SpentAssetLockTransactions),
                Element::empty_tree(),
                None,
                Some(db_transaction),
                &platform_version.drive.grove_version,
            )
            .unwrap()
            .expect("should insert tree");

        let app_hash = drive
            .grove
            .root_hash(Some(db_transaction), &platform_version.drive.grove_version)
            .unwrap()
            .expect("should return app hash");

        assert_eq!(
            hex::encode(app_hash),
            "8d03a90f52a625e711b8edd47f05ae0e6fff3c7ed72ce2fa5e017a9a07792ee0"
        );

        // [1644293142182] INFO (35 on bf3bb2a2796a): createTree
        //     path: [
        //       "03"
        //     ]
        //     pathHash: "084fed08b978af4d7d196a7446a86b58009e636b611db16211b65a9aadff29c5"
        //     key: "00"
        //     value: "0000000000000000000000000000000000000000000000000000000000000000"
        //     valueHash: "66687aadf862bd776c8fc18b8e9f8e20089714856ee233b3902a591d0d5f2925"
        //     useTransaction: true
        //     type: "tree"
        //     method: "insert"
        //     appHash: "2bca13b0f7e68d9c0be5c7352484f8bfba5be6c78f094551c1a0f849f4d7cde0"

        drive
            .grove
            .insert(
                &[Into::<&[u8; 1]>::into(RootTree::SpentAssetLockTransactions).as_slice()],
                &[0],
                Element::empty_tree(),
                None,
                Some(db_transaction),
                &platform_version.drive.grove_version,
            )
            .unwrap()
            .expect("should insert tree");

        let app_hash = drive
            .grove
            .root_hash(Some(db_transaction), &platform_version.drive.grove_version)
            .unwrap()
            .expect("should return app hash");

        assert_eq!(
            hex::encode(app_hash),
            "8971441ae66a2f198260930fb6f4f259eda94cbe2be136b63939e4b46f8be730"
        );

        // [1644295643055] INFO (36 on a5bc48c228d6): put
        //     path: [
        //       "00"
        //     ]
        //     pathHash: "6e340b9cffb37a989ca544e6bb780a2c78901d3fb33738768511a30617afa01d"
        //     key: "f00100b0c1e3762b8bc1421e113c76b2a635c5930b9abf2b336583be5987a715"
        //     value: "01a46269645820f00100b0c1e3762b8bc1421e113c76b2a635c5930b9abf2b336583be5987a7156762616c616e636500687265766973696f6e006a7075626c69634b65797381a662696400646461746158210328f474ce2d61d6fdb45c1fb437ddbf167924e6af3303c167f64d8c8857e39ca564747970650067707572706f73650068726561644f6e6c79f76d73656375726974794c6576656c00"
        //     valueHash: "d7fef03318e2db119a9f5a2d6bcbf9a03fc280b4f4a3f94307736be193c320d4"
        //     useTransaction: true
        //     type: "item"
        //     method: "insert"
        //     appHash: "76c595401762ddbaa0393dda2068327aab60585242483da3388f3af221bb65c4"

        drive.grove.insert(
            &[Into::<&[u8; 1]>::into(RootTree::Identities).as_slice()],
            hex::decode("f00100b0c1e3762b8bc1421e113c76b2a635c5930b9abf2b336583be5987a715").unwrap().as_slice(),
            Element::new_item(hex::decode("01a46269645820f00100b0c1e3762b8bc1421e113c76b2a635c5930b9abf2b336583be5987a7156762616c616e636500687265766973696f6e006a7075626c69634b65797381a662696400646461746158210328f474ce2d61d6fdb45c1fb437ddbf167924e6af3303c167f64d8c8857e39ca564747970650067707572706f73650068726561644f6e6c79f76d73656375726974794c6576656c00").unwrap()),
            None,
            Some(db_transaction),
            &platform_version.drive.grove_version,
        ).unwrap().expect("should insert");

        let app_hash = drive
            .grove
            .root_hash(Some(db_transaction), &platform_version.drive.grove_version)
            .unwrap()
            .expect("should return app hash");

        assert_eq!(
            hex::encode(app_hash),
            "76c595401762ddbaa0393dda2068327aab60585242483da3388f3af221bb65c4"
        );

        // [1644295643057] INFO (36 on a5bc48c228d6): put
        //     path: [
        //       "02"
        //     ]
        //     pathHash: "dbc1b4c900ffe48d575b5da5c638040125f65db0fe3e24494b76ea986457d986"
        //     key: "6198bae2a577044d7975f4d1a06a8d13a9eab9b0"
        //     value: "815820f00100b0c1e3762b8bc1421e113c76b2a635c5930b9abf2b336583be5987a715"
        //     valueHash: "d8c99c5e59a7c1a1cd47aeeef820585df42a21070d0ece24f316061328212636"
        //     useTransaction: true
        //     type: "item"
        //     method: "insert"
        //     appHash: "e34e316e84c4639f44c512c5e602ee7d674d33ce69f02237de87af5f6151cdf6"

        drive
            .grove
            .insert(
                &[Into::<&[u8; 1]>::into(RootTree::UniquePublicKeyHashesToIdentities).as_slice()],
                hex::decode("6198bae2a577044d7975f4d1a06a8d13a9eab9b0")
                    .unwrap()
                    .as_slice(),
                Element::new_item(
                    hex::decode(
                        "815820f00100b0c1e3762b8bc1421e113c76b2a635c5930b9abf2b336583be5987a715",
                    )
                    .unwrap(),
                ),
                None,
                Some(db_transaction),
                &platform_version.drive.grove_version,
            )
            .unwrap()
            .expect("should insert");

        let app_hash = drive
            .grove
            .root_hash(Some(db_transaction), &platform_version.drive.grove_version)
            .unwrap()
            .expect("should return app hash");

        assert_eq!(
            hex::encode(app_hash),
            "e34e316e84c4639f44c512c5e602ee7d674d33ce69f02237de87af5f6151cdf6"
        );

        let dashpay_contract =
            load_system_data_contract(SystemDataContract::Dashpay, platform_version)
                .expect("should load dpns contract");

        drive
            .apply_contract(
                &dashpay_contract,
                BlockInfo::genesis(),
                true,
                StorageFlags::optional_default_as_cow(),
                Some(db_transaction),
                platform_version,
            )
            .expect("apply contract");

        let app_hash = drive
            .grove
            .root_hash(Some(db_transaction), &platform_version.drive.grove_version)
            .unwrap()
            .expect("should return app hash");

        // We expect a different app hash because data contract is not serialized the same way
        let expected_app_hash = match platform_version.protocol_version {
            0..=8 => "1b80f4a9f00597b3f1ddca904b3cee67576868adcdd802c0a3f91e14209bb402",
            // The DashPay contract v2 (protocol version 14, DIP-33) adds profile
            // payment address fields, changing the contract's serialized bytes
            // and therefore the root hash after insertion.
            9..=13 => "14d9e2cdc3f25d1dfd079c1f9dd0d44db5bf73d397b04258449231a2d5bafda7",
            // Protocol version 14 also stores the contract's version as a four-byte
            // item in the contract's other tree (`[64, id, 2] / 64`), one more tree under
            // the contract's root subtree, serializes every contract with config version 2,
            // and ships DashPay contract v2 with the optional `shieldedAddress` profile field.
            14 => "c25bc863d30a4185311546d51bacfdc030ee57671dbae774775d0efd4474220c",
            // From protocol version 15 the contract is stored compiled (format version 2), its
            // document types beside its schemas, and is DashPay v3, which declares the checks of
            // its data triggers and adds the private `privateContactRequest` type, whose store
            // the insert creates, at chunk power 10 (605-byte stored entries under the 1 MiB
            // chunk target of `SYSTEM_LIMITS_V5`), and a contact request's optional
            // `encryptedShieldedAddress`.
            15 => "16b4154171a9335540f24c1022765e1f24cd2f9720235c925825126dbf1e4ed8",
            // From protocol version 16 a system contract is held as its typed definitions and
            // stored as them alone (format version 3), with no schema and no compiled document
            // type. Each integer property of a definition names the type it is stored as. The
            // contract is DashPay v4, whose profile holds a post-quantum Platform address in a
            // new property, with a rule for it and one for the address of the earlier types,
            // and the private `privateContactRequestV2` type, whose 256 stores (one per bucket)
            // the insert creates. Its `contactRequest` and `privateContactRequest` types declare
            // that they can no longer be created (`creationRestrictionMode: 2`).
            _ => "108c823b871e14fb7efc0f33e880d0e86d59c60231cf0cf41c0309a961731553",
        };

        assert_eq!(
            hex::encode(app_hash),
            expected_app_hash,
            "not matching after contract insertion for protocol version {}",
            platform_version.protocol_version
        );
    }

    /// Runs `test_root_hash_with_batches` 10 times.
    #[test]
    fn test_deterministic_root_hash_with_batches_first_platform_version() {
        let drive = setup_drive(None);

        let platform_version = PlatformVersion::first();

        let db_transaction = drive.grove.start_transaction();

        for _ in 0..10 {
            test_root_hash_with_batches(&drive, &db_transaction, platform_version);

            drive
                .grove
                .rollback_transaction(&db_transaction)
                .expect("transaction should be rolled back");
        }
    }

    /// Runs `test_root_hash_with_batches` 10 times.
    #[test]
    fn test_root_hash_with_batches_for_version() {
        let drive = setup_drive(None);

        let db_transaction = drive.grove.start_transaction();

        for i in 1..=PlatformVersion::latest().protocol_version {
            let platform_version = PlatformVersion::get(i).expect("expected platform version");

            test_root_hash_with_batches(&drive, &db_transaction, platform_version);

            drive
                .grove
                .rollback_transaction(&db_transaction)
                .expect("transaction should be rolled back");
        }
    }
}
