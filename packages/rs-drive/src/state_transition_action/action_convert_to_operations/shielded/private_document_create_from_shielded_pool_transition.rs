use super::{insert_notes, insert_nullifiers, update_balance};
use crate::error::drive::DriveError;
use crate::error::Error;
use crate::state_transition_action::action_convert_to_operations::DriveHighLevelOperationConverter;
use crate::state_transition_action::shielded::private_document_create_from_shielded_pool::PrivateDocumentCreateFromShieldedPoolTransitionAction;
use crate::util::batch::drive_op_batch::PrivateDocumentOperationType;
use crate::util::batch::DriveOperation;
use dpp::block::epoch::Epoch;
use dpp::version::PlatformVersion;

impl DriveHighLevelOperationConverter for PrivateDocumentCreateFromShieldedPoolTransitionAction {
    /// The pool's operations, then the entries appended:
    ///
    /// - generation 0 (protocol version 15) appends to the one store a transition of version 0
    ///   names. An action of more than one target cannot reach it: a transition naming several
    ///   is version 1, which is not active before protocol version 16, whose table selects
    ///   generation 1. One that did is refused as a corrupted action;
    /// - generation 1 (protocol version 16) appends to every store the transition names, in
    ///   its order.
    fn into_high_level_drive_operations<'a>(
        self,
        _epoch: &Epoch,
        platform_version: &PlatformVersion,
    ) -> Result<Vec<DriveOperation<'a>>, Error> {
        let generation = platform_version
            .drive
            .methods
            .state_transitions
            .convert_to_high_level_operations
            .private_document_create_from_shielded_pool_transition;
        let PrivateDocumentCreateFromShieldedPoolTransitionAction::V0(v0) = self;
        match generation {
            0 if v0.targets.len() != 1 => {
                return Err(Error::Drive(DriveError::CorruptedCodeExecution(
                    "a private document create appending to more than one store reached the \
                     conversion of protocol version 15, which appends to one",
                )))
            }
            0 | 1 => {}
            version => {
                return Err(Error::Drive(DriveError::UnknownVersionMismatch {
                    method: "PrivateDocumentCreateFromShieldedPoolTransitionAction::into_high_level_drive_operations"
                        .to_string(),
                    known_versions: vec![0, 1],
                    received: version,
                }))
            }
        }

        let mut ops: Vec<DriveOperation<'a>> = Vec::new();

        // 1. The spent nullifiers, known not to exist after validation
        insert_nullifiers(&mut ops, &v0.notes);

        // 2. The change notes
        insert_notes(&mut ops, &v0.notes);

        // 3. The pool loses the fee, the whole value balance, to the fee pools
        let new_total_balance = v0
            .current_total_balance
            .checked_sub(v0.fee_amount)
            .ok_or_else(|| {
                Error::Drive(DriveError::CorruptedDriveState(
                    "shielded pool total balance underflow when subtracting the private \
                     document create fee"
                        .to_string(),
                ))
            })?;
        update_balance(&mut ops, new_total_balance);

        // 4. The entries, in order, one append for each store: the one store of generation 0,
        // every store the transition names in generation 1. The transformer read each store
        // and checked every entry takes its type's entry size, so no append can fail.
        for target in v0.targets {
            ops.push(DriveOperation::PrivateDocumentOperation(
                PrivateDocumentOperationType::AppendEntries {
                    contract: target.data_contract,
                    document_type_name: target.document_type_name,
                    bucket: target.bucket,
                    entries: target.entries,
                    chunk_power: target.store_chunk_power,
                },
            ));
        }

        Ok(ops)
    }
}

#[cfg(test)]
mod tests {
    use super::super::fee_floor_support;
    use super::*;
    use crate::drive::contract::DataContractFetchInfo;
    use crate::drive::document::private_document_store::PRIVATE_DOCUMENT_STORE_KEY;
    use crate::drive::{Drive, RootTree};
    use crate::state_transition_action::shielded::private_document_create_from_shielded_pool::v0::{
        PrivateDocumentCreateFromShieldedPoolTransitionActionV0,
        PrivateDocumentEntriesActionTarget,
    };
    use crate::state_transition_action::shielded::ShieldedActionNote;
    use crate::util::batch::drive_op_batch::ShieldedPoolOperationType;
    use crate::util::test_helpers::setup::setup_drive_with_initial_state_structure;
    use dpp::block::block_info::BlockInfo;
    use dpp::data_contract::accessors::v0::DataContractV0Getters;
    use dpp::data_contract::conversion::value::v0::DataContractValueConversionMethodsV0;
    use dpp::data_contract::document_type::definition::DocumentTypeDefinition;
    use dpp::data_contract::serialized_version::DataContractInSerializationFormat;
    use dpp::data_contract::DataContract;
    use dpp::platform_value::string_encoding::Encoding;
    use dpp::platform_value::Identifier;
    use dpp::shielded::{
        compute_private_document_create_from_shielded_pool_fee,
        compute_private_document_create_targets_fee,
    };
    use dpp::version::TryFromPlatformVersioned;
    use grovedb::TransactionArg;
    use grovedb_costs::OperationCost;
    use serde_json::json;
    use std::collections::BTreeMap;
    use std::sync::Arc;

    const CONTRACT_ID: [u8; 32] = [7; 32];

    fn note(i: u8) -> ShieldedActionNote {
        ShieldedActionNote {
            nullifier: [i; 32],
            cmx: [i.wrapping_add(100); 32],
            cv_net: [0x33; 32],
            encrypted_note: vec![0x44; 216],
        }
    }

    /// The contract holding the private `secret` type of `entry_size`-byte entries.
    fn contract(entry_size: u32) -> Arc<DataContractFetchInfo> {
        let contract = DataContract::from_value(
            dpp::platform_value::to_value(json!({
                "$formatVersion": "1",
                "id": Identifier::from(CONTRACT_ID).to_string(Encoding::Base58),
                "ownerId": Identifier::from([8; 32]).to_string(Encoding::Base58),
                "version": 1,
                "documentSchemas": {
                    "secret": {
                        "type": "object",
                        "private": { "entrySize": entry_size },
                        "documentsMutable": false,
                        "canBeDeleted": false,
                        "properties": {
                            "accountReference": {
                                "type": "integer", "minimum": 0, "maximum": 4294967295u64,
                                "position": 0
                            }
                        },
                        "additionalProperties": false
                    }
                }
            }))
            .expect("the contract converts"),
            true,
            PlatformVersion::latest(),
        )
        .expect("the contract registers");
        Arc::new(DataContractFetchInfo {
            contract,
            storage_flags: None,
            cost: OperationCost::default(),
            fee: None,
            parsed_under_protocol_version: PlatformVersion::latest().protocol_version,
        })
    }

    fn action(
        contract: Arc<DataContractFetchInfo>,
        store_chunk_power: u8,
        notes: Vec<ShieldedActionNote>,
        entries: Vec<Vec<u8>>,
        fee_amount: u64,
        current_total_balance: u64,
    ) -> PrivateDocumentCreateFromShieldedPoolTransitionAction {
        action_for(
            vec![target(contract, 0, store_chunk_power, entries)],
            notes,
            fee_amount,
            current_total_balance,
        )
    }

    /// The store `bucket` of the `secret` type of `contract`, taking `entries`.
    fn target(
        contract: Arc<DataContractFetchInfo>,
        bucket: u16,
        store_chunk_power: u8,
        entries: Vec<Vec<u8>>,
    ) -> PrivateDocumentEntriesActionTarget {
        PrivateDocumentEntriesActionTarget {
            data_contract: contract,
            document_type_name: "secret".to_string(),
            bucket,
            entries,
            store_chunk_power,
        }
    }

    fn action_for(
        targets: Vec<PrivateDocumentEntriesActionTarget>,
        notes: Vec<ShieldedActionNote>,
        fee_amount: u64,
        current_total_balance: u64,
    ) -> PrivateDocumentCreateFromShieldedPoolTransitionAction {
        PrivateDocumentCreateFromShieldedPoolTransitionAction::V0(
            PrivateDocumentCreateFromShieldedPoolTransitionActionV0 {
                targets,
                notes,
                anchor: [9; 32],
                fee_amount,
                current_total_balance,
            },
        )
    }

    fn ops(
        action: PrivateDocumentCreateFromShieldedPoolTransitionAction,
    ) -> Result<Vec<DriveOperation<'static>>, Error> {
        action.into_high_level_drive_operations(&Epoch::new(0).unwrap(), PlatformVersion::latest())
    }

    #[test]
    fn should_record_nullifiers_and_change_notes_lower_the_pool_and_append_the_entries_last() {
        let entries = vec![vec![1u8; 24], vec![2u8; 24]];
        let ops = ops(action(
            contract(24),
            11,
            vec![note(1), note(2)],
            entries.clone(),
            500,
            10_000,
        ))
        .expect("operations");
        // InsertNullifiers + 2 InsertNote + UpdateTotalBalance + AppendEntries
        assert_eq!(ops.len(), 5);
        assert!(matches!(
            &ops[0],
            DriveOperation::ShieldedPoolOperation(ShieldedPoolOperationType::InsertNullifiers { nullifiers })
                if nullifiers == &vec![[1u8; 32], [2u8; 32]]
        ));
        assert!(matches!(
            &ops[3],
            DriveOperation::ShieldedPoolOperation(ShieldedPoolOperationType::UpdateTotalBalance {
                new_total_balance: 9_500
            })
        ));
        match &ops[4] {
            DriveOperation::PrivateDocumentOperation(
                PrivateDocumentOperationType::AppendEntries {
                    contract,
                    document_type_name,
                    bucket,
                    entries: appended,
                    chunk_power,
                },
            ) => {
                assert_eq!(contract.contract.id().to_buffer(), CONTRACT_ID);
                assert_eq!(document_type_name, "secret");
                assert_eq!(*bucket, 0);
                assert_eq!(appended, &entries);
                assert_eq!(*chunk_power, 11);
            }
            other => panic!("expected AppendEntries, got {other:?}"),
        }
    }

    /// Generation 0, which protocol version 15 selects, appends to the one store a transition
    /// of version 0 names, with the operations generation 1 gives for one target, and refuses
    /// an action naming several stores: only a transition of version 1 names several, and
    /// protocol version 16 converts those with generation 1.
    #[test]
    fn should_append_to_one_store_in_generation_0_and_refuse_an_action_naming_several() {
        let v15 = PlatformVersion::get(15).expect("protocol version 15");
        let versions = |platform_version: &PlatformVersion| {
            platform_version
                .drive
                .methods
                .state_transitions
                .convert_to_high_level_operations
                .private_document_create_from_shielded_pool_transition
        };
        assert_eq!(versions(v15), 0);
        assert_eq!(versions(PlatformVersion::latest()), 1);
        let at = |action: PrivateDocumentCreateFromShieldedPoolTransitionAction,
                  platform_version: &PlatformVersion| {
            action.into_high_level_drive_operations(&Epoch::new(0).unwrap(), platform_version)
        };

        let one = || {
            action(
                contract(24),
                11,
                vec![note(1), note(2)],
                vec![vec![1u8; 24], vec![2u8; 24]],
                500,
                10_000,
            )
        };
        let in_generation_0 = at(one(), v15).expect("one store in generation 0");
        let in_generation_1 = at(one(), PlatformVersion::latest()).expect("one store");
        assert_eq!(
            format!("{in_generation_0:?}"),
            format!("{in_generation_1:?}")
        );

        let two = || {
            action_for(
                vec![
                    target(contract(24), 0, 11, vec![vec![1u8; 24]]),
                    target(contract(24), 1, 11, vec![vec![2u8; 24]]),
                ],
                vec![note(1), note(2)],
                500,
                10_000,
            )
        };
        assert!(at(two(), v15).is_err(), "several stores in generation 0");
        assert_eq!(
            at(two(), PlatformVersion::latest())
                .expect("several stores in generation 1")
                .len(),
            6
        );
    }

    #[test]
    fn should_refuse_a_fee_over_the_pool_total() {
        assert!(ops(action(
            contract(24),
            11,
            vec![note(1)],
            vec![vec![1u8; 24]],
            10_001,
            10_000
        ))
        .is_err());
    }

    /// A drive holding the contract with the private `secret` type of `entry_size`-byte entries,
    /// and the chunk power its store committed.
    fn drive_with_private_type(entry_size: u32) -> (Drive, Arc<DataContractFetchInfo>, u8) {
        let drive = setup_drive_with_initial_state_structure(None);
        let platform_version = PlatformVersion::latest();
        let contract = contract(entry_size);
        drive
            .apply_contract(
                &contract.contract,
                BlockInfo::default(),
                true,
                None,
                None,
                platform_version,
            )
            .expect("expected to register the contract");
        let chunk_power = drive
            .private_document_store_chunk_power_taking_entries(
                &CONTRACT_ID,
                "secret",
                entry_size,
                0,
                None,
                platform_version,
            )
            .expect("expected to read the store")
            .expect("the store takes the type's entries");
        (drive, contract, chunk_power)
    }

    fn store_count(drive: &Drive, transaction: TransactionArg) -> u64 {
        let type_path: [&[u8]; 4] = [
            &[RootTree::DataContractDocuments as u8],
            &CONTRACT_ID,
            &[1],
            b"secret",
        ];
        drive
            .grove
            .private_document_store_count(
                type_path.as_slice(),
                &[PRIVATE_DOCUMENT_STORE_KEY],
                transaction,
                &PlatformVersion::latest().drive.grove_version,
            )
            .unwrap()
            .expect("the store's count")
    }

    #[test]
    fn should_read_the_chunk_power_of_a_store_taking_the_entries_and_none_otherwise() {
        let (drive, _, chunk_power) = drive_with_private_type(4096);
        // 4096 + 16 bytes to an entry keeps 128 of them near the 1 MiB target.
        assert_eq!(chunk_power, 7);
        // The largest entry protocol version 16 admits, 16,384 + 16 bytes, keeps 32.
        assert_eq!(drive_with_private_type(16_384).2, 5);
        let platform_version = PlatformVersion::latest();
        for (type_name, entry_size) in [("secret", 4095), ("missing", 4096)] {
            assert_eq!(
                drive
                    .private_document_store_chunk_power_taking_entries(
                        &CONTRACT_ID,
                        type_name,
                        entry_size,
                        0,
                        None,
                        platform_version,
                    )
                    .expect("expected to read"),
                None,
                "{type_name} with entries of {entry_size} bytes"
            );
        }
    }

    /// The fixed fee of a private document create, which the pool pays, covers what its
    /// operations meter, and its entries' storage share covers the entries' metered storage, so
    /// the pool-paid split (`storage = min(metered storage, fee)`) never zeroes the proposer's
    /// share. Checked for an entry size at every chunk power a store can take (11 down to 5),
    /// up to the largest entry the latest protocol version admits, for one entry and for the
    /// most a transition carries, over appends that cross a chunk's
    /// compaction. Every batch is estimated before it is applied: the estimate succeeds, with the
    /// store described at its committed chunk power, and the entries' estimate covers what their
    /// append meters.
    #[test]
    fn should_charge_a_fixed_fee_covering_the_metered_cost_at_every_chunk_power() {
        let platform_version = PlatformVersion::latest();
        let storage = &platform_version.fee_version.storage;
        let private_document = &platform_version.fee_version.private_document;
        let per_byte =
            storage.storage_disk_usage_credit_per_byte + storage.storage_processing_credit_per_byte;
        let max_entries = platform_version
            .system_limits
            .max_private_document_entries_per_transition
            .expect("protocol version 15 admits private document creates")
            as usize;
        let max_entry_size = platform_version
            .system_limits
            .max_private_document_entry_size
            .expect("protocol version 15 admits private document types");
        let mut nonce = 0u8;
        let mut note_index = 0u32;
        for entry_size in [1u32, 200, 400, 585, 1500, 3000, 4096, 8192, max_entry_size] {
            let (drive, contract, chunk_power) = drive_with_private_type(entry_size);
            let transaction = drive.grove.start_transaction();
            let entry_storage_allowance =
                (entry_size as u64 + private_document.entry_overhead_bytes) * per_byte;
            // 134 appends: at entry size 4096 (chunk power 7, 128 entries to a chunk) they cross a
            // chunk's compaction. GroveDB charges every append of a store the same, the
            // compacting one included, so the smaller sizes' appends meter what any of theirs
            // does.
            let mut appended = 0u64;
            for entry_count in [1, max_entries, max_entries, max_entries, max_entries, 1, 1] {
                nonce = nonce.wrapping_add(1);
                // Distinct entries, as basic structure requires.
                let entries: Vec<Vec<u8>> = (0..entry_count)
                    .map(|i| {
                        let mut entry = vec![nonce; entry_size as usize];
                        entry[0] = i as u8;
                        entry
                    })
                    .collect();
                let fee = compute_private_document_create_from_shielded_pool_fee(
                    2,
                    entry_count,
                    entry_size,
                    platform_version,
                )
                .expect("fee");
                note_index += 2;
                let transition_operations = || {
                    ops(action(
                        contract.clone(),
                        chunk_power,
                        vec![
                            fee_floor_support::note(note_index),
                            fee_floor_support::note(note_index + 1),
                        ],
                        entries.clone(),
                        fee,
                        u64::MAX / 2,
                    ))
                    .expect("operations")
                };
                let apply = |operations, apply| {
                    drive.apply_drive_operations(
                        operations,
                        apply,
                        &BlockInfo::default(),
                        Some(&transaction),
                        platform_version,
                    )
                };
                apply(transition_operations(), false).unwrap_or_else(|e| {
                    panic!("entry size {entry_size}: the transition must estimate: {e}")
                });
                let metered = apply(transition_operations(), true).expect("apply");
                assert!(
                    fee >= metered.total_base_fee(),
                    "entry size {entry_size}, {entry_count} entries: fixed fee {fee} must cover \
                     the metered {}",
                    metered.total_base_fee()
                );
                // The entries alone, estimated and then metered on their own append.
                let entries_operations = || {
                    vec![DriveOperation::PrivateDocumentOperation(
                        PrivateDocumentOperationType::AppendEntries {
                            contract: contract.clone(),
                            document_type_name: "secret".to_string(),
                            bucket: 0,
                            entries: entries.clone(),
                            chunk_power,
                        },
                    )]
                };
                let entries_estimated = apply(entries_operations(), false).unwrap_or_else(|e| {
                    panic!("entry size {entry_size}: the entries must estimate: {e}")
                });
                let entries_metered = apply(entries_operations(), true).expect("apply the entries");
                assert!(
                    entries_estimated.storage_fee >= entries_metered.storage_fee
                        && entries_estimated.total_base_fee() >= entries_metered.total_base_fee(),
                    "entry size {entry_size}, {entry_count} entries: the estimate {entries_estimated:?} \
                     must cover the metered {entries_metered:?}"
                );
                assert!(
                    entry_count as u64 * entry_storage_allowance >= entries_metered.storage_fee,
                    "entry size {entry_size}, {entry_count} entries: the entries' storage \
                     allowance {} must cover their metered storage {}",
                    entry_count as u64 * entry_storage_allowance,
                    entries_metered.storage_fee
                );
                appended += 2 * entry_count as u64;
            }
            assert_eq!(store_count(&drive, Some(&transaction)), appended);
        }
    }

    /// The contract holding the private `secret` type of `entry_size`-byte entries spread over
    /// `buckets`, as typed definitions, the form that declares buckets (protocol version 16).
    fn contract_in_buckets(entry_size: u32, buckets: u16) -> Arc<DataContractFetchInfo> {
        contract_in_buckets_with_id(CONTRACT_ID, entry_size, buckets)
    }

    /// [`contract_in_buckets`] under the id `contract_id`.
    fn contract_in_buckets_with_id(
        contract_id: [u8; 32],
        entry_size: u32,
        buckets: u16,
    ) -> Arc<DataContractFetchInfo> {
        let platform_version = PlatformVersion::latest();
        let contract = DataContract::from_value(
            dpp::platform_value::to_value(json!({
                "$formatVersion": "1",
                "id": Identifier::from(contract_id).to_string(Encoding::Base58),
                "ownerId": Identifier::from([8; 32]).to_string(Encoding::Base58),
                "version": 1,
                "documentSchemas": {
                    "secret": {
                        "type": "object",
                        "private": { "entrySize": entry_size },
                        "documentsMutable": false,
                        "canBeDeleted": false,
                        "properties": {
                            "accountReference": { "type": "u32", "position": 0 }
                        },
                        "additionalProperties": false
                    }
                }
            }))
            .expect("the contract converts"),
            true,
            platform_version,
        )
        .expect("the contract registers");
        let mut definitions = DataContractInSerializationFormat::try_from_platform_versioned(
            contract,
            platform_version,
        )
        .expect("the contract serializes")
        .try_as_definitions(platform_version)
        .expect("the schemas read as definitions");
        match definitions.document_definitions.get_mut("secret") {
            Some(DocumentTypeDefinition::V0(secret)) => {
                secret.private.as_mut().expect("private").buckets = Some(buckets)
            }
            other => panic!("expected the secret type's definition, got {other:?}"),
        }
        let contract = DataContract::try_from_platform_versioned(
            DataContractInSerializationFormat::V3(definitions),
            true,
            &mut vec![],
            platform_version,
        )
        .expect("the contract registers");
        Arc::new(DataContractFetchInfo {
            contract,
            storage_flags: None,
            cost: OperationCost::default(),
            fee: None,
            parsed_under_protocol_version: platform_version.protocol_version,
        })
    }

    /// The fixed fee of a private document create covers what its operations meter when it
    /// appends to the last of the most buckets a type may declare, whose store is the deepest
    /// under the type's tree, as it does for a type without buckets; every batch is estimated
    /// first, and the entries' estimate covers what they meter.
    #[test]
    fn should_charge_a_fixed_fee_covering_the_metered_cost_in_the_last_of_256_buckets() {
        let platform_version = PlatformVersion::latest();
        let buckets = platform_version
            .system_limits
            .max_private_document_buckets
            .expect("protocol version 16 admits buckets");
        let last = buckets - 1;
        let entry_size = 585u32;
        let max_entries = platform_version
            .system_limits
            .max_private_document_entries_per_transition
            .expect("protocol version 15 admits private document creates")
            as usize;
        let drive = setup_drive_with_initial_state_structure(None);
        let contract = contract_in_buckets(entry_size, buckets);
        drive
            .apply_contract(
                &contract.contract,
                BlockInfo::default(),
                true,
                None,
                None,
                platform_version,
            )
            .expect("expected to register the contract");
        let chunk_power = drive
            .private_document_store_chunk_power_taking_entries(
                &CONTRACT_ID,
                "secret",
                entry_size,
                last,
                None,
                platform_version,
            )
            .expect("expected to read the store")
            .expect("the last bucket's store takes the type's entries");
        let transaction = drive.grove.start_transaction();
        let mut note_index = 0u32;
        for (round, entry_count) in [1, max_entries, 1].into_iter().enumerate() {
            let entries: Vec<Vec<u8>> = (0..entry_count)
                .map(|i| {
                    let mut entry = vec![round as u8; entry_size as usize];
                    entry[0] = i as u8;
                    entry
                })
                .collect();
            let fee = compute_private_document_create_from_shielded_pool_fee(
                2,
                entry_count,
                entry_size,
                platform_version,
            )
            .expect("fee");
            note_index += 2;
            let transition_operations = || {
                let mut action = action(
                    contract.clone(),
                    chunk_power,
                    vec![
                        fee_floor_support::note(note_index),
                        fee_floor_support::note(note_index + 1),
                    ],
                    entries.clone(),
                    fee,
                    u64::MAX / 2,
                );
                let PrivateDocumentCreateFromShieldedPoolTransitionAction::V0(v0) = &mut action;
                v0.targets[0].bucket = last;
                ops(action).expect("operations")
            };
            let apply = |operations, apply| {
                drive.apply_drive_operations(
                    operations,
                    apply,
                    &BlockInfo::default(),
                    Some(&transaction),
                    platform_version,
                )
            };
            apply(transition_operations(), false)
                .unwrap_or_else(|e| panic!("round {round}: the transition must estimate: {e}"));
            let metered = apply(transition_operations(), true).expect("apply");
            assert!(
                fee >= metered.total_base_fee(),
                "round {round}, {entry_count} entries: fixed fee {fee} must cover the metered {}",
                metered.total_base_fee()
            );
        }
        let page = drive
            .fetch_private_document_entries(
                CONTRACT_ID,
                contract
                    .contract
                    .document_type_for_name("secret")
                    .expect("secret"),
                last,
                0,
                Some(&transaction),
                platform_version,
            )
            .expect("expected to read the last bucket");
        assert_eq!(page.total_count, (max_entries + 2) as u64);
    }

    /// The most targets one transition may name.
    fn max_targets() -> usize {
        PlatformVersion::latest()
            .system_limits
            .max_private_document_targets_per_transition
            .expect("protocol version 16 admits several targets") as usize
    }

    /// Appends to every one of `stores` in one transition, each a contract of
    /// [`contract_in_buckets_with_id`], its entry size and a bucket, with one entry each and
    /// then with the most entries a transition carries shared between them. The operations must
    /// append to each in the transition's order, after the pool's, and the fee for the bundle
    /// and each target's entries must cover what the whole batch meters.
    fn append_to_every_store_for_a_covering_fee(stores: &[(Arc<DataContractFetchInfo>, u32, u16)]) {
        let platform_version = PlatformVersion::latest();
        let max_entries = platform_version
            .system_limits
            .max_private_document_entries_per_transition
            .expect("protocol version 15 admits private document creates")
            as usize;
        let drive = setup_drive_with_initial_state_structure(None);
        let contracts: BTreeMap<Identifier, &Arc<DataContractFetchInfo>> = stores
            .iter()
            .map(|(contract, _, _)| (contract.contract.id(), contract))
            .collect();
        for contract in contracts.values() {
            drive
                .apply_contract(
                    &contract.contract,
                    BlockInfo::default(),
                    true,
                    None,
                    None,
                    platform_version,
                )
                .expect("expected to register the contract");
        }
        let chunk_powers: Vec<u8> = stores
            .iter()
            .map(|(contract, entry_size, bucket)| {
                drive
                    .private_document_store_chunk_power_taking_entries(
                        &contract.contract.id().to_buffer(),
                        "secret",
                        *entry_size,
                        *bucket,
                        None,
                        platform_version,
                    )
                    .expect("expected to read the store")
                    .expect("the store takes the type's entries")
            })
            .collect();
        let sizes: Vec<u32> = stores
            .iter()
            .map(|(_, entry_size, _)| *entry_size)
            .collect();
        let transaction = drive.grove.start_transaction();
        let mut note_index = 1_000u32;
        let mut appended = 0u64;
        for (round, entries_per_target) in [1, max_entries / stores.len()].into_iter().enumerate() {
            let targets: Vec<PrivateDocumentEntriesActionTarget> = stores
                .iter()
                .zip(&chunk_powers)
                .map(|((contract, entry_size, bucket), chunk_power)| {
                    let entries = (0..entries_per_target)
                        .map(|i| {
                            let mut entry = vec![round as u8; *entry_size as usize];
                            entry[0] = i as u8;
                            entry
                        })
                        .collect();
                    target(contract.clone(), *bucket, *chunk_power, entries)
                })
                .collect();
            let priced: Vec<(usize, u32)> = sizes
                .iter()
                .map(|entry_size| (entries_per_target, *entry_size))
                .collect();
            let fee = compute_private_document_create_targets_fee(2, &priced, platform_version)
                .expect("fee");
            note_index += 2;
            let transition_operations = || {
                ops(action_for(
                    targets.clone(),
                    vec![
                        fee_floor_support::note(note_index),
                        fee_floor_support::note(note_index + 1),
                    ],
                    fee,
                    u64::MAX / 2,
                ))
                .expect("operations")
            };
            // InsertNullifiers + 2 InsertNote + UpdateTotalBalance, then one append per target
            let operations = transition_operations();
            assert_eq!(operations.len(), 4 + stores.len());
            for (operation, (contract, _, bucket)) in operations[4..].iter().zip(stores) {
                assert!(
                    matches!(
                        operation,
                        DriveOperation::PrivateDocumentOperation(
                            PrivateDocumentOperationType::AppendEntries {
                                contract: appended_to,
                                bucket: appended_in,
                                ..
                            }
                        ) if appended_to.contract.id() == contract.contract.id()
                            && appended_in == bucket
                    ),
                    "entry sizes {sizes:?}, round {round}: appends follow the transition's order"
                );
            }
            let apply = |operations, apply| {
                drive.apply_drive_operations(
                    operations,
                    apply,
                    &BlockInfo::default(),
                    Some(&transaction),
                    platform_version,
                )
            };
            apply(transition_operations(), false).unwrap_or_else(|e| {
                panic!("entry sizes {sizes:?}, round {round}: the transition must estimate: {e}")
            });
            let metered = apply(transition_operations(), true).expect("apply");
            assert!(
                fee >= metered.total_base_fee(),
                "entry sizes {sizes:?}, {entries_per_target} entries to each target: fixed fee \
                 {fee} must cover the metered {}",
                metered.total_base_fee()
            );
            appended += entries_per_target as u64;
        }
        for (contract, entry_size, bucket) in stores {
            let page = drive
                .fetch_private_document_entries(
                    contract.contract.id().to_buffer(),
                    contract
                        .contract
                        .document_type_for_name("secret")
                        .expect("secret"),
                    *bucket,
                    0,
                    Some(&transaction),
                    platform_version,
                )
                .expect("expected to read the bucket");
            assert_eq!(
                page.total_count, appended,
                "bucket {bucket} of entries of {entry_size} bytes"
            );
        }
    }

    /// One transition appends to the most targets it may name, spread over the first, a middle
    /// and the last bucket of one type, from the smallest entry a type may take to the largest.
    #[test]
    fn should_append_to_every_target_and_charge_a_fee_covering_the_metered_cost() {
        let limits = &PlatformVersion::latest().system_limits;
        let buckets = limits
            .max_private_document_buckets
            .expect("protocol version 16 admits buckets");
        let max_entry_size = limits
            .max_private_document_entry_size
            .expect("protocol version 15 admits private document types");
        let target_buckets = [0, 1, buckets / 2, buckets - 1];
        assert_eq!(target_buckets.len(), max_targets());
        for entry_size in [1u32, 585, 4096, max_entry_size] {
            let contract = contract_in_buckets(entry_size, buckets);
            append_to_every_store_for_a_covering_fee(
                &target_buckets.map(|bucket| (contract.clone(), entry_size, bucket)),
            );
        }
    }

    /// The same for targets that share nothing: each a type of another contract, whose entries
    /// are of another size.
    #[test]
    fn should_charge_a_fee_covering_targets_of_different_contracts_and_entry_sizes() {
        let limits = &PlatformVersion::latest().system_limits;
        let buckets = limits
            .max_private_document_buckets
            .expect("protocol version 16 admits buckets");
        let max_entry_size = limits
            .max_private_document_entry_size
            .expect("protocol version 15 admits private document types");
        let stores = [
            ([10u8; 32], 1u32, 0u16),
            ([11u8; 32], 585, buckets - 1),
            ([12u8; 32], 4096, buckets / 2),
            ([13u8; 32], max_entry_size, 1),
        ]
        .map(|(contract_id, entry_size, bucket)| {
            (
                contract_in_buckets_with_id(contract_id, entry_size, buckets),
                entry_size,
                bucket,
            )
        });
        assert_eq!(stores.len(), max_targets());
        append_to_every_store_for_a_covering_fee(&stores);
    }

    /// Basic structure refuses two identical entries in one transition, but the store takes
    /// them: from protocol version 15, GroveDB V5 applies repeated appends of the same value to
    /// one store in one batch, which earlier GroveDB versions refuse as the same operation twice.
    #[test]
    fn should_append_two_identical_entries_in_one_batch() {
        let platform_version = PlatformVersion::latest();
        let (drive, contract, chunk_power) = drive_with_private_type(24);
        drive
            .apply_drive_operations(
                vec![DriveOperation::PrivateDocumentOperation(
                    PrivateDocumentOperationType::AppendEntries {
                        contract,
                        document_type_name: "secret".to_string(),
                        bucket: 0,
                        entries: vec![vec![5u8; 24], vec![5u8; 24]],
                        chunk_power,
                    },
                )],
                true,
                &BlockInfo::default(),
                None,
                platform_version,
            )
            .expect("expected to append both entries");
        assert_eq!(store_count(&drive, None), 2);
    }
}
