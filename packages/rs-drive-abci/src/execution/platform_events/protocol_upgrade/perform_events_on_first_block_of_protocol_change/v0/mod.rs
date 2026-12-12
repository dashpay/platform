use crate::error::execution::ExecutionError;
use crate::error::Error;
use crate::platform_types::platform::Platform;
use crate::platform_types::platform_state::PlatformState;
use crate::platform_types::platform_state::PlatformStateV0Methods;
use crate::rpc::core::CoreRPCLike;
use dpp::block::block_info::BlockInfo;
use dpp::data_contracts::SystemDataContract;
use dpp::fee::Credits;
use dpp::platform_value::Identifier;
use dpp::serialization::PlatformDeserializableTrusted;
use dpp::system_data_contracts::dpns_contract::v1::document_types::preorder;
use dpp::system_data_contracts::load_system_data_contract;
use dpp::version::v14::PROTOCOL_VERSION_14;
use dpp::version::PlatformVersion;
use dpp::version::ProtocolVersion;
use dpp::voting::vote_polls::VotePoll;
use drive::drive::address_funds::queries::CLEAR_ADDRESS_POOL_U8;
use drive::drive::balances::TOTAL_TOKEN_SUPPLIES_STORAGE_KEY;
use drive::drive::identity::key::fetch::{
    IdentityKeysRequest, KeyIDIdentityPublicKeyPairBTreeMap, KeyRequestType,
};
use drive::drive::identity::withdrawals::paths::{
    get_withdrawal_root_path, WITHDRAWAL_TRANSACTIONS_BROADCASTED_KEY,
    WITHDRAWAL_TRANSACTIONS_SUM_AMOUNT_TREE_KEY,
};
use drive::drive::prefunded_specialized_balances::prefunded_specialized_balances_for_voting_path_vec;
use drive::drive::saved_block_transactions::{
    ADDRESS_BALANCES_KEY_U8, COMPACTED_ADDRESSES_EXPIRATION_TIME_KEY_U8,
    COMPACTED_ADDRESS_BALANCES_KEY_U8,
};
use drive::drive::system::misc_path;
use drive::drive::tokens::paths::{
    token_distributions_root_path, token_timed_distributions_path, tokens_root_path,
    TOKEN_BALANCES_KEY, TOKEN_BLOCK_TIMED_DISTRIBUTIONS_KEY, TOKEN_CONTRACT_INFO_KEY,
    TOKEN_DIRECT_SELL_PRICE_KEY, TOKEN_DISTRIBUTIONS_KEY, TOKEN_EPOCH_TIMED_DISTRIBUTIONS_KEY,
    TOKEN_IDENTITY_INFO_KEY, TOKEN_MS_TIMED_DISTRIBUTIONS_KEY, TOKEN_PERPETUAL_DISTRIBUTIONS_KEY,
    TOKEN_PRE_PROGRAMMED_DISTRIBUTIONS_KEY, TOKEN_STATUS_INFO_KEY, TOKEN_TIMED_DISTRIBUTIONS_KEY,
};
use drive::drive::votes::paths::vote_end_date_queries_tree_path_vec;
use drive::drive::{Drive, RootTree};
use drive::grovedb::{Element, PathQuery, Query, QueryItem, SizedQuery, Transaction, TreeType};
use drive::grovedb_path::SubtreePath;
use drive::query::QueryResultType;
use drive::util::storage_flags::StorageFlags;
use std::borrow::Cow;
use std::collections::HashSet;
use std::ops::RangeFull;

impl<C> Platform<C>
where
    C: CoreRPCLike,
{
    /// Executes protocol-specific events on the first block after a protocol version change.
    ///
    /// This function is triggered when there is a protocol version upgrade detected in the network.
    /// It checks if the current protocol version has transitioned from an earlier version to version 4,
    /// and if so, performs the necessary setup or migration tasks associated with version 4.
    ///
    /// Currently, the function handles the transition to version 4 by initializing new structures
    /// or states required for the new protocol version.
    ///
    /// # Parameters
    ///
    /// * `transaction`: A reference to the transaction context in which the changes should be applied.
    /// * `previous_protocol_version`: The protocol version prior to the upgrade.
    /// * `platform_version`: The current platform version containing the updated protocol version and relevant configuration details.
    ///
    /// # Returns
    ///
    /// * `Ok(())`: If all events related to the protocol change were successfully executed.
    /// * `Err(Error)`: If there was an issue executing the protocol-specific events.
    pub(super) fn perform_events_on_first_block_of_protocol_change_v0(
        &self,
        platform_state: &PlatformState,
        block_platform_state: &mut PlatformState,
        block_info: &BlockInfo,
        transaction: &Transaction,
        previous_protocol_version: ProtocolVersion,
        platform_version: &PlatformVersion,
    ) -> Result<(), Error> {
        if previous_protocol_version < 4 && platform_version.protocol_version >= 4 {
            self.transition_to_version_4(
                platform_state,
                block_info,
                transaction,
                platform_version,
            )?;
        }

        if previous_protocol_version < 6 && platform_version.protocol_version >= 6 {
            self.transition_to_version_6(block_info, transaction, platform_version)?;
        }

        if previous_protocol_version < 8 && platform_version.protocol_version >= 8 {
            self.transition_to_version_8(block_info, transaction, platform_version)
                .or_else(|e| {
                    tracing::error!(
                        error = ?e,
                        "Error while transitioning to version 8: {e}"
                    );

                    // We ignore this transition errors because it's not changing the state structure
                    // and not critical for the system
                    Ok::<(), Error>(())
                })?;
        }

        if previous_protocol_version < 9 && platform_version.protocol_version >= 9 {
            self.transition_to_version_9(block_info, transaction, platform_version)?;
        }

        if previous_protocol_version < 11 && platform_version.protocol_version >= 11 {
            self.transition_to_version_11(transaction, platform_version)?;
        }

        if previous_protocol_version < 12 && platform_version.protocol_version >= 12 {
            self.transition_to_version_12(transaction, platform_version)?;
        }

        if previous_protocol_version < 13 && platform_version.protocol_version >= 13 {
            self.transition_to_version_13(block_info, transaction, platform_version)?;
        }

        if previous_protocol_version < 14 && platform_version.protocol_version >= 14 {
            self.transition_to_version_14(block_info, transaction, platform_version)?;
        }

        if previous_protocol_version < 15 && platform_version.protocol_version >= 15 {
            self.transition_to_version_15(
                block_platform_state,
                block_info,
                transaction,
                platform_version,
            )?;
        }

        if previous_protocol_version < 16 && platform_version.protocol_version >= 16 {
            self.transition_to_version_16(block_info, transaction, platform_version)?;
        }

        Ok(())
    }

    /// Initializes an empty sum tree for withdrawal transactions required for protocol version 4.
    ///
    /// This function is called during the transition to protocol version 4 to set up
    /// an empty sum tree at the specified path if it does not already exist.
    ///
    /// # Parameters
    ///
    /// * `transaction`: A reference to the transaction context in which the changes should be applied.
    /// * `platform_version`: The current platform version containing the updated protocol version and relevant configuration details.
    ///
    /// # Returns
    ///
    /// * `Ok(())`: If the transition to version 4 was successful.
    /// * `Err(Error)`: If there was an issue creating or updating the necessary data structures.
    fn transition_to_version_4(
        &self,
        platform_state: &PlatformState,
        block_info: &BlockInfo,
        transaction: &Transaction,
        platform_version: &PlatformVersion,
    ) -> Result<(), Error> {
        // We are adding the withdrawal transactions sum amount tree
        let path = get_withdrawal_root_path();
        self.drive.grove_insert_if_not_exists(
            (&path).into(),
            &WITHDRAWAL_TRANSACTIONS_SUM_AMOUNT_TREE_KEY,
            Element::empty_sum_tree(),
            Some(transaction),
            None,
            &platform_version.drive,
        )?;
        // We are adding a tree to store broadcasted transactions that might expire
        self.drive.grove_insert_if_not_exists(
            (&path).into(),
            &WITHDRAWAL_TRANSACTIONS_BROADCASTED_KEY,
            Element::empty_tree(),
            Some(transaction),
            None,
            &platform_version.drive,
        )?;
        // We need to add all masternode owner keys
        // This is because owner identities only had a withdrawal key
        // But no owner key
        for masternode in platform_state.full_masternode_list().values() {
            let masternode_id = masternode.pro_tx_hash.to_byte_array();
            let key_request = IdentityKeysRequest {
                identity_id: masternode_id,
                request_type: KeyRequestType::AllKeys,
                limit: None,
                offset: None,
            };

            let old_owner_identity_keys = self
                .drive
                .fetch_identity_keys::<KeyIDIdentityPublicKeyPairBTreeMap>(
                    key_request,
                    Some(transaction),
                    platform_version,
                )?;

            if old_owner_identity_keys.is_empty() {
                continue;
            }

            let last_key_id = *old_owner_identity_keys
                .keys()
                .max()
                .expect("there must be keys, we already checked");

            let owner_address = masternode.state.owner_address.ok_or_else(|| {
                Error::Execution(ExecutionError::DashCoreBadResponseError(format!(
                    "masternode {} has no owner address",
                    masternode.pro_tx_hash
                )))
            })?;

            let new_owner_key = Self::get_owner_identity_owner_key(
                owner_address,
                last_key_id + 1,
                platform_version,
            )?;

            tracing::trace!(
                identity_id = ?masternode_id,
                withdrawal_key = ?new_owner_key,
                method = "transition_to_version_4",
                "add new owner key to owner identity"
            );

            self.drive.add_new_non_unique_keys_to_identity(
                masternode_id,
                vec![new_owner_key],
                block_info,
                true,
                Some(transaction),
                platform_version,
            )?;
        }
        Ok(())
    }

    /// Initializes the wallet contract that supports mobile wallets with additional
    /// functionality
    ///
    /// This function is called during the transition from protocol version 5 to protocol version 6
    /// and higher to set up the wallet contract in the platform.
    fn transition_to_version_6(
        &self,
        block_info: &BlockInfo,
        transaction: &Transaction,
        platform_version: &PlatformVersion,
    ) -> Result<(), Error> {
        let contract =
            load_system_data_contract(SystemDataContract::WalletUtils, platform_version)?;

        self.drive.insert_contract(
            &contract,
            *block_info,
            true,
            Some(transaction),
            platform_version,
        )?;

        Ok(())
    }

    /// When transitioning to version 8 we need to empty some specialized balances
    fn transition_to_version_8(
        &self,
        block_info: &BlockInfo,
        transaction: &Transaction,
        platform_version: &PlatformVersion,
    ) -> Result<(), Error> {
        // Let's start by getting all the specialized balances that exist
        let path_holding_specialized_balances =
            prefunded_specialized_balances_for_voting_path_vec();
        let path_query = PathQuery::new_single_query_item(
            path_holding_specialized_balances,
            QueryItem::RangeFull(RangeFull),
        );
        let all_specialized_balances_still_around: HashSet<_> = self
            .drive
            .grove_get_path_query(
                &path_query,
                Some(transaction),
                QueryResultType::QueryKeyElementPairResultType,
                &mut vec![],
                &platform_version.drive,
            )?
            .0
            .to_keys()
            .into_iter()
            .map(Identifier::try_from)
            .collect::<Result<HashSet<_>, dpp::platform_value::Error>>()?;

        let path = vote_end_date_queries_tree_path_vec();

        let mut query = Query::new_with_direction(true);

        query.insert_all();

        let mut sub_query = Query::new();

        sub_query.insert_all();

        query.default_subquery_branch.subquery = Some(sub_query.into());

        let current_votes_path_query = PathQuery {
            path,
            query: SizedQuery {
                query,
                limit: Some(30000), //Just a high number that shouldn't break the system
                offset: None,
            },
        };

        let (query_result_elements, _) = self.drive.grove_get_path_query(
            &current_votes_path_query,
            Some(transaction),
            QueryResultType::QueryElementResultType,
            &mut vec![],
            &platform_version.drive,
        )?;

        let active_specialized_balances = query_result_elements
            .to_elements()
            .into_iter()
            .map(|element| {
                let contested_document_resource_vote_poll_bytes = element
                    .into_item_bytes()
                    .map_err(drive::error::Error::from)?;
                let vote_poll = VotePoll::deserialize_from_bytes_trusted(
                    &contested_document_resource_vote_poll_bytes,
                )?;
                match vote_poll {
                    VotePoll::ContestedDocumentResourceVotePoll(contested) => {
                        contested.specialized_balance_id().map_err(Error::Protocol)
                    }
                    // Unreachable: this runs once, on the block entering protocol version 8,
                    // and yes/no polls exist from 15. The arm only keeps the match exhaustive.
                    VotePoll::YesNoVotePoll(yes_no) => yes_no
                        .specialized_balance_id(platform_version)
                        .map_err(Error::Protocol),
                }
            })
            .collect::<Result<HashSet<Identifier>, Error>>()?;

        // let's get the non-active ones
        let non_active_specialized_balances =
            all_specialized_balances_still_around.difference(&active_specialized_balances);

        let mut total_credits_to_add_to_processing: Credits = 0;

        let mut operations = vec![];

        for specialized_balance_id in non_active_specialized_balances {
            let (credits, mut empty_specialized_balance_operation) =
                self.drive.empty_prefunded_specialized_balance_operations(
                    *specialized_balance_id,
                    false,
                    &mut None,
                    Some(transaction),
                    platform_version,
                )?;
            operations.append(&mut empty_specialized_balance_operation);
            total_credits_to_add_to_processing = total_credits_to_add_to_processing
                .checked_add(credits)
                .ok_or(Error::Execution(ExecutionError::Overflow(
                    "Credits from specialized balances are overflowing",
                )))?;
        }

        if total_credits_to_add_to_processing > 0 {
            operations.push(
                self.drive
                    .add_epoch_processing_credits_for_distribution_operation(
                        &block_info.epoch,
                        total_credits_to_add_to_processing,
                        Some(transaction),
                        platform_version,
                    )?,
            );
        }

        if !operations.is_empty() {
            self.drive.apply_batch_low_level_drive_operations(
                None,
                Some(transaction),
                operations,
                &mut vec![],
                &platform_version.drive,
            )?;
        }

        Ok(())
    }

    /// Adds all trees needed for tokens, also adds the token history system data contract
    ///
    /// This function is called during the transition from protocol version 5 to protocol version 6
    /// and higher to set up the wallet contract in the platform.
    fn transition_to_version_9(
        &self,
        block_info: &BlockInfo,
        transaction: &Transaction,
        platform_version: &PlatformVersion,
    ) -> Result<(), Error> {
        self.drive.grove_insert_empty_tree(
            SubtreePath::empty(),
            &[RootTree::GroupActions as u8],
            TreeType::NormalTree,
            Some(transaction),
            None,
            &mut vec![],
            &platform_version.drive,
        )?;

        // The root token trees

        let path = tokens_root_path();
        self.drive.grove_insert_if_not_exists(
            (&path).into(),
            &[TOKEN_BALANCES_KEY],
            Element::empty_big_sum_tree(),
            Some(transaction),
            None,
            &platform_version.drive,
        )?;

        self.drive.grove_insert_if_not_exists(
            (&path).into(),
            &[TOKEN_IDENTITY_INFO_KEY],
            Element::empty_tree(),
            Some(transaction),
            None,
            &platform_version.drive,
        )?;

        self.drive.grove_insert_if_not_exists(
            (&path).into(),
            &[TOKEN_STATUS_INFO_KEY],
            Element::empty_tree(),
            Some(transaction),
            None,
            &platform_version.drive,
        )?;

        self.drive.grove_insert_if_not_exists(
            (&path).into(),
            &[TOKEN_DISTRIBUTIONS_KEY],
            Element::empty_tree(),
            Some(transaction),
            None,
            &platform_version.drive,
        )?;

        self.drive.grove_insert_if_not_exists(
            (&path).into(),
            &[TOKEN_DIRECT_SELL_PRICE_KEY],
            Element::empty_tree(),
            Some(transaction),
            None,
            &platform_version.drive,
        )?;

        self.drive.grove_insert_if_not_exists(
            (&path).into(),
            &[TOKEN_CONTRACT_INFO_KEY],
            Element::empty_tree(),
            Some(transaction),
            None,
            &platform_version.drive,
        )?;

        // The token distribution trees

        let token_distributions_path = token_distributions_root_path();

        self.drive.grove_insert_if_not_exists(
            (&token_distributions_path).into(),
            &[TOKEN_TIMED_DISTRIBUTIONS_KEY],
            Element::empty_tree(),
            Some(transaction),
            None,
            &platform_version.drive,
        )?;

        self.drive.grove_insert_if_not_exists(
            (&token_distributions_path).into(),
            &[TOKEN_PERPETUAL_DISTRIBUTIONS_KEY],
            Element::empty_tree(),
            Some(transaction),
            None,
            &platform_version.drive,
        )?;

        self.drive.grove_insert_if_not_exists(
            (&token_distributions_path).into(),
            &[TOKEN_PRE_PROGRAMMED_DISTRIBUTIONS_KEY],
            Element::empty_tree(),
            Some(transaction),
            None,
            &platform_version.drive,
        )?;

        // The token time distribution trees
        let timed_distributions_path = token_timed_distributions_path();

        self.drive.grove_insert_if_not_exists(
            (&timed_distributions_path).into(),
            &[TOKEN_MS_TIMED_DISTRIBUTIONS_KEY],
            Element::empty_tree(),
            Some(transaction),
            None,
            &platform_version.drive,
        )?;

        self.drive.grove_insert_if_not_exists(
            (&timed_distributions_path).into(),
            &[TOKEN_BLOCK_TIMED_DISTRIBUTIONS_KEY],
            Element::empty_tree(),
            Some(transaction),
            None,
            &platform_version.drive,
        )?;

        self.drive.grove_insert_if_not_exists(
            (&timed_distributions_path).into(),
            &[TOKEN_EPOCH_TIMED_DISTRIBUTIONS_KEY],
            Element::empty_tree(),
            Some(transaction),
            None,
            &platform_version.drive,
        )?;

        // The token total supply

        let path = misc_path();
        self.drive.grove_insert_if_not_exists(
            (&path).into(),
            TOTAL_TOKEN_SUPPLIES_STORAGE_KEY.as_slice(),
            Element::empty_big_sum_tree(),
            Some(transaction),
            None,
            &platform_version.drive,
        )?;

        let token_history_contract =
            load_system_data_contract(SystemDataContract::TokenHistory, platform_version)?;

        self.drive.insert_contract(
            &token_history_contract,
            *block_info,
            true,
            Some(transaction),
            platform_version,
        )?;

        let search_contract =
            load_system_data_contract(SystemDataContract::KeywordSearch, platform_version)?;

        self.drive.insert_contract(
            &search_contract,
            *block_info,
            true,
            Some(transaction),
            platform_version,
        )?;

        Ok(())
    }

    /// We introduced in version 11 Addresses
    fn transition_to_version_11(
        &self,
        transaction: &Transaction,
        platform_version: &PlatformVersion,
    ) -> Result<(), Error> {
        self.drive.grove_insert_if_not_exists(
            SubtreePath::empty(),
            &[RootTree::AddressBalances as u8],
            Element::empty_sum_tree(),
            Some(transaction),
            None,
            &platform_version.drive,
        )?;

        let path = Drive::addresses_path();
        self.drive.grove_insert_if_not_exists(
            path.as_slice().into(),
            &[CLEAR_ADDRESS_POOL_U8],
            Element::empty_provable_count_sum_tree(),
            Some(transaction),
            None,
            &platform_version.drive,
        )?;

        // SavedBlockTransactions for address-based transaction sync
        self.drive.grove_insert_if_not_exists(
            SubtreePath::empty(),
            &[RootTree::SavedBlockTransactions as u8],
            Element::empty_tree(),
            Some(transaction),
            None,
            &platform_version.drive,
        )?;

        // Address balances subtree under SavedBlockTransactions
        let saved_block_path = Drive::saved_block_transactions_path();
        self.drive.grove_insert_if_not_exists(
            saved_block_path.as_slice().into(),
            &[ADDRESS_BALANCES_KEY_U8],
            Element::empty_count_sum_tree(),
            Some(transaction),
            None,
            &platform_version.drive,
        )?;

        self.drive.grove_insert_if_not_exists(
            saved_block_path.as_slice().into(),
            &[COMPACTED_ADDRESS_BALANCES_KEY_U8],
            Element::empty_tree(),
            Some(transaction),
            None,
            &platform_version.drive,
        )?;

        self.drive.grove_insert_if_not_exists(
            saved_block_path.as_slice().into(),
            &[COMPACTED_ADDRESSES_EXPIRATION_TIME_KEY_U8],
            Element::empty_tree(),
            Some(transaction),
            None,
            &platform_version.drive,
        )?;

        Ok(())
    }

    /// We introduced in version 12 Shielded Pools.
    ///
    /// Builds the same `[ShieldedBalances]` subtree as a fresh genesis-12 chain
    /// (`Drive::create_initial_state_structure_v3`): a top-level
    /// `ShieldedBalances` SumTree containing the main shielded credit pool at
    /// `MAIN_SHIELDED_CREDIT_POOL_KEY`, and all eight pool subtrees. The pool and
    /// its children are built by the shared, sequential
    /// `Drive::insert_shielded_pool_structure` helper that the genesis path also
    /// calls — this is what guarantees a state-synced genesis-v12 node and an
    /// in-place-upgraded v12 node produce a byte-identical subtree root hash.
    fn transition_to_version_12(
        &self,
        transaction: &Transaction,
        platform_version: &PlatformVersion,
    ) -> Result<(), Error> {
        // Top-level ShieldedBalances SumTree — separate from AddressBalances so
        // per-pool internal trees cannot contaminate the address-credit
        // aggregate via sum propagation. Inserted here (not in the shared
        // helper) so it matches the genesis path, which creates this top-level
        // tree as a standalone non-batch insert before filling in the pool.
        self.drive.grove_insert_if_not_exists(
            SubtreePath::empty(),
            &[RootTree::ShieldedBalances as u8],
            Element::empty_sum_tree(),
            Some(transaction),
            None,
            &platform_version.drive,
        )?;

        // Main shielded credit pool + its eight child subtrees, built by the
        // SHARED sequential builder. CONSENSUS-CRITICAL: the genesis-v12 path
        // (`Drive::create_initial_state_structure_v3`) calls this exact same
        // helper, so both paths root the pool's parent Merk at
        // `SHIELDED_NOTES_KEY` (`[128]`) and produce a byte-identical
        // `[ShieldedBalances]` subtree.
        self.drive
            .insert_shielded_pool_structure(Some(transaction), platform_version)?;

        // Strip unknown top-level properties from all contract document type schemas.
        // The v1 document meta-schema enforces additionalProperties: false at the
        // document-type level.  Contracts created under the v0 meta-schema (which did
        // NOT forbid unknown keys) may carry stale properties that would fail
        // validation under v1.  We clean them up here so every stored contract
        // conforms to the v1 meta-schema going forward.
        self.drive
            .strip_unknown_document_schema_properties(transaction, &platform_version.drive)?;

        Ok(())
    }

    /// When transitioning to version 13 we register the document history
    /// contract, and re-store the DPNS contract whose v2 schema subscribes the
    /// `domain` document type to transfer, purchase and pricing history.
    fn transition_to_version_13(
        &self,
        block_info: &BlockInfo,
        transaction: &Transaction,
        platform_version: &PlatformVersion,
    ) -> Result<(), Error> {
        let document_history_contract =
            load_system_data_contract(SystemDataContract::DocumentHistory, platform_version)?;

        self.drive.insert_contract(
            &document_history_contract,
            *block_info,
            true,
            Some(transaction),
            platform_version,
        )?;

        // A ladder reaching past protocol version 14 in one block (12 straight to 15) gives
        // this rung a table holding DPNS v3, which only `transition_to_version_15` installs,
        // through its rebuild of the preorders: a plain update here would leave them under
        // v3, and the rebuild would then skip a type already stored as declared. This rung
        // installs v2 then, loaded as protocol version 14, the newest holding it, would. A
        // target of 13 or 14 loads v2 by its own table, as before.
        let dpns_platform_version = if platform_version.system_data_contracts.dpns > 2 {
            PlatformVersion::get(PROTOCOL_VERSION_14)?
        } else {
            platform_version
        };
        let dpns_contract =
            load_system_data_contract(SystemDataContract::DPNS, dpns_platform_version)?;

        self.drive.apply_contract(
            &dpns_contract,
            *block_info,
            true,
            None,
            Some(transaction),
            platform_version,
        )?;

        Ok(())
    }

    /// When transitioning to version 14 we re-store the DashPay contract whose
    /// v2 schema adds the optional public payment address fields to the
    /// `profile` document type (DIP-33), the withdrawals contract whose v2
    /// schema admits the terminal FAILED value of the `status` property, and
    /// register the app-connect contract that carries the wallet-to-app login
    /// handshake and the moderation charters contract that elected moderation
    /// teams apply through.
    fn transition_to_version_14(
        &self,
        block_info: &BlockInfo,
        transaction: &Transaction,
        platform_version: &PlatformVersion,
    ) -> Result<(), Error> {
        // Unsigned index value keys: from this version a property of an unsigned integer
        // type is keyed by its big-endian bytes (`serialize_value_for_key` 1), which sort as
        // the values do. Every key written before is rewritten first, under the contracts
        // that wrote it. The rewrite flips keys, so it must run once, as this transition does:
        // in the one block where a chain's protocol version reaches 14.
        self.drive
            .rekey_unsigned_integer_index_values(transaction, platform_version)?;

        let dashpay_contract =
            load_system_data_contract(SystemDataContract::Dashpay, platform_version)?;

        self.drive.apply_contract(
            &dashpay_contract,
            *block_info,
            true,
            None,
            Some(transaction),
            platform_version,
        )?;

        // Withdrawals contract v2: `status` admits the terminal FAILED value that
        // `rebroadcast_expired_withdrawal_documents` v2 writes for withdrawals whose asset
        // unlock Core can never mine, instead of re-signing them forever.
        let withdrawals_contract =
            load_system_data_contract(SystemDataContract::Withdrawals, platform_version)?;

        self.drive.apply_contract(
            &withdrawals_contract,
            *block_info,
            true,
            None,
            Some(transaction),
            platform_version,
        )?;

        // App-connect contract: the wallet's encrypted login response gets one system
        // contract id on every network from this version. Fresh
        // chains register it at genesis (`create_genesis_state` v2).
        //
        // Both contracts registered here are stored without storage flags, as genesis stores
        // system contracts: nobody owns their storage, and nothing ever refunds it.
        // `insert_contract`, which the upgrades to 6, 9 and 13 used, would give them and every
        // tree created with them the contract's flags, owned by the all-zero system owner.
        let app_connect_contract =
            load_system_data_contract(SystemDataContract::AppConnect, platform_version)?;

        self.drive.apply_contract(
            &app_connect_contract,
            *block_info,
            true,
            None,
            Some(transaction),
            platform_version,
        )?;

        // Moderation charters contract: the reasons, proposals, join requests and elected
        // charters of elected moderation teams, one system contract id on every network from
        // this version. Fresh chains register it at genesis (`create_genesis_state` v1, behind
        // the same version branch as app-connect).
        let moderation_charters_contract =
            load_system_data_contract(SystemDataContract::ModerationCharters, platform_version)?;

        self.drive.apply_contract(
            &moderation_charters_contract,
            *block_info,
            true,
            None,
            Some(transaction),
            platform_version,
        )?;

        // Contract version items: from this version the storage writer stores every
        // contract's version as a four-byte item beside it, and
        // `getDataContractsLatestVersions` reads and proves that item instead of the
        // contracts. Every contract stored before this block gets its item here.
        self.drive
            .add_version_items_to_all_contracts(transaction, platform_version)?;

        // ContractGroups root tree: identity-owned sets of contracts, contract document types
        // and contract tokens, with a backwards index from each member contract. Fresh chains
        // call the same helper from `create_initial_state_structure` v4.
        self.drive
            .insert_contract_groups_structure(Some(transaction), platform_version)?;

        // Token history contract v2: the claim document's `distributionType` admits the value 2
        // (OncePerIdentity) written for once-per-identity distribution claims.
        let token_history_contract =
            load_system_data_contract(SystemDataContract::TokenHistory, platform_version)?;

        // This update is reached only when crossing into protocol version 14.
        // Preserve existing storage ownership and let the flags merger account
        // growth at the current epoch; contracts without flags stay unflagged.
        let token_history_storage_flags = self
            .drive
            .fetch_contract(
                SystemDataContract::TokenHistory.id().to_buffer(),
                None,
                None,
                Some(transaction),
                platform_version,
            )
            .value?
            .and_then(|stored| {
                stored.storage_flags.as_ref().map(|flags| {
                    StorageFlags::new_single_epoch(
                        block_info.epoch.index,
                        flags.owner_id().copied(),
                    )
                })
            });

        self.drive.apply_contract(
            &token_history_contract,
            *block_info,
            true,
            token_history_storage_flags.map(Cow::Owned),
            Some(transaction),
            platform_version,
        )?;

        // Once-per-identity distributions root tree: one claims subtree per token that lets
        // every identity claim a fixed amount once. Fresh chains call the same helper from
        // `create_initial_state_structure` v4.
        self.drive
            .insert_once_per_identity_distributions_root_tree(
                Some(transaction),
                platform_version,
            )?;

        // Contract fee pot trees: the two sum trees, beside the voting balances, that hold what
        // every contract's document action fees have collected. Fresh chains call the same
        // helper from `create_initial_state_structure` v4, after the voting balances tree
        // exists, so both node populations build the same prefunded balances Merk.
        self.drive
            .insert_contract_fee_pot_trees(Some(transaction), platform_version)?;

        // Token shielded pools root: the BigSumTree under the Tokens tree that holds one Orchard
        // pool per token opting in (`TokenConfigurationV1::has_shielded_pool`).
        // CONSENSUS-CRITICAL: the genesis path (`Drive::create_initial_state_structure_v4`) calls
        // the same helper, so a chain born at this version and one upgraded to it build a
        // byte-identical `[Tokens]` subtree.
        //
        // Earlier protocol versions select this generation too, directly or through the later
        // ones that delegate to it, but they cannot reach this insert: the enclosing
        // `transition_to_version_14` is called only under the
        // `platform_version.protocol_version >= 14` guard in
        // `perform_events_on_first_block_of_protocol_change_v0`.
        self.drive
            .insert_token_shielded_pools_root_tree(Some(transaction), platform_version)?;
        // The document time to live trees: the documents expirations tree under `Misc`, which
        // indexes every document of a type declaring a `ttl` (a keyword protocol version 14
        // introduces) by when it expires, and the lifetime storage fee pools sum tree under
        // `Pools`, which holds their storage fees until an epoch change spreads them. Fresh
        // chains call the same helper in `create_initial_state_structure` v4, in the same
        // position: just before the withdrawal limit trees.
        self.drive
            .insert_document_ttl_trees(Some(transaction), platform_version)?;

        // Withdrawal limit trees under the withdrawals tree: the total credits history (the
        // daily withdrawal limit becomes a share of the total credits Platform held a day ago,
        // recorded every block), the credit inflows sum tree (every credit mint, so the daily
        // limit counts net outflow instead of gross) and Core's credit pool balance per Core
        // block read (the Core-anchored withdrawal limit). Through the same helper as genesis,
        // which also calls it last, so both build the withdrawals Merk by the same sequence of
        // inserts.
        self.drive
            .insert_withdrawal_limit_trees(Some(transaction), platform_version)?;

        // This helper is reachable only when the upgrade ladder crosses into protocol 14;
        // earlier versions selecting this generation cannot execute the backfill.
        self.drive
            .backfill_historical_credit_pool_nullifiers(transaction, platform_version)?;

        Ok(())
    }

    /// When transitioning to version 15 we re-store the DPNS contract whose v3
    /// schema checks a domain create with keywords instead of most of its data
    /// trigger, re-store the DashPay contract whose v3 schema states the checks of
    /// both its data triggers, create the vote decisions trees that yes/no polls
    /// live in, insert the decision proposals contract whose proposals open those
    /// polls, and reconcile the operator payouts of Platform's masternode list
    /// with Dash Core's.
    fn transition_to_version_15(
        &self,
        block_platform_state: &mut PlatformState,
        block_info: &BlockInfo,
        transaction: &Transaction,
        platform_version: &PlatformVersion,
    ) -> Result<(), Error> {
        // Operator payouts (v15 note 32): from this version they follow Core's diffs, and this
        // fixes once what earlier versions left stale. Reconciled against Core's list at the
        // last committed chain locked core height, the height the masternode list is at here;
        // this block's own diff to its chain locked height is applied afterwards, under this
        // version's rules. That height is chain locked and already processed, so every node's
        // Core holds it and reports the same list. This puts Core on the upgrade block's path
        // whatever the block's own height: a node whose Core cannot answer cannot execute the
        // upgrade block. It goes first, so a round whose Core cannot answer stops before the
        // rest of this transition's work.
        let core_height = block_platform_state.last_committed_core_height();
        self.reconcile_operator_payouts_with_core(
            block_platform_state,
            core_height,
            block_info,
            transaction,
            platform_version,
        )?;

        // DPNS contract v3 (v15 note 1): its preorders are unsalted, one per owner and name,
        // which no contract update can turn a unique index into, so the `preorder` type is
        // rebuilt and every preorder made before this block is deleted, unrefunded. The
        // `tombstone` type v3 adds is created as a contract update creates a type it adds.
        let dpns_contract = load_system_data_contract(SystemDataContract::DPNS, platform_version)?;

        self.drive.apply_contract_rebuilding_document_types(
            &dpns_contract,
            &[preorder::NAME],
            block_info,
            transaction,
            platform_version,
        )?;

        // DashPay contract v3 (v15 note 24): the checks of its two data triggers become schema
        // keywords. It only adds declarations and keeps every property stored as v2 stores it,
        // so the documents written under v1 and v2 read back unchanged; the upgrade replaces the
        // contract without the contract update checks, as the one to v2 did.
        let dashpay_contract =
            load_system_data_contract(SystemDataContract::Dashpay, platform_version)?;

        self.drive.apply_contract(
            &dashpay_contract,
            *block_info,
            true,
            None,
            Some(transaction),
            platform_version,
        )?;

        // Vote decisions trees: the active yes/no polls and the identity votes index of the
        // decisions branch. Fresh chains call the same helper from
        // `create_initial_state_structure` v4, behind a `>= 15` check on the chain's initial
        // protocol version, so both node populations build the decisions Merk from the same
        // sequence of inserts.
        self.drive
            .insert_vote_decisions_trees(Some(transaction), platform_version)?;

        // Decision proposals contract (v15 note 12): creating a proposal opens a yes/no poll on
        // it. Fresh chains register it at genesis (`create_genesis_state` v1, behind a `>= 15`
        // branch). Stored without storage flags, as genesis stores system contracts.
        let decision_proposals_contract =
            load_system_data_contract(SystemDataContract::DecisionProposals, platform_version)?;

        self.drive.apply_contract(
            &decision_proposals_contract,
            *block_info,
            true,
            None,
            Some(transaction),
            platform_version,
        )?;

        Ok(())
    }

    /// When transitioning to version 16 we replace the DashPay contract with its v4 (v16 note
    /// 22), insert the key exchange contract (v16 note 25) and add the emergency switches
    /// branch of the votes tree (v16 note 2) and the tree of the public keys stored for
    /// platform addresses (v16 note 12). The token marketplace
    /// is not part of version 16 (v16 note 1): its escrow trees and the token market contract
    /// come with the upgrade to its version.
    fn transition_to_version_16(
        &self,
        block_info: &BlockInfo,
        transaction: &Transaction,
        platform_version: &PlatformVersion,
    ) -> Result<(), Error> {
        // DashPay contract v4 (v16 note 22): a profile publishes a post-quantum Platform
        // address. The new property is last in position and every property v3 has keeps its
        // name, its position and its size, so the profiles written under v1, v2 and v3 read
        // back unchanged and none is rewritten; the upgrade replaces the contract without the
        // contract update checks and without storage flags, as the one to v3 did. At this
        // version a contract is written as its definitions, so the rewrite below finds this
        // one in the form a chain born at this version stores it in and leaves it.
        let dashpay_contract =
            load_system_data_contract(SystemDataContract::Dashpay, platform_version)?;

        self.drive.apply_contract(
            &dashpay_contract,
            *block_info,
            true,
            None,
            Some(transaction),
            platform_version,
        )?;

        // Key exchange contract (v16 note 25): two identities establish one secret in it. Fresh
        // chains register it at genesis (`create_genesis_state` v1, behind a `>= 16` branch).
        // Stored without storage flags, as genesis stores system contracts, and as its
        // definitions, the form the rewrite below leaves a contract in.
        let key_exchange_contract =
            load_system_data_contract(SystemDataContract::KeyExchange, platform_version)?;

        self.drive.apply_contract(
            &key_exchange_contract,
            *block_info,
            true,
            None,
            Some(transaction),
            platform_version,
        )?;

        // The emergency switches branch of the votes tree (v16 note 2): the statuses and the
        // flips trees, empty. The same helper builds them at genesis
        // (`create_initial_state_structure_v5`), so both node populations build the same
        // `[Votes]` subtree.
        self.drive
            .insert_emergency_switch_trees(Some(transaction), platform_version)?;

        // The tree of the public keys stored for platform addresses (v16 note 12), empty,
        // beside the tree of the balances. The same helper builds it at genesis
        // (`create_initial_state_structure_v5`), so both node populations build the same
        // `[AddressBalances]` subtree.
        self.drive
            .insert_address_public_keys_tree(Some(transaction), platform_version)?;

        // Contracts stored as typed definitions (v16 note 6): from this version a contract
        // registered or updated is stored as its definitions alone, and this rewrites every
        // contract already in state, each revision of a contract keeping its history
        // included, to the same form. A stored contract whose definitions would not give the
        // contract its stored bytes give is left as it is and read from its schemas as before,
        // so nothing a stored contract holds fails the block: an error here is one of reading
        // or writing state.
        self.drive
            .rewrite_contracts_as_definitions(transaction, platform_version)?;

        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::platform_types::masternode::payout_address::stored_payout_address;
    use crate::rpc::core::MockCoreRPCLike;
    use crate::test::helpers::setup::TestPlatformBuilder;
    use dpp::block::block_info::BlockInfo;
    use dpp::block::epoch::Epoch;
    use dpp::data_contract::accessors::v0::DataContractV0Getters;
    use dpp::platform_serialization::PLATFORM_BINCODE_CONFIG;
    use dpp::version::PlatformVersion;
    use drive::drive::credit_pools::epochs::epochs_root_tree_key_constants::KEY_LIFETIME_STORAGE_FEE_POOLS;
    use drive::drive::credit_pools::pools_path;
    use drive::drive::document::expiration::paths::DOCUMENTS_EXPIRATIONS_KEY;
    use drive::drive::identity::withdrawals::paths::{
        WITHDRAWAL_CORE_CREDIT_POOL_BALANCES_KEY, WITHDRAWAL_CREDIT_INFLOWS_SUM_TREE_KEY,
        WITHDRAWAL_TOTAL_CREDITS_HISTORY_KEY,
    };
    use drive::drive::shielded::paths::{
        shielded_credit_pool_path, MAIN_SHIELDED_CREDIT_POOL_KEY_U8, SHIELDED_ANCHORS_IN_POOL_KEY,
        SHIELDED_NOTES_KEY, SHIELDED_NULLIFIERS_KEY,
    };
    use drive::drive::tokens::paths::TOKEN_SHIELDED_POOLS_KEY;
    use drive::grovedb::operations::proof::{GroveDBProof, ProofBytes};
    use drive::grovedb::{PathQuery, Query};
    use drive::util::grove_operations::DirectQueryType;

    /// The hash the root tree `root` authenticates to in committed state: the value hash of
    /// its element, which commits to the Merk beneath it and so to everything the subtree
    /// holds and how it is arranged. Read from a raw proof of the element; GroveDB proves
    /// only committed state.
    fn committed_subtree_hash(
        platform: &crate::platform_types::platform::Platform<crate::rpc::core::MockCoreRPCLike>,
        root: u8,
        platform_version: &PlatformVersion,
    ) -> [u8; 32] {
        let grove_version = &platform_version.drive.grove_version;
        let query = drive::grovedb::PathQuery::new_single_key(vec![], vec![root]);
        let proof = platform
            .drive
            .grove
            .get_proved_path_query(&query, None, None, grove_version)
            .unwrap()
            .expect("expected to prove the root element");
        let (_, proved) = drive::grovedb::GroveDb::verify_query_raw(&proof, &query, grove_version)
            .expect("expected the proof of the root element to verify");
        assert_eq!(proved.len(), 1, "expected the root element alone");
        proved[0].proof
    }

    /// Recursively compares the GroveDB subtree rooted at `root_path` between
    /// two platforms and returns a list of human-readable differences (empty ⇒
    /// the two subtrees are byte-identical at every node, including every
    /// element's carried `root_key`, sum/count, value bytes, and the full set of
    /// child keys at every depth).
    ///
    /// This is the rigorous subtree-equality used by the boundary equivalence
    /// tests. We deliberately compare a *named subtree* rather than the whole-DB
    /// root hash: the whole DB also carries the genesis epoch's recorded
    /// protocol-version field (`[Pools, epoch_0, "v"]`), which legitimately
    /// differs between a chain *born* at vN and a chain born at v(N-1) then
    /// upgraded — that field is unrelated to how the boundary subtrees are
    /// constructed and must not pollute the equivalence check.
    fn collect_subtree_diffs(
        platform_genesis: &crate::platform_types::platform::Platform<
            crate::rpc::core::MockCoreRPCLike,
        >,
        platform_upgraded: &crate::platform_types::platform::Platform<
            crate::rpc::core::MockCoreRPCLike,
        >,
        upgraded_txn: &drive::grovedb::Transaction,
        root_path: Vec<Vec<u8>>,
    ) -> Vec<String> {
        use drive::grovedb::{PathQuery, Query, SizedQuery};
        use drive::query::QueryResultType;

        fn read_level(
            platform: &crate::platform_types::platform::Platform<crate::rpc::core::MockCoreRPCLike>,
            txn: drive::grovedb::TransactionArg,
            path: &[Vec<u8>],
        ) -> std::collections::BTreeMap<Vec<u8>, Element> {
            let mut q = Query::new();
            q.insert_all();
            let pq = PathQuery::new(path.to_vec(), SizedQuery::new(q, None, None));
            // A *query error* (as opposed to a legitimately empty subtree, which
            // returns Ok with no items) must fail the equivalence guard loudly —
            // swallowing it into an empty map could let `collect_subtree_diffs`
            // report "no diffs" when one side was actually unreadable, producing
            // a false GREEN. An empty Ok result correctly yields an empty map.
            let (results, _) = platform
                .drive
                .grove_get_raw_path_query(
                    &pq,
                    txn,
                    QueryResultType::QueryKeyElementPairResultType,
                    &mut vec![],
                    &platform
                        .state
                        .load()
                        .current_platform_version()
                        .expect("platform version")
                        .drive,
                )
                .unwrap_or_else(|e| {
                    panic!(
                        "equivalence guard: subtree read at path {:?} must succeed, got: {e}",
                        path.iter().map(hex::encode).collect::<Vec<_>>()
                    )
                });
            results.to_key_elements().into_iter().collect()
        }

        fn walk(
            platform_genesis: &crate::platform_types::platform::Platform<
                crate::rpc::core::MockCoreRPCLike,
            >,
            platform_upgraded: &crate::platform_types::platform::Platform<
                crate::rpc::core::MockCoreRPCLike,
            >,
            upgraded_txn: &drive::grovedb::Transaction,
            path: Vec<Vec<u8>>,
            depth: usize,
            diffs: &mut Vec<String>,
        ) {
            // Shielded/address subtrees are shallow; 16 is a safe recursion cap
            // that still covers the deepest commitment-tree internals.
            if depth > 16 {
                return;
            }
            let a_map = read_level(platform_genesis, None, &path);
            let b_map = read_level(platform_upgraded, Some(upgraded_txn), &path);

            let path_hex: Vec<String> = path.iter().map(hex::encode).collect();
            for (k, ea) in &a_map {
                match b_map.get(k) {
                    Some(eb) if eb == ea => {}
                    other => diffs.push(format!(
                        "path={:?} key={}\n  genesis={:?}\n  upgrade={:?}",
                        path_hex,
                        hex::encode(k),
                        ea,
                        other
                    )),
                }
            }
            for k in b_map.keys() {
                if !a_map.contains_key(k) {
                    diffs.push(format!(
                        "ONLY IN upgraded: path={:?} key={}",
                        path_hex,
                        hex::encode(k)
                    ));
                }
            }
            // Recurse only into subtrees present in both with a matching element.
            for (k, ea) in &a_map {
                let is_tree = matches!(
                    ea,
                    Element::Tree(..)
                        | Element::SumTree(..)
                        | Element::BigSumTree(..)
                        | Element::CountTree(..)
                        | Element::CountSumTree(..)
                        | Element::ProvableCountTree(..)
                        | Element::ProvableCountSumTree(..)
                );
                if is_tree && b_map.get(k) == Some(ea) {
                    let mut child = path.clone();
                    child.push(k.clone());
                    walk(
                        platform_genesis,
                        platform_upgraded,
                        upgraded_txn,
                        child,
                        depth + 1,
                        diffs,
                    );
                }
            }
        }

        let mut diffs = Vec::new();
        walk(
            platform_genesis,
            platform_upgraded,
            upgraded_txn,
            root_path,
            0,
            &mut diffs,
        );
        diffs
    }

    #[test]
    fn test_same_version_transition_is_noop() {
        let platform_version = PlatformVersion::latest();
        let platform = TestPlatformBuilder::new()
            .build_with_mock_rpc()
            .set_genesis_state();

        let transaction = platform.drive.grove.start_transaction();
        let platform_state = platform.state.load();

        let block_info = BlockInfo {
            time_ms: 1_000_000,
            height: 100,
            core_height: 100,
            epoch: Epoch::new(1).expect("expected epoch"),
        };

        // When previous == current, no transition_to_version_* should be triggered
        let result = platform.perform_events_on_first_block_of_protocol_change_v0(
            &platform_state,
            &mut PlatformState::clone(&platform_state),
            &block_info,
            &transaction,
            platform_version.protocol_version,
            platform_version,
        );

        assert!(result.is_ok());
    }

    /// Version 4 gives every owner identity the OWNER key of its masternode's owner address,
    /// after the keys it has. A masternode without an owner identity is skipped before its
    /// owner address is read. One with an owner identity but no owner address (a shared
    /// masternode) has no key to give, so the transition fails with `DashCoreBadResponseError`
    /// instead of leaving the identity without an OWNER key.
    #[test]
    fn should_fail_transition_to_version_4_for_an_owner_identity_whose_masternode_has_no_owner_address(
    ) {
        use dpp::dashcore::{ProTxHash, Txid};
        use dpp::dashcore_rpc::dashcore_rpc_json::{DMNState, MasternodeListItem, MasternodeType};
        use dpp::identity::accessors::IdentityGettersV0;
        use dpp::identity::identity_public_key::accessors::v0::IdentityPublicKeyGettersV0;
        use dpp::identity::{Identity, KeyID, Purpose};
        use std::collections::BTreeMap;

        let platform_version = PlatformVersion::get(4).expect("expected protocol version 4");
        let platform = TestPlatformBuilder::new()
            .with_initial_protocol_version(platform_version.protocol_version)
            .build_with_mock_rpc()
            .set_genesis_state();

        // A masternode as Core lists it; a shared one has no owner, payout or collateral
        // address.
        let masternode =
            |pro_tx_hash: [u8; 32], owner_address: Option<[u8; 20]>| MasternodeListItem {
                node_type: MasternodeType::Regular,
                pro_tx_hash: ProTxHash::from_byte_array(pro_tx_hash),
                collateral_hash: Txid::from_byte_array([0x41; 32]),
                collateral_index: 0,
                collateral_address: owner_address.map(|_| [0x42; 20]),
                operator_reward: 0.0,
                state: DMNState {
                    service: "1.2.3.4:9999".parse().expect("socket address"),
                    registered_height: 0,
                    pose_revived_height: None,
                    pose_ban_height: None,
                    revocation_reason: 0,
                    owner_address,
                    voting_address: [0x43; 20],
                    payout_address: owner_address.map(|_| stored_payout_address([0x44; 20])),
                    payouts: None,
                    pub_key_operator: vec![0x45; 48],
                    operator_payout_address: None,
                    platform_node_id: None,
                    #[allow(deprecated)]
                    legacy_platform_p2p_port: None,
                    #[allow(deprecated)]
                    legacy_platform_http_port: None,
                    addresses: None,
                },
            };
        let owner_address = [0x46; 20];
        let with_owner_address = [0x47; 32];
        let shared_without_owner_identity = [0x48; 32];
        let shared_with_owner_identity = [0x49; 32];

        // Owner identities as created before version 4: only the TRANSFER key id 0.
        for pro_tx_hash in [with_owner_address, shared_with_owner_identity] {
            let mut identity =
                Identity::create_basic_identity(pro_tx_hash.into(), platform_version)
                    .expect("expected an identity");
            identity.add_public_keys([
                Platform::<MockCoreRPCLike>::get_owner_identity_withdrawal_key(
                    [0x44; 20],
                    0,
                    platform_version,
                )
                .expect("expected a withdrawal key"),
            ]);
            platform
                .drive
                .add_new_identity(
                    identity,
                    true,
                    &BlockInfo::default(),
                    true,
                    None,
                    platform_version,
                )
                .expect("expected to add the owner identity");
        }

        let transaction = platform.drive.grove.start_transaction();
        let platform_state_with = |masternodes: Vec<MasternodeListItem>| {
            let mut platform_state = platform.state.load().as_ref().clone();
            for masternode in masternodes {
                platform_state.insert_masternode(masternode);
            }
            platform_state
        };

        platform
            .transition_to_version_4(
                &platform_state_with(vec![
                    masternode(with_owner_address, Some(owner_address)),
                    masternode(shared_without_owner_identity, None),
                ]),
                &BlockInfo::default(),
                &transaction,
                platform_version,
            )
            .expect("expected a masternode without an owner identity to be skipped");
        assert_eq!(
            platform
                .drive
                .fetch_full_identity(with_owner_address, Some(&transaction), platform_version)
                .expect("expected to fetch the owner identity")
                .expect("expected the owner identity to exist")
                .public_keys()
                .iter()
                .map(|(key_id, key)| (*key_id, (key.purpose(), key.data().to_vec())))
                .collect::<BTreeMap<KeyID, (Purpose, Vec<u8>)>>(),
            BTreeMap::from([
                (0, (Purpose::TRANSFER, vec![0x44; 20])),
                (1, (Purpose::OWNER, owner_address.to_vec())),
            ])
        );

        match platform.transition_to_version_4(
            &platform_state_with(vec![masternode(shared_with_owner_identity, None)]),
            &BlockInfo::default(),
            &transaction,
            platform_version,
        ) {
            Err(Error::Execution(ExecutionError::DashCoreBadResponseError(message))) => assert!(
                message.ends_with("has no owner address"),
                "unexpected message: {message}"
            ),
            other => panic!("expected DashCoreBadResponseError, got {other:?}"),
        }
    }

    #[test]
    fn test_transition_to_version_6_inserts_wallet_utils_contract() {
        let platform_version = PlatformVersion::latest();
        let platform = TestPlatformBuilder::new()
            .build_with_mock_rpc()
            .set_genesis_state();

        let transaction = platform.drive.grove.start_transaction();
        let platform_state = platform.state.load();

        let block_info = BlockInfo {
            time_ms: 1_000_000,
            height: 100,
            core_height: 100,
            epoch: Epoch::new(1).expect("expected epoch"),
        };

        // Transition from version 5 to current (which is >= 6)
        // should insert the wallet utils contract
        let result = platform.transition_to_version_6(&block_info, &transaction, platform_version);

        assert!(result.is_ok());

        // Verify the contract was inserted by loading it
        let wallet_utils_contract = dpp::system_data_contracts::load_system_data_contract(
            dpp::data_contracts::SystemDataContract::WalletUtils,
            platform_version,
        )
        .expect("expected to load wallet utils contract");

        use dpp::data_contract::accessors::v0::DataContractV0Getters;
        let (_fee_result, contract_fetch_info) = platform
            .drive
            .get_contract_with_fetch_info_and_fee(
                *wallet_utils_contract.id().as_bytes(),
                None,
                false,
                Some(&transaction),
                platform_version,
            )
            .expect("expected to fetch contract");
        assert!(
            contract_fetch_info.is_some(),
            "WalletUtils contract should exist after transition_to_version_6"
        );
    }

    #[test]
    fn test_transition_to_version_13_inserts_document_history_contract_and_updates_dpns() {
        use dpp::data_contract::accessors::v0::DataContractV0Getters;
        use dpp::data_contract::document_type::accessors::DocumentTypeV0Getters;

        // A chain born at protocol version 12: DPNS v1 is stored and the
        // domain document type is not subscribed to history
        let platform = TestPlatformBuilder::new()
            .with_initial_protocol_version(12)
            .build_with_mock_rpc()
            .set_genesis_state();

        let platform_version = PlatformVersion::get(13).expect("expected platform version 13");

        let transaction = platform.drive.grove.start_transaction();

        let block_info = BlockInfo {
            time_ms: 1_000_000,
            height: 100,
            core_height: 100,
            epoch: Epoch::new(1).expect("expected epoch"),
        };

        // The PV12 genesis must NOT contain the document history contract:
        // it only comes into existence through this transition
        let (_fee_result, pre_upgrade_fetch_info) = platform
            .drive
            .get_contract_with_fetch_info_and_fee(
                *dpp::data_contracts::SystemDataContract::DocumentHistory
                    .id()
                    .as_bytes(),
                None,
                false,
                Some(&transaction),
                platform_version,
            )
            .expect("expected to fetch contract");
        assert!(
            pre_upgrade_fetch_info.is_none(),
            "DocumentHistory contract must not exist before transition_to_version_13"
        );

        let result = platform.transition_to_version_13(&block_info, &transaction, platform_version);

        assert!(result.is_ok(), "transition failed: {:?}", result.err());

        // The document history contract must exist in the state
        let (_fee_result, contract_fetch_info) = platform
            .drive
            .get_contract_with_fetch_info_and_fee(
                *dpp::data_contracts::SystemDataContract::DocumentHistory
                    .id()
                    .as_bytes(),
                None,
                false,
                Some(&transaction),
                platform_version,
            )
            .expect("expected to fetch contract");
        assert!(
            contract_fetch_info.is_some(),
            "DocumentHistory contract should exist after transition_to_version_13"
        );

        // The stored DPNS contract must now be v2: the domain document type
        // subscribes to transfer, purchase and pricing history
        let (_fee_result, dpns_fetch_info) = platform
            .drive
            .get_contract_with_fetch_info_and_fee(
                *dpp::data_contracts::SystemDataContract::DPNS
                    .id()
                    .as_bytes(),
                None,
                false,
                Some(&transaction),
                platform_version,
            )
            .expect("expected to fetch DPNS contract");

        let dpns_fetch_info = dpns_fetch_info.expect("expected the DPNS contract to exist");

        let domain = dpns_fetch_info
            .contract
            .document_type_for_name("domain")
            .expect("expected the domain document type");

        assert!(domain.documents_keep_transfer_history());
        assert!(domain.documents_keep_purchase_history());
        assert!(domain.documents_keep_pricing_history());
    }

    #[test]
    fn test_transition_to_version_14_updates_dashpay_with_payment_address_fields() {
        use dpp::data_contract::accessors::v0::DataContractV0Getters;
        use dpp::data_contract::document_type::accessors::DocumentTypeV0Getters;

        // A chain born at protocol version 13: DashPay v1 is stored and the
        // profile document type has no payment address fields.
        let platform = TestPlatformBuilder::new()
            .with_initial_protocol_version(13)
            .build_with_mock_rpc()
            .set_genesis_state();

        let platform_version = PlatformVersion::get(14).expect("expected platform version 14");

        let transaction = platform.drive.grove.start_transaction();

        let block_info = BlockInfo {
            time_ms: 1_000_000,
            height: 100,
            core_height: 100,
            epoch: Epoch::new(1).expect("expected epoch"),
        };

        // Before the transition the stored DashPay profile must be v1: no
        // corePaymentAddress / platformPaymentAddress properties.
        let (_fee_result, pre_upgrade_fetch_info) = platform
            .drive
            .get_contract_with_fetch_info_and_fee(
                *dpp::data_contracts::SystemDataContract::Dashpay
                    .id()
                    .as_bytes(),
                None,
                false,
                Some(&transaction),
                platform_version,
            )
            .expect("expected to fetch DashPay contract");
        let pre_profile = pre_upgrade_fetch_info
            .expect("expected the DashPay contract to exist at genesis")
            .contract
            .document_type_for_name("profile")
            .expect("expected the profile document type")
            .properties()
            .keys()
            .cloned()
            .collect::<Vec<_>>();
        assert!(
            !pre_profile.iter().any(|p| p == "corePaymentAddress"),
            "profile must not carry corePaymentAddress before transition_to_version_14"
        );
        assert!(
            !pre_profile.iter().any(|p| p == "platformPaymentAddress"),
            "profile must not carry platformPaymentAddress before transition_to_version_14"
        );

        assert!(!pre_profile.iter().any(|p| p == "shieldedAddress"));

        let result = platform.transition_to_version_14(&block_info, &transaction, platform_version);
        assert!(result.is_ok(), "transition failed: {:?}", result.err());

        // After the transition the stored DashPay contract must be v2: the
        // profile document type gains the two optional payment address fields.
        let (_fee_result, dashpay_fetch_info) = platform
            .drive
            .get_contract_with_fetch_info_and_fee(
                *dpp::data_contracts::SystemDataContract::Dashpay
                    .id()
                    .as_bytes(),
                None,
                false,
                Some(&transaction),
                platform_version,
            )
            .expect("expected to fetch DashPay contract");

        let profile = dashpay_fetch_info
            .expect("expected the DashPay contract to exist")
            .contract
            .document_type_for_name("profile")
            .expect("expected the profile document type")
            .properties()
            .keys()
            .cloned()
            .collect::<Vec<_>>();

        assert!(
            profile.iter().any(|p| p == "corePaymentAddress"),
            "profile must carry corePaymentAddress after transition_to_version_14"
        );
        assert!(
            profile.iter().any(|p| p == "platformPaymentAddress"),
            "profile must carry platformPaymentAddress after transition_to_version_14"
        );
        assert!(profile.iter().any(|p| p == "shieldedAddress"));
    }

    #[test]
    fn should_rekey_unsigned_index_values_on_transition_to_version_14() {
        use dpp::data_contract::accessors::v0::DataContractV0Getters;
        use dpp::data_contract::DataContractFactory;
        use dpp::document::{Document, DocumentV0};
        use dpp::platform_value::{platform_value, Value};
        use drive::config::DriveConfig;
        use drive::query::{
            CountMode, DocumentCountRequest, DocumentCountResponse, WhereClause, WhereOperator,
        };
        use drive::util::object_size_info::DocumentInfo::DocumentRefInfo;
        use drive::util::object_size_info::{DocumentAndContractInfo, OwnedDocumentInfo};
        use drive::util::storage_flags::StorageFlags;
        use std::borrow::Cow;
        use std::collections::BTreeMap;

        let platform = TestPlatformBuilder::new()
            .with_initial_protocol_version(13)
            .build_with_mock_rpc()
            .set_genesis_state();
        let platform_version_13 = PlatformVersion::get(13).expect("expected platform version 13");
        let platform_version = PlatformVersion::latest();
        let transaction = platform.drive.grove.start_transaction();

        // A u8 grade (its bounds pick u8) under a range-countable index, written at 13
        let contract = DataContractFactory::new(13)
            .expect("expected a contract factory")
            .create_with_value_config(
                Identifier::new([7; 32]),
                0,
                platform_value!({ "grade": {
                    "type": "object",
                    "properties": {
                        "grade": {"type": "integer", "minimum": 0, "maximum": 255, "position": 0},
                    },
                    "required": ["grade"],
                    "indices": [{
                        "name": "byGrade",
                        "properties": [{"grade": "asc"}],
                        "countable": "countable",
                        "rangeCountable": true,
                    }],
                    "additionalProperties": false,
                }}),
                None,
                None,
            )
            .expect("expected the grade contract")
            .data_contract_owned();
        platform
            .drive
            .apply_contract(
                &contract,
                BlockInfo::default(),
                true,
                StorageFlags::optional_default_as_cow(),
                Some(&transaction),
                platform_version_13,
            )
            .expect("expected to apply the grade contract");
        let document_type = contract
            .document_type_for_name("grade")
            .expect("expected the grade type");
        for (id, grade) in [5u8, 100, 127, 128, 150, 200, 255].into_iter().enumerate() {
            let document: Document = DocumentV0 {
                id: Identifier::new([id as u8 + 1; 32]),
                owner_id: Identifier::new([1; 32]),
                properties: BTreeMap::from([("grade".to_string(), Value::U8(grade))]),
                ..Default::default()
            }
            .into();
            platform
                .drive
                .add_document_for_contract(
                    DocumentAndContractInfo {
                        owned_document_info: OwnedDocumentInfo {
                            document_info: DocumentRefInfo((
                                &document,
                                Some(Cow::Owned(StorageFlags::SingleEpoch(0))),
                            )),
                            owner_id: None,
                        },
                        contract: &contract,
                        document_type,
                    },
                    false,
                    BlockInfo::default(),
                    true,
                    Some(&transaction),
                    platform_version_13,
                )
                .expect("expected to insert the grade document");
        }

        let block_info = BlockInfo {
            time_ms: 1_000_000,
            height: 100,
            core_height: 100,
            epoch: Epoch::new(1).expect("expected epoch"),
        };
        platform
            .transition_to_version_14(&block_info, &transaction, platform_version)
            .expect("expected the transition to succeed");

        let drive_config = DriveConfig::default();
        let count = |operator, value| match platform
            .drive
            .execute_document_count_request(
                DocumentCountRequest {
                    contract: &contract,
                    document_type,
                    where_clauses: vec![WhereClause {
                        field: "grade".to_string(),
                        operator,
                        value,
                    }],
                    order_clauses: Vec::new(),
                    mode: CountMode::Aggregate,
                    limit: None,
                    prove: false,
                    drive_config: &drive_config,
                    resolved_time_ranges: vec![],
                },
                Some(&transaction),
                platform_version,
            )
            .expect("expected the count")
        {
            DocumentCountResponse::Aggregate(count) => count,
            other => panic!("expected an aggregate count, got {other:?}"),
        };
        assert_eq!(count(WhereOperator::GreaterThan, Value::U8(100)), 5);
        assert_eq!(
            count(
                WhereOperator::Between,
                Value::Array(vec![Value::U8(100), Value::U8(200)])
            ),
            5
        );
    }

    #[test]
    fn should_insert_moderation_charters_on_transition_to_version_14() {
        use dpp::data_contract::accessors::v0::DataContractV0Getters;

        // A chain born at protocol version 13 has no moderation charters contract: it is
        // neither in that genesis state nor active for the system contract cache.
        let platform = TestPlatformBuilder::new()
            .with_initial_protocol_version(13)
            .build_with_mock_rpc()
            .set_genesis_state();

        let platform_version_13 = PlatformVersion::get(13).expect("expected platform version 13");
        let platform_version = PlatformVersion::latest();
        let moderation_charters_id = SystemDataContract::ModerationCharters.id();

        let transaction = platform.drive.grove.start_transaction();

        assert!(
            platform
                .drive
                .fetch_contract(
                    moderation_charters_id.to_buffer(),
                    None,
                    None,
                    Some(&transaction),
                    platform_version_13,
                )
                .value
                .expect("expected to query the moderation charters contract")
                .is_none(),
            "the moderation charters contract must not exist before transition_to_version_14"
        );

        let block_info = BlockInfo {
            time_ms: 1_000_000,
            height: 100,
            core_height: 100,
            epoch: Epoch::new(1).expect("expected epoch"),
        };

        platform
            .transition_to_version_14(&block_info, &transaction, platform_version)
            .expect("expected the transition to succeed");

        let stored = platform
            .drive
            .fetch_contract(
                moderation_charters_id.to_buffer(),
                None,
                None,
                Some(&transaction),
                platform_version,
            )
            .value
            .expect("expected to fetch the moderation charters contract")
            .expect("the moderation charters contract must exist after transition_to_version_14");

        assert_eq!(stored.contract.id(), moderation_charters_id);
        assert_eq!(stored.contract.owner_id(), Identifier::from([0u8; 32]));
        assert_eq!(stored.contract.document_types().len(), 7);
        assert_eq!(
            platform
                .drive
                .fetch_contract_version(
                    moderation_charters_id.to_buffer(),
                    Some(&transaction),
                    platform_version
                )
                .expect("expected to read the version item"),
            Some(stored.contract.version()),
            "the moderation charters contract has its version item after the transition"
        );
        assert!(platform
            .drive
            .cache
            .system_data_contracts
            .find_by_id(moderation_charters_id, platform_version)
            .expect("expected the post-activation lookup to succeed")
            .is_some());
    }

    #[test]
    fn should_insert_app_connect_on_transition_to_version_14() {
        use dpp::data_contract::accessors::v0::DataContractV0Getters;

        // A chain born at protocol version 13 has no app-connect contract: it
        // is neither in that genesis state nor active for the system contract
        // cache.
        let platform = TestPlatformBuilder::new()
            .with_initial_protocol_version(13)
            .build_with_mock_rpc()
            .set_genesis_state();

        let platform_version_13 = PlatformVersion::get(13).expect("expected platform version 13");
        let platform_version = PlatformVersion::latest();
        let app_connect_id = SystemDataContract::AppConnect.id();

        let transaction = platform.drive.grove.start_transaction();

        assert!(
            platform
                .drive
                .fetch_contract(
                    app_connect_id.to_buffer(),
                    None,
                    None,
                    Some(&transaction),
                    platform_version_13,
                )
                .value
                .expect("expected to query the app-connect contract")
                .is_none(),
            "the app-connect contract must not exist before transition_to_version_14"
        );
        assert!(platform
            .drive
            .cache
            .system_data_contracts
            .find_by_id(app_connect_id, platform_version_13)
            .expect("expected the pre-activation lookup to succeed")
            .is_none());

        let block_info = BlockInfo {
            time_ms: 1_000_000,
            height: 100,
            core_height: 100,
            epoch: Epoch::new(1).expect("expected epoch"),
        };

        platform
            .transition_to_version_14(&block_info, &transaction, platform_version)
            .expect("expected the transition to succeed");

        let stored = platform
            .drive
            .fetch_contract(
                app_connect_id.to_buffer(),
                None,
                None,
                Some(&transaction),
                platform_version,
            )
            .value
            .expect("expected to fetch the app-connect contract")
            .expect("the app-connect contract must exist after transition_to_version_14");

        assert_eq!(stored.contract.id(), app_connect_id);
        assert_eq!(stored.contract.owner_id(), Identifier::from([0u8; 32]));
        assert!(stored
            .contract
            .document_type_for_name("loginKeyResponse")
            .is_ok());
        assert_eq!(stored.contract.document_types().len(), 1);

        // Stored beside its version item, like every contract from this version on.
        assert_eq!(
            platform
                .drive
                .fetch_contract_version(
                    app_connect_id.to_buffer(),
                    Some(&transaction),
                    platform_version
                )
                .expect("expected to read the version item"),
            Some(stored.contract.version()),
            "the app-connect contract has its version item after the transition"
        );

        assert!(platform
            .drive
            .cache
            .system_data_contracts
            .find_by_id(app_connect_id, platform_version)
            .expect("expected the post-activation lookup to succeed")
            .is_some());
    }

    #[test]
    fn should_insert_decision_proposals_on_transition_to_version_15() {
        // A chain born at protocol version 14 has no decision proposals contract: it is
        // neither in that genesis state nor active for the system contract cache.
        let platform = TestPlatformBuilder::new()
            .with_initial_protocol_version(14)
            .build_with_mock_rpc()
            .with_no_core_masternodes()
            .set_genesis_state();

        let platform_version_14 = PlatformVersion::get(14).expect("expected platform version 14");
        let platform_version = PlatformVersion::latest();
        let decision_proposals_id = SystemDataContract::DecisionProposals.id();

        let transaction = platform.drive.grove.start_transaction();

        assert!(
            platform
                .drive
                .fetch_contract(
                    decision_proposals_id.to_buffer(),
                    None,
                    None,
                    Some(&transaction),
                    platform_version_14,
                )
                .value
                .expect("expected to query the decision proposals contract")
                .is_none(),
            "the decision proposals contract must not exist before transition_to_version_15"
        );
        assert!(platform
            .drive
            .cache
            .system_data_contracts
            .find_by_id(decision_proposals_id, platform_version_14)
            .expect("expected the pre-activation lookup to succeed")
            .is_none());

        let block_info = BlockInfo {
            time_ms: 1_000_000,
            height: 100,
            core_height: 100,
            epoch: Epoch::new(1).expect("expected epoch"),
        };

        platform
            .transition_to_version_15(
                &mut PlatformState::clone(&platform.state.load()),
                &block_info,
                &transaction,
                platform_version,
            )
            .expect("expected the transition to succeed");

        let stored = platform
            .drive
            .fetch_contract(
                decision_proposals_id.to_buffer(),
                None,
                None,
                Some(&transaction),
                platform_version,
            )
            .value
            .expect("expected to fetch the decision proposals contract")
            .expect("the decision proposals contract must exist after transition_to_version_15");

        assert_eq!(stored.contract.id(), decision_proposals_id);
        assert_eq!(stored.contract.owner_id(), Identifier::from([0u8; 32]));
        for document_type in ["proposal", "multipleChoiceProposal", "choice"] {
            assert!(stored
                .contract
                .document_type_for_name(document_type)
                .is_ok());
        }
        assert_eq!(stored.contract.document_types().len(), 3);
        assert_eq!(
            platform
                .drive
                .fetch_contract_version(
                    decision_proposals_id.to_buffer(),
                    Some(&transaction),
                    platform_version
                )
                .expect("expected to read the version item"),
            Some(stored.contract.version()),
            "the decision proposals contract has its version item after the transition"
        );
        assert!(platform
            .drive
            .cache
            .system_data_contracts
            .find_by_id(decision_proposals_id, platform_version)
            .expect("expected the post-activation lookup to succeed")
            .is_some());
    }

    /// Reads the `status` enum of the stored withdrawals contract's `withdrawal` document
    /// type, the contract-level record of which statuses a withdrawal may carry.
    fn stored_withdrawal_status_enum(
        platform: &crate::platform_types::platform::Platform<crate::rpc::core::MockCoreRPCLike>,
        transaction: &Transaction,
        platform_version: &PlatformVersion,
    ) -> Vec<u64> {
        use dpp::data_contract::accessors::v0::DataContractV0Getters;
        use dpp::data_contract::document_type::accessors::DocumentTypeV0Getters;

        let (_fee_result, fetch_info) = platform
            .drive
            .get_contract_with_fetch_info_and_fee(
                *dpp::data_contracts::SystemDataContract::Withdrawals
                    .id()
                    .as_bytes(),
                None,
                false,
                Some(transaction),
                platform_version,
            )
            .expect("expected to fetch the withdrawals contract");

        let schema = fetch_info
            .expect("expected the withdrawals contract to exist")
            .contract
            .document_type_for_name("withdrawal")
            .expect("expected the withdrawal document type")
            .schema()
            .clone()
            .try_into_validating_json()
            .expect("expected the document type schema to convert to JSON");

        schema["properties"]["status"]["enum"]
            .as_array()
            .expect("expected the status enum")
            .iter()
            .map(|value| value.as_u64().expect("expected an integer status"))
            .collect()
    }

    #[test]
    fn test_transition_to_version_14_updates_withdrawals_with_failed_status() {
        // A chain born at protocol version 13 stores the withdrawals contract v1, whose
        // `status` enum stops at EXPIRED (4).
        let platform = TestPlatformBuilder::new()
            .with_initial_protocol_version(13)
            .build_with_mock_rpc()
            .set_genesis_state();

        let platform_version = PlatformVersion::get(14).expect("expected platform version 14");

        let transaction = platform.drive.grove.start_transaction();

        let block_info = BlockInfo {
            time_ms: 1_000_000,
            height: 100,
            core_height: 100,
            epoch: Epoch::new(1).expect("expected epoch"),
        };

        assert_eq!(
            stored_withdrawal_status_enum(&platform, &transaction, platform_version),
            vec![0, 1, 2, 3, 4],
            "the withdrawals contract must be v1 before transition_to_version_14"
        );

        let result = platform.transition_to_version_14(&block_info, &transaction, platform_version);
        assert!(result.is_ok(), "transition failed: {:?}", result.err());

        assert_eq!(
            stored_withdrawal_status_enum(&platform, &transaction, platform_version),
            vec![0, 1, 2, 3, 4, 5],
            "the withdrawals contract must admit FAILED after transition_to_version_14"
        );
    }

    fn stored_token_history_claim_distribution_type_enum(
        platform: &Platform<MockCoreRPCLike>,
        transaction: &Transaction,
        platform_version: &PlatformVersion,
    ) -> Vec<u64> {
        use dpp::data_contract::accessors::v0::DataContractV0Getters;
        use dpp::data_contract::document_type::accessors::DocumentTypeV0Getters;

        let (_fee_result, fetch_info) = platform
            .drive
            .get_contract_with_fetch_info_and_fee(
                *SystemDataContract::TokenHistory.id().as_bytes(),
                None,
                false,
                Some(transaction),
                platform_version,
            )
            .expect("expected to fetch the token history contract");

        let schema = fetch_info
            .expect("expected the token history contract to exist")
            .contract
            .document_type_for_name("claim")
            .expect("expected the claim document type")
            .schema()
            .clone()
            .try_into_validating_json()
            .expect("expected the document type schema to convert to JSON");

        schema["properties"]["distributionType"]["enum"]
            .as_array()
            .expect("expected the distributionType enum")
            .iter()
            .map(|value| {
                value
                    .as_u64()
                    .expect("expected an integer distribution type")
            })
            .collect()
    }

    #[test]
    fn test_transition_to_version_14_adds_once_per_identity_distributions() {
        use drive::drive::tokens::paths::{
            token_distributions_root_path, TOKEN_ONCE_PER_IDENTITY_DISTRIBUTIONS_KEY,
        };
        use drive::util::grove_operations::DirectQueryType;

        // A chain born at protocol version 13 stores the token history contract v1, whose claim
        // `distributionType` enum stops at Perpetual (1), and has no once-per-identity
        // distributions tree.
        let platform = TestPlatformBuilder::new()
            .with_initial_protocol_version(13)
            .build_with_mock_rpc()
            .set_genesis_state();

        let platform_version = PlatformVersion::get(14).expect("expected platform version 14");

        let transaction = platform.drive.grove.start_transaction();

        let tree_exists = |transaction: &Transaction| {
            platform
                .drive
                .grove_has_raw(
                    (&token_distributions_root_path()).into(),
                    &[TOKEN_ONCE_PER_IDENTITY_DISTRIBUTIONS_KEY],
                    DirectQueryType::StatefulDirectQuery,
                    Some(transaction),
                    &mut vec![],
                    &platform_version.drive,
                )
                .expect("expected to query the once-per-identity distributions tree")
        };
        assert!(
            !tree_exists(&transaction),
            "protocol version 13 has no once-per-identity distributions tree"
        );
        assert_eq!(
            stored_token_history_claim_distribution_type_enum(
                &platform,
                &transaction,
                platform_version
            ),
            vec![0, 1],
            "the token history contract must be v1 before transition_to_version_14"
        );

        let block_info = BlockInfo {
            time_ms: 1_000_000,
            height: 100,
            core_height: 100,
            epoch: Epoch::new(1).expect("expected epoch"),
        };

        platform
            .transition_to_version_14(&block_info, &transaction, platform_version)
            .expect("expected version 14 transition to succeed");

        assert!(tree_exists(&transaction));
        assert_eq!(
            stored_token_history_claim_distribution_type_enum(
                &platform,
                &transaction,
                platform_version
            ),
            vec![0, 1, 2],
            "the token history contract must admit OncePerIdentity after transition_to_version_14"
        );

        // A chain born at version 14 has the tree from genesis.
        let genesis_platform = TestPlatformBuilder::new()
            .with_initial_protocol_version(14)
            .build_with_mock_rpc()
            .set_genesis_state();
        let genesis_transaction = genesis_platform.drive.grove.start_transaction();
        assert!(genesis_platform
            .drive
            .grove_has_raw(
                (&token_distributions_root_path()).into(),
                &[TOKEN_ONCE_PER_IDENTITY_DISTRIBUTIONS_KEY],
                DirectQueryType::StatefulDirectQuery,
                Some(&genesis_transaction),
                &mut vec![],
                &platform_version.drive,
            )
            .expect("expected to query the once-per-identity distributions tree"));
        assert_eq!(
            stored_token_history_claim_distribution_type_enum(
                &genesis_platform,
                &genesis_transaction,
                platform_version
            ),
            vec![0, 1, 2],
        );
    }

    /// The v13→v14 boundary through the production dispatcher
    /// (`perform_events_on_first_block_of_protocol_change`), with a v1 profile
    /// stored before the upgrade and the contract cache warmed: the dispatcher
    /// must select the v14 transition, the refreshed contract must carry both
    /// payment address fields, and the legacy profile bytes must stay readable
    /// through normal Drive queries against the refreshed contract.
    #[tokio::test]
    async fn test_protocol_change_v13_to_v14_upgrades_dashpay_and_keeps_v1_profiles_readable() {
        use crate::execution::validation::state_transition::tests::setup_identity;
        use crate::platform_types::state_transitions_processing_result::StateTransitionExecutionResult;
        use assert_matches::assert_matches;
        use dpp::dash_to_credits;
        use dpp::data_contract::accessors::v0::DataContractV0Getters;
        use dpp::data_contract::document_type::accessors::DocumentTypeV0Getters;
        use dpp::data_contract::document_type::random_document::{
            CreateRandomDocument, DocumentFieldFillSize, DocumentFieldFillType,
        };
        use dpp::document::{DocumentV0Getters, DocumentV0Setters};
        use dpp::identity::accessors::IdentityGettersV0;
        use dpp::platform_value::Bytes32;
        use dpp::serialization::PlatformSerializable;
        use dpp::state_transition::batch_transition::methods::v0::DocumentsBatchTransitionMethodsV0;
        use dpp::state_transition::batch_transition::BatchTransition;
        use drive::drive::document::query::QueryDocumentsOutcomeV0Methods;
        use drive::query::DriveDocumentQuery;
        use rand::rngs::StdRng;
        use rand::SeedableRng;

        let platform_version_13 = PlatformVersion::get(13).expect("expected platform version 13");
        let platform_version_14 = PlatformVersion::get(14).expect("expected platform version 14");

        let mut platform = TestPlatformBuilder::new()
            .with_initial_protocol_version(13)
            .build_with_mock_rpc()
            .set_genesis_state();

        let platform_state = platform.state.load();
        let (identity, signer, key) = setup_identity(&mut platform, 958, dash_to_credits!(0.1));

        // Store a v1 profile through the normal pipeline at protocol version 13
        let dashpay_v1 = platform
            .drive
            .cache
            .system_data_contracts
            .load_dashpay(platform_version_13)
            .expect("expected the dashpay system contract");
        let profile_v1 = dashpay_v1
            .document_type_for_name("profile")
            .expect("expected a profile document type");

        let mut rng = StdRng::seed_from_u64(438);
        let entropy = Bytes32::random_with_rng(&mut rng);
        let mut document = profile_v1
            .random_document_with_identifier_and_entropy(
                &mut rng,
                identity.id(),
                entropy,
                DocumentFieldFillType::FillIfNotRequired,
                DocumentFieldFillSize::AnyDocumentFillSize,
                platform_version_13,
            )
            .expect("expected a random v1 profile document");
        document
            .set_id_for_creation(profile_v1, &entropy.0, 2, platform_version_13)
            .expect("expected to set the document id");
        document.set("avatarUrl", "http://test.com/bob.jpg".into());
        let stored_profile_id = document.id();

        let create_transition = BatchTransition::new_document_creation_transition_from_document(
            document,
            profile_v1,
            entropy.0,
            &key,
            2,
            0,
            None,
            &signer,
            platform_version_13,
            None,
        )
        .await
        .expect("expect to create documents batch transition");
        let create_serialized = create_transition
            .serialize_to_bytes()
            .expect("expected serialized transition");

        let transaction = platform.drive.grove.start_transaction();
        let processing_result = platform
            .platform
            .process_raw_state_transitions(
                &vec![create_serialized],
                &platform_state,
                &BlockInfo::default(),
                &transaction,
                platform_version_13,
                false,
                None,
            )
            .expect("expected to process state transition");
        assert_matches!(
            processing_result.execution_results().as_slice(),
            [StateTransitionExecutionResult::SuccessfulExecution { .. }]
        );
        platform
            .drive
            .grove
            .commit_transaction(transaction)
            .unwrap()
            .expect("expected to commit");

        // Warm the drive contract cache with the v1 contract and confirm the
        // payment address fields are absent pre-upgrade
        let transaction = platform.drive.grove.start_transaction();
        let (_fee, pre_fetch_info) = platform
            .drive
            .get_contract_with_fetch_info_and_fee(
                *dpp::data_contracts::SystemDataContract::Dashpay
                    .id()
                    .as_bytes(),
                None,
                true,
                Some(&transaction),
                platform_version_13,
            )
            .expect("expected to fetch DashPay contract");
        let pre_profile_properties = pre_fetch_info
            .expect("expected the DashPay contract pre-upgrade")
            .contract
            .document_type_for_name("profile")
            .expect("expected the profile document type")
            .properties()
            .keys()
            .cloned()
            .collect::<Vec<_>>();
        for field in [
            "corePaymentAddress",
            "platformPaymentAddress",
            "shieldedAddress",
        ] {
            assert!(
                !pre_profile_properties.iter().any(|p| p == field),
                "profile must not carry {field} before the upgrade"
            );
        }

        // Run the v13→v14 boundary through the production dispatcher
        let block_info = BlockInfo {
            time_ms: 2_000_000,
            height: 200,
            core_height: 200,
            epoch: Epoch::new(1).expect("expected epoch"),
        };
        platform
            .perform_events_on_first_block_of_protocol_change(
                &platform_state,
                &mut PlatformState::clone(&platform_state),
                &block_info,
                &transaction,
                13,
                platform_version_14,
            )
            .expect("expected the protocol change events to succeed");
        platform
            .drive
            .grove
            .commit_transaction(transaction)
            .unwrap()
            .expect("expected to commit the upgrade");

        // The refreshed contract must be v2 with both payment address fields
        let (_fee, post_fetch_info) = platform
            .drive
            .get_contract_with_fetch_info_and_fee(
                *dpp::data_contracts::SystemDataContract::Dashpay
                    .id()
                    .as_bytes(),
                None,
                true,
                None,
                platform_version_14,
            )
            .expect("expected to fetch DashPay contract post-upgrade");
        let dashpay_v2_fetch_info = post_fetch_info.expect("expected the DashPay contract");
        let post_profile_properties = dashpay_v2_fetch_info
            .contract
            .document_type_for_name("profile")
            .expect("expected the profile document type")
            .properties()
            .keys()
            .cloned()
            .collect::<Vec<_>>();
        for field in [
            "corePaymentAddress",
            "platformPaymentAddress",
            "shieldedAddress",
        ] {
            assert!(
                post_profile_properties.iter().any(|p| p == field),
                "profile must carry {field} after the upgrade"
            );
        }

        // The pre-upgrade profile must remain readable through normal Drive
        // queries against the refreshed v2 contract
        let query = DriveDocumentQuery::from_sql_expr(
            "select * from profile",
            &dashpay_v2_fetch_info.contract,
            Some(&platform.config.drive),
            PlatformVersion::get(14).expect("expected platform version 14"),
        )
        .expect("expected a document query");
        let query_results = platform
            .drive
            .query_documents(query, None, false, None, None)
            .expect("expected to query documents");
        let documents = query_results.documents();
        assert_eq!(
            documents.len(),
            1,
            "the v1 profile must survive the upgrade"
        );
        assert_eq!(
            documents.first().expect("expected a document").id(),
            stored_profile_id,
            "the surviving profile must be the pre-upgrade document"
        );
    }

    /// The v14→v15 boundary through the production dispatcher: DashPay v3 replaces v2
    /// without the contract update checks, so the profile, contact request and contact
    /// info written under v2 must read back unchanged under v3. DashPay stores every
    /// integer as an i64; the contact request's `accountReference` takes all eight bytes.
    #[tokio::test]
    async fn test_protocol_change_v14_to_v15_upgrades_dashpay_and_keeps_v2_documents_readable() {
        use crate::execution::validation::state_transition::tests::setup_identity;
        use crate::platform_types::state_transitions_processing_result::StateTransitionExecutionResult;
        use assert_matches::assert_matches;
        use dpp::dash_to_credits;
        use dpp::data_contract::accessors::v0::DataContractV0Getters;
        use dpp::data_contract::document_type::accessors::{
            DocumentTypeV0Getters, DocumentTypeV2Getters,
        };
        use dpp::data_contract::document_type::random_document::{
            CreateRandomDocument, DocumentFieldFillSize, DocumentFieldFillType,
        };
        use dpp::data_contract::document_type::{
            DistinctFrom, DocumentPropertyReferenceTarget, DocumentPropertyType,
        };
        use dpp::data_contract::DataContract;
        use dpp::document::{Document, DocumentV0Setters};
        use dpp::identity::accessors::IdentityGettersV0;
        use dpp::platform_value::{Bytes32, Value};
        use dpp::serialization::PlatformSerializable;
        use dpp::state_transition::batch_transition::methods::v0::DocumentsBatchTransitionMethodsV0;
        use dpp::state_transition::batch_transition::BatchTransition;
        use drive::drive::document::query::QueryDocumentsOutcomeV0Methods;
        use drive::query::DriveDocumentQuery;
        use rand::rngs::StdRng;
        use rand::SeedableRng;
        use std::collections::BTreeMap;

        const DOCUMENT_TYPES: [&str; 3] = ["profile", "contactRequest", "contactInfo"];

        let platform_version_14 = PlatformVersion::get(14).expect("expected platform version 14");
        let platform_version_15 = PlatformVersion::get(15).expect("expected platform version 15");

        let mut platform = TestPlatformBuilder::new()
            .with_initial_protocol_version(14)
            .build_with_mock_rpc()
            .with_no_core_masternodes()
            .set_genesis_state();

        let platform_state = platform.state.load();
        let (identity, signer, key) = setup_identity(&mut platform, 958, dash_to_credits!(0.1));
        let (recipient, ..) = setup_identity(&mut platform, 495, dash_to_credits!(0.1));

        let dashpay_v2 = platform
            .drive
            .cache
            .system_data_contracts
            .load_dashpay(platform_version_14)
            .expect("expected the dashpay system contract");

        // One document of each type through the normal pipeline at protocol version 14
        let mut rng = StdRng::seed_from_u64(439);
        let mut transitions = vec![];
        for (nonce, document_type_name) in (2..).zip(DOCUMENT_TYPES) {
            let document_type = dashpay_v2
                .document_type_for_name(document_type_name)
                .expect("expected the document type");
            let entropy = Bytes32::random_with_rng(&mut rng);
            let mut document = document_type
                .random_document_with_identifier_and_entropy(
                    &mut rng,
                    identity.id(),
                    entropy,
                    DocumentFieldFillType::FillIfNotRequired,
                    DocumentFieldFillSize::AnyDocumentFillSize,
                    platform_version_14,
                )
                .expect("expected a random v2 document");
            document
                .set_id_for_creation(document_type, &entropy.0, nonce, platform_version_14)
                .expect("expected to set the document id");
            // Random i64 integers ignore the schema's `minimum`, so the integers are set
            match document_type_name {
                "profile" => {
                    // the v2 profile trigger requires a known address type byte
                    let mut core_address = vec![0u8];
                    core_address.extend([3u8; 20]);
                    let mut platform_address = vec![1u8];
                    platform_address.extend([4u8; 20]);
                    document.set("corePaymentAddress", Value::Bytes(core_address));
                    document.set("platformPaymentAddress", Value::Bytes(platform_address));
                    document.set("avatarUrl", "http://test.com/bob.jpg".into());
                }
                "contactRequest" => {
                    // the v2 contact request trigger requires an existing recipient
                    document.set("toUserId", Value::Identifier(recipient.id().to_buffer()));
                    document.set("senderKeyIndex", Value::I64(1));
                    document.set("recipientKeyIndex", Value::I64(0));
                    document.set("accountReference", Value::I64(1 << 40));
                }
                _ => {
                    document.set("rootEncryptionKeyIndex", Value::I64(3));
                    document.set("derivationEncryptionKeyIndex", Value::I64(5));
                }
            }
            transitions.push(
                BatchTransition::new_document_creation_transition_from_document(
                    document,
                    document_type,
                    entropy.0,
                    &key,
                    nonce,
                    0,
                    None,
                    &signer,
                    platform_version_14,
                    None,
                )
                .await
                .expect("expect to create documents batch transition")
                .serialize_to_bytes()
                .expect("expected serialized transition"),
            );
        }
        let transaction = platform.drive.grove.start_transaction();
        let processing_result = platform
            .platform
            .process_raw_state_transitions(
                &transitions,
                &platform_state,
                &BlockInfo::default(),
                &transaction,
                platform_version_14,
                false,
                None,
            )
            .expect("expected to process state transitions");
        assert_matches!(
            processing_result.execution_results().as_slice(),
            [
                StateTransitionExecutionResult::SuccessfulExecution { .. },
                StateTransitionExecutionResult::SuccessfulExecution { .. },
                StateTransitionExecutionResult::SuccessfulExecution { .. }
            ]
        );
        platform
            .drive
            .grove
            .commit_transaction(transaction)
            .unwrap()
            .expect("expected to commit");

        let stored_documents = |contract: &DataContract,
                                document_type_name: &str,
                                platform_version: &PlatformVersion|
         -> Vec<Document> {
            let query = DriveDocumentQuery::from_sql_expr(
                &format!("select * from {document_type_name}"),
                contract,
                Some(&platform.config.drive),
                platform_version,
            )
            .expect("expected a document query");
            platform
                .drive
                .query_documents(query, None, false, None, None)
                .expect("expected to query documents")
                .documents()
                .to_vec()
        };
        let documents_v2 = DOCUMENT_TYPES.map(|document_type_name| {
            let documents = stored_documents(&dashpay_v2, document_type_name, platform_version_14);
            assert_eq!(
                documents.len(),
                1,
                "expected one stored {document_type_name}"
            );
            documents
        });

        let block_info = BlockInfo {
            time_ms: 2_000_000,
            height: 200,
            core_height: 200,
            epoch: Epoch::new(1).expect("expected epoch"),
        };
        let transaction = platform.drive.grove.start_transaction();
        platform
            .perform_events_on_first_block_of_protocol_change(
                &platform_state,
                &mut PlatformState::clone(&platform_state),
                &block_info,
                &transaction,
                14,
                platform_version_15,
            )
            .expect("expected the protocol change events to succeed");
        platform
            .drive
            .grove
            .commit_transaction(transaction)
            .unwrap()
            .expect("expected to commit the upgrade");

        let (_fee, fetch_info) = platform
            .drive
            .get_contract_with_fetch_info_and_fee(
                *SystemDataContract::Dashpay.id().as_bytes(),
                None,
                true,
                None,
                platform_version_15,
            )
            .expect("expected to fetch DashPay contract post-upgrade");
        let dashpay_v3 = fetch_info
            .expect("expected the DashPay contract")
            .contract
            .clone();
        assert_eq!(dashpay_v3.version(), 3, "the upgrade stores DashPay v3");
        assert_eq!(
            dashpay_v3
                .document_type_for_name("contactRequest")
                .expect("expected the contactRequest document type")
                .flattened_properties()
                .get("toUserId")
                .expect("expected toUserId")
                .property_type,
            DocumentPropertyType::IdentifierWithReference(
                DocumentPropertyReferenceTarget::Identity
            ),
            "the stored DashPay v3 declares the contact request's identity reference"
        );

        // The other declarations that replace the triggers survive the store too: the
        // stored contract holds what DashPay v3 loads with, whose values the dpp
        // `dashpay_tests` pin for the DashPay that follows it.
        let dashpay_v3_loaded =
            load_system_data_contract(SystemDataContract::Dashpay, platform_version_15)
                .expect("expected to load DashPay v3");
        let contact_request = dashpay_v3
            .document_type_for_name("contactRequest")
            .expect("expected the contactRequest document type");
        assert_eq!(
            contact_request
                .flattened_properties()
                .get("toUserId")
                .expect("expected toUserId")
                .distinct_from,
            Some(DistinctFrom::OwnerId),
            "the stored DashPay v3 keeps the contact request's distinctFrom"
        );
        let encrypted = contact_request
            .encrypted_properties()
            .into_iter()
            .collect::<BTreeMap<_, _>>();
        assert_eq!(
            encrypted
                .keys()
                .map(|path| path.as_str())
                .collect::<Vec<_>>(),
            vec![
                "encryptedAccountLabel",
                "encryptedPublicKey",
                "encryptedShieldedAddress"
            ],
            "the stored DashPay v3 keeps its three encryptedFor declarations"
        );
        assert_eq!(
            encrypted,
            dashpay_v3_loaded
                .document_type_for_name("contactRequest")
                .expect("expected the loaded contactRequest document type")
                .encrypted_properties()
                .into_iter()
                .collect::<BTreeMap<_, _>>(),
            "the stored encryptedFor declarations are the ones DashPay v3 loads with"
        );
        let profile = dashpay_v3
            .document_type_for_name("profile")
            .expect("expected the profile document type");
        let profile_rules = profile.property_constraints();
        assert_eq!(
            profile_rules
                .keys()
                .map(|name| name.as_str())
                .collect::<Vec<_>>(),
            vec!["corePaymentAddressType", "platformPaymentAddressType"],
            "the stored DashPay v3 keeps both byteAt rules"
        );
        assert_eq!(
            profile_rules,
            dashpay_v3_loaded
                .document_type_for_name("profile")
                .expect("expected the loaded profile document type")
                .property_constraints(),
            "the stored byteAt rules are the ones DashPay v3 loads with"
        );

        for (document_type_name, documents) in DOCUMENT_TYPES.into_iter().zip(documents_v2) {
            assert_eq!(
                stored_documents(&dashpay_v3, document_type_name, platform_version_15),
                documents,
                "v3 must read the v2 {document_type_name} back unchanged"
            );
        }

        // v3's new private type gets its store with the upgrade, as a contract update adding a
        // private type creates one: 589-byte entries, 1024 to a chunk under the 1 MiB target.
        assert_eq!(
            platform
                .drive
                .private_document_store_chunk_power_taking_entries(
                    SystemDataContract::Dashpay.id().as_bytes(),
                    "privateContactRequest",
                    589,
                    0,
                    None,
                    platform_version_15,
                )
                .expect("expected to read the store"),
            Some(10),
            "the upgrade creates the privateContactRequest store"
        );
    }

    /// The v15→v16 boundary through the production dispatcher: DashPay v4 replaces v3
    /// without the contract update checks. A profile written under v3 with every payment
    /// address is not rewritten and reads back under v4 as it was written, its Platform
    /// address, one of the two types nothing credits from protocol version 16, included.
    /// From then on its owner can replace the profile keeping that address as it is, cannot
    /// change it, can remove it and publish a post-quantum one, and cannot put it back.
    #[tokio::test]
    async fn should_upgrade_dashpay_on_transition_to_version_16_and_keep_a_v3_profile_readable_and_replaceable(
    ) {
        const KEPT_RULE: &str = "platformPaymentAddressKept";
        use crate::execution::validation::state_transition::tests::setup_identity;
        use crate::platform_types::state_transitions_processing_result::StateTransitionExecutionResult;
        use assert_matches::assert_matches;
        use dpp::address_funds::PlatformAddress;
        use dpp::consensus::basic::BasicError;
        use dpp::consensus::ConsensusError;
        use dpp::dash_to_credits;
        use dpp::data_contract::accessors::v0::DataContractV0Getters;
        use dpp::data_contract::document_type::accessors::{
            DocumentTypeV0Getters, DocumentTypeV2Getters,
        };
        use dpp::data_contract::document_type::random_document::{
            CreateRandomDocument, DocumentFieldFillSize, DocumentFieldFillType,
        };
        use dpp::data_contract::DataContract;
        use dpp::document::document_methods::DocumentMethodsV0;
        use dpp::document::{Document, DocumentV0Getters, DocumentV0Setters};
        use dpp::identity::accessors::IdentityGettersV0;
        use dpp::platform_value::{Bytes32, Value};
        use dpp::serialization::PlatformSerializable;
        use dpp::state_transition::batch_transition::methods::v0::DocumentsBatchTransitionMethodsV0;
        use dpp::state_transition::batch_transition::BatchTransition;
        use dpp::state_transition::StateTransition;
        use drive::drive::document::query::QueryDocumentsOutcomeV0Methods;
        use drive::query::DriveDocumentQuery;
        use rand::rngs::StdRng;
        use rand::SeedableRng;

        let platform_version_15 = PlatformVersion::get(15).expect("expected platform version 15");
        let platform_version_16 = PlatformVersion::get(16).expect("expected platform version 16");

        let mut platform = TestPlatformBuilder::new()
            .with_initial_protocol_version(15)
            .build_with_mock_rpc()
            .with_no_core_masternodes()
            .set_genesis_state();

        let platform_state = platform.state.load();
        let (identity, signer, key) = setup_identity(&mut platform, 958, dash_to_credits!(0.1));

        let dashpay_v3 = platform
            .drive
            .cache
            .system_data_contracts
            .load_dashpay(platform_version_15)
            .expect("expected the dashpay system contract");
        assert_eq!(dashpay_v3.version(), 3);

        let process = |transition: StateTransition,
                       state: &PlatformState,
                       platform_version: &PlatformVersion| {
            let transaction = platform.drive.grove.start_transaction();
            let processing_result = platform
                .platform
                .process_raw_state_transitions(
                    &[transition
                        .serialize_to_bytes()
                        .expect("expected serialized transition")],
                    state,
                    &BlockInfo::default(),
                    &transaction,
                    platform_version,
                    false,
                    None,
                )
                .expect("expected to process the state transition");
            platform
                .drive
                .grove
                .commit_transaction(transaction)
                .unwrap()
                .expect("expected to commit");
            processing_result.into_execution_results().remove(0)
        };
        let stored_profiles =
            |contract: &DataContract, platform_version: &PlatformVersion| -> Vec<Document> {
                let query = DriveDocumentQuery::from_sql_expr(
                    "select * from profile",
                    contract,
                    Some(&platform.config.drive),
                    platform_version,
                )
                .expect("expected a document query");
                platform
                    .drive
                    .query_documents(query, None, false, None, None)
                    .expect("expected to query documents")
                    .documents()
                    .to_vec()
            };

        // A profile with every payment address, through the normal pipeline at 15
        let profile_v3 = dashpay_v3
            .document_type_for_name("profile")
            .expect("expected the profile document type");
        let mut rng = StdRng::seed_from_u64(441);
        let entropy = Bytes32::random_with_rng(&mut rng);
        let mut document = profile_v3
            .random_document_with_identifier_and_entropy(
                &mut rng,
                identity.id(),
                entropy,
                DocumentFieldFillType::FillIfNotRequired,
                DocumentFieldFillSize::AnyDocumentFillSize,
                platform_version_15,
            )
            .expect("expected a random v3 profile");
        document
            .set_id_for_creation(profile_v3, &entropy.0, 2, platform_version_15)
            .expect("expected to set the document id");
        let mut core_address = vec![0u8];
        core_address.extend([3u8; 20]);
        let mut earlier_platform_address = vec![1u8];
        earlier_platform_address.extend([4u8; 20]);
        document.set("corePaymentAddress", Value::Bytes(core_address));
        document.set(
            "platformPaymentAddress",
            Value::Bytes(earlier_platform_address.clone()),
        );
        document.set("avatarUrl", "http://test.com/bob.jpg".into());
        assert!(document.get("shieldedAddress").is_some());
        let create = BatchTransition::new_document_creation_transition_from_document(
            document,
            profile_v3,
            entropy.0,
            &key,
            2,
            0,
            None,
            &signer,
            platform_version_15,
            None,
        )
        .await
        .expect("expect to create documents batch transition");
        assert_matches!(
            process(create, &platform_state, platform_version_15),
            StateTransitionExecutionResult::SuccessfulExecution { .. }
        );
        let stored_under_v3 = stored_profiles(&dashpay_v3, platform_version_15);
        assert_eq!(stored_under_v3.len(), 1, "expected one stored profile");
        let stored_under_v3 = stored_under_v3
            .into_iter()
            .next()
            .expect("expected the profile");

        let transaction = platform.drive.grove.start_transaction();
        platform
            .perform_events_on_first_block_of_protocol_change(
                &platform_state,
                &mut PlatformState::clone(&platform_state),
                &BlockInfo {
                    time_ms: 2_000_000,
                    height: 200,
                    core_height: 200,
                    epoch: Epoch::new(1).expect("expected epoch"),
                },
                &transaction,
                15,
                platform_version_16,
            )
            .expect("expected the protocol change events to succeed");
        platform
            .drive
            .grove
            .commit_transaction(transaction)
            .unwrap()
            .expect("expected to commit the upgrade");
        // What a node does once the block is committed
        platform
            .drive
            .cache
            .data_contracts
            .merge_and_clear_block_cache();

        // The stored contract is DashPay v4, as it loads
        let (_fee, fetch_info) = platform
            .drive
            .get_contract_with_fetch_info_and_fee(
                *SystemDataContract::Dashpay.id().as_bytes(),
                None,
                true,
                None,
                platform_version_16,
            )
            .expect("expected to fetch DashPay contract post-upgrade");
        let dashpay_v4 = fetch_info
            .expect("expected the DashPay contract")
            .contract
            .clone();
        assert_eq!(dashpay_v4.version(), 4, "the upgrade stores DashPay v4");
        let dashpay_v4_loaded =
            load_system_data_contract(SystemDataContract::Dashpay, platform_version_16)
                .expect("expected to load DashPay v4");
        let profile_v4 = dashpay_v4
            .document_type_for_name("profile")
            .expect("expected the profile document type");
        let profile_v4_loaded = dashpay_v4_loaded
            .document_type_for_name("profile")
            .expect("expected the loaded profile document type");
        assert_eq!(
            profile_v4
                .property_constraints()
                .keys()
                .map(|name| name.as_str())
                .collect::<Vec<_>>(),
            vec![
                "corePaymentAddressType",
                "platformPaymentAddressKept",
                "postQuantumPlatformPaymentAddressType"
            ],
            "the stored DashPay v4 keeps the profile's three rules"
        );
        assert_eq!(
            profile_v4.property_constraints(),
            profile_v4_loaded.property_constraints(),
            "the stored rules are the ones DashPay v4 loads with"
        );
        assert_eq!(
            profile_v4.properties(),
            profile_v4_loaded.properties(),
            "the stored profile properties are the ones DashPay v4 loads with"
        );

        // The profile is the document it was
        let stored_under_v4 = stored_profiles(&dashpay_v4, platform_version_16);
        assert_eq!(
            stored_under_v4,
            vec![stored_under_v3.clone()],
            "v4 must read the v3 profile back unchanged"
        );
        assert_eq!(
            stored_under_v3.get("platformPaymentAddress"),
            Some(&Value::Bytes(earlier_platform_address.clone()))
        );

        // From here the chain is at 16
        let mut platform_state_16 = PlatformState::clone(&platform_state);
        platform_state_16.set_current_protocol_version_in_consensus(16);
        let replace = |document: Document, nonce| {
            BatchTransition::new_document_replacement_transition_from_document(
                document,
                profile_v4,
                &key,
                nonce,
                0,
                None,
                &signer,
                platform_version_16,
                None,
            )
        };
        let only_profile = || {
            let mut profiles = stored_profiles(&dashpay_v4, platform_version_16);
            assert_eq!(profiles.len(), 1, "expected one stored profile");
            profiles.remove(0)
        };
        let refused_by_the_kept_rule = |result: StateTransitionExecutionResult| {
            assert_matches!(
                result,
                StateTransitionExecutionResult::PaidConsensusError {
                    error: ConsensusError::BasicError(
                        BasicError::DocumentPropertyConstraintViolatedError(e)
                    ),
                    ..
                } if e.constraint() == KEPT_RULE
            );
        };

        // A replace that sends the profile back as it was read, with another name, is
        // applied: the address it carries is the one stored
        let mut renamed = only_profile();
        renamed.increment_revision().expect("expected a revision");
        renamed.set("displayName", "Bob".into());
        assert_matches!(
            process(
                replace(renamed, 3)
                    .await
                    .expect("expect to create documents batch transition"),
                &platform_state_16,
                platform_version_16,
            ),
            StateTransitionExecutionResult::SuccessfulExecution { .. }
        );
        let after_rename = only_profile();
        assert_eq!(after_rename.revision(), Some(2));
        assert_eq!(
            after_rename.get("platformPaymentAddress"),
            Some(&Value::Bytes(earlier_platform_address.clone()))
        );
        assert_eq!(after_rename.get("displayName"), Some(&"Bob".into()));

        // One that changes the address, to another of the same type, is refused and paid for
        let mut another_address = vec![1u8];
        another_address.extend([5u8; 20]);
        let mut changed = after_rename.clone();
        changed.increment_revision().expect("expected a revision");
        changed.set("platformPaymentAddress", Value::Bytes(another_address));
        refused_by_the_kept_rule(process(
            replace(changed, 4)
                .await
                .expect("expect to create documents batch transition"),
            &platform_state_16,
            platform_version_16,
        ));
        assert_eq!(
            only_profile(),
            after_rename,
            "a refused replace leaves the profile as it was"
        );

        // One that leaves the address out, with a post-quantum one beside the others, is
        // applied
        let post_quantum_address = Value::Bytes(PlatformAddress::P2pqkh([8; 32]).to_bytes());
        let mut moved = after_rename.clone();
        moved.increment_revision().expect("expected a revision");
        moved
            .remove("platformPaymentAddress")
            .expect("expected the profile to hold the address");
        moved.set(
            "postQuantumPlatformPaymentAddress",
            post_quantum_address.clone(),
        );
        assert_matches!(
            process(
                replace(moved, 5)
                    .await
                    .expect("expect to create documents batch transition"),
                &platform_state_16,
                platform_version_16,
            ),
            StateTransitionExecutionResult::SuccessfulExecution { .. }
        );
        let after_move = only_profile();
        let mut expected_properties = after_rename.properties().clone();
        expected_properties.remove("platformPaymentAddress");
        expected_properties.insert(
            "postQuantumPlatformPaymentAddress".to_string(),
            post_quantum_address,
        );
        assert_eq!(after_move.properties(), &expected_properties);
        assert_eq!(after_move.id(), stored_under_v3.id());
        assert_eq!(after_move.revision(), Some(3));

        // And the address it removed cannot be put back
        let mut put_back = after_move.clone();
        put_back.increment_revision().expect("expected a revision");
        put_back.set(
            "platformPaymentAddress",
            Value::Bytes(earlier_platform_address),
        );
        refused_by_the_kept_rule(process(
            replace(put_back, 6)
                .await
                .expect("expect to create documents batch transition"),
            &platform_state_16,
            platform_version_16,
        ));
        assert_eq!(only_profile(), after_move);
    }

    /// The same boundary for contact requests. DashPay v4 adds a document type,
    /// `contactRequestV2`, whose requests name a key exchange, and closes `contactRequest` to
    /// new documents, leaving the rest of it as v3 has it. A request written under v3 with
    /// every property is not rewritten and reads back under the stored v4 as it was written.
    /// From then on the stored contract has the new type with its storage, and the key
    /// exchange contract is in state, so a `contactRequestV2` naming an exchange is written,
    /// to the same contact under the same account reference as the stored one, and a
    /// `contactRequest` is refused.
    #[tokio::test]
    async fn should_move_contact_requests_to_a_type_that_names_a_key_exchange_on_transition_to_version_16(
    ) {
        use crate::execution::validation::state_transition::tests::setup_identity;
        use crate::platform_types::state_transitions_processing_result::StateTransitionExecutionResult;
        use assert_matches::assert_matches;
        use dpp::consensus::basic::BasicError;
        use dpp::consensus::ConsensusError;
        use dpp::dash_to_credits;
        use dpp::data_contract::accessors::v0::DataContractV0Getters;
        use dpp::data_contract::document_type::accessors::DocumentTypeV0Getters;
        use dpp::data_contract::document_type::random_document::{
            CreateRandomDocument, DocumentFieldFillSize, DocumentFieldFillType,
        };
        use dpp::data_contract::document_type::restricted_creation::CreationRestrictionMode;
        use dpp::data_contract::document_type::DocumentTypeRef;
        use dpp::data_contract::DataContract;
        use dpp::document::document_methods::DocumentMethodsV0;
        use dpp::document::{Document, DocumentV0Getters, DocumentV0Setters};
        use dpp::identity::accessors::IdentityGettersV0;
        use dpp::platform_value::{Bytes32, Value};
        use dpp::serialization::PlatformSerializable;
        use dpp::state_transition::batch_transition::methods::v0::DocumentsBatchTransitionMethodsV0;
        use dpp::state_transition::batch_transition::BatchTransition;
        use dpp::state_transition::StateTransition;
        use dpp::system_data_contracts::key_exchange_contract::v1::document_types::key_exchange;
        use drive::drive::document::query::QueryDocumentsOutcomeV0Methods;
        use drive::query::DriveDocumentQuery;
        use drive::util::object_size_info::{
            DocumentAndContractInfo, DocumentInfo, OwnedDocumentInfo,
        };
        use rand::rngs::StdRng;
        use rand::SeedableRng;
        use std::collections::BTreeMap;

        let platform_version_15 = PlatformVersion::get(15).expect("expected platform version 15");
        let platform_version_16 = PlatformVersion::get(16).expect("expected platform version 16");

        let mut platform = TestPlatformBuilder::new()
            .with_initial_protocol_version(15)
            .build_with_mock_rpc()
            .with_no_core_masternodes()
            .set_genesis_state();

        let platform_state = platform.state.load();
        let (identity, signer, key) = setup_identity(&mut platform, 958, dash_to_credits!(0.1));
        let (recipient, ..) = setup_identity(&mut platform, 495, dash_to_credits!(0.1));

        let dashpay_v3 = platform
            .drive
            .cache
            .system_data_contracts
            .load_dashpay(platform_version_15)
            .expect("expected the dashpay system contract");
        assert_eq!(dashpay_v3.version(), 3);

        let process = |transition: StateTransition,
                       state: &PlatformState,
                       platform_version: &PlatformVersion| {
            let transaction = platform.drive.grove.start_transaction();
            let processing_result = platform
                .platform
                .process_raw_state_transitions(
                    &[transition
                        .serialize_to_bytes()
                        .expect("expected serialized transition")],
                    state,
                    &BlockInfo::default(),
                    &transaction,
                    platform_version,
                    false,
                    None,
                )
                .expect("expected to process the state transition");
            platform
                .drive
                .grove
                .commit_transaction(transaction)
                .unwrap()
                .expect("expected to commit");
            processing_result.into_execution_results().remove(0)
        };
        let stored_requests = |document_type_name: &str,
                               contract: &DataContract,
                               platform_version: &PlatformVersion|
         -> Vec<Document> {
            let query = DriveDocumentQuery::from_sql_expr(
                &format!("select * from {document_type_name}"),
                contract,
                Some(&platform.config.drive),
                platform_version,
            )
            .expect("expected a document query");
            platform
                .drive
                .query_documents(query, None, false, None, None)
                .expect("expected to query documents")
                .documents()
                .to_vec()
        };
        // A request of the type `contact_request_type` from the sender to the recipient under
        // `account_reference`, with every property the type has, and the entropy of its id.
        let contact_request = |contact_request_type: DocumentTypeRef,
                               account_reference: u32,
                               nonce,
                               platform_version: &PlatformVersion| {
            let mut rng = StdRng::seed_from_u64(442 + u64::from(account_reference));
            let entropy = Bytes32::random_with_rng(&mut rng);
            let mut document = contact_request_type
                .random_document_with_identifier_and_entropy(
                    &mut rng,
                    identity.id(),
                    entropy,
                    DocumentFieldFillType::FillIfNotRequired,
                    DocumentFieldFillSize::AnyDocumentFillSize,
                    platform_version,
                )
                .expect("expected a random contact request");
            document
                .set_id_for_creation(contact_request_type, &entropy.0, nonce, platform_version)
                .expect("expected to set the document id");
            document.set("toUserId", Value::Identifier(recipient.id().to_buffer()));
            // A `contactRequest` names its two keys; a `contactRequestV2` names an exchange,
            // which the test sets once one is in state.
            if document.get("senderKeyIndex").is_some() {
                document.set("senderKeyIndex", Value::U32(1));
                document.set("recipientKeyIndex", Value::U32(2));
            }
            document.set("accountReference", Value::U32(account_reference));
            document.set("encryptedPublicKey", Value::Bytes(vec![7u8; 96]));
            document.set("encryptedAccountLabel", Value::Bytes(vec![8u8; 48]));
            document.set("encryptedShieldedAddress", Value::Bytes(vec![9u8; 64]));
            assert!(document.get("autoAcceptProof").is_some());
            (document, entropy)
        };
        let create = |document: Document,
                      contact_request_type,
                      entropy: Bytes32,
                      nonce,
                      platform_version| {
            BatchTransition::new_document_creation_transition_from_document(
                document,
                contact_request_type,
                entropy.0,
                &key,
                nonce,
                0,
                None,
                &signer,
                platform_version,
                None,
            )
        };

        // A contact request with every property of DashPay v3, through the normal pipeline
        // at 15
        let contact_request_v3 = dashpay_v3
            .document_type_for_name("contactRequest")
            .expect("expected the contactRequest document type");
        let (document, entropy) = contact_request(contact_request_v3, 0, 2, platform_version_15);
        assert_matches!(
            process(
                create(
                    document,
                    contact_request_v3,
                    entropy,
                    2,
                    platform_version_15
                )
                .await
                .expect("expect to create documents batch transition"),
                &platform_state,
                platform_version_15,
            ),
            StateTransitionExecutionResult::SuccessfulExecution { .. }
        );
        let stored_under_v3 = stored_requests("contactRequest", &dashpay_v3, platform_version_15);
        assert_eq!(stored_under_v3.len(), 1, "expected one stored request");
        let stored_under_v3 = stored_under_v3
            .into_iter()
            .next()
            .expect("expected the contact request");
        assert_eq!(stored_under_v3.properties().len(), 8);

        let transaction = platform.drive.grove.start_transaction();
        platform
            .perform_events_on_first_block_of_protocol_change(
                &platform_state,
                &mut PlatformState::clone(&platform_state),
                &BlockInfo {
                    time_ms: 2_000_000,
                    height: 200,
                    core_height: 200,
                    epoch: Epoch::new(1).expect("expected epoch"),
                },
                &transaction,
                15,
                platform_version_16,
            )
            .expect("expected the protocol change events to succeed");
        platform
            .drive
            .grove
            .commit_transaction(transaction)
            .unwrap()
            .expect("expected to commit the upgrade");
        // What a node does once the block is committed
        platform
            .drive
            .cache
            .data_contracts
            .merge_and_clear_block_cache();

        // The stored contract is DashPay v4, which has the hybrid type DashPay v4 loads with
        let (_fee, fetch_info) = platform
            .drive
            .get_contract_with_fetch_info_and_fee(
                *SystemDataContract::Dashpay.id().as_bytes(),
                None,
                true,
                None,
                platform_version_16,
            )
            .expect("expected to fetch DashPay contract post-upgrade");
        let dashpay_v4 = fetch_info
            .expect("expected the DashPay contract")
            .contract
            .clone();
        assert_eq!(dashpay_v4.version(), 4, "the upgrade stores DashPay v4");
        let dashpay_v4_loaded =
            load_system_data_contract(SystemDataContract::Dashpay, platform_version_16)
                .expect("expected to load DashPay v4");
        let contact_request_v4 = dashpay_v4
            .document_type_for_name("contactRequest")
            .expect("expected the contactRequest document type");
        assert_eq!(
            contact_request_v4.properties(),
            contact_request_v3.properties(),
            "contactRequest has the properties DashPay v3 gives it"
        );
        assert_eq!(
            contact_request_v3.creation_restriction_mode(),
            CreationRestrictionMode::NoRestrictions
        );
        assert_eq!(
            contact_request_v4.creation_restriction_mode(),
            CreationRestrictionMode::NoCreationAllowed,
            "the stored contactRequest type takes no new document"
        );
        let hybrid_type = dashpay_v4
            .document_type_for_name("contactRequestV2")
            .expect("expected the contactRequestV2 document type");
        assert_eq!(
            hybrid_type.properties(),
            dashpay_v4_loaded
                .document_type_for_name("contactRequestV2")
                .expect("expected the loaded contactRequestV2 document type")
                .properties(),
            "the stored contactRequestV2 properties are the ones DashPay v4 loads with"
        );
        assert_eq!(
            hybrid_type.properties().keys().skip(6).collect::<Vec<_>>(),
            ["keyExchangeId"]
        );
        assert!(dashpay_v3
            .document_type_for_name("contactRequestV2")
            .is_err());

        // The request is the document it was, and the new type holds nothing yet
        assert_eq!(
            stored_requests("contactRequest", &dashpay_v4, platform_version_16),
            vec![stored_under_v3.clone()],
            "v4 must read the v3 contact request back unchanged"
        );
        assert!(stored_requests("contactRequestV2", &dashpay_v4, platform_version_16).is_empty());

        // From here the chain is at 16
        let mut platform_state_16 = PlatformState::clone(&platform_state);
        platform_state_16.set_current_protocol_version_in_consensus(16);

        // The upgrade also wrote the key exchange contract. An exchange between the two
        // identities, written by the sender, as a block that created it leaves it.
        let key_exchange_contract = platform
            .drive
            .cache
            .system_data_contracts
            .load_key_exchange(platform_version_16)
            .expect("expected the key exchange contract");
        let exchange = Document::V0(dpp::document::DocumentV0 {
            id: Identifier::from([0x4b; 32]),
            owner_id: identity.id(),
            properties: BTreeMap::from([
                (
                    key_exchange::properties::TO_USER_ID.to_string(),
                    Value::Identifier(recipient.id().to_buffer()),
                ),
                (
                    key_exchange::properties::RECIPIENT_KEY_INDEX.to_string(),
                    Value::U32(2),
                ),
                (
                    key_exchange::properties::KEM_CIPHERTEXT.to_string(),
                    Value::Bytes(vec![0x4b; key_exchange::KEM_CIPHERTEXT_LENGTH]),
                ),
                (
                    key_exchange::properties::SENDER_RECOVERY.to_string(),
                    Value::Bytes(vec![0x5c; key_exchange::SENDER_RECOVERY_LENGTH]),
                ),
            ]),
            created_at: Some(2_000_000),
            ..Default::default()
        });
        platform
            .drive
            .add_document_for_contract(
                DocumentAndContractInfo {
                    owned_document_info: OwnedDocumentInfo {
                        document_info: DocumentInfo::DocumentRefInfo((&exchange, None)),
                        owner_id: None,
                    },
                    contract: &key_exchange_contract,
                    document_type: key_exchange_contract
                        .document_type_for_name(key_exchange::NAME)
                        .expect("expected the keyExchange document type"),
                },
                false,
                BlockInfo::default(),
                true,
                None,
                platform_version_16,
            )
            .expect("expected to store the key exchange");

        // A contact request that names it is written, to the same contact under the same
        // account reference: the unique index it is held to is the new type's own
        let (mut hybrid, entropy) = contact_request(hybrid_type, 0, 3, platform_version_16);
        hybrid.set(
            "keyExchangeId",
            Value::Identifier(exchange.id().to_buffer()),
        );
        assert_matches!(
            process(
                create(hybrid.clone(), hybrid_type, entropy, 3, platform_version_16)
                    .await
                    .expect("expect to create documents batch transition"),
                &platform_state_16,
                platform_version_16,
            ),
            StateTransitionExecutionResult::SuccessfulExecution { .. }
        );
        // A contact request of the earlier type is not: the type takes no new document. The
        // refusal is paid for.
        let (classical, entropy) = contact_request(contact_request_v4, 2, 4, platform_version_16);
        assert_matches!(
            process(
                create(
                    classical,
                    contact_request_v4,
                    entropy,
                    4,
                    platform_version_16
                )
                .await
                .expect("expect to create documents batch transition"),
                &platform_state_16,
                platform_version_16,
            ),
            StateTransitionExecutionResult::PaidConsensusError {
                error: ConsensusError::BasicError(BasicError::DocumentCreationNotAllowedError(e)),
                ..
            } if e.document_type_name() == "contactRequest"
                && e.creation_restriction_mode() == CreationRestrictionMode::NoCreationAllowed
        );

        // DashPay stores every integer as an i64, whatever the transition wrote it as
        let as_stored = |document: &Document| {
            document
                .properties()
                .iter()
                .map(|(name, value)| match value {
                    Value::U32(integer) => (name.clone(), Value::I64(i64::from(*integer))),
                    value => (name.clone(), value.clone()),
                })
                .collect::<BTreeMap<_, _>>()
        };

        let stored_hybrid = stored_requests("contactRequestV2", &dashpay_v4, platform_version_16);
        assert_eq!(stored_hybrid.len(), 1);
        assert_eq!(stored_hybrid[0].id(), hybrid.id());
        assert_eq!(
            stored_hybrid[0].properties(),
            &as_stored(&hybrid),
            "the request is stored with the exchange it names"
        );
        assert_eq!(stored_hybrid[0].properties().len(), 7);

        // The earlier type holds the request written at 15, as it was, and nothing more
        assert_eq!(
            stored_requests("contactRequest", &dashpay_v4, platform_version_16),
            vec![stored_under_v3],
            "the refused contact request stores nothing, and the stored one stays"
        );
    }

    // test_transition_to_version_9 removed: requires prior state from versions 4-8

    #[test]
    fn test_transition_to_version_11_creates_address_trees() {
        let platform_version = PlatformVersion::latest();
        let platform = TestPlatformBuilder::new()
            .build_with_mock_rpc()
            .set_genesis_state();

        let transaction = platform.drive.grove.start_transaction();

        let result = platform.transition_to_version_11(&transaction, platform_version);

        assert!(result.is_ok());

        // Verify that the AddressBalances root tree was created
        use drive::drive::RootTree;
        use drive::grovedb::Element;
        use drive::grovedb_path::SubtreePath;
        let element = platform.drive.grove.get(
            SubtreePath::empty(),
            &[RootTree::AddressBalances as u8],
            Some(&transaction),
            &platform_version.drive.grove_version,
        );
        assert!(
            element.value.is_ok(),
            "AddressBalances root tree should exist"
        );
    }

    /// A chain born at protocol version 13 stores its contracts without version items; the
    /// transition to 14 gives every stored contract the item holding its stored version.
    #[test]
    fn test_transition_to_version_14_writes_the_version_item_of_every_contract() {
        use dpp::data_contract::accessors::v0::DataContractV0Getters;

        let platform_version = PlatformVersion::latest();
        let platform = TestPlatformBuilder::new()
            .with_initial_protocol_version(13)
            .build_with_mock_rpc()
            .set_genesis_state();

        let dpns_id = SystemDataContract::DPNS.id().to_buffer();
        assert_eq!(
            platform
                .drive
                .fetch_contract_version(dpns_id, None, platform_version)
                .expect("expected to read the version item"),
            None,
            "a v13 genesis state has no version items"
        );

        let transaction = platform.drive.grove.start_transaction();
        let block_info = BlockInfo {
            time_ms: 1_000_000,
            height: 100,
            core_height: 10,
            epoch: Epoch::default(),
        };
        platform
            .transition_to_version_14(&block_info, &transaction, platform_version)
            .expect("expected the transition to succeed");

        let mut checked = 0;
        for system_contract in SystemDataContract::ALL {
            let id = system_contract.id().to_buffer();
            let Some(stored) = platform
                .drive
                .fetch_contract(id, None, None, Some(&transaction), platform_version)
                .value
                .expect("expected to fetch the contract")
            else {
                // not every system contract is registered at a v13 genesis
                continue;
            };
            assert_eq!(
                platform
                    .drive
                    .fetch_contract_version(id, Some(&transaction), platform_version)
                    .expect("expected to read the version item"),
                Some(stored.contract.version()),
                "{system_contract:?} has its version item after the transition"
            );
            checked += 1;
        }
        assert!(
            checked >= 3,
            "expected the genesis system contracts to be checked"
        );
    }

    /// The only way a running network gets the `ContractGroups` root tree is this upgrade
    /// hook, so it is checked here the way the shielded pool trees are for version 12: absent
    /// at 13, present with both subtrees after the transition, and usable for a registration.
    #[test]
    fn test_transition_to_version_14_creates_contract_group_trees() {
        use dpp::contract_group::{ContractGroupOwner, ContractGroupRegistration};
        use dpp::identifier::Identifier;
        use drive::drive::contract_groups::paths::{
            contract_groups_root_path, CONTRACT_GROUPS_GROUPS_KEY, CONTRACT_GROUPS_MEMBERS_KEY,
        };
        use drive::util::grove_operations::DirectQueryType;
        use std::collections::BTreeSet;

        let platform_version = PlatformVersion::latest();
        let platform = TestPlatformBuilder::new()
            .with_initial_protocol_version(13)
            .build_with_mock_rpc()
            .set_genesis_state();

        let transaction = platform.drive.grove.start_transaction();

        let root_tree_exists = |transaction: &Transaction| {
            platform
                .drive
                .grove_has_raw(
                    SubtreePath::empty(),
                    &[RootTree::ContractGroups as u8],
                    DirectQueryType::StatefulDirectQuery,
                    Some(transaction),
                    &mut vec![],
                    &platform_version.drive,
                )
                .expect("expected to query the root tree")
        };
        assert!(
            !root_tree_exists(&transaction),
            "protocol version 13 has no ContractGroups root tree"
        );

        let block_info = BlockInfo::default();
        platform
            .transition_to_version_14(&block_info, &transaction, platform_version)
            .expect("expected version 14 transition to succeed");

        assert!(root_tree_exists(&transaction));
        for subtree_key in [CONTRACT_GROUPS_GROUPS_KEY, CONTRACT_GROUPS_MEMBERS_KEY] {
            assert!(
                platform
                    .drive
                    .grove_has_raw(
                        (&contract_groups_root_path()).into(),
                        subtree_key,
                        DirectQueryType::StatefulDirectQuery,
                        Some(&transaction),
                        &mut vec![],
                        &platform_version.drive,
                    )
                    .expect("expected to query the subtree"),
                "subtree {:?} must exist after the transition",
                subtree_key
            );
        }

        // The upgraded structure accepts a registration, as the genesis structure does.
        let owner_id = Identifier::from([1u8; 32]);
        let contract_group_id = Identifier::from([2u8; 32]);
        let info = (
            owner_id,
            ContractGroupRegistration {
                admins: BTreeSet::new(),
                name: Some("upgraded".to_string()),
                description: None,
            },
        )
            .into();
        platform
            .drive
            .insert_contract_group(
                contract_group_id,
                &info,
                &block_info,
                true,
                Some(&transaction),
                platform_version,
            )
            .expect("expected to register a group after the transition");
        let stored = platform
            .drive
            .fetch_contract_group_info(contract_group_id, Some(&transaction), platform_version)
            .expect("expected to fetch the group info")
            .expect("expected the group to be stored");
        assert_eq!(stored.owner(), &ContractGroupOwner::SingleOwner(owner_id));
    }

    /// The only way a running network gets the contract fee pot trees is this upgrade hook.
    /// They are absent at 13 and present after the transition, and the prefunded balances
    /// subtree they sit in is then byte-identical to the one of a chain born at 14: a
    /// different insert order would shape that Merk differently on the two node populations
    /// and fork them on the first block that writes to a pot.
    #[test]
    fn test_transition_to_version_14_creates_contract_fee_pot_trees() {
        use dpp::data_contract::document_type::action_fees::ContractFeePot;
        use drive::drive::contract::paths::contract_fee_pots_key;
        use drive::drive::prefunded_specialized_balances::prefunded_specialized_balances_path;
        use drive::util::grove_operations::DirectQueryType;

        let platform_version = PlatformVersion::latest();
        let born_at_14 = TestPlatformBuilder::new()
            .with_initial_protocol_version(14)
            .build_with_mock_rpc()
            .set_genesis_state();
        let upgraded = TestPlatformBuilder::new()
            .with_initial_protocol_version(13)
            .build_with_mock_rpc()
            .set_genesis_state();

        let transaction = upgraded.drive.grove.start_transaction();

        let pot_tree_exists = |pot: ContractFeePot, transaction: &Transaction| {
            upgraded
                .drive
                .grove_has_raw(
                    (&prefunded_specialized_balances_path()).into(),
                    contract_fee_pots_key(pot),
                    DirectQueryType::StatefulDirectQuery,
                    Some(transaction),
                    &mut vec![],
                    &platform_version.drive,
                )
                .expect("expected to query the pot tree")
        };
        for pot in [ContractFeePot::Owner, ContractFeePot::Moderators] {
            assert!(
                !pot_tree_exists(pot, &transaction),
                "protocol version 13 has no {pot} fee pot tree"
            );
        }

        upgraded
            .transition_to_version_14(&BlockInfo::default(), &transaction, platform_version)
            .expect("expected version 14 transition to succeed");

        for pot in [ContractFeePot::Owner, ContractFeePot::Moderators] {
            assert!(
                pot_tree_exists(pot, &transaction),
                "the {pot} fee pot tree must exist after the transition"
            );
        }

        let diffs = collect_subtree_diffs(
            &born_at_14,
            &upgraded,
            &transaction,
            vec![vec![RootTree::PreFundedSpecializedBalances as u8]],
        );
        assert!(
            diffs.is_empty(),
            "the prefunded balances subtree differs between a chain born at version 14 and one \
             upgraded to it:\n{}",
            diffs.join("\n"),
        );
    }

    /// The only way a running network gets the vote decisions trees is this upgrade hook.
    /// They are absent at 14 and present after the transition, and the votes subtree is then
    /// byte-identical to the one of a chain born at 15, so both node populations build the
    /// same Merk when the first yes/no poll opens.
    #[test]
    fn should_create_the_vote_decisions_trees_on_transition_to_version_15() {
        use drive::drive::votes::paths::{
            vote_decisions_tree_path, ACTIVE_POLLS_TREE_KEY, IDENTITY_VOTES_TREE_KEY,
        };
        use drive::util::grove_operations::DirectQueryType;

        let platform_version = PlatformVersion::latest();
        let born_at_15 = TestPlatformBuilder::new()
            .with_initial_protocol_version(15)
            .build_with_mock_rpc()
            .with_no_core_masternodes()
            .set_genesis_state();
        let upgraded = TestPlatformBuilder::new()
            .with_initial_protocol_version(14)
            .build_with_mock_rpc()
            .with_no_core_masternodes()
            .set_genesis_state();

        let transaction = upgraded.drive.grove.start_transaction();

        let decisions_tree_exists = |key: char, transaction: &Transaction| {
            upgraded
                .drive
                .grove_has_raw(
                    (&vote_decisions_tree_path()).into(),
                    &[key as u8],
                    DirectQueryType::StatefulDirectQuery,
                    Some(transaction),
                    &mut vec![],
                    &platform_version.drive,
                )
                .expect("expected to query the decisions tree")
        };
        for key in [ACTIVE_POLLS_TREE_KEY, IDENTITY_VOTES_TREE_KEY] {
            assert!(
                !decisions_tree_exists(key, &transaction),
                "protocol version 14 has no decisions {key} tree"
            );
        }

        upgraded
            .transition_to_version_15(
                &mut PlatformState::clone(&upgraded.state.load()),
                &BlockInfo::default(),
                &transaction,
                platform_version,
            )
            .expect("expected version 15 transition to succeed");

        for key in [ACTIVE_POLLS_TREE_KEY, IDENTITY_VOTES_TREE_KEY] {
            assert!(
                decisions_tree_exists(key, &transaction),
                "the decisions {key} tree must exist after the transition"
            );
        }

        let diffs = collect_subtree_diffs(
            &born_at_15,
            &upgraded,
            &transaction,
            vec![vec![RootTree::Votes as u8]],
        );
        assert!(
            diffs.is_empty(),
            "the votes subtree differs between a chain born at version 15 and one upgraded to \
             it:\n{}",
            diffs.join("\n")
        );
    }

    #[test]
    fn should_create_the_document_ttl_trees_on_transition_to_version_14() {
        let platform_version = PlatformVersion::latest();
        let born_at_14 = TestPlatformBuilder::new()
            .with_initial_protocol_version(14)
            .build_with_mock_rpc()
            .set_genesis_state();
        let upgraded = TestPlatformBuilder::new()
            .with_initial_protocol_version(13)
            .build_with_mock_rpc()
            .set_genesis_state();

        let transaction = upgraded.drive.grove.start_transaction();
        let trees_exist = |transaction: &Transaction| {
            let has = |path: &[&[u8]], key: &[u8]| {
                upgraded
                    .drive
                    .grove_has_raw(
                        path.into(),
                        key,
                        DirectQueryType::StatefulDirectQuery,
                        Some(transaction),
                        &mut vec![],
                        &platform_version.drive,
                    )
                    .expect("expected to query the tree")
            };
            (
                has(&misc_path(), DOCUMENTS_EXPIRATIONS_KEY),
                has(&pools_path(), KEY_LIFETIME_STORAGE_FEE_POOLS),
            )
        };
        assert_eq!(
            trees_exist(&transaction),
            (false, false),
            "protocol version 13 has neither the documents expirations tree nor the lifetime \
             storage fee pools"
        );

        upgraded
            .transition_to_version_14(&BlockInfo::default(), &transaction, platform_version)
            .expect("expected version 14 transition to succeed");
        assert_eq!(
            trees_exist(&transaction),
            (true, true),
            "both trees must exist after the transition"
        );

        let mut diffs = collect_subtree_diffs(
            &born_at_14,
            &upgraded,
            &transaction,
            vec![vec![RootTree::Misc as u8]],
        );
        diffs.extend(collect_subtree_diffs(
            &born_at_14,
            &upgraded,
            &transaction,
            vec![
                vec![RootTree::Pools as u8],
                KEY_LIFETIME_STORAGE_FEE_POOLS.to_vec(),
            ],
        ));
        assert!(
            diffs.is_empty(),
            "the trees differ between a chain born at version 14 and one upgraded to it:\n{}",
            diffs.join("\n"),
        );
    }

    /// The system contracts the upgrade to 14 registers are stored without storage flags, as a
    /// chain born at 14 stores them at genesis. The contract elements, every tree created with
    /// them and, for the moderation charters contract's contested index, its trees under the
    /// active polls are byte-identical on the two chains.
    #[test]
    fn should_store_the_version_14_system_contracts_as_a_chain_born_at_14_does() {
        use drive::drive::votes::paths::vote_contested_resource_active_polls_tree_path_vec;
        use drive::util::grove_operations::DirectQueryType;

        // The version the transition activates: from protocol version 15 contracts are stored
        // compiled, which a chain born at 14 does not do
        let platform_version = PlatformVersion::get(14).expect("expected protocol version 14");
        let born_at_14 = TestPlatformBuilder::new()
            .with_initial_protocol_version(14)
            .build_with_mock_rpc()
            .set_genesis_state();
        let upgraded = TestPlatformBuilder::new()
            .with_initial_protocol_version(13)
            .build_with_mock_rpc()
            .set_genesis_state();

        let transaction = upgraded.drive.grove.start_transaction();
        let block_info = BlockInfo {
            time_ms: 1_000_000,
            height: 100,
            core_height: 100,
            epoch: Epoch::new(1).expect("expected epoch"),
        };
        upgraded
            .transition_to_version_14(&block_info, &transaction, platform_version)
            .expect("expected version 14 transition to succeed");

        let element = |platform: &crate::platform_types::platform::Platform<MockCoreRPCLike>,
                       transaction: Option<&Transaction>,
                       path: &[Vec<u8>],
                       key: &[u8]| {
            platform
                .drive
                .grove_get_raw(
                    path.into(),
                    key,
                    DirectQueryType::StatefulDirectQuery,
                    transaction,
                    &mut vec![],
                    &platform_version.drive,
                )
                .expect("expected to read the element")
                .expect("expected the element to exist")
        };

        let contracts = vec![vec![RootTree::DataContractDocuments as u8]];
        let active_polls = vote_contested_resource_active_polls_tree_path_vec();
        for (parent, contract) in [
            (&contracts, SystemDataContract::AppConnect),
            (&contracts, SystemDataContract::ModerationCharters),
            (&active_polls, SystemDataContract::ModerationCharters),
        ] {
            let id = contract.id().to_buffer();
            let upgraded_element = element(&upgraded, Some(&transaction), parent, &id);
            assert_eq!(
                upgraded_element.get_flags(),
                &None,
                "{contract:?} is stored without storage flags under {parent:?}"
            );
            assert_eq!(
                element(&born_at_14, None, parent, &id),
                upgraded_element,
                "{contract:?} under {parent:?} differs between a chain born at version 14 and \
                 one upgraded to it"
            );

            let mut root_path = parent.clone();
            root_path.push(id.to_vec());
            let diffs = collect_subtree_diffs(&born_at_14, &upgraded, &transaction, root_path);
            assert!(
                diffs.is_empty(),
                "the trees of {contract:?} under {parent:?} differ between a chain born at \
                 version 14 and one upgraded to it:\n{}",
                diffs.join("\n"),
            );
        }
    }

    /// The decision proposals contract the upgrade to 15 registers is stored without storage
    /// flags, as a chain born at 15 stores it at genesis. Both chains store it at protocol
    /// version 15, so compiled, and its contract element and every tree created with it are
    /// byte-identical on the two. It has no contested index, so nothing under the active polls.
    #[test]
    fn should_store_the_decision_proposals_contract_as_a_chain_born_at_15_does() {
        // The version the transition activates, the one a chain born at 15 stores its genesis
        // contracts with
        let platform_version = PlatformVersion::get(15).expect("expected protocol version 15");
        let born_at_15 = TestPlatformBuilder::new()
            .with_initial_protocol_version(15)
            .build_with_mock_rpc()
            .with_no_core_masternodes()
            .set_genesis_state();
        let upgraded = TestPlatformBuilder::new()
            .with_initial_protocol_version(14)
            .build_with_mock_rpc()
            .with_no_core_masternodes()
            .set_genesis_state();

        let transaction = upgraded.drive.grove.start_transaction();
        let block_info = BlockInfo {
            time_ms: 1_000_000,
            height: 100,
            core_height: 100,
            epoch: Epoch::new(1).expect("expected epoch"),
        };
        upgraded
            .transition_to_version_15(
                &mut PlatformState::clone(&upgraded.state.load()),
                &block_info,
                &transaction,
                platform_version,
            )
            .expect("expected version 15 transition to succeed");

        let element = |platform: &Platform<MockCoreRPCLike>,
                       transaction: Option<&Transaction>,
                       path: &[Vec<u8>],
                       key: &[u8]| {
            platform
                .drive
                .grove_get_raw(
                    path.into(),
                    key,
                    DirectQueryType::StatefulDirectQuery,
                    transaction,
                    &mut vec![],
                    &platform_version.drive,
                )
                .expect("expected to read the element")
                .expect("expected the element to exist")
        };

        let contracts = vec![vec![RootTree::DataContractDocuments as u8]];
        let id = SystemDataContract::DecisionProposals.id().to_buffer();
        let upgraded_element = element(&upgraded, Some(&transaction), &contracts, &id);
        assert_eq!(
            upgraded_element.get_flags(),
            &None,
            "the decision proposals contract is stored without storage flags"
        );
        assert_eq!(
            element(&born_at_15, None, &contracts, &id),
            upgraded_element,
            "the decision proposals contract differs between a chain born at version 15 and one \
             upgraded to it"
        );

        let mut root_path = contracts.clone();
        root_path.push(id.to_vec());
        let diffs = collect_subtree_diffs(&born_at_15, &upgraded, &transaction, root_path);
        assert!(
            diffs.is_empty(),
            "the trees of the decision proposals contract differ between a chain born at \
             version 15 and one upgraded to it:\n{}",
            diffs.join("\n"),
        );
    }

    /// A chain born at protocol version 15 has no key exchange contract; the upgrade to 16
    /// inserts it, and from then on the system contract cache serves it.
    #[test]
    fn should_insert_key_exchange_on_transition_to_version_16() {
        let platform = TestPlatformBuilder::new()
            .with_initial_protocol_version(15)
            .build_with_mock_rpc()
            .with_no_core_masternodes()
            .set_genesis_state();

        let platform_version_15 = PlatformVersion::get(15).expect("expected platform version 15");
        let platform_version = PlatformVersion::latest();
        let key_exchange_id = SystemDataContract::KeyExchange.id();

        let transaction = platform.drive.grove.start_transaction();

        assert!(
            platform
                .drive
                .fetch_contract(
                    key_exchange_id.to_buffer(),
                    None,
                    None,
                    Some(&transaction),
                    platform_version_15,
                )
                .value
                .expect("expected to query the key exchange contract")
                .is_none(),
            "the key exchange contract must not exist before transition_to_version_16"
        );
        assert!(platform
            .drive
            .cache
            .system_data_contracts
            .find_by_id(key_exchange_id, platform_version_15)
            .expect("expected the pre-activation lookup to succeed")
            .is_none());

        let block_info = BlockInfo {
            time_ms: 1_000_000,
            height: 100,
            core_height: 100,
            epoch: Epoch::new(1).expect("expected epoch"),
        };

        platform
            .transition_to_version_16(&block_info, &transaction, platform_version)
            .expect("expected the transition to succeed");

        let stored = platform
            .drive
            .fetch_contract(
                key_exchange_id.to_buffer(),
                None,
                None,
                Some(&transaction),
                platform_version,
            )
            .value
            .expect("expected to fetch the key exchange contract")
            .expect("the key exchange contract must exist after transition_to_version_16");

        assert_eq!(stored.contract.id(), key_exchange_id);
        assert_eq!(stored.contract.owner_id(), Identifier::from([0u8; 32]));
        assert!(stored
            .contract
            .document_type_for_name("keyExchange")
            .is_ok());
        assert_eq!(stored.contract.document_types().len(), 1);
        assert!(stored.contract.is_held_as_definitions());
        assert_eq!(
            platform
                .drive
                .fetch_contract_version(
                    key_exchange_id.to_buffer(),
                    Some(&transaction),
                    platform_version
                )
                .expect("expected to read the version item"),
            Some(stored.contract.version()),
            "the key exchange contract has its version item after the transition"
        );
        assert!(platform
            .drive
            .cache
            .system_data_contracts
            .find_by_id(key_exchange_id, platform_version)
            .expect("expected the post-activation lookup to succeed")
            .is_some());
    }

    /// The key exchange contract the upgrade to 16 registers is stored without storage flags,
    /// as a chain born at 16 stores it at genesis: its contract element and every tree created
    /// with it are byte-identical on the two.
    #[test]
    fn should_store_the_key_exchange_contract_as_a_chain_born_at_16_does() {
        let platform_version = PlatformVersion::get(16).expect("expected protocol version 16");
        let born_at_16 = TestPlatformBuilder::new()
            .with_initial_protocol_version(16)
            .build_with_mock_rpc()
            .with_no_core_masternodes()
            .set_genesis_state();
        let upgraded = TestPlatformBuilder::new()
            .with_initial_protocol_version(15)
            .build_with_mock_rpc()
            .with_no_core_masternodes()
            .set_genesis_state();

        let transaction = upgraded.drive.grove.start_transaction();
        let block_info = BlockInfo {
            time_ms: 1_000_000,
            height: 100,
            core_height: 100,
            epoch: Epoch::new(1).expect("expected epoch"),
        };
        upgraded
            .transition_to_version_16(&block_info, &transaction, platform_version)
            .expect("expected version 16 transition to succeed");

        let element = |platform: &Platform<MockCoreRPCLike>,
                       transaction: Option<&Transaction>,
                       path: &[Vec<u8>],
                       key: &[u8]| {
            platform
                .drive
                .grove_get_raw(
                    path.into(),
                    key,
                    DirectQueryType::StatefulDirectQuery,
                    transaction,
                    &mut vec![],
                    &platform_version.drive,
                )
                .expect("expected to read the element")
                .expect("expected the element to exist")
        };

        let contracts = vec![vec![RootTree::DataContractDocuments as u8]];
        let id = SystemDataContract::KeyExchange.id().to_buffer();
        let upgraded_element = element(&upgraded, Some(&transaction), &contracts, &id);
        assert_eq!(
            upgraded_element.get_flags(),
            &None,
            "the key exchange contract is stored without storage flags"
        );
        assert_eq!(
            element(&born_at_16, None, &contracts, &id),
            upgraded_element,
            "the key exchange contract differs between a chain born at version 16 and one \
             upgraded to it"
        );

        let mut root_path = contracts.clone();
        root_path.push(id.to_vec());
        let diffs = collect_subtree_diffs(&born_at_16, &upgraded, &transaction, root_path);
        assert!(
            diffs.is_empty(),
            "the trees of the key exchange contract differ between a chain born at version 16 \
             and one upgraded to it:\n{}",
            diffs.join("\n"),
        );
    }

    /// Merk's shape depends on insertion order, and genesis builds the withdrawals tree's first
    /// keys in its batch while the upgrade adds the trees of version 14 to an existing one:
    /// both insert those trees one at a time through `insert_withdrawal_limit_trees`, so the
    /// withdrawals tree element (its root key), every element below it and the shape of its
    /// Merk are the same on a chain born at 14 and one upgraded to it. Batching them into
    /// genesis again would root the Merk at another key.
    #[test]
    fn should_build_the_withdrawal_trees_as_a_chain_born_at_14_does() {
        let platform_version = PlatformVersion::latest();
        let born_at_14 = TestPlatformBuilder::new()
            .with_initial_protocol_version(14)
            .build_with_mock_rpc()
            .set_genesis_state();
        let upgraded = TestPlatformBuilder::new()
            .with_initial_protocol_version(13)
            .build_with_mock_rpc()
            .set_genesis_state();

        let transaction = upgraded.drive.grove.start_transaction();
        let block_info = BlockInfo {
            time_ms: 1_000_000,
            height: 100,
            core_height: 100,
            epoch: Epoch::new(1).expect("expected epoch"),
        };
        upgraded
            .transition_to_version_14(&block_info, &transaction, platform_version)
            .expect("expected version 14 transition to succeed");

        let withdrawals_element =
            |platform: &Platform<MockCoreRPCLike>, transaction: Option<&Transaction>| {
                platform
                    .drive
                    .grove_get_raw(
                        (&[] as &[&[u8]; 0]).into(),
                        &[RootTree::WithdrawalTransactions as u8],
                        DirectQueryType::StatefulDirectQuery,
                        transaction,
                        &mut vec![],
                        &platform_version.drive,
                    )
                    .expect("expected to read the withdrawals tree")
                    .expect("expected the withdrawals tree to exist")
            };
        assert_eq!(
            withdrawals_element(&born_at_14, None),
            withdrawals_element(&upgraded, Some(&transaction)),
            "the withdrawals tree differs between a chain born at version 14 and one upgraded to it"
        );

        let diffs = collect_subtree_diffs(
            &born_at_14,
            &upgraded,
            &transaction,
            vec![vec![RootTree::WithdrawalTransactions as u8]],
        );
        assert!(
            diffs.is_empty(),
            "the withdrawal trees differ between a chain born at version 14 and one upgraded \
             to it:\n{}",
            diffs.join("\n"),
        );

        // Equal elements and an equal root key can still sit in differently shaped Merks (the
        // same keys inserted in another order). A proof of the whole withdrawals tree encodes
        // its Merk node by node, so it differs whenever the shape does.
        upgraded
            .drive
            .grove
            .commit_transaction(transaction)
            .unwrap()
            .expect("expected to commit the upgrade");
        let withdrawals_merk_proof = |platform: &Platform<MockCoreRPCLike>| {
            let withdrawals_key = vec![RootTree::WithdrawalTransactions as u8];
            let mut query = Query::new();
            query.insert_all();
            let proof = platform
                .drive
                .grove
                .prove_query_non_serialized(
                    &PathQuery::new_unsized(vec![withdrawals_key.clone()], query),
                    None,
                    &platform_version.drive.grove_version,
                )
                .unwrap()
                .expect("expected to prove the withdrawals tree");
            match proof {
                GroveDBProof::V0(proof) => proof
                    .root_layer
                    .lower_layers
                    .get(&withdrawals_key)
                    .expect("expected the withdrawals layer")
                    .merk_proof
                    .clone(),
                GroveDBProof::V1(proof) => {
                    match &proof
                        .root_layer
                        .lower_layers
                        .get(&withdrawals_key)
                        .expect("expected the withdrawals layer")
                        .merk_proof
                    {
                        ProofBytes::Merk(merk_proof) => merk_proof.clone(),
                        _ => panic!("expected a Merk proof of the withdrawals tree"),
                    }
                }
            }
        };
        assert_eq!(
            withdrawals_merk_proof(&born_at_14),
            withdrawals_merk_proof(&upgraded),
            "the withdrawals Merk is shaped differently on a chain born at version 14 and one \
             upgraded to it"
        );
    }

    #[test]
    fn test_transition_to_version_14_creates_total_credits_history_tree() {
        let platform_version = PlatformVersion::latest();
        let platform = TestPlatformBuilder::new()
            .with_initial_protocol_version(13)
            .build_with_mock_rpc()
            .set_genesis_state();

        let transaction = platform.drive.grove.start_transaction();

        use drive::grovedb_path::SubtreePath;

        // Not there on a v13 genesis state
        for key in [
            &WITHDRAWAL_TOTAL_CREDITS_HISTORY_KEY,
            &WITHDRAWAL_CREDIT_INFLOWS_SUM_TREE_KEY,
            &WITHDRAWAL_CORE_CREDIT_POOL_BALANCES_KEY,
        ] {
            assert!(platform
                .drive
                .grove
                .get(
                    SubtreePath::from(&get_withdrawal_root_path()),
                    key,
                    Some(&transaction),
                    &platform_version.drive.grove_version,
                )
                .value
                .is_err());
        }

        let block_info = BlockInfo {
            time_ms: 1_000_000,
            height: 100,
            core_height: 10,
            epoch: Epoch::default(),
        };
        platform
            .transition_to_version_14(&block_info, &transaction, platform_version)
            .expect("expected the transition to succeed");

        let element = platform
            .drive
            .grove
            .get(
                SubtreePath::from(&get_withdrawal_root_path()),
                &WITHDRAWAL_TOTAL_CREDITS_HISTORY_KEY,
                Some(&transaction),
                &platform_version.drive.grove_version,
            )
            .value
            .expect("total credits history tree should exist after the v14 transition");
        assert!(element.is_any_tree());

        let element = platform
            .drive
            .grove
            .get(
                SubtreePath::from(&get_withdrawal_root_path()),
                &WITHDRAWAL_CREDIT_INFLOWS_SUM_TREE_KEY,
                Some(&transaction),
                &platform_version.drive.grove_version,
            )
            .value
            .expect("credit inflows sum tree should exist after the v14 transition");
        assert!(element.is_sum_tree());

        let element = platform
            .drive
            .grove
            .get(
                SubtreePath::from(&get_withdrawal_root_path()),
                &WITHDRAWAL_CORE_CREDIT_POOL_BALANCES_KEY,
                Some(&transaction),
                &platform_version.drive.grove_version,
            )
            .value
            .expect("the Core credit pool balances tree should exist after the v14 transition");
        assert!(element.is_any_tree());
        assert!(!element.is_sum_tree());

        // Running it again is harmless and the tree stays usable
        platform
            .transition_to_version_14(&block_info, &transaction, platform_version)
            .expect("expected the transition to be idempotent");
        assert_eq!(
            platform
                .drive
                .fetch_total_credits_in_platform_a_day_ago(
                    block_info.time_ms,
                    Some(&transaction),
                    platform_version,
                )
                .expect("expected to read an empty history"),
            None
        );
    }

    #[test]
    fn test_transition_to_version_12_creates_shielded_pool_trees() {
        let platform_version = PlatformVersion::latest();
        let platform = TestPlatformBuilder::new()
            .build_with_mock_rpc()
            .set_genesis_state();

        let transaction = platform.drive.grove.start_transaction();

        // Version 12 depends on version 11 trees existing
        platform
            .transition_to_version_11(&transaction, platform_version)
            .expect("expected version 11 transition to succeed");

        platform
            .transition_to_version_12(&transaction, platform_version)
            .expect("expected version 12 transition to succeed");

        // Verify shielded credit pool tree was created under ShieldedBalances
        let shielded_pool_element = platform.drive.grove.get(
            SubtreePath::from(&[&[RootTree::ShieldedBalances as u8] as &[u8]]),
            &[MAIN_SHIELDED_CREDIT_POOL_KEY_U8],
            Some(&transaction),
            &platform_version.drive.grove_version,
        );
        assert!(
            shielded_pool_element.value.is_ok(),
            "Shielded credit pool tree should exist after transition_to_version_12"
        );

        // Verify notes tree was created inside the shielded pool
        let shielded_pool_path = shielded_credit_pool_path();
        let notes_element = platform.drive.grove.get(
            SubtreePath::from(shielded_pool_path.as_ref()),
            &[SHIELDED_NOTES_KEY],
            Some(&transaction),
            &platform_version.drive.grove_version,
        );
        assert!(
            notes_element.value.is_ok(),
            "Shielded notes tree should exist after transition_to_version_12"
        );

        // Verify nullifiers tree was created
        let nullifiers_element = platform.drive.grove.get(
            SubtreePath::from(shielded_pool_path.as_ref()),
            &[SHIELDED_NULLIFIERS_KEY],
            Some(&transaction),
            &platform_version.drive.grove_version,
        );
        assert!(
            nullifiers_element.value.is_ok(),
            "Shielded nullifiers tree should exist after transition_to_version_12"
        );

        // Verify anchors tree was created
        let anchors_element = platform.drive.grove.get(
            SubtreePath::from(shielded_pool_path.as_ref()),
            &[SHIELDED_ANCHORS_IN_POOL_KEY],
            Some(&transaction),
            &platform_version.drive.grove_version,
        );
        assert!(
            anchors_element.value.is_ok(),
            "Shielded anchors tree should exist after transition_to_version_12"
        );
    }

    // test_full_transition_from_version_3_to_latest and test_transition_from_version_5
    // removed: multi-version transitions require cumulative state from each prior version

    #[test]
    fn test_transition_from_version_10_triggers_11_and_12() {
        let platform_version = PlatformVersion::latest();
        // A chain born at 10, as the events replayed below assume: a chain born at the latest
        // version already holds contracts that only later versions register, which the version
        // 12 schema cleanup would strip of keywords it does not know yet.
        let platform = TestPlatformBuilder::new()
            .with_initial_protocol_version(10)
            .build_with_mock_rpc()
            .with_no_core_masternodes()
            .set_genesis_state();

        let transaction = platform.drive.grove.start_transaction();
        let platform_state = platform.state.load();

        let block_info = BlockInfo {
            time_ms: 1_000_000,
            height: 100,
            core_height: 100,
            epoch: Epoch::new(1).expect("expected epoch"),
        };

        // From version 10, versions 11 and 12 should trigger
        platform
            .perform_events_on_first_block_of_protocol_change_v0(
                &platform_state,
                &mut PlatformState::clone(&platform_state),
                &block_info,
                &transaction,
                10,
                platform_version,
            )
            .expect("expected transition from version 10 to succeed");

        // Verify version 11 artifacts: AddressBalances root tree should exist
        use drive::drive::RootTree;
        use drive::grovedb_path::SubtreePath;
        let address_balances = platform.drive.grove.get(
            SubtreePath::empty(),
            &[RootTree::AddressBalances as u8],
            Some(&transaction),
            &platform_version.drive.grove_version,
        );
        assert!(
            address_balances.value.is_ok(),
            "AddressBalances root tree should exist (from version 11 transition)"
        );

        // Verify version 12 artifacts: shielded credit pool tree should exist
        let shielded_pool = platform.drive.grove.get(
            SubtreePath::from(&[&[RootTree::ShieldedBalances as u8] as &[u8]]),
            &[MAIN_SHIELDED_CREDIT_POOL_KEY_U8],
            Some(&transaction),
            &platform_version.drive.grove_version,
        );
        assert!(
            shielded_pool.value.is_ok(),
            "Shielded credit pool tree should exist (from version 12 transition)"
        );
    }

    #[test]
    fn test_idempotent_transition_to_version_6() {
        let platform_version = PlatformVersion::latest();
        let platform = TestPlatformBuilder::new()
            .build_with_mock_rpc()
            .set_genesis_state();

        let transaction = platform.drive.grove.start_transaction();

        let block_info = BlockInfo {
            time_ms: 1_000_000,
            height: 100,
            core_height: 100,
            epoch: Epoch::new(1).expect("expected epoch"),
        };

        // First call should succeed
        platform
            .transition_to_version_6(&block_info, &transaction, platform_version)
            .expect("first transition should succeed");

        // Second call should also succeed (idempotent due to insert_contract)
        let result = platform.transition_to_version_6(&block_info, &transaction, platform_version);
        assert!(result.is_ok());
    }

    #[test]
    fn test_v12_migration_strips_unknown_document_schema_properties() {
        use dpp::data_contract::accessors::v0::{DataContractV0Getters, DataContractV0Setters};
        use dpp::data_contract::document_type::accessors::DocumentTypeV0Getters;
        use dpp::data_contract::serialized_version::DataContractInSerializationFormat;
        use dpp::identity::accessors::IdentityGettersV0;
        use dpp::identity::Identity;
        use dpp::platform_value::Value as PlatformValue;
        use dpp::serialization::PlatformSerializableWithPlatformVersion;
        use dpp::tests::json_document::json_document_to_contract_with_ids;
        use platform_version::TryFromPlatformVersioned;

        let platform_version_11 = PlatformVersion::get(11).expect("expected v11");
        let platform_version_12 = PlatformVersion::latest();

        // 1. Set up platform at v11
        let mut platform = TestPlatformBuilder::new()
            .build_with_mock_rpc()
            .set_genesis_state();

        let transaction = platform.drive.grove.start_transaction();

        // 2. Create an identity to own the contract
        let identity = Identity::random_identity(3, Some(42), platform_version_11)
            .expect("expected a random identity");

        platform
            .drive
            .add_new_identity(
                identity.clone(),
                false,
                &BlockInfo::default(),
                true,
                Some(&transaction),
                platform_version_11,
            )
            .expect("expected to add identity");

        // 3. Create a contract and manually inject unknown properties into the schema
        let mut data_contract = json_document_to_contract_with_ids(
            "../rs-drive/tests/supporting_files/contract/family/family-contract.json",
            None,
            None,
            false, // no validation — we want to inject unknown props
            platform_version_11,
        )
        .expect("expected to get contract");

        data_contract.set_owner_id(identity.id());

        // Get the raw serialized format and inject unknown properties
        let mut serialization_format =
            DataContractInSerializationFormat::try_from_platform_versioned(
                data_contract.clone(),
                platform_version_11,
            )
            .expect("expected to convert to serialization format");

        // Inject unknown properties into the "person" document schema. These
        // include both an arbitrary unknown key and the v12-introduced flags
        // (`documentsCountable` / `rangeCountable`) — the latter must also be
        // stripped from pre-v12 contracts so the v2 parser cannot revive them
        // and reinterpret a NormalTree contract as a count tree post-upgrade.
        for (_doc_type_name, schema_value) in serialization_format
            .document_schemas_mut()
            .expect("expected a transport format's schemas")
            .iter_mut()
        {
            if let Some(map) = schema_value.as_map_mut() {
                map.push((
                    PlatformValue::Text("unknownSmuggled".to_string()),
                    PlatformValue::Bool(true),
                ));
                map.push((
                    PlatformValue::Text("documentsCountable".to_string()),
                    PlatformValue::Bool(true),
                ));
                map.push((
                    PlatformValue::Text("rangeCountable".to_string()),
                    PlatformValue::Bool(true),
                ));
            }
        }

        // Serialize the modified contract and insert directly into Drive
        let bincode_config = PLATFORM_BINCODE_CONFIG;
        let contract_bytes = bincode::encode_to_vec(&serialization_format, bincode_config)
            .expect("expected to serialize");

        let contract_id = data_contract.id();
        let contract_path =
            drive::drive::contract::paths::contract_root_path(contract_id.as_bytes());

        // Insert the contract storage tree
        platform
            .drive
            .grove_insert_if_not_exists(
                SubtreePath::from(&[&[RootTree::DataContractDocuments as u8] as &[u8]][..]),
                contract_id.as_bytes(),
                Element::empty_tree(),
                Some(&transaction),
                None,
                &platform_version_11.drive,
            )
            .expect("insert contract tree");

        // Insert the contract data at key [0]
        platform
            .drive
            .grove_insert(
                (&contract_path).into(),
                &[0],
                Element::Item(contract_bytes, None),
                Some(&transaction),
                None,
                &mut vec![],
                &platform_version_11.drive,
            )
            .expect("insert contract data");

        // 4. Verify the unknown property is there before migration
        let raw_before = platform
            .drive
            .grove_get_raw(
                (&contract_path).into(),
                &[0],
                drive::util::grove_operations::DirectQueryType::StatefulDirectQuery,
                Some(&transaction),
                &mut vec![],
                &platform_version_11.drive,
            )
            .expect("get raw")
            .expect("element should exist");

        let bytes_before = match &raw_before {
            Element::Item(bytes, _) => bytes.clone(),
            _ => panic!("expected Item"),
        };

        let format_before: DataContractInSerializationFormat =
            bincode::borrow_decode_from_slice(&bytes_before, PLATFORM_BINCODE_CONFIG)
                .expect("deserialize")
                .0;

        let has_unknown_before = format_before.document_schemas().values().any(|schema| {
            schema
                .as_map()
                .map(|map| {
                    map.iter()
                        .any(|(k, _)| k.as_text() == Some("unknownSmuggled"))
                })
                .unwrap_or(false)
        });
        assert!(
            has_unknown_before,
            "Contract should have unknownSmuggled property before migration"
        );

        // 5. Run the v12 migration
        // First need v11 trees
        platform
            .transition_to_version_11(&transaction, platform_version_12)
            .expect("v11 transition");

        platform
            .transition_to_version_12(&transaction, platform_version_12)
            .expect("v12 transition should succeed and strip unknown properties");

        // The rewrite must be recorded so that a transactional read of the contract never
        // falls back to a copy a concurrent committed-state query puts into the global cache.
        assert!(
            platform
                .drive
                .cache
                .data_contracts
                .is_modified_in_block(contract_id.to_buffer()),
            "the migration must mark the rewritten contract as modified in the block"
        );

        // 6. Verify the unknown property is gone from disk
        let raw_after = platform
            .drive
            .grove_get_raw(
                (&contract_path).into(),
                &[0],
                drive::util::grove_operations::DirectQueryType::StatefulDirectQuery,
                Some(&transaction),
                &mut vec![],
                &platform_version_12.drive,
            )
            .expect("get raw")
            .expect("element should exist");

        let bytes_after = match &raw_after {
            Element::Item(bytes, _) => bytes.clone(),
            _ => panic!("expected Item"),
        };

        let format_after: DataContractInSerializationFormat =
            bincode::borrow_decode_from_slice(&bytes_after, PLATFORM_BINCODE_CONFIG)
                .expect("deserialize")
                .0;

        let schema_has_key = |format: &DataContractInSerializationFormat, key: &str| -> bool {
            format.document_schemas().values().any(|schema| {
                schema
                    .as_map()
                    .map(|map| map.iter().any(|(k, _)| k.as_text() == Some(key)))
                    .unwrap_or(false)
            })
        };

        assert!(
            !schema_has_key(&format_after, "unknownSmuggled"),
            "Contract should NOT have unknownSmuggled property after v12 migration"
        );
        assert!(
            !schema_has_key(&format_after, "documentsCountable"),
            "Contract should NOT have smuggled documentsCountable after v12 migration"
        );
        assert!(
            !schema_has_key(&format_after, "rangeCountable"),
            "Contract should NOT have smuggled rangeCountable after v12 migration"
        );

        // 7. Verify known properties are still present
        let has_type = format_after.document_schemas().values().any(|schema| {
            schema
                .as_map()
                .map(|map| map.iter().any(|(k, _)| k.as_text() == Some("type")))
                .unwrap_or(false)
        });
        assert!(
            has_type,
            "Contract should still have 'type' property after migration"
        );

        // 8. Verify the cache was cleared by fetching the contract through the
        //    Drive API. The cache was populated implicitly during migration (or
        //    could have been from prior block processing). After the migration
        //    clears the global cache, a fresh fetch should reload from disk and
        //    return the cleaned contract.
        platform
            .drive
            .grove
            .commit_transaction(transaction)
            .unwrap()
            .expect("commit");

        let (_fee, fetched): (
            _,
            Option<std::sync::Arc<drive::drive::contract::DataContractFetchInfo>>,
        ) = platform
            .drive
            .get_contract_with_fetch_info_and_fee(
                *contract_id.as_bytes(),
                None,
                false,
                None, // no transaction — reads committed state
                platform_version_12,
            )
            .expect("fetch from cache/disk");

        let fetch_info = fetched.expect("contract should exist");
        let fetched_contract = &fetch_info.contract;

        // Check the fetched contract's raw serialization doesn't have the unknown property
        // (This verifies both cache invalidation and disk update)
        let refetched_format = DataContractInSerializationFormat::try_from_platform_versioned(
            fetched_contract.clone(),
            platform_version_12,
        )
        .expect("convert to serialization format");

        let schema_has_key_refetched =
            |format: &DataContractInSerializationFormat, key: &str| -> bool {
                format.document_schemas().values().any(|schema| {
                    schema
                        .as_map()
                        .map(|map| map.iter().any(|(k, _)| k.as_text() == Some(key)))
                        .unwrap_or(false)
                })
            };
        assert!(
            !schema_has_key_refetched(&refetched_format, "unknownSmuggled"),
            "Contract fetched through Drive API after migration should not have unknownSmuggled"
        );
        assert!(
            !schema_has_key_refetched(&refetched_format, "documentsCountable"),
            "Contract fetched through Drive API after migration should not have smuggled documentsCountable"
        );
        assert!(
            !schema_has_key_refetched(&refetched_format, "rangeCountable"),
            "Contract fetched through Drive API after migration should not have smuggled rangeCountable"
        );
    }

    #[test]
    fn test_v12_migration_strips_unknown_properties_from_historical_contract() {
        use dpp::data_contract::accessors::v0::{DataContractV0Getters, DataContractV0Setters};
        use dpp::data_contract::serialized_version::DataContractInSerializationFormat;
        use dpp::identity::accessors::IdentityGettersV0;
        use dpp::identity::Identity;
        use dpp::platform_value::Value as PlatformValue;
        use dpp::tests::json_document::json_document_to_contract_with_ids;
        use drive::grovedb::reference_path::ReferencePathType;
        use platform_version::TryFromPlatformVersioned;

        let platform_version_11 = PlatformVersion::get(11).expect("expected v11");
        let platform_version_12 = PlatformVersion::latest();

        let platform = TestPlatformBuilder::new()
            .build_with_mock_rpc()
            .set_genesis_state();

        let transaction = platform.drive.grove.start_transaction();

        // Create identity
        let identity = Identity::random_identity(3, Some(99), platform_version_11)
            .expect("expected a random identity");
        platform
            .drive
            .add_new_identity(
                identity.clone(),
                false,
                &BlockInfo::default(),
                true,
                Some(&transaction),
                platform_version_11,
            )
            .expect("expected to add identity");

        // Create contract
        let mut data_contract = json_document_to_contract_with_ids(
            "../rs-drive/tests/supporting_files/contract/family/family-contract.json",
            None,
            None,
            false,
            platform_version_11,
        )
        .expect("expected to get contract");
        data_contract.set_owner_id(identity.id());

        // Serialize and inject unknown property
        let mut serialization_format =
            DataContractInSerializationFormat::try_from_platform_versioned(
                data_contract.clone(),
                platform_version_11,
            )
            .expect("convert to serialization format");

        for (_name, schema_value) in serialization_format
            .document_schemas_mut()
            .expect("expected a transport format's schemas")
            .iter_mut()
        {
            if let Some(map) = schema_value.as_map_mut() {
                map.push((
                    PlatformValue::Text("historicalSmuggled".to_string()),
                    PlatformValue::Bool(true),
                ));
            }
        }

        let bincode_config = PLATFORM_BINCODE_CONFIG;
        let contract_bytes =
            bincode::encode_to_vec(&serialization_format, bincode_config).expect("serialize");

        let contract_id = data_contract.id();

        // Build historical contract storage layout:
        // [DataContractDocuments, contract_id] = tree (contract root)
        // [DataContractDocuments, contract_id, 0] = tree (history root)
        // [DataContractDocuments, contract_id, 0, encoded_time] = Item(contract_bytes)
        // [DataContractDocuments, contract_id, 0, 0] = Reference(SiblingReference(encoded_time))

        let root_tree_key = &[RootTree::DataContractDocuments as u8];
        let encoded_time = drive::util::common::encode::encode_u64(1000000);

        // Insert contract root tree
        platform
            .drive
            .grove_insert_if_not_exists(
                SubtreePath::from(&[root_tree_key as &[u8]][..]),
                contract_id.as_bytes(),
                Element::empty_tree(),
                Some(&transaction),
                None,
                &platform_version_11.drive,
            )
            .expect("insert contract root");

        // Insert history root tree at key [0]
        let contract_root_path =
            drive::drive::contract::paths::contract_root_path(contract_id.as_bytes());
        platform
            .drive
            .grove_insert(
                (&contract_root_path).into(),
                &[0],
                Element::empty_tree(),
                Some(&transaction),
                None,
                &mut vec![],
                &platform_version_11.drive,
            )
            .expect("insert history tree");

        // Insert contract data at the timestamp key
        let history_path = drive::drive::contract::paths::contract_keeping_history_root_path(
            contract_id.as_bytes(),
        );
        platform
            .drive
            .grove_insert(
                (&history_path).into(),
                encoded_time.as_slice(),
                Element::Item(contract_bytes, None),
                Some(&transaction),
                None,
                &mut vec![],
                &platform_version_11.drive,
            )
            .expect("insert contract at timestamp");

        // Insert reference at key [0] pointing to the timestamp key
        platform
            .drive
            .grove_insert(
                (&history_path).into(),
                &[0],
                Element::Reference(
                    ReferencePathType::SiblingReference(encoded_time.clone()),
                    Some(1),
                    None,
                ),
                Some(&transaction),
                None,
                &mut vec![],
                &platform_version_11.drive,
            )
            .expect("insert reference");

        // Verify unknown property exists before migration
        let raw_element = platform
            .drive
            .grove_get_raw(
                (&history_path).into(),
                encoded_time.as_slice(),
                drive::util::grove_operations::DirectQueryType::StatefulDirectQuery,
                Some(&transaction),
                &mut vec![],
                &platform_version_11.drive,
            )
            .expect("get raw")
            .expect("element");

        let bytes_before = match &raw_element {
            Element::Item(bytes, _) => bytes.clone(),
            _ => panic!("expected Item"),
        };
        let format_before: DataContractInSerializationFormat =
            bincode::borrow_decode_from_slice(&bytes_before, bincode_config)
                .expect("deserialize")
                .0;

        let has_smuggled = format_before.document_schemas().values().any(|s| {
            s.as_map()
                .map(|m| {
                    m.iter()
                        .any(|(k, _)| k.as_text() == Some("historicalSmuggled"))
                })
                .unwrap_or(false)
        });
        assert!(
            has_smuggled,
            "historical contract should have smuggled property before migration"
        );

        // Run v12 migration
        platform
            .transition_to_version_11(&transaction, platform_version_12)
            .expect("v11 transition");
        platform
            .transition_to_version_12(&transaction, platform_version_12)
            .expect("v12 transition");

        // Verify property is stripped from disk (at the timestamp key)
        let raw_after = platform
            .drive
            .grove_get_raw(
                (&history_path).into(),
                encoded_time.as_slice(),
                drive::util::grove_operations::DirectQueryType::StatefulDirectQuery,
                Some(&transaction),
                &mut vec![],
                &platform_version_12.drive,
            )
            .expect("get raw")
            .expect("element");

        let bytes_after = match &raw_after {
            Element::Item(bytes, _) => bytes.clone(),
            _ => panic!("expected Item"),
        };
        let format_after: DataContractInSerializationFormat =
            bincode::borrow_decode_from_slice(&bytes_after, bincode_config)
                .expect("deserialize")
                .0;

        let has_smuggled_after = format_after.document_schemas().values().any(|s| {
            s.as_map()
                .map(|m| {
                    m.iter()
                        .any(|(k, _)| k.as_text() == Some("historicalSmuggled"))
                })
                .unwrap_or(false)
        });
        assert!(
            !has_smuggled_after,
            "historical contract should NOT have smuggled property after v12 migration"
        );
    }

    #[test]
    fn test_v12_migration_strips_unknown_properties_from_all_historical_revisions() {
        use dpp::data_contract::accessors::v0::{DataContractV0Getters, DataContractV0Setters};
        use dpp::data_contract::serialized_version::DataContractInSerializationFormat;
        use dpp::identity::accessors::IdentityGettersV0;
        use dpp::identity::Identity;
        use dpp::platform_value::Value as PlatformValue;
        use drive::grovedb::reference_path::ReferencePathType;
        use platform_version::TryFromPlatformVersioned;

        let platform_version_11 = PlatformVersion::get(11).expect("expected v11");
        let platform_version_12 = PlatformVersion::latest();

        let platform = TestPlatformBuilder::new()
            .build_with_mock_rpc()
            .set_genesis_state();

        let transaction = platform.drive.grove.start_transaction();

        // Create identity
        let identity = Identity::random_identity(3, Some(101), platform_version_11)
            .expect("expected a random identity");
        platform
            .drive
            .add_new_identity(
                identity.clone(),
                false,
                &BlockInfo::default(),
                true,
                Some(&transaction),
                platform_version_11,
            )
            .expect("expected to add identity");

        // Create base contract
        let mut data_contract = dpp::tests::json_document::json_document_to_contract_with_ids(
            "../rs-drive/tests/supporting_files/contract/family/family-contract.json",
            None,
            None,
            false,
            platform_version_11,
        )
        .expect("expected to get contract");
        data_contract.set_owner_id(identity.id());

        let contract_id = data_contract.id();
        let bincode_config = PLATFORM_BINCODE_CONFIG;

        // Build 3 revisions, each with a different unknown property
        let timestamps: Vec<u64> = vec![1_000_000, 2_000_000, 3_000_000];
        let smuggled_keys: Vec<&str> = vec!["smuggled_v1", "smuggled_v2", "smuggled_v3"];

        let mut revision_bytes = Vec::new();
        for (i, smuggled_key) in smuggled_keys.iter().enumerate() {
            let mut serialization_format =
                DataContractInSerializationFormat::try_from_platform_versioned(
                    data_contract.clone(),
                    platform_version_11,
                )
                .expect("convert to serialization format");

            for (_name, schema_value) in serialization_format
                .document_schemas_mut()
                .expect("expected a transport format's schemas")
                .iter_mut()
            {
                if let Some(map) = schema_value.as_map_mut() {
                    map.push((
                        PlatformValue::Text(smuggled_key.to_string()),
                        PlatformValue::U32(i as u32),
                    ));
                }
            }

            let bytes =
                bincode::encode_to_vec(&serialization_format, bincode_config).expect("serialize");
            revision_bytes.push(bytes);
        }

        // Set up the historical contract storage layout
        let root_tree_key = &[RootTree::DataContractDocuments as u8];

        // Contract root tree
        platform
            .drive
            .grove_insert_if_not_exists(
                SubtreePath::from(&[root_tree_key as &[u8]][..]),
                contract_id.as_bytes(),
                Element::empty_tree(),
                Some(&transaction),
                None,
                &platform_version_11.drive,
            )
            .expect("insert contract root");

        // History root tree at key [0]
        let contract_root_path =
            drive::drive::contract::paths::contract_root_path(contract_id.as_bytes());
        platform
            .drive
            .grove_insert(
                (&contract_root_path).into(),
                &[0],
                Element::empty_tree(),
                Some(&transaction),
                None,
                &mut vec![],
                &platform_version_11.drive,
            )
            .expect("insert history tree");

        let history_path = drive::drive::contract::paths::contract_keeping_history_root_path(
            contract_id.as_bytes(),
        );

        // Insert all 3 revisions at their timestamp keys, each with distinct flags
        let revision_flags: Vec<Option<Vec<u8>>> =
            vec![Some(vec![1, 10]), Some(vec![2, 20]), Some(vec![3, 30])];
        let mut encoded_times = Vec::new();
        for (i, ts) in timestamps.iter().enumerate() {
            let encoded_time = drive::util::common::encode::encode_u64(*ts);
            platform
                .drive
                .grove_insert(
                    (&history_path).into(),
                    encoded_time.as_slice(),
                    Element::Item(revision_bytes[i].clone(), revision_flags[i].clone()),
                    Some(&transaction),
                    None,
                    &mut vec![],
                    &platform_version_11.drive,
                )
                .expect("insert revision");
            encoded_times.push(encoded_time);
        }

        // Reference at [0] pointing to the latest (3rd) revision
        platform
            .drive
            .grove_insert(
                (&history_path).into(),
                &[0],
                Element::Reference(
                    ReferencePathType::SiblingReference(encoded_times[2].clone()),
                    Some(1),
                    None,
                ),
                Some(&transaction),
                None,
                &mut vec![],
                &platform_version_11.drive,
            )
            .expect("insert reference");

        // Verify all 3 revisions have their smuggled property before migration
        for (i, encoded_time) in encoded_times.iter().enumerate() {
            let raw = platform
                .drive
                .grove_get_raw(
                    (&history_path).into(),
                    encoded_time.as_slice(),
                    drive::util::grove_operations::DirectQueryType::StatefulDirectQuery,
                    Some(&transaction),
                    &mut vec![],
                    &platform_version_11.drive,
                )
                .expect("get raw")
                .expect("element");

            let bytes = match &raw {
                Element::Item(bytes, _) => bytes.clone(),
                _ => panic!("expected Item"),
            };
            let format: DataContractInSerializationFormat =
                bincode::borrow_decode_from_slice(&bytes, bincode_config)
                    .expect("deserialize")
                    .0;

            let has_smuggled = format.document_schemas().values().any(|s| {
                s.as_map()
                    .map(|m| m.iter().any(|(k, _)| k.as_text() == Some(smuggled_keys[i])))
                    .unwrap_or(false)
            });
            assert!(
                has_smuggled,
                "revision {} should have '{}' before migration",
                i, smuggled_keys[i]
            );
        }

        // Run v12 migration
        platform
            .transition_to_version_11(&transaction, platform_version_12)
            .expect("v11 transition");
        platform
            .transition_to_version_12(&transaction, platform_version_12)
            .expect("v12 transition");

        // Verify ALL 3 revisions are cleaned
        for (i, encoded_time) in encoded_times.iter().enumerate() {
            let raw = platform
                .drive
                .grove_get_raw(
                    (&history_path).into(),
                    encoded_time.as_slice(),
                    drive::util::grove_operations::DirectQueryType::StatefulDirectQuery,
                    Some(&transaction),
                    &mut vec![],
                    &platform_version_12.drive,
                )
                .expect("get raw")
                .expect("element");

            let (bytes, flags) = match &raw {
                Element::Item(bytes, flags) => (bytes.clone(), flags.clone()),
                _ => panic!("expected Item"),
            };
            let format: DataContractInSerializationFormat =
                bincode::borrow_decode_from_slice(&bytes, bincode_config)
                    .expect("deserialize")
                    .0;

            let has_any_smuggled = format.document_schemas().values().any(|s| {
                s.as_map()
                    .map(|m| {
                        m.iter().any(|(k, _)| {
                            k.as_text()
                                .map(|t| t.starts_with("smuggled_"))
                                .unwrap_or(false)
                        })
                    })
                    .unwrap_or(false)
            });
            assert!(
                !has_any_smuggled,
                "revision {} should NOT have any smuggled properties after migration",
                i
            );

            // Verify element flags are preserved
            assert_eq!(
                flags, revision_flags[i],
                "revision {} should preserve its original element flags after migration",
                i
            );
        }

        // Verify the reference at [0] still exists and is intact
        let ref_element = platform
            .drive
            .grove_get_raw(
                (&history_path).into(),
                &[0],
                drive::util::grove_operations::DirectQueryType::StatefulDirectQuery,
                Some(&transaction),
                &mut vec![],
                &platform_version_12.drive,
            )
            .expect("get raw")
            .expect("reference should still exist");

        assert!(
            matches!(ref_element, Element::Reference(..)),
            "reference element should still be a Reference after migration"
        );
    }

    /// The token shielded pools root is built by two paths that must coincide byte for byte:
    /// `Drive::create_initial_state_structure_v4` at a v14 genesis and
    /// `transition_to_version_14` on a chain upgraded from v13.
    #[test]
    fn test_genesis_v14_and_upgrade_to_v14_build_identical_token_shielded_pools_root() {
        let platform_version_14 = PlatformVersion::get(14).expect("expected v14");

        let platform_a = TestPlatformBuilder::new()
            .with_initial_protocol_version(14)
            .build_with_mock_rpc()
            .set_genesis_state();

        let platform_b = TestPlatformBuilder::new()
            .with_initial_protocol_version(13)
            .build_with_mock_rpc()
            .set_genesis_state();

        // A genuine v13 genesis must not contain the pools root yet.
        {
            let txn = platform_b.drive.grove.start_transaction();
            let tokens_path: [&[u8]; 1] = [&[RootTree::Tokens as u8]];
            let pools_root_pre = platform_b.drive.grove.get(
                SubtreePath::from(&tokens_path[..]),
                &[TOKEN_SHIELDED_POOLS_KEY],
                Some(&txn),
                &platform_version_14.drive.grove_version,
            );
            assert!(
                pools_root_pre.value.is_err(),
                "v13 genesis must not contain the token shielded pools root before the upgrade; got {:?}",
                pools_root_pre.value
            );
        }

        let txn_b = platform_b.drive.grove.start_transaction();
        platform_b
            .transition_to_version_14(&BlockInfo::default(), &txn_b, platform_version_14)
            .expect("upgrade: transition_to_version_14 should succeed");

        let diffs = collect_subtree_diffs(
            &platform_a,
            &platform_b,
            &txn_b,
            vec![vec![RootTree::Tokens as u8]],
        );
        assert!(
            diffs.is_empty(),
            "CONSENSUS FORK: the [Tokens] subtree differs between a fresh genesis-v14 node and an \
             in-place-upgraded v14 node.\n{}",
            diffs.join("\n"),
        );

        // `collect_subtree_diffs` walks the children AT `[Tokens]` and below, so it cannot see
        // the shape of the `[Tokens]` Merk itself — and a new root-level key is inserted exactly
        // there. Two lineages can therefore agree on every child and still carry different
        // `root_key`s, which is a different app hash. Read the element that holds it.
        let root_element = |platform: &crate::platform_types::platform::Platform<
            crate::rpc::core::MockCoreRPCLike,
        >,
                            txn: drive::grovedb::TransactionArg| {
            platform
                .drive
                .grove
                .get_raw(
                    drive::grovedb_path::SubtreePath::empty(),
                    &[RootTree::Tokens as u8],
                    txn,
                    &platform_version_14.drive.grove_version,
                )
                .unwrap()
                .expect("expected to read the [Tokens] root element")
        };
        assert_eq!(
            root_element(&platform_a, None),
            root_element(&platform_b, Some(&txn_b)),
            "CONSENSUS FORK: the [Tokens] Merk itself is shaped differently on a fresh genesis-v14 \
             node and an in-place-upgraded one, so their root hashes differ even though every \
             child matches"
        );
    }

    /// The token marketplace starts with protocol version 17: protocol versions 15 and 16
    /// create neither of its escrow trees nor the token market contract, at genesis or on the
    /// upgrade to them.
    #[test]
    fn should_not_create_the_token_marketplace_at_genesis_or_on_the_upgrade_before_protocol_17() {
        use drive::drive::prefunded_specialized_balances::PREFUNDED_BALANCES_FOR_TOKEN_ORDERS;
        use drive::drive::tokens::paths::TOKEN_ORDER_ESCROW_KEY;

        let token_market_id = SystemDataContract::TokenMarket.id();

        for (from, to) in [(14, 15), (15, 16)] {
            let platform_version = PlatformVersion::get(to).expect("expected the version");

            let born_at = TestPlatformBuilder::new()
                .with_initial_protocol_version(to)
                .build_with_mock_rpc()
                .with_no_core_masternodes()
                .set_genesis_state();

            let upgraded = TestPlatformBuilder::new()
                .with_initial_protocol_version(from)
                .build_with_mock_rpc()
                .with_no_core_masternodes()
                .set_genesis_state();

            let transaction = upgraded.drive.grove.start_transaction();
            upgraded
                .perform_events_on_first_block_of_protocol_change(
                    &upgraded.state.load(),
                    &mut PlatformState::clone(&upgraded.state.load()),
                    &BlockInfo::default(),
                    &transaction,
                    from,
                    platform_version,
                )
                .expect("expected the protocol change to succeed");

            for (platform, transaction) in [(&born_at, None), (&upgraded, Some(&transaction))] {
                for (root, key) in [
                    (RootTree::Tokens as u8, TOKEN_ORDER_ESCROW_KEY),
                    (
                        RootTree::PreFundedSpecializedBalances as u8,
                        PREFUNDED_BALANCES_FOR_TOKEN_ORDERS,
                    ),
                ] {
                    let root_path: [&[u8]; 1] = [&[root]];
                    let escrow_root = platform.drive.grove.get(
                        SubtreePath::from(&root_path[..]),
                        &[key],
                        transaction,
                        &platform_version.drive.grove_version,
                    );
                    assert!(
                        escrow_root.value.is_err(),
                        "protocol version {to} must not hold the escrow tree {key} under root \
                         {root}; got {:?}",
                        escrow_root.value
                    );
                }

                assert!(
                    platform
                        .drive
                        .fetch_contract(
                            token_market_id.to_buffer(),
                            None,
                            None,
                            transaction,
                            platform_version,
                        )
                        .value
                        .expect("expected to query the token market contract")
                        .is_none(),
                    "protocol version {to} must not hold the token market contract"
                );
                assert!(platform
                    .drive
                    .cache
                    .system_data_contracts
                    .find_by_id(token_market_id, platform_version)
                    .expect("expected the lookup to succeed")
                    .is_none());
            }
        }
    }

    /// The tree of the public keys stored for platform addresses exists from protocol version
    /// 16 (v16 note 12). A chain born at 16 builds it at genesis and a chain upgraded to 16
    /// builds it on the first block of that version, both through
    /// `Drive::insert_address_public_keys_tree`, and the two must hold the same
    /// `[AddressBalances]` subtree, down to the hash it authenticates to.
    #[test]
    fn test_genesis_v16_and_upgrade_to_v16_build_identical_address_public_keys_tree() {
        use drive::drive::address_funds::queries::ADDRESS_PUBLIC_KEYS_U8;

        let platform_version_16 = PlatformVersion::get(16).expect("expected v16");
        let grove_version = &platform_version_16.drive.grove_version;
        let root = RootTree::AddressBalances as u8;

        let platform_a = TestPlatformBuilder::new()
            .with_initial_protocol_version(16)
            .build_with_mock_rpc()
            .with_no_core_masternodes()
            .set_genesis_state();

        let platform_b = TestPlatformBuilder::new()
            .with_initial_protocol_version(15)
            .build_with_mock_rpc()
            .with_no_core_masternodes()
            .set_genesis_state();

        let stored_keys_tree =
            |platform: &crate::platform_types::platform::Platform<
                crate::rpc::core::MockCoreRPCLike,
            >,
             txn: drive::grovedb::TransactionArg| {
                let root_path: [&[u8]; 1] = [&[root]];
                platform
                    .drive
                    .grove
                    .get(
                        SubtreePath::from(&root_path[..]),
                        &[ADDRESS_PUBLIC_KEYS_U8],
                        txn,
                        grove_version,
                    )
                    .value
            };
        // A genuine v15 genesis has no such tree, and a v16 genesis has it, empty.
        assert!(stored_keys_tree(&platform_b, None).is_err());
        assert!(stored_keys_tree(&platform_a, None)
            .expect("expected the tree at a v16 genesis")
            .is_any_tree());

        // Through the dispatcher a block runs on the first block of a version, so the test
        // fails if the ladder stops reaching the rung for 16.
        let txn_b = platform_b.drive.grove.start_transaction();
        platform_b
            .perform_events_on_first_block_of_protocol_change(
                &platform_b.state.load(),
                &mut PlatformState::clone(&platform_b.state.load()),
                &BlockInfo::default(),
                &txn_b,
                15,
                platform_version_16,
            )
            .expect("upgrade: the protocol change from 15 to 16 should succeed");
        assert!(stored_keys_tree(&platform_b, Some(&txn_b))
            .expect("expected the tree after the upgrade")
            .is_any_tree());

        let diffs = collect_subtree_diffs(&platform_a, &platform_b, &txn_b, vec![vec![root]]);
        assert!(
            diffs.is_empty(),
            "CONSENSUS FORK: the [AddressBalances] subtree differs between a fresh genesis-v16 \
             node and an in-place-upgraded v16 node.\n{}",
            diffs.join("\n"),
        );

        // The walk compares decoded keys and elements, which carry no Merk hash. The value
        // hash of the root element commits to the Merk below it, and a raw proof of the
        // element yields it. GroveDB proves only committed state, so the upgrade is committed
        // first.
        platform_b
            .drive
            .grove
            .commit_transaction(txn_b)
            .unwrap()
            .expect("expected to commit the upgrade");
        assert_eq!(
            committed_subtree_hash(&platform_a, root, platform_version_16),
            committed_subtree_hash(&platform_b, root, platform_version_16),
            "CONSENSUS FORK: [AddressBalances] authenticates to a different hash on a fresh \
             genesis-v16 node and an in-place-upgraded one"
        );
    }

    /// A node that read its contracts while protocol version 15 was active holds them in its
    /// contract cache, built from their schemas. Through the first block of protocol version
    /// 16, which rewrites them in state, a read through the cache gives the contract as
    /// state holds it for the reader:
    ///
    /// * inside the block, a read through the block's transaction gives the rewritten
    ///   contract, held as definitions, also where queries of committed state put the
    ///   contract of before the block back into the cache first, parsed at either version;
    /// * while the block is not committed, and after a candidate block is dropped, a read
    ///   of committed state gives the contract of before the block;
    /// * once the block is committed, every read gives the rewritten contract.
    ///
    /// For a contract a user registered, which nothing seeds into the cache, and for a system
    /// contract, which the protocol change events seed.
    #[test]
    fn should_read_rewritten_contracts_through_the_cache_across_the_transition_to_version_16() {
        use dpp::tests::fixtures::get_data_contract_fixture;
        use drive::drive::contract::DataContractFetchInfo;
        use std::sync::Arc;

        let version_15 = PlatformVersion::get(15).expect("expected platform version 15");
        let version_16 = PlatformVersion::get(16).expect("expected platform version 16");
        let platform = TestPlatformBuilder::new()
            .with_initial_protocol_version(15)
            .build_with_mock_rpc()
            .with_no_core_masternodes()
            .set_genesis_state();
        let contracts = &platform.drive.cache.data_contracts;

        let registered = get_data_contract_fixture(None, 0, 15).data_contract_owned();
        platform
            .drive
            .apply_contract(
                &registered,
                BlockInfo::default(),
                true,
                None,
                None,
                version_15,
            )
            .expect("expected to apply the contract");
        let ids = [
            registered.id().to_buffer(),
            SystemDataContract::DPNS.id().to_buffer(),
        ];

        // A read through the cache: of committed state without a transaction, at the version
        // given, as a query or `check_tx` reads, and of the block through its transaction
        let read = |transaction: Option<&Transaction>, platform_version: &PlatformVersion| {
            ids.map(|id| {
                platform
                    .drive
                    .get_contract_with_fetch_info(id, true, transaction, platform_version)
                    .expect("expected to read the contract")
                    .expect("expected the contract")
            })
        };
        let held_as_definitions = |read: &[Arc<DataContractFetchInfo>; 2]| {
            read.each_ref()
                .map(|fetch_info| fetch_info.contract.is_held_as_definitions())
        };

        // The node read both contracts while 15 was active: they are cached, from schemas
        contracts.clear();
        let before = read(None, version_15);
        assert_eq!(held_as_definitions(&before), [false, false]);
        for id in ids {
            assert!(contracts.get(id, false).is_some());
        }

        let mut candidate_roots = vec![];
        for commit in [false, true] {
            // The block proposal path clears this cache before running a candidate
            contracts.clear_block_cache();
            let transaction = platform.drive.grove.start_transaction();
            platform
                .perform_events_on_first_block_of_protocol_change(
                    &platform.state.load(),
                    &mut PlatformState::clone(&platform.state.load()),
                    &BlockInfo::default(),
                    &transaction,
                    15,
                    version_16,
                )
                .expect("expected the protocol change from 15 to 16 to succeed");

            // Queries of committed state come first, while the block is not committed and
            // before the block reads anything through the cache: one still at 15, and one
            // by a reader already at 16. Each reads the contracts of before the block and
            // puts them into the cache, the second parsed at the block's own version
            for query_version in [version_15, version_16] {
                assert_eq!(
                    held_as_definitions(&read(None, query_version)),
                    [false, false]
                );
                for id in ids {
                    assert!(contracts
                        .get(id, false)
                        .is_some_and(|cached| !cached.contract.is_held_as_definitions()));
                }
            }

            // Inside the block, the rewritten contracts, each the contract it was: the block
            // does not fall back to what the queries cached, on its first read or after
            for _ in 0..2 {
                let in_block = read(Some(&transaction), version_16);
                assert_eq!(held_as_definitions(&in_block), [true, true]);
                for (rewritten, cached_before) in in_block.iter().zip(&before) {
                    assert!(rewritten
                        .contract
                        .declares_the_same_as(&cached_before.contract, version_16));
                }
            }
            // And a query goes on reading committed state
            assert_eq!(held_as_definitions(&read(None, version_15)), [false, false]);

            candidate_roots.push(
                platform
                    .drive
                    .grove
                    .root_hash(Some(&transaction), &version_16.drive.grove_version)
                    .unwrap()
                    .expect("expected the root hash"),
            );
            if commit {
                platform
                    .drive
                    .grove
                    .commit_transaction(transaction)
                    .unwrap()
                    .expect("expected to commit");
                // What a node does once the block is committed
                contracts.merge_and_clear_block_cache();
            } else {
                // The candidate is dropped: committed state, and a read of it, are as before
                drop(transaction);
                contracts.clear_block_cache();
                assert_eq!(held_as_definitions(&read(None, version_15)), [false, false]);
            }
        }
        assert_eq!(candidate_roots[0], candidate_roots[1]);

        // Committed: every read gives the rewritten contracts, the first from state or from
        // what the block left in the cache, the second from the cache
        for _ in 0..2 {
            let after = read(None, version_16);
            assert_eq!(held_as_definitions(&after), [true, true]);
            for (rewritten, cached_before) in after.iter().zip(&before) {
                assert!(rewritten
                    .contract
                    .declares_the_same_as(&cached_before.contract, version_16));
            }
        }
        for id in ids {
            assert!(contracts
                .get(id, false)
                .is_some_and(|cached| cached.contract.is_held_as_definitions()));
        }
    }

    /// The first block of protocol version 16 leaves every contract of a chain upgraded from
    /// 15 stored as a chain born at 16 stores it: as its typed definitions alone, the same
    /// bytes and flags. A candidate block that is dropped leaves the committed state as it
    /// was, and running the block again gives the same state.
    #[test]
    fn should_store_every_contract_on_transition_to_version_16_as_a_chain_born_at_16_does() {
        let platform_version = PlatformVersion::get(16).expect("expected platform version 16");
        let born_at_16 = TestPlatformBuilder::new()
            .with_initial_protocol_version(16)
            .build_with_mock_rpc()
            .with_no_core_masternodes()
            .set_genesis_state();
        let upgraded = TestPlatformBuilder::new()
            .with_initial_protocol_version(15)
            .build_with_mock_rpc()
            .with_no_core_masternodes()
            .set_genesis_state();

        let contracts = vec![vec![RootTree::DataContractDocuments as u8]];
        let stored = |platform: &Platform<MockCoreRPCLike>, transaction: Option<&Transaction>| {
            platform
                .drive
                .fetch_contract_ids(None, u16::MAX, transaction, platform_version)
                .expect("expected the contract ids")
                .into_iter()
                .map(|id| {
                    let mut path = contracts.clone();
                    path.push(id.to_vec());
                    let element = platform
                        .drive
                        .grove_get_raw(
                            path.as_slice().into(),
                            &[0],
                            DirectQueryType::StatefulDirectQuery,
                            transaction,
                            &mut vec![],
                            &platform_version.drive,
                        )
                        .expect("expected to read the contract element")
                        .expect("expected the contract element to exist");
                    (id, element)
                })
                .collect::<Vec<_>>()
        };
        let root = |platform: &Platform<MockCoreRPCLike>, transaction: Option<&Transaction>| {
            platform
                .drive
                .grove
                .root_hash(transaction, &platform_version.drive.grove_version)
                .unwrap()
                .expect("expected the root hash")
        };

        // Before the block every contract of the chain born at 15 is stored compiled
        let before = stored(&upgraded, None);
        assert!(before.len() >= 10);
        for (id, element) in &before {
            let Element::Item(bytes, _) = element else {
                panic!("expected contract {} to be an item", hex::encode(id));
            };
            assert_eq!(bytes.first(), Some(&2), "{}", hex::encode(id));
        }
        let committed_root = root(&upgraded, None);

        let expected = stored(&born_at_16, None);
        let mut candidate_roots = vec![];
        for commit in [false, true] {
            // The block proposal path clears this cache before retrying a candidate
            upgraded.drive.cache.data_contracts.clear_block_cache();
            let transaction = upgraded.drive.grove.start_transaction();
            upgraded
                .perform_events_on_first_block_of_protocol_change(
                    &upgraded.state.load(),
                    &mut PlatformState::clone(&upgraded.state.load()),
                    &BlockInfo::default(),
                    &transaction,
                    15,
                    platform_version,
                )
                .expect("expected the protocol change from 15 to 16 to succeed");

            let after = stored(&upgraded, Some(&transaction));
            assert_eq!(after.len(), expected.len());
            for ((id, element), (expected_id, expected_element)) in after.iter().zip(&expected) {
                assert_eq!(id, expected_id);
                let Element::Item(bytes, _) = element else {
                    panic!("expected contract {} to be an item", hex::encode(id));
                };
                assert_eq!(bytes.first(), Some(&3), "{}", hex::encode(id));
                assert_eq!(
                    element,
                    expected_element,
                    "contract {} differs between a chain born at version 16 and one upgraded \
                     to it",
                    hex::encode(id)
                );
                let fetched = upgraded
                    .drive
                    .fetch_contract(*id, None, None, Some(&transaction), platform_version)
                    .value
                    .expect("expected to fetch the contract")
                    .expect("expected the contract");
                assert!(fetched.contract.is_held_as_definitions());
            }

            // Nothing of the candidate is committed
            assert_eq!(stored(&upgraded, None), before);
            assert_eq!(root(&upgraded, None), committed_root);
            candidate_roots.push(root(&upgraded, Some(&transaction)));
            if commit {
                upgraded
                    .drive
                    .grove
                    .commit_transaction(transaction)
                    .unwrap()
                    .expect("expected to commit");
            }
        }
        assert_eq!(candidate_roots[0], candidate_roots[1]);
        assert_eq!(root(&upgraded, None), candidate_roots[1]);
        assert_eq!(stored(&upgraded, None), expected);
    }

    /// The emergency switches branch of the votes tree exists from protocol version 16 (v16
    /// note 2). A chain born at 16 builds it at genesis and a chain upgraded to 16 builds it
    /// on the first block of that version, both through
    /// `Drive::insert_emergency_switch_trees`, and the two must hold the same `[Votes]`
    /// subtree, down to the hash it authenticates to.
    #[test]
    fn should_build_the_emergency_switch_trees_on_transition_to_version_16_as_a_chain_born_at_16_does(
    ) {
        use drive::drive::votes::emergency_switch::paths::EMERGENCY_SWITCHES_TREE_KEY;

        let platform_version_16 = PlatformVersion::get(16).expect("expected v16");
        let grove_version = &platform_version_16.drive.grove_version;
        let root = RootTree::Votes as u8;

        let born_at_16 = TestPlatformBuilder::new()
            .with_initial_protocol_version(16)
            .build_with_mock_rpc()
            .with_no_core_masternodes()
            .set_genesis_state();
        let upgraded = TestPlatformBuilder::new()
            .with_initial_protocol_version(15)
            .build_with_mock_rpc()
            .with_no_core_masternodes()
            .set_genesis_state();

        let switches_tree =
            |platform: &Platform<MockCoreRPCLike>, transaction: drive::grovedb::TransactionArg| {
                let root_path: [&[u8]; 1] = [&[root]];
                platform
                    .drive
                    .grove
                    .get(
                        SubtreePath::from(&root_path[..]),
                        &[EMERGENCY_SWITCHES_TREE_KEY as u8],
                        transaction,
                        grove_version,
                    )
                    .value
            };
        // A chain born at 15 has no such branch, and a chain born at 16 has it
        assert!(switches_tree(&upgraded, None).is_err());
        assert!(switches_tree(&born_at_16, None)
            .expect("expected the branch at a v16 genesis")
            .is_any_tree());

        let transaction = upgraded.drive.grove.start_transaction();
        upgraded
            .perform_events_on_first_block_of_protocol_change(
                &upgraded.state.load(),
                &mut PlatformState::clone(&upgraded.state.load()),
                &BlockInfo::default(),
                &transaction,
                15,
                platform_version_16,
            )
            .expect("expected the protocol change from 15 to 16 to succeed");
        assert!(switches_tree(&upgraded, Some(&transaction))
            .expect("expected the branch after the upgrade")
            .is_any_tree());

        let diffs = collect_subtree_diffs(&born_at_16, &upgraded, &transaction, vec![vec![root]]);
        assert!(
            diffs.is_empty(),
            "the [Votes] subtree differs between a chain born at version 16 and one upgraded \
             to it:\n{}",
            diffs.join("\n"),
        );

        // The walk compares decoded keys and elements, which carry no Merk hash: the hash the
        // root element authenticates to commits to the Merk below it. GroveDB proves only
        // committed state, so the upgrade is committed first
        upgraded
            .drive
            .grove
            .commit_transaction(transaction)
            .unwrap()
            .expect("expected to commit the upgrade");
        assert_eq!(
            committed_subtree_hash(&born_at_16, root, platform_version_16),
            committed_subtree_hash(&upgraded, root, platform_version_16),
            "[Votes] authenticates to a different hash on a chain born at version 16 and one \
             upgraded to it"
        );
    }

    /// A chain that goes from protocol version 14 to 16 in one block, a network whose
    /// validators never ran 15, runs the events of both versions in that block. It ends in
    /// the state a chain ends in that ran them in two blocks, one for each version: the same
    /// root hash, every contract stored as its definitions, the retained document history
    /// moved to the layout of 15.
    #[test]
    fn should_reach_the_same_state_from_14_to_16_in_one_block_as_in_two() {
        use dpp::data_contract::document_type::random_document::CreateRandomDocument;
        use dpp::document::{DocumentV0Getters, DocumentV0Setters};
        use dpp::tests::json_document::json_document_to_contract;
        use drive::util::object_size_info::{
            DocumentAndContractInfo, DocumentInfo, OwnedDocumentInfo,
        };

        let version_14 = PlatformVersion::get(14).expect("expected v14");
        let version_15 = PlatformVersion::get(15).expect("expected v15");
        let version_16 = PlatformVersion::get(16).expect("expected v16");

        // A chain at 14 holding DPNS preorders and names, and documents that keep their
        // history with several revisions
        let chain_at_14 = || {
            let platform = TestPlatformBuilder::new()
                .with_initial_protocol_version(14)
                .build_with_mock_rpc()
                .with_no_core_masternodes()
                .set_genesis_state();
            let dpns =
                load_system_data_contract(SystemDataContract::DPNS, version_14).expect("dpns");
            let history = json_document_to_contract(
                concat!(
                    env!("CARGO_MANIFEST_DIR"),
                    "/../rs-drive/tests/supporting_files/contract/dashpay/dashpay-contract-with-profile-history.json"
                ),
                false,
                version_14,
            )
            .expect("expected the contract keeping document history");
            platform
                .drive
                .apply_contract(&history, BlockInfo::default(), true, None, None, version_14)
                .expect("expected to apply the contract");
            for (contract, name, documents, revisions) in [
                (&dpns, "preorder", 5u64, 1u64),
                (&dpns, "domain", 3, 1),
                (&history, "profile", 4, 3),
            ] {
                let document_type = contract
                    .document_type_for_name(name)
                    .expect("expected the document type");
                for seed in 0..documents {
                    let mut document = document_type
                        .random_document(Some(1_000 + seed), version_14)
                        .expect("expected a document");
                    // The times a random document takes from the clock, fixed: the two
                    // chains hold the same documents
                    document.set_created_at(document.created_at().map(|_| 2_000));
                    document.set_updated_at(document.updated_at().map(|_| 2_000));
                    document.set_transferred_at(document.transferred_at().map(|_| 2_000));
                    for revision in 1..=revisions {
                        document.set_revision(Some(revision));
                        platform
                            .drive
                            .add_document_for_contract(
                                DocumentAndContractInfo {
                                    owned_document_info: OwnedDocumentInfo {
                                        document_info: DocumentInfo::DocumentRefInfo((
                                            &document, None,
                                        )),
                                        owner_id: None,
                                    },
                                    contract,
                                    document_type,
                                },
                                true,
                                BlockInfo::default_with_time(2_000 + seed * 10 + revision),
                                true,
                                None,
                                version_14,
                            )
                            .expect("expected to store the document");
                    }
                }
            }
            platform.drive.cache.data_contracts.clear();
            platform
        };
        let root = |platform: &Platform<MockCoreRPCLike>| {
            platform
                .drive
                .grove
                .root_hash(None, &version_16.drive.grove_version)
                .unwrap()
                .expect("expected the root hash")
        };
        // The events of the first block of `to`, on a chain at `from`, committed
        let upgrade = |platform: &Platform<MockCoreRPCLike>, from: u32, to: &PlatformVersion| {
            platform.drive.cache.data_contracts.clear_block_cache();
            let transaction = platform.drive.grove.start_transaction();
            platform
                .perform_events_on_first_block_of_protocol_change(
                    &platform.state.load(),
                    &mut PlatformState::clone(&platform.state.load()),
                    &BlockInfo::default_with_time(3_000),
                    &transaction,
                    from,
                    to,
                )
                .expect("expected the protocol change to succeed");
            platform
                .drive
                .grove
                .commit_transaction(transaction)
                .unwrap()
                .expect("expected to commit");
            platform.drive.cache.data_contracts.clear();
        };

        let in_one_block = chain_at_14();
        let in_two_blocks = chain_at_14();
        assert_eq!(
            root(&in_one_block),
            root(&in_two_blocks),
            "the two chains start from the same state"
        );

        upgrade(&in_one_block, 14, version_16);
        upgrade(&in_two_blocks, 14, version_15);
        assert_ne!(root(&in_one_block), root(&in_two_blocks));
        upgrade(&in_two_blocks, 15, version_16);
        assert_eq!(
            root(&in_one_block),
            root(&in_two_blocks),
            "a chain upgraded from 14 to 16 in one block must end in the state of one \
             upgraded through 15"
        );

        // And that state is the one of 16: every system contract that version registers is
        // in state, the decision proposals contract of 15 among them, held as its definitions.
        // The token market contract comes with the token marketplace, in 17
        let mut registered = Vec::new();
        for system_contract in SystemDataContract::ALL {
            // The one slot no contract was ever registered under, and the token market
            // contract, which 16 does not register. Every other is required, whether or not
            // its source loads here
            if system_contract == SystemDataContract::FeatureFlags {
                continue;
            }
            if system_contract == SystemDataContract::TokenMarket {
                assert!(in_one_block
                    .drive
                    .fetch_contract(
                        system_contract.id().to_buffer(),
                        None,
                        None,
                        None,
                        version_16,
                    )
                    .value
                    .expect("expected to fetch the contract")
                    .is_none());
                continue;
            }
            let fetched = in_one_block
                .drive
                .fetch_contract(
                    system_contract.id().to_buffer(),
                    None,
                    None,
                    None,
                    version_16,
                )
                .value
                .expect("expected to fetch the contract")
                .unwrap_or_else(|| panic!("{system_contract:?} is not in state"));
            assert!(
                fetched.contract.is_held_as_definitions(),
                "{system_contract:?}"
            );
            registered.push(system_contract);
        }
        assert!(registered.contains(&SystemDataContract::DecisionProposals));
        assert!(!registered.contains(&SystemDataContract::TokenMarket));
    }

    /// CONSENSUS-CRITICAL equivalence guard for the v11→v12 boundary.
    ///
    /// The `[ShieldedBalances]` subtree is built two ways that MUST be
    /// byte-identical:
    ///
    ///  * GENESIS path — a node that state-syncs a fresh v12 chain runs the real
    ///    `Drive::create_initial_state_structure_v3` (protocol-v12 genesis).
    ///  * UPGRADE path — a node already on v11 runs the real
    ///    `Platform::transition_to_version_12` at the activation block.
    ///
    /// Genesis builds the pool through a sorted `GroveDbOpBatch`, which roots the parent
    /// Merk at the batch's median key `[160]`; sequential breadth-first inserts root it at
    /// `[128]`, the intended NOTES-at-root layout. Two different subtree shapes mean a
    /// state-synced node and an in-place-upgraded node compute different app hashes at the
    /// boundary block and fork, so both paths go through the shared
    /// `Drive::insert_shielded_pool_structure`.
    ///
    /// This test drives the REAL production functions (not a hand-rebuilt batch)
    /// — Platform A is a genuine genesis-v12, Platform B is a genuine genesis-v11
    /// then the real `transition_to_version_12`. It asserts that the ENTIRE
    /// `[ShieldedBalances]` subtree (the main pool element with its carried
    /// `root_key`, all eight children, and every node below them) is byte-
    /// identical via `collect_subtree_diffs`.
    ///
    /// We compare the named subtree rather than the whole-DB root hash on
    /// purpose: the whole DB also carries the genesis epoch's recorded protocol-
    /// version field (`[Pools, epoch_0, "v"]` = 12 for Platform A, 11 for
    /// Platform B), which legitimately differs between a chain *born* at v12 and
    /// a chain born at v11 then upgraded. That field has nothing to do with how
    /// the shielded pool is constructed and would pollute a whole-DB comparison.
    /// The diagnostic that localized the original bug confirmed the shielded
    /// subtree was the ONLY construction-driven divergence.
    #[test]
    fn test_genesis_v12_and_upgrade_to_v12_build_identical_shielded_pool() {
        let platform_version_12 = PlatformVersion::get(12).expect("expected v12");

        // ---- Platform A: REAL fresh genesis at protocol v12. -----------------
        // Runs the production create_initial_state_structure_v3 (the genesis /
        // batch path). Genesis is already committed (no open transaction).
        let platform_a = TestPlatformBuilder::new()
            .with_initial_protocol_version(12)
            .build_with_mock_rpc()
            .set_genesis_state();

        // ---- Platform B: REAL v11 genesis, then REAL transition_to_version_12.
        let platform_b = TestPlatformBuilder::new()
            .with_initial_protocol_version(11)
            .build_with_mock_rpc()
            .set_genesis_state();

        // Sanity: a genuine v11 genesis must NOT contain ShieldedBalances yet.
        {
            let txn = platform_b.drive.grove.start_transaction();
            let shielded_root_pre = platform_b.drive.grove.get(
                SubtreePath::empty(),
                &[RootTree::ShieldedBalances as u8],
                Some(&txn),
                &platform_version_12.drive.grove_version,
            );
            assert!(
                shielded_root_pre.value.is_err(),
                "v11 genesis must not contain ShieldedBalances before the upgrade; got {:?}",
                shielded_root_pre.value
            );
        }

        let txn_b = platform_b.drive.grove.start_transaction();
        platform_b
            .transition_to_version_12(&txn_b, platform_version_12)
            .expect("upgrade: transition_to_version_12 should succeed");

        // Localizing diagnostic: the main pool element's carried root_key is the
        // [128] (fixed) vs [160] (buggy) AVL-shape discriminator.
        let sb_path: [&[u8]; 1] = [&[RootTree::ShieldedBalances as u8]];
        let gv = &platform_version_12.drive.grove_version;
        let m_a = platform_a
            .drive
            .grove
            .get(
                SubtreePath::from(&sb_path[..]),
                &[MAIN_SHIELDED_CREDIT_POOL_KEY_U8],
                None,
                gv,
            )
            .unwrap()
            .expect("genesis: [ShieldedBalances, M] element");
        let m_b = platform_b
            .drive
            .grove
            .get(
                SubtreePath::from(&sb_path[..]),
                &[MAIN_SHIELDED_CREDIT_POOL_KEY_U8],
                Some(&txn_b),
                gv,
            )
            .unwrap()
            .expect("upgrade: [ShieldedBalances, M] element");
        println!("[ShieldedBalances, M] GENESIS(v12): {:?}", m_a);
        println!("[ShieldedBalances, M] UPGRADE(v12): {:?}", m_b);

        // Rigorous assertion: the ENTIRE [ShieldedBalances] subtree must be
        // byte-identical between the two paths, at every depth.
        let diffs = collect_subtree_diffs(
            &platform_a,
            &platform_b,
            &txn_b,
            vec![vec![RootTree::ShieldedBalances as u8]],
        );
        assert!(
            diffs.is_empty(),
            "CONSENSUS FORK: the [ShieldedBalances] subtree differs between a fresh genesis-v12 \
             node and an in-place-upgraded v12 node. A state-synced v12 node and an upgraded v12 \
             node would disagree on the app hash at the v11→v12 boundary block.\n{}",
            diffs.join("\n"),
        );
    }

    /// READ-ONLY v11 boundary equivalence check — DO NOT use this to justify
    /// changing v11 construction.
    ///
    /// The same batch-vs-sequential pattern exists at the v10→v11 boundary:
    ///
    ///  * GENESIS path — `Drive::create_initial_state_structure_v2` builds the
    ///    AddressBalances + SavedBlockTransactions subtrees via a `GroveDbOpBatch`.
    ///  * UPGRADE path — `Platform::transition_to_version_11` builds the same
    ///    subtrees with sequential `grove_insert_if_not_exists` inserts.
    ///
    /// Protocol v11 is ALREADY ACTIVATED on mainnet and testnet, so changing how
    /// v11 builds these trees would itself fork the live network. This test only
    /// CONFIRMS that the two v11 paths coincidentally produce the same state
    /// (expected GREEN as-is) — it is a tripwire. If it ever comes out RED, STOP:
    /// the live v11 network is already committed to whatever the genesis/batch
    /// path produced, and the discrepancy must be analyzed, not "fixed" by
    /// editing v11 code.
    #[test]
    fn test_genesis_v11_and_upgrade_to_v11_build_identical_address_trees() {
        let platform_version_11 = PlatformVersion::get(11).expect("expected v11");

        // ---- Platform A: REAL fresh genesis at protocol v11 (batch path). ----
        let platform_a = TestPlatformBuilder::new()
            .with_initial_protocol_version(11)
            .build_with_mock_rpc()
            .set_genesis_state();

        // ---- Platform B: REAL v10 genesis, then REAL transition_to_version_11.
        let platform_b = TestPlatformBuilder::new()
            .with_initial_protocol_version(10)
            .build_with_mock_rpc()
            .set_genesis_state();

        // Sanity: a genuine v10 genesis must NOT contain AddressBalances /
        // SavedBlockTransactions yet (structure v1 predates them).
        {
            let txn = platform_b.drive.grove.start_transaction();
            let addr_pre = platform_b.drive.grove.get(
                SubtreePath::empty(),
                &[RootTree::AddressBalances as u8],
                Some(&txn),
                &platform_version_11.drive.grove_version,
            );
            assert!(
                addr_pre.value.is_err(),
                "v10 genesis must not contain AddressBalances before the v11 upgrade; got {:?}",
                addr_pre.value
            );
            let sbt_pre = platform_b.drive.grove.get(
                SubtreePath::empty(),
                &[RootTree::SavedBlockTransactions as u8],
                Some(&txn),
                &platform_version_11.drive.grove_version,
            );
            assert!(
                sbt_pre.value.is_err(),
                "v10 genesis must not contain SavedBlockTransactions before the v11 upgrade; got {:?}",
                sbt_pre.value
            );
        }

        let txn_b = platform_b.drive.grove.start_transaction();
        platform_b
            .transition_to_version_11(&txn_b, platform_version_11)
            .expect("upgrade: transition_to_version_11 should succeed");

        // Rigorous assertion: the ENTIRE SavedBlockTransactions and
        // AddressBalances subtrees (the trees the v11 transition adds) must be
        // byte-identical between the batch (genesis) and sequential (upgrade)
        // paths, at every depth. SavedBlockTransactions has three children, so
        // it is exactly where a batch-vs-sequential AVL-shape divergence could
        // surface — the same failure mode that affected v12.
        //
        // As with the v12 test we compare the named subtrees, NOT the whole-DB
        // root hash: the whole DB also carries the genesis epoch's recorded
        // protocol-version field (`[Pools, epoch_0, "v"]` = 11 for the
        // genesis-v11 node, 10 for the v10→v11 upgraded node), a legitimate
        // genesis-baseline difference unrelated to address-tree construction.
        let mut diffs = collect_subtree_diffs(
            &platform_a,
            &platform_b,
            &txn_b,
            vec![vec![RootTree::SavedBlockTransactions as u8]],
        );
        diffs.extend(collect_subtree_diffs(
            &platform_a,
            &platform_b,
            &txn_b,
            vec![vec![RootTree::AddressBalances as u8]],
        ));

        assert!(
            diffs.is_empty(),
            "v11 TRIPWIRE (RED is a STOP signal): the SavedBlockTransactions / AddressBalances \
             subtrees differ between a fresh genesis-v11 node (batch path) and a v10→v11 upgraded \
             node (sequential path). v11 is ALREADY ACTIVATED on the live network — do NOT change \
             v11 construction to make this pass; surface and analyze the discrepancy.\n{}",
            diffs.join("\n"),
        );
    }
}

#[cfg(test)]
mod shielded_profile_schema_tests {
    use dpp::data_contract::document_type::property_constraints::DocumentSystemValues;
    use dpp::data_contract::validate_document::DataContractDocumentValidationMethodsV0;
    use dpp::platform_value::{platform_value, Value};
    use dpp::system_data_contracts::{load_system_data_contract, SystemDataContract};
    use dpp::version::PlatformVersion;

    #[test]
    fn should_validate_shielded_profile_address_boundaries() {
        for version in [13, 14] {
            let pv = PlatformVersion::get(version).unwrap();
            let contract = load_system_data_contract(SystemDataContract::Dashpay, pv).unwrap();
            for length in [0, 42, 43, 44] {
                let properties =
                    platform_value!({ "shieldedAddress": Value::Bytes(vec![0; length]) });
                let result = contract
                    .validate_document_properties(
                        "profile",
                        properties,
                        &DocumentSystemValues::default(),
                        pv,
                    )
                    .unwrap();
                assert_eq!(
                    result.is_valid(),
                    version == 14 && length == 43,
                    "protocol {version}, address length {length}: {result:?}"
                );
            }
            let result = contract
                .validate_document_properties(
                    "profile",
                    platform_value!({"shieldedAddress": "not bytes"}),
                    &DocumentSystemValues::default(),
                    pv,
                )
                .unwrap();
            assert!(!result.is_valid());
            let legacy = contract
                .validate_document_properties(
                    "profile",
                    platform_value!({"displayName": "Alice"}),
                    &DocumentSystemValues::default(),
                    pv,
                )
                .unwrap();
            assert!(legacy.is_valid());
        }
    }
}
