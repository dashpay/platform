use crate::drive::contract::paths::{contract_keeping_history_root_path, contract_root_path};
use crate::drive::{Drive, RootTree};
use crate::error::drive::DriveError;
use crate::error::Error;
use crate::util::grove_operations::DirectQueryType;
use dpp::data_contract::serialized_version::StoredContractAsDefinitions;
use dpp::data_contract::DataContract;
use dpp::data_contracts::SystemDataContract;
use dpp::version::PlatformVersion;
use grovedb::reference_path::ReferencePathType;
use grovedb::{Element, ElementFlags, Transaction};
use grovedb_path::SubtreePath;

/// How many contract ids the walk reads at a time: it stops within a read once the contracts
/// it has read count for the bytes it may read, so a read is no larger than it has to be.
const CONTRACT_IDS_PER_READ: u16 = 1024;

/// The system contracts of protocol version 16, which the walk reads before any other
/// contract. The list is the one of the version the walk runs at, written out: a system
/// contract a later version adds is not one this walk gives precedence to, so a node that
/// runs the first block of protocol version 16 again, on later software, reads the contracts
/// in the order every node read them in.
const SYSTEM_CONTRACTS_REWRITTEN_FIRST: [SystemDataContract; 13] = [
    SystemDataContract::Withdrawals,
    SystemDataContract::MasternodeRewards,
    SystemDataContract::FeatureFlags,
    SystemDataContract::DPNS,
    SystemDataContract::Dashpay,
    SystemDataContract::WalletUtils,
    SystemDataContract::TokenHistory,
    SystemDataContract::KeywordSearch,
    SystemDataContract::DocumentHistory,
    SystemDataContract::AppConnect,
    SystemDataContract::ModerationCharters,
    SystemDataContract::DecisionProposals,
    SystemDataContract::TokenMarket,
];

/// The key, under the history of a contract keeping it, of the reference to its latest
/// revision.
const CONTRACT_LATEST_REVISION_KEY: [u8; 1] = [0];

/// What [`Drive::rewrite_contracts_as_definitions`] made of the contracts in state.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ContractsRewrittenAsDefinitions {
    /// The contracts the walk read: every contract in state, unless it stopped at the
    /// budget.
    pub contracts: usize,
    /// Whether the walk stopped at the bytes it may read
    /// (`max_contract_bytes_read_by_definitions_rewrite`), leaving the contracts after that
    /// in the bytes they are stored in.
    pub stopped_at_the_budget: bool,
    /// The stored contracts rewritten to their typed definitions: at most one for each
    /// contract, the latest revision of a contract keeping its history.
    pub rewritten: usize,
    /// The stored contracts that were stored as typed definitions already.
    pub already_definitions: usize,
    /// The bytes the rewritten contracts were stored in before.
    pub bytes_before: u64,
    /// The bytes the rewritten contracts are stored in now.
    pub bytes_after: u64,
    /// How many stored contracts were left in the bytes they were stored in.
    pub kept: usize,
    /// The first of them, with why: at most [`KEPT_CONTRACTS_REPORTED`]. Each one kept is
    /// logged as it is met, so the walk holds no more than these however many it keeps.
    pub first_kept: Vec<ContractKeptInState>,
}

/// How many of the stored contracts it kept [`Drive::rewrite_contracts_as_definitions`]
/// reports with their reason.
pub const KEPT_CONTRACTS_REPORTED: usize = 32;

/// A stored contract [`Drive::rewrite_contracts_as_definitions`] left as it was.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ContractKeptInState {
    /// The contract's id.
    pub contract_id: [u8; 32],
    /// The key of the contract's latest revision under its history, `None` for a contract
    /// that keeps none.
    pub revision_key: Option<Vec<u8>>,
    /// Why it was left as stored.
    pub reason: String,
}

impl Drive {
    /// Rewrites every contract in state that is stored with its JSON schemas (format
    /// versions 0 to 2) to its typed definitions alone (format version 3). Of a contract
    /// keeping its history, the latest revision, which is the contract a node and a client
    /// read, is rewritten; the revisions before it stay in the bytes they are stored in.
    ///
    /// Runs once, on the first block of protocol version 16: from that version a contract
    /// registered or updated is stored as its definitions, and this brings the contracts
    /// stored before it to the same form.
    ///
    /// The walk reads the system contracts first, then every other contract in the order of
    /// its id, and stops once the contracts it has read count for the bytes it may read
    /// (`max_contract_bytes_read_by_definitions_rewrite`, each contract counted as its stored
    /// size and at least `min_contract_bytes_counted_by_definitions_rewrite`). The contracts
    /// after that stay in the bytes they are stored in. The count is of stored bytes, which
    /// every node holds alike, so every node stops at the same contract.
    ///
    /// The walk reads one stored contract for each contract and writes at most one, so the
    /// work of the block grows with the number of contracts in state and not with the
    /// revisions they keep: a contract's history has no length limit. For a contract keeping
    /// its history that is three reads (its element, the reference, the revision the
    /// reference names) and at most two writes (the revision and the reference). An earlier
    /// revision is read by the history query and its proof alone, never while a block is
    /// executed, and is read from its schemas as it was before this version, as a contract
    /// the walk leaves is.
    ///
    /// DPP decides what a stored contract is rewritten to
    /// ([`DataContract::stored_bytes_as_definitions`]): only a contract whose definitions
    /// give a node, and a client reading a proof, the contract its stored bytes give is
    /// rewritten. Any other is left in the bytes it is stored in and read from its schemas
    /// as before, and listed in what this returns. Nothing a stored contract holds fails the
    /// walk: an error here is one of reading or writing state.
    ///
    /// A rewritten contract keeps its element flags, and no fee is charged or refunded for
    /// the difference in bytes. Definitions take about half the bytes of the schemas they
    /// replace, and one byte more only for a contract that declares next to nothing (no
    /// document type, and `$defs` that are empty). The flags of such a contract then account
    /// for one byte less than it holds: a later change of the element reads the bytes the
    /// flags do not list as its base epoch's, so nothing fails on it. The reference to the
    /// latest revision of a contract keeping its history is written again after that
    /// revision, as it is stored, so that it follows the rewritten one.
    ///
    /// Rewriting a contract stored as definitions is a no-op, so the walk is safe to repeat.
    /// It ends by clearing the contract cache, the rewritten contracts marked as modified in
    /// the block, so every reader reloads them.
    pub fn rewrite_contracts_as_definitions(
        &self,
        transaction: &Transaction,
        platform_version: &PlatformVersion,
    ) -> Result<ContractsRewrittenAsDefinitions, Error> {
        let limits = &platform_version.system_limits;
        let (Some(budget), Some(counted_at_least)) = (
            limits.max_contract_bytes_read_by_definitions_rewrite,
            limits.min_contract_bytes_counted_by_definitions_rewrite,
        ) else {
            return Err(Error::Drive(DriveError::CorruptedCodeExecution(
                "the protocol version that rewrites contracts as definitions sets the bytes \
                 the rewrite may read",
            )));
        };
        let counted_at_least = u64::from(counted_at_least);
        let mut outcome = ContractsRewrittenAsDefinitions::default();
        let mut bytes_counted: u64 = 0;

        // The system contracts first, whatever their ids: they are rewritten on every chain,
        // as a chain born at this version stores them
        let system_contract_ids: Vec<[u8; 32]> = SYSTEM_CONTRACTS_REWRITTEN_FIRST
            .iter()
            .map(|system_contract| system_contract.id().to_buffer())
            .collect();
        let contracts_root = [Into::<&[u8; 1]>::into(RootTree::DataContractDocuments) as &[u8]];
        for contract_id in &system_contract_ids {
            // A system contract a network does not hold is not in state
            if !self.grove_has_raw(
                SubtreePath::from(contracts_root.as_slice()),
                contract_id,
                DirectQueryType::StatefulDirectQuery,
                Some(transaction),
                &mut vec![],
                &platform_version.drive,
            )? {
                continue;
            }
            let bytes_read = self.rewrite_contract_as_definitions(
                contract_id,
                &mut outcome,
                transaction,
                platform_version,
            )?;
            outcome.contracts += 1;
            bytes_counted = bytes_counted.saturating_add(bytes_read.max(counted_at_least));
        }

        // Then every other contract, in the order of its id, until the contracts read count
        // for the budget. The count is of stored bytes, which every node holds alike, so
        // every node stops at the same contract
        let mut start_at = None;
        'walk: loop {
            let page = self.fetch_contract_ids(
                start_at,
                CONTRACT_IDS_PER_READ,
                Some(transaction),
                platform_version,
            )?;
            for contract_id in &page {
                if system_contract_ids.contains(contract_id) {
                    continue;
                }
                if bytes_counted >= budget {
                    outcome.stopped_at_the_budget = true;
                    break 'walk;
                }
                let bytes_read = self.rewrite_contract_as_definitions(
                    contract_id,
                    &mut outcome,
                    transaction,
                    platform_version,
                )?;
                outcome.contracts += 1;
                bytes_counted = bytes_counted.saturating_add(bytes_read.max(counted_at_least));
            }
            match page.last() {
                Some(last_id) if page.len() == usize::from(CONTRACT_IDS_PER_READ) => {
                    start_at = Some((*last_id, false));
                }
                _ => break,
            }
        }

        // As the rewrite of protocol version 12 does: every reader reloads the contracts from
        // state, and the mark each rewritten contract got keeps a transactional read from
        // falling back to a copy a concurrent query puts back into the global cache
        self.cache.data_contracts.clear();

        tracing::info!(
            contracts = outcome.contracts,
            rewritten = outcome.rewritten,
            already_definitions = outcome.already_definitions,
            kept = outcome.kept,
            bytes_before = outcome.bytes_before,
            bytes_after = outcome.bytes_after,
            stopped_at_the_budget = outcome.stopped_at_the_budget,
            "rewrote the contracts in state to their typed definitions"
        );

        Ok(outcome)
    }

    /// Rewrites the stored contract `contract_id`, or its latest revision, and returns the
    /// stored bytes it read of it.
    fn rewrite_contract_as_definitions(
        &self,
        contract_id: &[u8; 32],
        outcome: &mut ContractsRewrittenAsDefinitions,
        transaction: &Transaction,
        platform_version: &PlatformVersion,
    ) -> Result<u64, Error> {
        let drive_version = &platform_version.drive;
        let contract_path = contract_root_path(contract_id.as_slice());
        let stored = self.grove_get_raw(
            (&contract_path).into(),
            &[0],
            DirectQueryType::StatefulDirectQuery,
            Some(transaction),
            &mut vec![],
            drive_version,
        )?;
        let bytes_read = match stored {
            // A contract without history: the one item at `[64, id] / 0`
            Some(Element::Item(bytes, flags)) => {
                let path: Vec<Vec<u8>> = contract_path.iter().map(|part| part.to_vec()).collect();
                self.rewrite_stored_contract_as_definitions(
                    &bytes,
                    flags,
                    &path,
                    &[0],
                    contract_id,
                    None,
                    outcome,
                    transaction,
                    platform_version,
                )?;
                bytes.len() as u64
            }
            // A contract keeping its history: under `[64, id, 0]`, one item for each
            // revision, keyed by its time, and at key 0 a reference to the latest
            Some(Element::Tree(..)) => {
                let history_path: Vec<Vec<u8>> =
                    contract_keeping_history_root_path(contract_id.as_slice())
                        .iter()
                        .map(|part| part.to_vec())
                        .collect();
                let history: Vec<&[u8]> = history_path.iter().map(Vec::as_slice).collect();
                // The reference is read by its key, which gives the element as it is stored:
                // a query over the history gives a reference with its path resolved, which
                // takes more bytes
                let latest_reference = self.grove_get_raw_optional(
                    SubtreePath::from(history.as_slice()),
                    &CONTRACT_LATEST_REVISION_KEY,
                    DirectQueryType::StatefulDirectQuery,
                    Some(transaction),
                    &mut vec![],
                    drive_version,
                )?;
                // The latest revision alone, found by the reference a contract's history is
                // written with: the revisions before it are not read, so a history costs
                // the walk the same however long it is
                let Some(Element::Reference(ReferencePathType::SiblingReference(latest_key), ..)) =
                    &latest_reference
                else {
                    return Err(Error::Drive(DriveError::CorruptedDriveState(format!(
                        "no reference to the latest revision in the history of contract {}",
                        hex::encode(contract_id)
                    ))));
                };
                let latest_revision = self.grove_get_raw_optional(
                    SubtreePath::from(history.as_slice()),
                    latest_key,
                    DirectQueryType::StatefulDirectQuery,
                    Some(transaction),
                    &mut vec![],
                    drive_version,
                )?;
                let Some(Element::Item(bytes, flags)) = latest_revision else {
                    return Err(Error::Drive(DriveError::CorruptedDriveState(format!(
                        "no latest revision in the history of contract {} at key {}",
                        hex::encode(contract_id),
                        hex::encode(latest_key)
                    ))));
                };
                let rewrote_the_latest_revision = self.rewrite_stored_contract_as_definitions(
                    &bytes,
                    flags,
                    &history_path,
                    latest_key,
                    contract_id,
                    Some(latest_key),
                    outcome,
                    transaction,
                    platform_version,
                )?;
                // A reference commits to the value it refers to, so the reference to the
                // latest revision is written again, as it is stored, once that revision
                // changed
                if rewrote_the_latest_revision {
                    if let Some(reference) = latest_reference {
                        self.grove_insert(
                            SubtreePath::from(history.as_slice()),
                            &CONTRACT_LATEST_REVISION_KEY,
                            reference,
                            Some(transaction),
                            None,
                            &mut vec![],
                            drive_version,
                        )?;
                    }
                }
                bytes.len() as u64
            }
            _ => {
                return Err(Error::Drive(DriveError::CorruptedDriveState(format!(
                    "no contract element at the contract root of {}",
                    hex::encode(contract_id)
                ))));
            }
        };
        Ok(bytes_read)
    }

    /// Rewrites the stored contract `stored` at `key` under `path`, when it is rewritten, and
    /// returns whether it was.
    #[allow(clippy::too_many_arguments)]
    fn rewrite_stored_contract_as_definitions(
        &self,
        stored: &[u8],
        element_flags: Option<ElementFlags>,
        path: &[Vec<u8>],
        key: &[u8],
        contract_id: &[u8; 32],
        revision_key: Option<&[u8]>,
        outcome: &mut ContractsRewrittenAsDefinitions,
        transaction: &Transaction,
        platform_version: &PlatformVersion,
    ) -> Result<bool, Error> {
        let mut keep = |reason: String| {
            tracing::warn!(
                contract_id = hex::encode(contract_id),
                revision_key = revision_key.map(hex::encode),
                reason,
                "left a stored contract with its schemas"
            );
            outcome.kept += 1;
            if outcome.first_kept.len() < KEPT_CONTRACTS_REPORTED {
                outcome.first_kept.push(ContractKeptInState {
                    contract_id: *contract_id,
                    revision_key: revision_key.map(<[u8]>::to_vec),
                    reason,
                });
            }
        };
        let definitions = match DataContract::stored_bytes_as_definitions(stored, platform_version)?
        {
            StoredContractAsDefinitions::AlreadyDefinitions => {
                outcome.already_definitions += 1;
                return Ok(false);
            }
            StoredContractAsDefinitions::Kept(kept) => {
                keep(kept.to_string());
                return Ok(false);
            }
            StoredContractAsDefinitions::Rewritten(definitions) => definitions,
        };

        outcome.rewritten += 1;
        outcome.bytes_before += stored.len() as u64;
        outcome.bytes_after += definitions.len() as u64;
        let path: Vec<&[u8]> = path.iter().map(Vec::as_slice).collect();
        self.grove_insert(
            SubtreePath::from(path.as_slice()),
            key,
            Element::Item(definitions, element_flags),
            Some(transaction),
            None,
            &mut vec![],
            &platform_version.drive,
        )?;
        self.cache
            .data_contracts
            .mark_modified_in_block(*contract_id);
        Ok(true)
    }
}

#[cfg(test)]
mod tests {
    use super::{ContractsRewrittenAsDefinitions, KEPT_CONTRACTS_REPORTED};
    use crate::drive::contract::paths::{contract_keeping_history_root_path, contract_root_path};
    use crate::drive::Drive;
    use crate::query::QueryResultType;
    use crate::util::grove_operations::DirectQueryType;
    use crate::util::storage_flags::StorageFlags;
    use crate::util::test_helpers::setup::setup_drive_with_initial_state_structure;
    use dpp::block::block_info::BlockInfo;
    use dpp::block::epoch::Epoch;
    use dpp::data_contract::accessors::v0::{DataContractV0Getters, DataContractV0Setters};
    use dpp::data_contract::accessors::v1::DataContractV1Setters;
    use dpp::data_contract::associated_token::token_configuration::v0::TokenConfigurationV0;
    use dpp::data_contract::associated_token::token_configuration::TokenConfiguration;
    use dpp::data_contract::config::v0::DataContractConfigSettersV0;
    use dpp::data_contract::schema::DataContractSchemaMethodsV0;
    use dpp::data_contract::serialized_version::DataContractInSerializationFormat;
    use dpp::data_contract::DataContract;
    use dpp::platform_value::{Identifier, Value};
    use dpp::tests::fixtures::get_data_contract_fixture;
    use dpp::version::PlatformVersion;
    use grovedb::{Element, ElementFlags, PathQuery, Query, SizedQuery};
    use platform_version::TryFromPlatformVersioned;
    use std::borrow::Cow;
    use std::collections::BTreeMap;

    /// The last protocol version that stores a contract with its schemas alone.
    const SCHEMAS_VERSION: u32 = 14;

    /// The protocol version that stores a contract with its schemas and its compiled document
    /// types.
    const COMPILED_VERSION: u32 = 15;

    /// A stored contract: its key under the contract's history (empty for a contract that
    /// keeps none), its bytes and its element flags.
    type StoredItem = (Vec<u8>, Vec<u8>, Option<ElementFlags>);

    fn version(protocol_version: u32) -> &'static PlatformVersion {
        PlatformVersion::get(protocol_version).expect("expected the protocol version")
    }

    fn root_hash(drive: &Drive) -> [u8; 32] {
        drive
            .grove
            .root_hash(None, &PlatformVersion::latest().drive.grove_version)
            .value
            .expect("expected the root hash")
    }

    /// Every stored contract of `contract_id`: the one item of a contract without history, or
    /// each revision of one keeping it.
    fn stored_items(drive: &Drive, contract_id: Identifier) -> Vec<StoredItem> {
        let drive_version = &PlatformVersion::latest().drive;
        let root_path = contract_root_path(contract_id.as_slice());
        let stored = drive
            .grove_get_raw(
                (&root_path).into(),
                &[0],
                DirectQueryType::StatefulDirectQuery,
                None,
                &mut vec![],
                drive_version,
            )
            .expect("expected to read the contract element")
            .expect("expected a contract element");
        match stored {
            Element::Item(bytes, flags) => vec![(vec![], bytes, flags)],
            Element::Tree(..) => {
                let mut query = Query::new();
                query.insert_all();
                let path_query = PathQuery::new(
                    contract_keeping_history_root_path(contract_id.as_slice())
                        .iter()
                        .map(|part| part.to_vec())
                        .collect(),
                    SizedQuery::new(query, None, None),
                );
                let (revisions, _) = drive
                    .grove_get_raw_path_query(
                        &path_query,
                        None,
                        QueryResultType::QueryKeyElementPairResultType,
                        &mut vec![],
                        drive_version,
                    )
                    .expect("expected to read the history");
                revisions
                    .to_key_elements()
                    .into_iter()
                    .filter_map(|(key, element)| match element {
                        Element::Item(bytes, flags) => Some((key, bytes, flags)),
                        _ => None,
                    })
                    .collect()
            }
            element => panic!("unexpected contract element: {element:?}"),
        }
    }

    /// The reference to the latest revision of a contract keeping its history, as it is
    /// stored: read by its key, which gives the element as written, where a query over the
    /// history gives a reference with its path resolved.
    fn stored_latest_reference(drive: &Drive, contract_id: Identifier) -> Element {
        let history_path = contract_keeping_history_root_path(contract_id.as_slice());
        let reference = drive
            .grove_get_raw(
                (&history_path).into(),
                &[0],
                DirectQueryType::StatefulDirectQuery,
                None,
                &mut vec![],
                &PlatformVersion::latest().drive,
            )
            .expect("expected to read the reference")
            .expect("expected a reference to the latest revision");
        assert!(matches!(reference, Element::Reference(..)), "{reference:?}");
        reference
    }

    fn rewrite(drive: &Drive) -> ContractsRewrittenAsDefinitions {
        rewrite_at(drive, PlatformVersion::latest())
    }

    /// The latest protocol version, its rewrite reading at most `budget` bytes of contracts.
    fn version_with_budget(budget: u64) -> PlatformVersion {
        let mut platform_version = PlatformVersion::latest().clone();
        platform_version
            .system_limits
            .max_contract_bytes_read_by_definitions_rewrite = Some(budget);
        platform_version
    }

    fn rewrite_at(
        drive: &Drive,
        platform_version: &PlatformVersion,
    ) -> ContractsRewrittenAsDefinitions {
        let transaction = drive.grove.start_transaction();
        let outcome = drive
            .rewrite_contracts_as_definitions(&transaction, platform_version)
            .expect("expected the rewrite to pass over every stored contract");
        drive
            .grove
            .commit_transaction(transaction)
            .unwrap()
            .expect("expected to commit");
        outcome
    }

    /// A fixture contract applied at `protocol_version`, and a second revision of it when it
    /// keeps its history. Returns its latest revision.
    fn apply_fixture(
        drive: &Drive,
        protocol_version: u32,
        keeps_history: bool,
        storage_flags: Option<StorageFlags>,
    ) -> DataContract {
        let revisions = if keeps_history { 2 } else { 1 };
        apply_fixture_revisions(
            drive,
            protocol_version,
            keeps_history,
            revisions,
            storage_flags,
        )
    }

    /// A fixture contract applied at `protocol_version` in `revisions` versions, one after
    /// the other, each a second later than the one before. Returns its latest revision.
    fn apply_fixture_revisions(
        drive: &Drive,
        protocol_version: u32,
        keeps_history: bool,
        revisions: u32,
        storage_flags: Option<StorageFlags>,
    ) -> DataContract {
        let platform_version = version(protocol_version);
        let mut contract =
            get_data_contract_fixture(None, 0, protocol_version).data_contract_owned();
        contract.config_mut().set_keeps_history(keeps_history);
        for revision in 1..=revisions {
            contract.set_version(revision);
            drive
                .apply_contract(
                    &contract,
                    BlockInfo {
                        time_ms: u64::from(revision) * 1_000,
                        ..Default::default()
                    },
                    true,
                    storage_flags.clone().map(Cow::Owned),
                    None,
                    platform_version,
                )
                .expect("expected to apply the contract");
        }
        contract
    }

    /// Contracts stored at protocol versions 14 and 15, with and without history, with and
    /// without storage flags, are each rewritten to their definitions with their flags kept:
    /// of a contract keeping its history, the latest revision, the revision before it left
    /// to the byte. Each is then read back from state and from a proof as the contract it
    /// was, held as definitions, its history read and proved with the earlier revision built
    /// from its schemas, and rewriting again changes nothing.
    #[test]
    fn should_rewrite_every_contract_stored_with_its_schemas_and_read_it_back_as_it_was() {
        let latest = PlatformVersion::latest();
        let drive = setup_drive_with_initial_state_structure(None);
        let flags = StorageFlags::new_single_epoch(0, Some([9; 32]));
        let mut applied = Vec::new();
        for protocol_version in [SCHEMAS_VERSION, COMPILED_VERSION] {
            for keeps_history in [false, true] {
                for storage_flags in [None, Some(flags.clone())] {
                    applied.push((
                        apply_fixture(&drive, protocol_version, keeps_history, storage_flags),
                        protocol_version,
                        keeps_history,
                    ));
                }
            }
        }
        drive.cache.data_contracts.clear();
        let stored_before: Vec<_> = applied
            .iter()
            .map(|(contract, ..)| stored_items(&drive, contract.id()))
            .collect();
        for ((_, protocol_version, keeps_history), items) in applied.iter().zip(&stored_before) {
            assert_eq!(items.len(), if *keeps_history { 2 } else { 1 });
            for (_, bytes, _) in items {
                let expected_format = if *protocol_version == COMPILED_VERSION {
                    2
                } else {
                    1
                };
                assert_eq!(bytes.first(), Some(&expected_format));
            }
        }
        let references_before: Vec<_> = applied
            .iter()
            .map(|(contract, _, keeps_history)| {
                keeps_history.then(|| stored_latest_reference(&drive, contract.id()))
            })
            .collect();
        let root_before = root_hash(&drive);

        let outcome = rewrite(&drive);
        assert_eq!(outcome.contracts, 8);
        // One stored contract for each contract: the four keeping their history hold a
        // revision more, which is not read
        assert_eq!(outcome.rewritten, 8);
        assert_eq!(outcome.already_definitions, 0);
        assert_eq!(outcome.kept, 0);
        assert_eq!(outcome.first_kept, vec![]);
        assert!(outcome.bytes_after < outcome.bytes_before, "{outcome:?}");
        assert_ne!(root_hash(&drive), root_before);

        for (((contract, _, keeps_history), before), reference_before) in
            applied.iter().zip(&stored_before).zip(&references_before)
        {
            let id = contract.id().to_buffer();
            let after = stored_items(&drive, contract.id());
            assert_eq!(after.len(), before.len());
            // The reference to the latest revision is stored as it was, to the byte: it is
            // written again only so that it follows the rewritten revision
            if let Some(reference_before) = reference_before {
                assert_eq!(
                    &stored_latest_reference(&drive, contract.id()),
                    reference_before
                );
            }
            let latest_position = after.len() - 1;
            for (position, ((key, bytes, flags), (key_before, bytes_before, flags_before))) in
                after.iter().zip(before).enumerate()
            {
                assert_eq!(key, key_before);
                assert_eq!(flags, flags_before);
                if position == latest_position {
                    assert_eq!(bytes.first(), Some(&3));
                } else {
                    // A revision before the latest is stored as it was
                    assert_eq!(bytes, bytes_before);
                }
            }

            let fetched = drive
                .fetch_contract(id, None, None, None, latest)
                .value
                .expect("expected the fetch to succeed")
                .expect("expected the contract");
            assert!(fetched.contract.is_held_as_definitions());
            assert!(fetched.contract.declares_the_same_as(contract, latest));

            let proof = drive
                .prove_contract(id, None, latest)
                .expect("expected to prove the contract");
            let (proved_root, proved) =
                Drive::verify_contract(&proof, Some(*keeps_history), false, false, id, latest)
                    .expect("expected the proof to verify");
            assert_eq!(proved_root, root_hash(&drive));
            let proved = proved.expect("expected the proof to hold the contract");
            assert!(proved.is_held_as_definitions());
            assert!(proved.declares_the_same_as(contract, latest));

            if *keeps_history {
                let history = drive
                    .fetch_contract_with_history(id, None, 0, None, None, latest)
                    .expect("expected to fetch the history");
                assert_eq!(history.keys().copied().collect::<Vec<_>>(), [1_000, 2_000]);
                for (revision, stored) in (1..).zip(history.values()) {
                    assert_eq!(stored.version(), revision);
                }
                assert!(history[&2_000].declares_the_same_as(contract, latest));
                assert!(!history[&1_000].is_held_as_definitions());
                assert!(history[&2_000].is_held_as_definitions());
                // What the history query serves a client: the latest revision in the bytes it
                // is stored in, its definitions, and the earlier one with its schemas, as
                // before this version
                let served = drive
                    .fetch_serialized_contract_history(id, None, 0, None, None, latest)
                    .expect("expected to fetch the serialized history");
                assert_eq!(served[&2_000], after[1].1);
                assert_eq!(served[&1_000].first(), Some(&1));
            }
        }

        // A second walk finds each contract, the latest revision of one keeping its history,
        // as its definitions
        let root_after = root_hash(&drive);
        let again = rewrite(&drive);
        assert_eq!(
            again,
            ContractsRewrittenAsDefinitions {
                contracts: 8,
                already_definitions: 8,
                ..Default::default()
            }
        );
        assert_eq!(root_hash(&drive), root_after);
    }

    /// Of a contract keeping its history the walk rewrites the latest revision alone, however
    /// many revisions the contract holds: every revision before it is stored as it was, to
    /// the byte, the reference to the latest revision is stored as it was and still proves
    /// the contract, and the whole history is read and proved, the earlier revisions from
    /// their schemas.
    #[test]
    fn should_rewrite_the_latest_revision_alone_of_a_contract_keeping_its_history() {
        let latest = PlatformVersion::latest();
        for revisions in [1, 2, 40] {
            let drive = setup_drive_with_initial_state_structure(None);
            let contract = apply_fixture_revisions(&drive, COMPILED_VERSION, true, revisions, None);
            drive.cache.data_contracts.clear();
            let before = stored_items(&drive, contract.id());
            assert_eq!(before.len(), revisions as usize);
            let reference_before = stored_latest_reference(&drive, contract.id());

            let outcome = rewrite(&drive);
            assert_eq!(outcome.contracts, 1);
            assert_eq!(outcome.rewritten, 1, "{revisions} revisions");
            assert_eq!(outcome.already_definitions, 0);
            assert_eq!(outcome.kept, 0);
            assert_eq!(outcome.first_kept, vec![]);

            let after = stored_items(&drive, contract.id());
            assert_eq!(after.len(), before.len());
            let (latest_after, earlier_after) = after.split_last().expect("expected a revision");
            let (latest_before, earlier_before) = before.split_last().expect("expected a revision");
            assert_eq!(earlier_after, earlier_before);
            assert_eq!(latest_after.0, latest_before.0);
            assert_eq!(latest_before.1.first(), Some(&2));
            assert_eq!(latest_after.1.first(), Some(&3));
            assert_eq!(
                stored_latest_reference(&drive, contract.id()),
                reference_before
            );

            let id = contract.id().to_buffer();
            let fetched = drive
                .fetch_contract(id, None, None, None, latest)
                .value
                .expect("expected the fetch to succeed")
                .expect("expected the contract");
            assert!(fetched.contract.is_held_as_definitions());
            assert_eq!(fetched.contract.version(), revisions);

            let proof = drive
                .prove_contract(id, None, latest)
                .expect("expected to prove the contract");
            let (proved_root, proved) =
                Drive::verify_contract(&proof, Some(true), false, false, id, latest)
                    .expect("expected the proof to verify");
            assert_eq!(proved_root, root_hash(&drive));
            let proved = proved.expect("expected the proof to hold the contract");
            assert_eq!(proved.version(), revisions);
            assert!(proved.is_held_as_definitions());
            assert!(proved.declares_the_same_as(&contract, latest));

            // The history as a client reads it, the latest revisions first, a page at a
            // time: every revision is the contract it was, the latest one alone held as
            // definitions. The first page, which holds revisions of both forms when the
            // history is longer than one, is proved too
            let mut read = BTreeMap::new();
            for offset in (0..revisions as u16).step_by(10) {
                let page = drive
                    .fetch_contract_with_history(id, None, 0, Some(10), Some(offset), latest)
                    .expect("expected to fetch the history");
                if offset == 0 {
                    let proof = drive
                        .prove_contract_history(id, None, 0, Some(10), None, latest)
                        .expect("expected to prove the history");
                    let (proved_root, proved) =
                        Drive::verify_contract_history(&proof, id, 0, Some(10), None, latest)
                            .expect("expected the history proof to verify");
                    assert_eq!(proved_root, root_hash(&drive));
                    assert_eq!(proved.expect("expected the history"), page);
                    assert_eq!(page.len(), revisions.min(10) as usize);
                }
                read.extend(page);
            }
            assert_eq!(read.len(), revisions as usize);
            for (revision, stored) in (1..).zip(read.values()) {
                assert_eq!(stored.version(), revision);
                assert_eq!(stored.is_held_as_definitions(), revision == revisions);
            }

            let again = rewrite(&drive);
            assert_eq!(again.rewritten, 0);
            assert_eq!(again.already_definitions, 1);
        }
    }

    /// A history that lost the reference to its latest revision, or the revision the
    /// reference names, is not one a contract's history is written as: the walk fails,
    /// naming the contract, and writes nothing.
    #[test]
    fn should_fail_on_a_history_without_its_reference_or_the_revision_it_names() {
        use crate::error::drive::DriveError;
        use crate::error::Error;

        let latest = PlatformVersion::latest();
        for (remove_the_reference, expected) in [
            (
                true,
                "no reference to the latest revision in the history of contract",
            ),
            (false, "no latest revision in the history of contract"),
        ] {
            let drive = setup_drive_with_initial_state_structure(None);
            let contract = apply_fixture_revisions(&drive, COMPILED_VERSION, true, 2, None);
            drive.cache.data_contracts.clear();
            let contract_id = contract.id();
            let history_path = contract_keeping_history_root_path(contract_id.as_slice());
            let key = if remove_the_reference {
                vec![0]
            } else {
                stored_items(&drive, contract.id())
                    .pop()
                    .expect("expected the latest revision")
                    .0
            };
            drive
                .grove
                .delete(&history_path, &key, None, None, &latest.drive.grove_version)
                .unwrap()
                .expect("expected to delete the key");
            let root_before = root_hash(&drive);

            let transaction = drive.grove.start_transaction();
            let error = drive
                .rewrite_contracts_as_definitions(&transaction, latest)
                .expect_err("expected the walk to fail");
            drop(transaction);
            let Error::Drive(DriveError::CorruptedDriveState(message)) = &error else {
                panic!("expected a corrupted state error, got {error:?}");
            };
            assert!(message.starts_with(expected), "{message}");
            assert!(
                message.contains(&hex::encode(contract.id().as_slice())),
                "{message}"
            );
            assert_eq!(root_hash(&drive), root_before);
        }
    }

    /// An update of a contract keeping its history, after the walk left its earlier
    /// revisions with their schemas, is stored as any update is: a revision more, as its
    /// definitions, the earlier ones as they were, and the contract proved from the
    /// reference to the new one.
    #[test]
    fn should_store_an_update_of_a_contract_whose_earlier_revisions_keep_their_schemas() {
        let latest = PlatformVersion::latest();
        let drive = setup_drive_with_initial_state_structure(None);
        let contract = apply_fixture_revisions(&drive, COMPILED_VERSION, true, 3, None);
        drive.cache.data_contracts.clear();
        assert_eq!(rewrite(&drive).rewritten, 1);
        let before = stored_items(&drive, contract.id());

        let id = contract.id().to_buffer();
        let mut updated = drive
            .fetch_contract(id, None, None, None, latest)
            .value
            .expect("expected the fetch to succeed")
            .expect("expected the contract")
            .contract
            .clone();
        updated.set_version(4);
        drive
            .apply_contract(
                &updated,
                BlockInfo {
                    time_ms: 4_000,
                    ..Default::default()
                },
                true,
                None,
                None,
                latest,
            )
            .expect("expected to store the update");
        drive.cache.data_contracts.clear();

        let after = stored_items(&drive, contract.id());
        assert_eq!(after.len(), 4);
        assert_eq!(&after[..3], before.as_slice());
        assert_eq!(
            after
                .iter()
                .map(|(_, bytes, _)| bytes[0])
                .collect::<Vec<_>>(),
            [2, 2, 3, 3]
        );
        let proof = drive
            .prove_contract(id, None, latest)
            .expect("expected to prove the contract");
        let (proved_root, proved) =
            Drive::verify_contract(&proof, Some(true), false, false, id, latest)
                .expect("expected the proof to verify");
        assert_eq!(proved_root, root_hash(&drive));
        assert_eq!(
            proved
                .expect("expected the proof to hold the contract")
                .version(),
            4
        );
    }

    /// A contract that declares next to nothing, tokens alone and `$defs` that are empty,
    /// takes one byte more as definitions than as schemas. It is rewritten, its flags kept,
    /// which then account for one byte less than the element holds. Updates of it in later
    /// epochs, one that grows it and one that shrinks it, are stored as updates of any
    /// contract are: a byte the flags do not list is read as its base epoch's.
    #[test]
    fn should_rewrite_a_contract_that_takes_a_byte_more_and_store_later_updates_of_it() {
        let latest = PlatformVersion::latest();
        let schemas_version = version(SCHEMAS_VERSION);
        let drive = setup_drive_with_initial_state_structure(None);
        let owner = [9; 32];

        let mut contract =
            get_data_contract_fixture(None, 0, SCHEMAS_VERSION).data_contract_owned();
        contract.set_tokens(BTreeMap::from([(
            0,
            TokenConfiguration::V0(TokenConfigurationV0::default_most_restrictive()),
        )]));
        contract
            .set_document_schemas(
                BTreeMap::new(),
                Some(BTreeMap::new()),
                false,
                &mut vec![],
                schemas_version,
            )
            .expect("expected a contract of no document type");
        contract
            .set_schema_defs(Some(BTreeMap::new()), false, &mut vec![], schemas_version)
            .expect("expected a contract of empty `$defs`");
        assert_eq!(contract.schema_defs(), Some(&BTreeMap::new()));
        let flags = StorageFlags::new_single_epoch(0, Some(owner));
        drive
            .apply_contract(
                &contract,
                BlockInfo::default(),
                true,
                Some(Cow::Owned(flags.clone())),
                None,
                schemas_version,
            )
            .expect("expected to apply the contract");
        drive.cache.data_contracts.clear();
        let [(_, bytes_before, flags_before)] = stored_items(&drive, contract.id())
            .try_into()
            .expect("expected one stored contract");
        assert_eq!(bytes_before.first(), Some(&1));

        let outcome = rewrite(&drive);
        assert_eq!(outcome.rewritten, 1);
        assert_eq!(outcome.kept, 0);
        assert_eq!(outcome.bytes_after, outcome.bytes_before + 1);
        let [(_, bytes, flags_after)] = stored_items(&drive, contract.id())
            .try_into()
            .expect("expected one stored contract");
        assert_eq!(bytes.first(), Some(&3));
        assert_eq!(bytes.len(), bytes_before.len() + 1);
        assert_eq!(flags_after, flags_before);

        // The contract as a node holds it now, stored again in later epochs: once with the
        // time of its update, which takes more bytes, and once without it, which takes fewer
        let id = contract.id().to_buffer();
        let mut updated = drive
            .fetch_contract(id, None, None, None, latest)
            .value
            .expect("expected the fetch to succeed")
            .expect("expected the contract")
            .contract
            .clone();
        assert!(updated.is_held_as_definitions());
        let mut stored_size = bytes.len();
        for (revision, updated_at, grows) in [(2, Some(1_755_000_000_000), true), (3, None, false)]
        {
            updated.set_version(revision);
            updated.set_updated_at(updated_at);
            updated.set_updated_at_block_height(updated_at);
            let epoch = Epoch::new(revision as u16).expect("expected an epoch");
            drive
                .apply_contract(
                    &updated,
                    BlockInfo {
                        time_ms: u64::from(revision) * 1_000,
                        height: u64::from(revision),
                        core_height: 1,
                        epoch,
                    },
                    true,
                    Some(Cow::Owned(StorageFlags::new_single_epoch(
                        epoch.index,
                        Some(owner),
                    ))),
                    None,
                    latest,
                )
                .unwrap_or_else(|error| panic!("expected update {revision} to be stored: {error}"));
            drive.cache.data_contracts.clear();
            let [(_, bytes, _)] = stored_items(&drive, contract.id())
                .try_into()
                .expect("expected one stored contract");
            assert_eq!(bytes.len() > stored_size, grows, "update {revision}");
            stored_size = bytes.len();
            let fetched = drive
                .fetch_contract(id, None, None, None, latest)
                .value
                .expect("expected the fetch to succeed")
                .expect("expected the contract");
            assert_eq!(fetched.contract, updated);
        }
    }

    /// The fixture contract stored at protocol version 15 under each of `ids`.
    fn apply_fixtures_under(drive: &Drive, ids: &[[u8; 32]]) {
        for id in ids {
            // One owner, so that two states built alike are the same state
            let mut contract =
                get_data_contract_fixture(Some(Identifier::from([9; 32])), 0, COMPILED_VERSION)
                    .data_contract_owned();
            contract.set_id(Identifier::from(*id));
            drive
                .apply_contract(
                    &contract,
                    BlockInfo::default(),
                    true,
                    None,
                    None,
                    version(COMPILED_VERSION),
                )
                .expect("expected to apply the contract");
        }
        drive.cache.data_contracts.clear();
    }

    fn format_of(drive: &Drive, id: [u8; 32]) -> u8 {
        stored_items(drive, Identifier::from(id))[0].1[0]
    }

    /// The walk reads the contracts in the order of their ids and stops once the ones it has
    /// read count for the bytes it may read: the contracts after that are stored as they
    /// were, read and proved as before, and the state the walk leaves is the same whenever
    /// it runs. Each contract counts for its stored bytes, and for no fewer than the least a
    /// contract counts for.
    #[test]
    fn should_stop_at_the_bytes_it_may_read_and_leave_the_contracts_after_as_stored() {
        let latest = PlatformVersion::latest();
        let ids: Vec<[u8; 32]> = (1..=6u8).map(|number| [number; 32]).collect();
        let stored_size = {
            let drive = setup_drive_with_initial_state_structure(None);
            apply_fixtures_under(&drive, &ids[..1]);
            stored_items(&drive, Identifier::from(ids[0]))[0].1.len() as u64
        };
        let counted_at_least = u64::from(
            latest
                .system_limits
                .min_contract_bytes_counted_by_definitions_rewrite
                .expect("expected the least a contract counts for"),
        );
        let counted = stored_size.max(counted_at_least);

        // A budget of what `read` contracts count for, and of a byte less and a byte more
        for (budget, read) in [
            (0, 0),
            (1, 1),
            (counted, 1),
            (counted + 1, 2),
            (3 * counted - 1, 3),
            (3 * counted, 3),
            (6 * counted - 1, 6),
            (6 * counted, 6),
        ] {
            let mut roots = Vec::new();
            for _ in 0..2 {
                let drive = setup_drive_with_initial_state_structure(None);
                apply_fixtures_under(&drive, &ids);
                let outcome = rewrite_at(&drive, &version_with_budget(budget));
                assert_eq!(outcome.contracts, read, "budget {budget}");
                assert_eq!(outcome.rewritten, read, "budget {budget}");
                // The walk stops only where a contract is left to read
                assert_eq!(outcome.stopped_at_the_budget, read < ids.len());
                for (position, id) in ids.iter().enumerate() {
                    let expected = if position < read { 3 } else { 2 };
                    assert_eq!(
                        format_of(&drive, *id),
                        expected,
                        "budget {budget}, {position}"
                    );
                    let fetched = drive
                        .fetch_contract(*id, None, None, None, latest)
                        .value
                        .expect("expected the fetch to succeed")
                        .expect("expected the contract");
                    assert_eq!(fetched.contract.is_held_as_definitions(), position < read);
                    let proof = drive
                        .prove_contract(*id, None, latest)
                        .expect("expected to prove the contract");
                    let (proved_root, proved) =
                        Drive::verify_contract(&proof, Some(false), false, false, *id, latest)
                            .expect("expected the proof to verify");
                    assert_eq!(proved_root, root_hash(&drive));
                    assert!(proved
                        .expect("expected the proof to hold the contract")
                        .declares_the_same_as(&fetched.contract, latest));
                }
                roots.push(root_hash(&drive));
            }
            assert_eq!(roots[0], roots[1], "budget {budget}");
        }
    }

    /// A contract keeping its history counts for the bytes of its latest revision, the one
    /// the walk reads, however many revisions it holds: the contract after it is read where
    /// a byte of the budget is left once that revision is counted, and not read where none
    /// is.
    #[test]
    fn should_count_a_contract_keeping_its_history_for_its_latest_revision_alone() {
        let latest = PlatformVersion::latest();
        let (with_history, after_it) = ([1u8; 32], [2u8; 32]);
        let state = || {
            let drive = setup_drive_with_initial_state_structure(None);
            let mut contract =
                get_data_contract_fixture(Some(Identifier::from([9; 32])), 0, COMPILED_VERSION)
                    .data_contract_owned();
            contract.set_id(Identifier::from(with_history));
            contract.config_mut().set_keeps_history(true);
            for revision in 1..=5u32 {
                contract.set_version(revision);
                drive
                    .apply_contract(
                        &contract,
                        BlockInfo {
                            time_ms: u64::from(revision) * 1_000,
                            ..Default::default()
                        },
                        true,
                        None,
                        None,
                        version(COMPILED_VERSION),
                    )
                    .expect("expected to apply the revision");
            }
            apply_fixtures_under(&drive, &[after_it]);
            drive
        };
        let counted = {
            let drive = state();
            let revisions = stored_items(&drive, Identifier::from(with_history));
            assert_eq!(revisions.len(), 5);
            let latest_revision = revisions.last().expect("expected a revision").1.len() as u64;
            latest_revision.max(u64::from(
                latest
                    .system_limits
                    .min_contract_bytes_counted_by_definitions_rewrite
                    .expect("expected the least a contract counts for"),
            ))
        };

        for (budget, read) in [(counted, 1), (counted + 1, 2)] {
            let drive = state();
            let outcome = rewrite_at(&drive, &version_with_budget(budget));
            assert_eq!(outcome.contracts, read, "budget {budget}");
            assert_eq!(outcome.rewritten, read, "budget {budget}");
            assert_eq!(outcome.stopped_at_the_budget, read == 1);
            assert_eq!(
                stored_items(&drive, Identifier::from(with_history))
                    .iter()
                    .map(|(_, bytes, _)| bytes[0])
                    .collect::<Vec<_>>(),
                [2, 2, 2, 2, 3]
            );
            assert_eq!(format_of(&drive, after_it), if read == 2 { 3 } else { 2 });
        }
    }

    /// The contracts read first are the system contracts of protocol version 16, written
    /// out where the walk is: the list is the one the first block of that version ran with,
    /// and does not follow the system contracts a later version adds.
    #[test]
    fn should_read_first_the_system_contracts_of_protocol_version_16() {
        use dpp::data_contracts::SystemDataContract;

        let version_16 = version(16);
        let registered: Vec<SystemDataContract> = SystemDataContract::ALL
            .into_iter()
            .filter(|system_contract| {
                dpp::system_data_contracts::load_system_data_contract(*system_contract, version_16)
                    .is_ok()
            })
            .collect();
        for system_contract in &registered {
            assert!(
                super::SYSTEM_CONTRACTS_REWRITTEN_FIRST.contains(system_contract),
                "{system_contract:?}"
            );
        }
    }

    /// The system contracts are read first, whatever their ids, and are rewritten even where
    /// the bytes the walk may read are spent on them: a contract registered under an id
    /// before theirs does not take their place.
    #[test]
    fn should_rewrite_the_system_contracts_before_any_other_whatever_the_budget() {
        use dpp::data_contracts::SystemDataContract;
        use dpp::system_data_contracts::load_system_data_contract;

        let drive = setup_drive_with_initial_state_structure(None);
        let system_ids: Vec<[u8; 32]> = [SystemDataContract::DPNS, SystemDataContract::Dashpay]
            .into_iter()
            .map(|system_contract| {
                let contract =
                    load_system_data_contract(system_contract, version(COMPILED_VERSION))
                        .expect("expected the system contract");
                drive
                    .apply_contract(
                        &contract,
                        BlockInfo::default(),
                        true,
                        None,
                        None,
                        version(COMPILED_VERSION),
                    )
                    .expect("expected to apply the system contract");
                contract.id().to_buffer()
            })
            .collect();
        // Registered contracts under the lowest and the highest ids
        let registered = [[0u8; 32], [255u8; 32]];
        apply_fixtures_under(&drive, &registered);
        for id in system_ids.iter().chain(&registered) {
            assert_eq!(format_of(&drive, *id), 2);
        }

        let outcome = rewrite_at(&drive, &version_with_budget(1));
        assert_eq!(outcome.contracts, 2);
        assert_eq!(outcome.rewritten, 2);
        assert!(outcome.stopped_at_the_budget);
        for id in &system_ids {
            assert_eq!(format_of(&drive, *id), 3);
        }
        for id in &registered {
            assert_eq!(format_of(&drive, *id), 2);
        }

        // With the bytes this version may read, every contract is
        let outcome = rewrite(&drive);
        assert_eq!(outcome.contracts, 4);
        assert_eq!(outcome.rewritten, 2);
        assert_eq!(outcome.already_definitions, 2);
        assert!(!outcome.stopped_at_the_budget);
        for id in system_ids.iter().chain(&registered) {
            assert_eq!(format_of(&drive, *id), 3);
        }
    }

    /// A fixture contract built at protocol version 15 whose schema holds a keyword a node
    /// passes over, for which a typed definition has no place.
    fn contract_reading_as_no_definition(keeps_history: bool) -> DataContract {
        let compiled_version = version(COMPILED_VERSION);
        let mut fixture =
            get_data_contract_fixture(None, 0, COMPILED_VERSION).data_contract_owned();
        fixture.config_mut().set_keeps_history(keeps_history);
        let mut format = DataContractInSerializationFormat::try_from_platform_versioned(
            fixture,
            compiled_version,
        )
        .expect("expected the fixture in the format a transition carries");
        let schema = format
            .document_schemas_mut()
            .expect("expected the schemas of a carried format")
            .get_mut("niceDocument")
            .expect("expected the document type");
        schema
            .as_map_mut()
            .expect("expected a schema to be a map")
            .push((Value::Text("notAKeyword".to_string()), Value::Bool(true)));
        DataContract::try_from_platform_versioned(format, false, &mut vec![], compiled_version)
            .expect("expected the contract to build from its schemas")
    }

    /// The walk counts every stored contract it keeps and reports the first of them with
    /// their reason, no more than a fixed number however many it keeps.
    #[test]
    fn should_report_no_more_than_the_first_stored_contracts_it_keeps() {
        let compiled_version = version(COMPILED_VERSION);
        let drive = setup_drive_with_initial_state_structure(None);
        let contracts = KEPT_CONTRACTS_REPORTED + 5;
        let mut ids = Vec::new();
        for number in 0..contracts {
            let mut contract = contract_reading_as_no_definition(number % 2 == 0);
            contract.set_id(Identifier::from([number as u8 + 1; 32]));
            drive
                .apply_contract(
                    &contract,
                    BlockInfo {
                        time_ms: 1_000,
                        ..Default::default()
                    },
                    true,
                    None,
                    None,
                    compiled_version,
                )
                .expect("expected to apply the contract");
            ids.push(contract.id().to_buffer());
        }
        drive.cache.data_contracts.clear();
        let root_before = root_hash(&drive);

        let outcome = rewrite(&drive);
        // The contracts of the initial state are rewritten, the registered ones kept
        assert_eq!(outcome.kept, contracts);
        assert_eq!(outcome.first_kept.len(), KEPT_CONTRACTS_REPORTED);
        // The first of them, in the order of their ids
        ids.sort();
        for (kept, id) in outcome.first_kept.iter().zip(&ids) {
            assert_eq!(&kept.contract_id, id);
            // A contract keeping its history is reported with the key of its latest revision
            assert_eq!(
                kept.revision_key.is_some(),
                stored_items(&drive, Identifier::from(*id))[0].0 != Vec::<u8>::new()
            );
        }
        assert_eq!(outcome.rewritten, 0);
        assert_eq!(root_hash(&drive), root_before);
    }

    /// A contract whose schema holds a keyword a node passes over, for which a typed
    /// definition has no place, is left in the bytes it is stored in, listed with the reason,
    /// and read as before.
    #[test]
    fn should_leave_a_contract_whose_schema_reads_as_no_definition_as_it_is_stored() {
        let latest = PlatformVersion::latest();
        let compiled_version = version(COMPILED_VERSION);
        let drive = setup_drive_with_initial_state_structure(None);
        let contract = contract_reading_as_no_definition(false);
        drive
            .apply_contract(
                &contract,
                BlockInfo::default(),
                true,
                None,
                None,
                compiled_version,
            )
            .expect("expected to apply the contract");
        drive.cache.data_contracts.clear();
        let stored_before = stored_items(&drive, contract.id());
        let root_before = root_hash(&drive);

        let outcome = rewrite(&drive);
        assert_eq!(outcome.contracts, 1);
        assert_eq!(outcome.rewritten, 0);
        assert_eq!(outcome.kept, 1);
        let [kept] = outcome.first_kept.as_slice() else {
            panic!("expected the contract to be kept as stored: {outcome:?}");
        };
        assert_eq!(kept.contract_id, contract.id().to_buffer());
        assert_eq!(kept.revision_key, None);
        assert!(
            kept.reason
                .contains("a schema of the contract reads as no typed definition"),
            "{}",
            kept.reason
        );
        assert_eq!(stored_items(&drive, contract.id()), stored_before);
        assert_eq!(root_hash(&drive), root_before);

        let fetched = drive
            .fetch_contract(contract.id().to_buffer(), None, None, None, latest)
            .value
            .expect("expected the fetch to succeed")
            .expect("expected the contract");
        assert!(!fetched.contract.is_held_as_definitions());
        assert_eq!(fetched.contract, contract);
    }
}
