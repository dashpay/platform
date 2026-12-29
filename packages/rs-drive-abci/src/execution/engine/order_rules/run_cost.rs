//! What the transitions of an order may cost when a block runs them.
//!
//! Voters judge an order by what its transitions say. That tells nothing about the contract that a
//! document belongs to, and there a type can ask for thousands of index levels. So the block that
//! runs an order adds up the rest from its own state, where all nodes find the same, and leaves out
//! what does not fit. Whoever makes an order adds up the same beforehand.

use super::content::Content;
use super::v0::ledger::new_keys;
use super::v0::{
    costs, decode, static_cost, LONG_TURNS, MANY_TREES_TURNS, MOST_MODERATORS,
};
use super::RanOrder;
use crate::error::Error;
use crate::execution::platform_events::state_transition_processing::process_batch::eligible;
use crate::execution::validation::state_transition::check_tx_verification::{
    named_by_deletion, named_by_document_type, named_by_role, role_leaves,
};
use crate::platform_types::platform::Platform;
use dpp::data_contract::accessors::v0::DataContractV0Getters;
use dpp::data_contract::accessors::v1::DataContractV1Getters;
use dpp::data_contract::associated_token::token_configuration::accessors::v0::TokenConfigurationV0Getters;
use dpp::data_contract::associated_token::token_configuration::TokenConfiguration;
use dpp::data_contract::associated_token::token_distribution_key::TokenDistributionType;
use dpp::data_contract::associated_token::token_distribution_rules::accessors::v0::TokenDistributionRulesV0Getters;
use dpp::data_contract::associated_token::token_perpetual_distribution::distribution_recipient::TokenDistributionRecipient;
use dpp::data_contract::associated_token::token_perpetual_distribution::methods::v0::TokenPerpetualDistributionV0Accessors;
use dpp::data_contract::associated_token::token_perpetual_distribution::reward_distribution_moment::RewardDistributionMoment;
use dpp::data_contract::config::role::accessors::v0::ContractRoleV0Getters;
use dpp::data_contract::config::v3::DataContractConfigGettersV3;
use dpp::data_contract::document_type::accessors::{DocumentTypeV0Getters, DocumentTypeV2Getters};
use dpp::data_contract::document_type::array::ArrayItemType;
use dpp::data_contract::document_type::class_methods::compile_role;
use dpp::data_contract::document_type::definition::expanded_definitions_size;
use dpp::data_contract::document_type::methods::DocumentTypeBasicMethods;
use dpp::data_contract::document_type::permissions::DocumentTypePermissionsGetters;
use dpp::data_contract::document_type::schema::validation_schema::{
    steps_of_contest_pattern, steps_to_compile_contest_pattern,
};
use dpp::data_contract::document_type::{
    ContestedIndexFieldMatch, DocumentPropertyReferenceTarget, DocumentPropertyType,
    DocumentTypeRef, ReferenceHolder,
};
use dpp::data_contract::group::accessors::v0::GroupV0Getters;
use dpp::data_contract::serialized_version::DataContractInSerializationFormat;
use dpp::data_contract::DataContract;
use dpp::identity::contract_bounds::ContractBounds;
use dpp::identity::identity_public_key::accessors::v0::IdentityPublicKeyGettersV0;
use dpp::identity::KeyID;
use dpp::moderation_charter::{
    ADDED_MODERATOR_DOCUMENT_TYPE_NAME, MODERATION_CHARTERS_CONTRACT_ID,
    REMOVED_MODERATOR_DOCUMENT_TYPE_NAME,
};
use dpp::platform_value::btreemap_extensions::BTreeValueMapPathHelper;
use dpp::platform_value::{Identifier, Value};
use dpp::state_transition::batch_transition::accessors::DocumentsBatchTransitionAccessorsV0;
use dpp::state_transition::batch_transition::batched_transition::document_index_only_delete_transition::v0::v0_methods::DocumentIndexOnlyDeleteTransitionV0Methods;
use dpp::state_transition::batch_transition::batched_transition::document_transition::{
    DocumentTransition, DocumentTransitionV0Methods,
};
use dpp::state_transition::batch_transition::batched_transition::token_transition::{
    TokenTransition, TokenTransitionV0Methods,
};
use dpp::state_transition::batch_transition::batched_transition::BatchedTransitionRef;
use dpp::state_transition::batch_transition::document_base_transition::v0::v0_methods::DocumentBaseTransitionV0Methods;
use dpp::state_transition::batch_transition::document_create_transition::v0::v0_methods::DocumentCreateTransitionV0Methods;
use dpp::state_transition::batch_transition::document_replace_transition::v0::v0_methods::DocumentReplaceTransitionV0Methods;
use dpp::state_transition::batch_transition::token_base_transition::v0::v0_methods::TokenBaseTransitionV0Methods;
use dpp::state_transition::batch_transition::token_claim_to_pool_transition::v0::v0_methods::TokenClaimToPoolTransitionV0Methods;
use dpp::state_transition::batch_transition::token_claim_transition::v0::v0_methods::TokenClaimTransitionV0Methods;
use dpp::state_transition::contract_fee_claim_transition::accessors::ContractFeeClaimTransitionAccessorsV0;
use dpp::state_transition::contract_user_moderation_transition::accessors::ContractUserModerationTransitionAccessorsV0;
use dpp::state_transition::contract_user_moderation_transition::ContractUserModerationAction;
use dpp::state_transition::data_contract_create_transition::accessors::DataContractCreateTransitionAccessorsV0;
use dpp::state_transition::data_contract_update_transition::accessors::DataContractUpdateTransitionAccessorsV0;
use dpp::state_transition::identity_key_limits_update_transition::accessors::IdentityKeyLimitsUpdateTransitionAccessorsV0;
use dpp::state_transition::identity_update_transition::accessors::IdentityUpdateTransitionAccessorsV0;
use dpp::state_transition::masternode_vote_transition::accessors::MasternodeVoteTransitionAccessorsV0;
use dpp::state_transition::private_document_create_from_shielded_pool_transition::accessors::PrivateDocumentCreateFromShieldedPoolTransitionAccessorsV0;
use dpp::state_transition::public_key_in_creation::accessors::IdentityPublicKeyInCreationV0Getters;
use dpp::state_transition::token_purchase_from_shielded_pool_transition::accessors::TokenPurchaseFromShieldedPoolTransitionAccessorsV0;
use dpp::state_transition::token_shielded_transfer_with_shielded_fee_transition::accessors::TokenShieldedTransferWithShieldedFeeTransitionAccessorsV0;
use dpp::state_transition::token_unshield_with_shielded_fee_transition::accessors::TokenUnshieldWithShieldedFeeTransitionAccessorsV0;
use dpp::state_transition::StateTransition;
use dpp::tokens::contract_info::v0::TokenContractInfoV0Accessors;
use dpp::version::{OrderCosts, PlatformVersion};
use dpp::voting::vote_polls::VotePoll;
use dpp::voting::votes::resource_vote::accessors::v0::ResourceVoteGettersV0;
use dpp::voting::votes::Vote;
use drive::drive::contract::DataContractFetchInfo;
use drive::drive::document::index_levels::{drawn_levels, own_levels, values_of, IndexLevels, SentValues};
use drive::drive::document::time_range_ttl_windows::created_trees::expiring_trees_of_document;
use drive::drive::identity::key::fetch::{IdentityKeysRequest, KeyIDIdentityPublicKeyPairBTreeMap};
use drive::grovedb::TransactionArg;
use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

/// What a transition may cost, in microseconds.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct RunCost {
    /// What anybody can tell from the transition.
    pub(crate) stated: u64,
    /// What the contracts add that it has to do with.
    pub(crate) read: u64,
    /// What it takes later blocks to remove what it creates that expires.
    pub(crate) later: u64,
    /// How many trees it may create that a later block has to remove as they expire.
    pub(crate) trees: u64,
    /// What its documents that expire themselves weigh together when blocks delete them, if it writes
    /// several.
    pub(crate) weight: u64,
}

impl RunCost {
    /// What it takes the block that runs it and the later ones that remove what it creates. Orders have
    /// room for so much, or more would come than blocks have time for.
    pub(crate) fn with_later_blocks(&self) -> u64 {
        self.in_its_own_block().saturating_add(self.later)
    }

    /// What it takes the block that runs it, for which all others wait.
    pub(crate) fn in_its_own_block(&self) -> u64 {
        self.stated.saturating_add(self.read)
    }

    /// How much of the time of an order it needs. A long one runs beside the others as if it cost no
    /// more than it seems to.
    pub(crate) fn room(&self, costs: &OrderCosts) -> u64 {
        match self.is_long(costs) {
            true => self.stated,
            false => self.with_later_blocks(),
        }
    }

    /// Whether it takes nearly all the time that an order may, or more. Few orders have room for one.
    pub(crate) fn is_long(&self, costs: &OrderCosts) -> bool {
        self.with_later_blocks() > usual_limit(costs)
    }

    /// Whether no block runs it, as all others would wait for it.
    pub(crate) fn is_too_long(&self, costs: &OrderCosts) -> bool {
        self.in_its_own_block() > costs.longest.into()
    }

    /// Whether no block runs it, as what it creates would expire faster than blocks can remove it.
    pub(crate) fn has_too_many_trees(&self, platform_version: &PlatformVersion) -> bool {
        self.trees > most_trees(platform_version)
    }

    /// Whether it creates so much of that that it runs in fewer blocks than others which take long.
    pub(crate) fn has_many_trees(&self, platform_version: &PlatformVersion) -> bool {
        let limits = &platform_version.system_limits;
        let most = limits.max_expiring_trees_in_each_long_turn;
        most.is_some_and(|most| self.trees > most.into())
    }

    /// Whether no block runs it, as its documents would expire faster than blocks can delete them.
    pub(crate) fn has_too_much_weight(&self, platform_version: &PlatformVersion) -> bool {
        self.weight > most_weight(platform_version)
    }
}

/// How many trees one transition may create that expire.
pub(super) fn most_trees(platform_version: &PlatformVersion) -> u64 {
    let limits = &platform_version.system_limits;
    let most = limits.max_expiring_trees_per_transition;
    most.map_or(u64::MAX, u64::from)
}

/// What the documents of one transition may weigh that expire: as much as one block deletes, so that no
/// more blocks delete what comes than bring it. One document alone may weigh more, or nobody could write it.
pub(super) fn most_weight(platform_version: &PlatformVersion) -> u64 {
    let limits = &platform_version.system_limits;
    limits.max_document_expiration_weight_per_block.into()
}

/// The most that a transition of the usual kind may cost.
pub(crate) fn usual_limit(costs: &OrderCosts) -> u64 {
    let limit = u64::from(costs.limit);
    limit - limit / u64::from(costs.rest_share).max(1)
}

/// What the contracts add to a transition.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct ReadCost {
    /// All of it.
    pub(crate) total: u64,
    /// What it took to load them, which has happened once this is known.
    pub(crate) loaded: u64,
    /// What it takes later blocks to remove what it creates that expires, on top of that.
    pub(crate) later: u64,
    /// How many trees it may create that expire.
    pub(crate) trees: u64,
    /// What its documents that expire weigh together, if it writes several.
    pub(crate) weight: u64,
}

/// A type takes as long to build as so many properties.
const PROPERTIES_OF_A_TYPE: usize = 3;

/// The index levels of the document that records a transfer, a purchase or a price, where the type asks
/// for that. A purchase has the most.
const LEVELS_OF_A_RECORD: u64 = 11;

/// What becomes of a transition in the run of an order.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Entry {
    Runs,
    /// There is no room for it.
    LeftOut,
}

/// What is left of the time that the run of an order may take.
#[derive(Debug)]
pub(crate) struct RunRoom<'a> {
    costs: OrderCosts,
    platform_version: &'a PlatformVersion,
    cost: u64,
    /// Whether there is room for a long one. Only few blocks have any, and then for one.
    takes_long: bool,
    /// Whether that may create many trees that expire.
    takes_many_trees: bool,
    /// What the last one which runs counts for this block.
    last: u64,
}

impl<'a> RunRoom<'a> {
    /// The time of the order whose block has this height.
    pub(crate) fn new(
        costs: OrderCosts,
        height: u64,
        platform_version: &'a PlatformVersion,
    ) -> Self {
        Self {
            costs,
            platform_version,
            cost: 0,
            takes_long: height.is_multiple_of(LONG_TURNS),
            takes_many_trees: height.is_multiple_of(MANY_TREES_TURNS),
            last: 0,
        }
    }

    /// Takes room for a transition that is known to have run.
    fn add_ran(&mut self, one: &RunCost) {
        self.cost = self.cost.saturating_add(one.room(&self.costs));
        self.takes_long &= !one.is_long(&self.costs);
    }

    /// What the last transition which runs counts for this block.
    pub(crate) fn last(&self) -> u64 {
        self.last
    }

    /// What becomes of a transition that seems to cost so much. `read` tells what the contracts add,
    /// and may stop when that is more than it is given. It is asked only when that can matter, and
    /// what it loads counts even if the transition stays out, so nobody can make a block load more
    /// contracts than it has time for.
    ///
    /// A long one runs beside all others, or its document could never be written, but only one of
    /// these does, and only in the blocks whose turn it is. All nodes see to that and not only whoever
    /// makes the order, as what these create that expires must not come faster than it can go.
    pub(crate) fn enter<E>(
        &mut self,
        stated: u64,
        read: impl FnOnce(u64) -> Result<ReadCost, E>,
    ) -> Result<Entry, E> {
        let limit = u64::from(self.costs.limit);
        let left = limit.saturating_sub(self.cost);
        if self.cost > 0 && stated > left {
            self.cost = self.cost.saturating_add(stated);
            return Ok(Entry::LeftOut);
        }
        let most = match self.takes_long {
            true => self.costs.longest.into(),
            false => left,
        };
        let read = read(most.saturating_sub(stated))?;
        let one = RunCost {
            stated,
            read: read.total,
            later: read.later,
            trees: read.trees,
            weight: read.weight,
        };
        let needs = one.room(&self.costs);
        self.last = one.in_its_own_block();
        let version = self.platform_version;
        let leaves_too_much = one.has_too_many_trees(version)
            || one.has_too_much_weight(version)
            || one.has_many_trees(version) && !self.takes_many_trees;
        let (entry, counted) = match one.is_long(&self.costs) {
            true if self.takes_long && !one.is_too_long(&self.costs) && !leaves_too_much => {
                self.takes_long = false;
                (Entry::Runs, needs)
            }
            false if needs <= left && !leaves_too_much => (Entry::Runs, needs),
            _ => (Entry::LeftOut, stated.saturating_add(read.loaded)),
        };
        self.cost = self.cost.saturating_add(counted);
        Ok(entry)
    }
}

/// What the contracts add to a part of a transition. Reading them takes its time too, so it ends when
/// there is `most` of it.
struct Reads<'a, C> {
    platform: &'a Platform<C>,
    transaction: TransactionArg<'a, 'a>,
    costs: &'a OrderCosts,
    platform_version: &'a PlatformVersion,
    cost: u64,
    loaded: u64,
    /// What it takes to go through what documents hold: to check their strings against patterns, to
    /// keep what the block generates, and to read and write large ones.
    contents: u64,
    most: u64,
    /// How many trees it may create that expire.
    trees: u64,
    /// The documents that it writes and that expire, and what they weigh together.
    expiring: (u64, u64),
    /// What it takes later blocks to remove those trees and documents.
    later: u64,
    /// What it takes to load the contracts once that it has looked at.
    contract_loads: u64,
    /// The contracts that it has looked at. Whether they are in the cache depends on the node.
    contracts: BTreeMap<Identifier, Option<Arc<DataContractFetchInfo>>>,
}

impl<C> Reads<'_, C> {
    fn add(&mut self, count: u64, cost: u32) {
        self.cost = self.cost.saturating_add(part(count, cost));
    }

    /// The time that a later block takes counts here, so no more comes than can go. It has nothing to do
    /// with how long the block takes that runs this.
    fn add_later(&mut self, count: u64, cost: u32) {
        self.later = self.later.saturating_add(part(count, cost));
    }

    fn add_load(&mut self, count: u64, cost: u32) {
        self.add(count, cost);
        self.loaded = self.loaded.saturating_add(part(count, cost));
    }

    fn add_levels(&mut self, levels: IndexLevels) {
        self.add(levels.written, self.costs.index_level_written);
        // GroveDB goes through all writes before each new tree that ranks. Those come last at worst.
        let twice = levels.written.saturating_mul(2);
        let passed = levels
            .ranked
            .saturating_mul(twice.saturating_sub(levels.ranked));
        let nanos = part(passed, self.costs.write_before_ranking_nanos) / 2;
        self.add(nanos.div_ceil(1_000), 1);
        self.add(levels.removed, self.costs.index_level_removed);
    }

    /// A contract that a transition needs, and what it takes to load it. The count puts it into the
    /// cache, where the run finds it. That holds nearly all that an order has time for. Only many large
    /// ones may have no place there: a document loads each up to three times.
    fn own(&mut self, id: Identifier) -> Result<Option<Arc<DataContractFetchInfo>>, Error> {
        let is_known = self.contracts.contains_key(&id);
        let contract = self.contract(id)?;
        if let Some(contract) = &contract {
            let kept = u64::from(self.costs.contracts_kept);
            let beyond = |all: u64| all.saturating_sub(kept);
            let load = load_of(contract, self.costs);
            let loads = match is_known {
                true => beyond(load),
                false => {
                    let before = self.contract_loads;
                    self.contract_loads = before.saturating_add(load);
                    let again = beyond(self.contract_loads) - beyond(before);
                    load.saturating_add(again.saturating_mul(2))
                }
            };
            self.add_load(loads, 1);
        }
        Ok(contract)
    }

    /// The contracts that keys are bound to. A key loads its contract up to five times: when it is
    /// checked, and twice each when its fee is estimated and when it is written.
    fn of_keys<'k>(
        &mut self,
        bounds: impl Iterator<Item = &'k ContractBounds>,
    ) -> Result<(), Error> {
        for bounds in bounds {
            if self.is_enough() {
                break;
            }
            self.add_load(1, self.costs.contract_loaded);
            if let Some(contract) = self.own(*bounds.identifier())? {
                let load = load_of(&contract, self.costs);
                let again = load.saturating_sub(self.costs.contracts_kept.into());
                self.add_load(again.saturating_mul(4), 1);
            }
        }
        Ok(())
    }

    /// The same for keys that an identity has already.
    fn of_known_keys(&mut self, identity: Identifier, ids: &[KeyID]) -> Result<(), Error> {
        if ids.is_empty() {
            return Ok(());
        }
        let request =
            IdentityKeysRequest::new_specific_keys_query(identity.as_bytes(), ids.to_vec());
        let keys: KeyIDIdentityPublicKeyPairBTreeMap = self.platform.drive.fetch_identity_keys(
            request,
            self.transaction,
            self.platform_version,
        )?;
        self.of_keys(keys.values().filter_map(|key| key.contract_bounds()))
    }

    fn contract(&mut self, id: Identifier) -> Result<Option<Arc<DataContractFetchInfo>>, Error> {
        if let Some(known) = self.contracts.get(&id) {
            return Ok(known.clone());
        }
        let contract = self.platform.drive.get_contract_with_fetch_info(
            id.to_buffer(),
            true,
            self.transaction,
            self.platform_version,
        )?;
        self.contracts.insert(id, contract.clone());
        Ok(contract)
    }

    /// Whether it is more already than anybody asks for.
    fn is_enough(&self) -> bool {
        self.cost.saturating_add(self.contents) > self.most
    }

    /// Other contracts that it names.
    fn others(&mut self, ids: BTreeSet<Identifier>) -> Result<(), Error> {
        for id in ids {
            if self.is_enough() {
                break;
            }
            self.add_load(1, self.costs.contract_loaded);
            self.own(id)?;
        }
        Ok(())
    }

    /// The trees that a new or changed document of this type may create in windows that expire.
    fn add_expiring_trees(&mut self, document_type: DocumentTypeRef<'_>, data: SentValues<'_>) {
        let trees = expiring_trees_of_document(document_type, data);
        self.trees = self.trees.saturating_add(trees);
        self.add_later(trees, self.costs.expiring_tree);
    }

    /// A new or changed document that expires, if its type says so.
    fn add_expiring_document(&mut self, document_type: DocumentTypeRef<'_>, data: SentValues<'_>) {
        if document_type.documents_ttl_seconds().is_some() {
            let weight = own_levels(document_type, data).saturating_add(1);
            let (documents, all) = self.expiring;
            self.expiring = (documents + 1, all.saturating_add(weight));
            self.add_later(weight, self.costs.expiring_weight);
            let drawn = drawn_levels(document_type, data);
            self.add_later(drawn, self.costs.expiring_drawn_level);
        }
    }

    fn document(&mut self, transition: &DocumentTransition) -> Result<(), Error> {
        let limits = &self.platform_version.system_limits;
        let base = transition.base();
        let Some(contract) = self.own(base.data_contract_id())? else {
            return Ok(());
        };
        let contract = &contract.contract;
        let name = base.document_type_name();
        let Some(document_type) = contract.document_type_optional_for_name(name) else {
            return Ok(());
        };
        self.add_levels(levels_of(transition, contract, document_type));
        match transition {
            DocumentTransition::Create(create) => {
                self.add_expiring_trees(document_type, Some(create.data()));
                self.add_expiring_document(document_type, Some(create.data()));
            }
            DocumentTransition::Replace(replace) => {
                self.add_expiring_trees(document_type, Some(replace.data()));
                self.add_expiring_document(document_type, Some(replace.data()));
            }
            DocumentTransition::Transfer(_)
            | DocumentTransition::UpdatePrice(_)
            | DocumentTransition::Purchase(_) => self.add_expiring_trees(document_type, None),
            DocumentTransition::Delete(_)
            | DocumentTransition::IndexOnlyDelete(_)
            | DocumentTransition::Erase(_) => {}
        }
        let stored = Content::most_of(contract, document_type, self.platform_version);
        let data = match transition {
            DocumentTransition::Create(create) => Some((create.data(), true)),
            DocumentTransition::Replace(replace) => Some((replace.data(), false)),
            DocumentTransition::Erase(_) => {
                let revisions = limits.max_document_revisions_erased_per_transition;
                let revisions = revisions.unwrap_or_default().into();
                self.add(revisions, self.costs.reference);
                // Their bytes are loaded, and only the newest one is decoded.
                let old = Content {
                    elements: 0,
                    ..stored
                };
                self.add_content(old, revisions);
                self.add_content(stored, 1);
                None
            }
            DocumentTransition::IndexOnlyDelete(delete) => {
                let bytes = self.strings_in(document_type, delete.data())?;
                self.add_patterns(contract, document_type, bytes);
                self.add_content(Content::of_values(delete.data()), 1);
                None
            }
            DocumentTransition::Delete(_) => {
                self.add_content(stored, self.costs.passes_of_a_deletion.into());
                None
            }
            DocumentTransition::Transfer(_)
            | DocumentTransition::UpdatePrice(_)
            | DocumentTransition::Purchase(_) => {
                self.add_content(stored, self.costs.passes_of_a_change.into());
                let is_recorded = match transition {
                    DocumentTransition::Transfer(_) => {
                        document_type.documents_keep_transfer_history()
                    }
                    DocumentTransition::Purchase(_) => {
                        document_type.documents_keep_purchase_history()
                    }
                    _ => document_type.documents_keep_pricing_history(),
                };
                if is_recorded {
                    self.add(LEVELS_OF_A_RECORD, self.costs.index_level_written);
                }
                None
            }
        };
        self.add(role_leaves(document_type), self.costs.reference);
        let is_deletion = matches!(
            transition,
            DocumentTransition::Delete(_)
                | DocumentTransition::IndexOnlyDelete(_)
                | DocumentTransition::Erase(_)
        );
        // Nobody checks the references of a document that goes.
        let mut others = match is_deletion {
            true => named_by_deletion(document_type),
            false => named_by_document_type(document_type),
        };
        if !matches!(transition, DocumentTransition::Create(_)) {
            self.derived(contract, document_type, 1)?;
        }
        // A change to a team of moderators reads the contract that they moderate, and may pay all of
        // them what they have earned.
        if contract.id() == MODERATION_CHARTERS_CONTRACT_ID {
            self.add_load(1, self.costs.contract_loaded);
            if [
                ADDED_MODERATOR_DOCUMENT_TYPE_NAME,
                REMOVED_MODERATOR_DOCUMENT_TYPE_NAME,
            ]
            .contains(&name.as_str())
            {
                self.add(MOST_MODERATORS as u64, self.costs.address);
            }
        }
        if let Some((data, is_create)) = data {
            let bytes = self.strings_in(document_type, data)?;
            self.add_patterns(contract, document_type, bytes);
            let passes = self.costs.passes_of_a_creation.into();
            self.add_content(Content::of_values(data), passes);
            match is_create {
                true => self.add_steps(bytes, steps_of_a_contest(document_type)),
                false => self.add_content(stored, self.costs.passes_of_a_change.into()),
            }
            let candidates = match is_create {
                true => u64::from(limits.max_choose_first_candidates),
                false => 0,
            };
            let lookups = lookups_of(document_type, candidates, Some(data));
            self.add(lookups.references, self.costs.reference);
            self.add(lookups.candidates, self.costs.candidate_compared);
            others.extend(named_by_values(document_type, data));
        }
        others.remove(&contract.id());
        self.others(others)?;
        if let Some((data, _)) = data {
            self.tokens_of_generated(contract, document_type, data)?;
        }
        self.targets(contract, document_type, data)
    }

    /// What it takes to generate properties that tell something about a token which the document names.
    /// Each of them reads the token and its contract again.
    fn tokens_of_generated(
        &mut self,
        contract: &DataContract,
        document_type: DocumentTypeRef<'_>,
        data: &BTreeMap<String, Value>,
    ) -> Result<(), Error> {
        for (_, generated) in document_type.generated_from_fields() {
            if !generated.function.reads_state() {
                continue;
            }
            for path in generated.property_params() {
                if self.is_enough() {
                    return Ok(());
                }
                let token = data.get_optional_at_path(path).ok().flatten();
                let Some(token) = token.and_then(|token| token.to_identifier().ok()) else {
                    continue;
                };
                self.add_load(1, self.costs.reference);
                let info = self.platform.drive.fetch_token_contract_info(
                    token.to_buffer(),
                    self.transaction,
                    self.platform_version,
                )?;
                if let Some(id) = info.map(|info| info.contract_id()) {
                    if id != contract.id() {
                        self.add_load(1, self.costs.contract_loaded);
                        self.own(id)?;
                    }
                }
            }
        }
        Ok(())
    }

    fn add_content(&mut self, content: Content, times: u64) {
        let cost = content.cost(times, self.costs);
        self.contents = self.contents.saturating_add(cost);
    }

    /// What the types of a contract grow by when each reference to a definition or to a role is written
    /// out, as the block does. What was sent counts with the transition.
    fn add_unpacked(&mut self, contract: &DataContractInSerializationFormat) {
        let Some(types) = contract.document_definitions() else {
            return;
        };
        let size = |definitions, roles| expanded_definitions_size(types, definitions, roles);
        let all = size(contract.definitions(), contract.config().roles());
        let (Ok(all), Ok(sent)) = (all, size(None, None)) else {
            return;
        };
        // A block refuses a larger one before it writes anything out.
        let limits = &self.platform_version.system_limits;
        let most = limits.max_expanded_definitions_size.map_or(all, u64::from);
        let kilobytes = all.min(most).saturating_sub(sent).div_ceil(1_024);
        self.add(kilobytes, self.costs.contract_unpacked_kilobyte);
    }

    /// The documents that the block reads or deletes beside one, each with the most that its type can
    /// hold: what it refers to, what gives somebody a role, what it consumes, and those among which it
    /// has to refer to the first. Their contracts have been counted.
    fn targets(
        &mut self,
        contract: &DataContract,
        document_type: DocumentTypeRef<'_>,
        data: Option<(&BTreeMap<String, Value>, bool)>,
    ) -> Result<(), Error> {
        let permissions = document_type.permissions().into_iter();
        let roles = permissions.flat_map(|permissions| permissions.roles.values());
        for (_, leaf) in roles.flat_map(|role| role.leaves_with_paths()) {
            self.target(contract, leaf.contract_id(), leaf.document_type_name(), 1)?;
        }
        let Some((data, is_create)) = data else {
            return Ok(());
        };
        let candidates = self
            .platform_version
            .system_limits
            .max_choose_first_candidates;
        for (holder, reference) in document_type.reference_declarations() {
            let values = values_of(holder, &reference, Some(data));
            let leaves = reference.target().map(|target| target.leaves());
            for leaf in leaves.into_iter().flatten() {
                if let Some(one) = leaf.as_any_document_reference() {
                    let mut times = 1;
                    if let Some(lookup) = one.lookup.filter(|_| is_create) {
                        if lookup.consume {
                            times += u64::from(self.costs.passes_of_a_deletion);
                        }
                        if lookup.choose_first.is_some() {
                            times += u64::from(candidates);
                        }
                    }
                    // The document that holds a list is read once for all values.
                    let times = match leaf.as_list_element_reference() {
                        Some(_) => 1,
                        None => values.saturating_mul(times),
                    };
                    self.target(contract, one.contract_id, one.document_type_name, times)?;
                    if is_create && one.lookup.is_some_and(|lookup| lookup.consume) {
                        let other = one.contract_id.filter(|id| *id != contract.id());
                        let other = other.map(|id| self.contract(id)).transpose()?.flatten();
                        let of = other.as_ref().map_or(contract, |other| &other.contract);
                        let goes = of.document_type_optional_for_name(one.document_type_name);
                        if let Some(goes) = goes {
                            self.derived(of, goes, values)?;
                        }
                    }
                }
                if let DocumentPropertyReferenceTarget::DynamicDocument(one) = leaf {
                    let at = |path: &str| data.get_optional_at_path(path).ok().flatten();
                    let id = at(&one.contract_id_property).and_then(|id| id.to_identifier().ok());
                    let name = at(&one.document_type_property).and_then(Value::as_text);
                    if let (Some(id), Some(name)) = (id, name) {
                        self.target(contract, Some(id), name, values)?;
                    }
                }
            }
        }
        Ok(())
    }

    /// An index can have a value of a document that this one refers to. The block reads that one again to
    /// find an entry that changes or goes.
    fn derived(
        &mut self,
        contract: &DataContract,
        document_type: DocumentTypeRef<'_>,
        times: u64,
    ) -> Result<(), Error> {
        let derived = document_type.derived_index_properties().values();
        let targets: BTreeMap<_, _> = derived
            .map(|one| (&one.reference_property, &one.referenced_document_type_name))
            .collect();
        for name in targets.into_values() {
            self.add(times, self.costs.reference);
            self.target(contract, None, name, times)?;
        }
        Ok(())
    }

    /// Goes so many times through a document of a type of the contract itself, or of another one.
    fn target(
        &mut self,
        contract: &DataContract,
        other: Option<Identifier>,
        name: &str,
        times: u64,
    ) -> Result<(), Error> {
        if self.is_enough() {
            return Ok(());
        }
        let other = match other.filter(|id| *id != contract.id()) {
            None => None,
            Some(id) => self.contract(id)?,
        };
        let contract = other.as_ref().map_or(contract, |other| &other.contract);
        if let Some(document_type) = contract.document_type_optional_for_name(name) {
            let most = Content::most_of(contract, document_type, self.platform_version);
            self.add_content(most, times);
        }
        Ok(())
    }

    /// The bytes of all strings that a block checks: those of the document, and those that it writes
    /// into it itself. It does not write more than a limit, and refuses the document then.
    fn strings_in(
        &mut self,
        document_type: DocumentTypeRef<'_>,
        data: &BTreeMap<String, Value>,
    ) -> Result<u64, Error> {
        let sent = texts_size(data);
        if document_type.generated_from_fields().is_empty() {
            return Ok(sent);
        }
        let mut data = data.clone();
        document_type.fill_generated_properties(&mut data, self.platform_version)?;
        let all = texts_size(&data);
        let written = (all - sent).div_ceil(1024);
        self.contents = self
            .contents
            .saturating_add(part(written, self.costs.kilobyte));
        Ok(all)
    }

    /// What it takes to check strings of so many bytes against the patterns of a type. These are
    /// compiled again if the contract was not in the cache.
    fn add_patterns(
        &mut self,
        contract: &DataContract,
        document_type: DocumentTypeRef<'_>,
        bytes: u64,
    ) {
        let steps = contract.document_type_pattern_steps(document_type, self.platform_version);
        // Where the type has no validator, no document of it gets as far as a pattern.
        let steps = steps.unwrap_or_default();
        self.add(steps.to_compile.div_ceil(1_000), self.costs.pattern_steps);
        self.add_steps(bytes, steps.of_a_byte);
    }

    fn add_steps(&mut self, bytes: u64, steps: u64) {
        let steps = part(
            bytes.saturating_mul(steps).div_ceil(1_000),
            self.costs.pattern_steps,
        );
        self.contents = self.contents.saturating_add(steps);
    }

    fn token(&mut self, transition: &TokenTransition) -> Result<(), Error> {
        let Some(contract) = self.own(transition.data_contract_id())? else {
            return Ok(());
        };
        let base = transition.base();
        // The last approval moves those of all others, and nobody can tell before which one it is.
        if let Some(info) = base
            .using_group_info()
            .filter(|info| !info.action_is_proposer)
        {
            let group = contract
                .contract
                .groups()
                .get(&info.group_contract_position);
            let members = group.map_or(0, |group| group.members().len());
            self.add(members as u64, self.costs.group_member);
        }
        let claimed = match transition {
            TokenTransition::Claim(claim) => Some(claim.distribution_type()),
            TokenTransition::ClaimToPool(claim) => Some(claim.distribution_type()),
            _ => None,
        };
        if claimed == Some(TokenDistributionType::Perpetual) {
            let token = contract
                .contract
                .tokens()
                .get(&base.token_contract_position());
            let least = self
                .platform_version
                .system_limits
                .max_evonode_reward_claim_epochs;
            let epochs = token.map_or(0, |token| claimed_epochs(token, least));
            self.add(epochs, self.costs.claimed_epoch);
        }
        // It stores the whole contract again, and writes its types out to see how large it is.
        if let TokenTransition::ConfigUpdate(_) = transition {
            self.add(contract.loaded_kilobytes(), self.costs.contract_kilobyte);
            self.add(load_of(&contract, self.costs), 2);
            self.add(1, self.costs.contract);
        }
        Ok(())
    }
}

impl<C> Platform<C> {
    /// Which transactions of an order, by their places, its block had no room for. That is no fault
    /// of whoever sent them. A batch of several items also counts when the block had undone as many
    /// before it as may pay for that, or one of the same owner. One that failed with its first item
    /// was not undone and counts all the same: to fail with the second costs no more.
    pub(super) fn crowded_out_v0(
        &self,
        ran: &RanOrder<'_>,
        platform_version: &PlatformVersion,
    ) -> Result<Vec<usize>, Error> {
        let costs = costs(platform_version)?;
        let order = &ran.order;
        let mut room = RunRoom::new(costs, ran.height, platform_version);
        let most_paid = platform_version.system_limits.max_paid_rewinds_per_block;
        let most_paid = most_paid.map_or(usize::MAX, usize::from);
        let mut undone = Vec::new();
        let mut crowded_out = Vec::new();
        for (place, transaction) in order.transactions.iter().enumerate() {
            let witness = order.witnesses.get(place).map(Vec::as_slice);
            let Some(transition) = decode(transaction, witness, platform_version) else {
                continue;
            };
            let size = transaction.len() + witness.map_or(0, <[u8]>::len);
            let owner = eligible(&transition, platform_version).then(|| transition.owner_id());
            if let Some(code) = ran.results.get(place).copied().flatten() {
                room.add_ran(&self.run_cost_v0(&transition, size, platform_version)?);
                undone.extend(owner.filter(|_| code != 0));
                continue;
            }
            let entry = room.enter(static_cost(&transition, size, &costs), |most| {
                self.read_cost_v0(&transition, most, None, &costs, platform_version)
            })?;
            let may_not_run =
                owner.is_some_and(|owner| undone.len() >= most_paid || undone.contains(&owner));
            if entry == Entry::LeftOut || may_not_run {
                crowded_out.push(place);
            }
        }
        Ok(crowded_out)
    }

    /// What a transition of `size` bytes, with its witness, may cost. If that is more than any block
    /// runs, it may be more still. A document of a type that does not exist is refused, which costs no
    /// more than anybody can tell.
    pub(super) fn run_cost_v0(
        &self,
        state_transition: &StateTransition,
        size: usize,
        platform_version: &PlatformVersion,
    ) -> Result<RunCost, Error> {
        let costs = &costs(platform_version)?;
        let stated = static_cost(state_transition, size, costs);
        let most = u64::from(costs.longest).saturating_sub(stated);
        let read = self.read_cost_v0(state_transition, most, None, costs, platform_version)?;
        Ok(RunCost {
            stated,
            read: read.total,
            later: read.later,
            trees: read.trees,
            weight: read.weight,
        })
    }

    /// The part of it that only the state tells. Ends when it is more than `most`.
    pub(super) fn read_cost_v0(
        &self,
        state_transition: &StateTransition,
        most: u64,
        transaction: TransactionArg,
        costs: &OrderCosts,
        platform_version: &PlatformVersion,
    ) -> Result<ReadCost, Error> {
        let mut reads = Reads {
            platform: self,
            transaction,
            costs,
            platform_version,
            cost: 0,
            loaded: 0,
            contents: 0,
            contract_loads: 0,
            most,
            trees: 0,
            expiring: (0, 0),
            later: 0,
            contracts: BTreeMap::new(),
        };
        match state_transition {
            StateTransition::Batch(batch) => {
                // What every member is stated to cost covers as much of this.
                let covered = u64::from(costs.batch_member);
                let mut read = 0_u64;
                for transition in batch.transitions_iter() {
                    reads.cost = 0;
                    reads.most = most.saturating_sub(read).saturating_add(covered);
                    match transition {
                        BatchedTransitionRef::Document(transition) => reads.document(transition)?,
                        BatchedTransitionRef::Token(transition) => reads.token(transition)?,
                    }
                    read = read.saturating_add(reads.cost.saturating_sub(covered));
                    if read.saturating_add(reads.contents) > most {
                        break;
                    }
                }
                reads.cost = read;
            }
            StateTransition::ContractUserModeration(moderation) => {
                if let Some(contract) = reads.own(moderation.data_contract_id())? {
                    let contract = &contract.contract;
                    reads.add_levels(levels_of_moderation(contract, moderation.action()));
                    if let Some(written) = written_by_moderation(contract, moderation.action()) {
                        reads.add_expiring_trees(written, None);
                        reads.add_expiring_document(written, None);
                    }
                    let (content, passes) = content_of_moderation(
                        contract,
                        moderation.action(),
                        costs,
                        platform_version,
                    );
                    reads.add_content(content, passes.into());
                    // It is one document, so the type that takes most counts for all.
                    let before = (reads.cost, reads.contents);
                    let mut most = before;
                    for document_type in types_of_moderation(contract, moderation.action()) {
                        reads.derived(contract, document_type, 1)?;
                        let now = (reads.cost, reads.contents);
                        if now.0.saturating_add(now.1) > most.0.saturating_add(most.1) {
                            most = now;
                        }
                        (reads.cost, reads.contents) = before;
                    }
                    (reads.cost, reads.contents) = most;
                    // The last approval of a team looks at all of them, and counts for each.
                    if let ContractUserModerationAction::ApproveTeamAction { .. } =
                        moderation.action()
                    {
                        reads.add(MOST_MODERATORS as u64, costs.address);
                    }
                    // Together with what the document holds already, which only the state tells.
                    if let ContractUserModerationAction::ChangeDocumentFields {
                        document_type_name,
                        ..
                    } = moderation.action()
                    {
                        let of = contract.document_type_optional_for_name(document_type_name);
                        if let Some(document_type) = of {
                            let bytes = most_texts_size(document_type, platform_version);
                            reads.add_patterns(contract, document_type, bytes);
                        }
                    }
                }
            }
            StateTransition::ContractFeeClaim(claim) => {
                reads.own(claim.data_contract_id())?;
            }
            StateTransition::MasternodeVote(vote) => {
                if let Vote::ResourceVote(vote) = vote.vote() {
                    if let VotePoll::ContestedDocumentResourceVotePoll(poll) = vote.vote_poll() {
                        reads.own(poll.contract_id)?;
                    }
                }
            }
            StateTransition::IdentityCreate(_)
            | StateTransition::IdentityCreateFromAddresses(_)
            | StateTransition::IdentityCreateFromShieldedPool(_) => {
                let keys = new_keys(state_transition).iter();
                reads.of_keys(keys.filter_map(|key| key.contract_bounds()))?;
            }
            StateTransition::IdentityUpdate(update) => {
                let keys = new_keys(state_transition).iter();
                reads.of_keys(keys.filter_map(|key| key.contract_bounds()))?;
                reads.of_known_keys(update.identity_id(), update.public_key_ids_to_disable())?;
            }
            StateTransition::IdentityKeyLimitsUpdate(update) => {
                reads.of_known_keys(update.identity_id(), &[update.key_id()])?;
            }
            StateTransition::TokenShieldedTransferWithShieldedFee(one) => {
                reads.own(one.data_contract_id())?;
            }
            StateTransition::TokenUnshieldWithShieldedFee(one) => {
                reads.own(one.data_contract_id())?;
            }
            StateTransition::TokenPurchaseFromShieldedPool(one) => {
                reads.own(one.data_contract_id())?;
            }
            StateTransition::PrivateDocumentCreateFromShieldedPool(one) => {
                let targets = one.targets().into_iter();
                reads.others(targets.map(|target| target.data_contract_id).collect())?;
            }
            StateTransition::DataContractCreate(create) => {
                reads.add_unpacked(create.data_contract());
                reads.others(named_by_contract(create.data_contract(), platform_version))?;
            }
            StateTransition::DataContractUpdate(update) => {
                reads.add_unpacked(update.data_contract());
                // The one that it changes, to compare both.
                reads.own(update.data_contract().id())?;
                reads.others(named_by_contract(update.data_contract(), platform_version))?;
            }
            // These have nothing to do with a contract.
            StateTransition::IdentityTopUp(_)
            | StateTransition::IdentityCreditWithdrawal(_)
            | StateTransition::IdentityCreditTransfer(_)
            | StateTransition::IdentityCreditTransferToAddresses(_)
            | StateTransition::IdentityTopUpFromAddresses(_)
            | StateTransition::AddressFundsTransfer(_)
            | StateTransition::AddressFundingFromAssetLock(_)
            | StateTransition::AddressCreditWithdrawal(_)
            | StateTransition::Shield(_)
            | StateTransition::ShieldedTransfer(_)
            | StateTransition::Unshield(_)
            | StateTransition::ShieldFromAssetLock(_)
            | StateTransition::ShieldedWithdrawal(_)
            | StateTransition::ShieldFromIdentity(_)
            | StateTransition::IdentityTopUpFromShieldedPool(_) => {}
        }
        reads.cost = reads.cost.saturating_add(reads.contents);
        Ok(ReadCost {
            total: reads.cost,
            loaded: reads.loaded,
            later: reads.later,
            trees: reads.trees,
            weight: match reads.expiring {
                (0 | 1, _) => 0,
                (_, weight) => weight,
            },
        })
    }
}

/// What it takes to load a contract once. It is stored in one of three forms: as the schemas that were
/// sent, with its types beside them, or as definitions. In the first and the last a load builds all types,
/// however little is stored, and a contract that has schemas does not tell which of the two it had.
pub(crate) fn load_of(contract: &DataContractFetchInfo, costs: &OrderCosts) -> u64 {
    load_of_so_many(&contract.contract, contract.loaded_kilobytes(), costs)
}

fn load_of_so_many(contract: &DataContract, kilobytes: u64, costs: &OrderCosts) -> u64 {
    let of_bytes = part(kilobytes, costs.contract_loaded_kilobyte);
    let types = contract.document_types().values();
    let (mut properties, mut steps) = (0_u64, 0_u64);
    for one in types {
        properties += (one.flattened_properties().len() + PROPERTIES_OF_A_TYPE) as u64;
        let of_contests = steps_of_contests(one.as_ref(), steps_to_compile_contest_pattern);
        steps = steps.saturating_add(of_contests);
    }
    // A load compiles the patterns that tell which documents are contested.
    let of_patterns = part(steps.div_ceil(1_000), costs.pattern_steps);
    let of_types = match contract.is_held_as_definitions() {
        true => of_bytes.saturating_add(part(properties, costs.contract_property_built)),
        false => of_bytes.max(part(properties, costs.contract_property_parsed)),
    };
    of_types.saturating_add(of_patterns)
}

pub(super) fn part(count: u64, cost: u32) -> u64 {
    count.saturating_mul(cost.into())
}

/// The index levels that a transition may have to write and remove.
fn levels_of(
    transition: &DocumentTransition,
    contract: &DataContract,
    document_type: DocumentTypeRef<'_>,
) -> IndexLevels {
    match transition {
        DocumentTransition::Create(create) => {
            IndexLevels::of_new_document(contract, document_type, Some(create.data()))
        }
        DocumentTransition::Delete(_)
        | DocumentTransition::IndexOnlyDelete(_)
        | DocumentTransition::Erase(_) => IndexLevels::of_removed_document(document_type),
        DocumentTransition::Replace(replace) => {
            IndexLevels::of_changed_document(document_type, Some(replace.data()))
        }
        DocumentTransition::Transfer(_)
        | DocumentTransition::UpdatePrice(_)
        | DocumentTransition::Purchase(_) => IndexLevels::of_changed_document(document_type, None),
    }
}

/// What moderators do to documents writes to their indexes just as their owners do.
fn levels_of_moderation(
    contract: &DataContract,
    action: &ContractUserModerationAction,
) -> IndexLevels {
    let of_type = |name: &str, levels: fn(DocumentTypeRef<'_>) -> IndexLevels| {
        let document_type = contract.document_type_optional_for_name(name);
        document_type.map_or(IndexLevels::default(), levels)
    };
    match action {
        ContractUserModerationAction::DeleteDocument {
            document_type_name, ..
        }
        | ContractUserModerationAction::DeleteSettledDocument {
            document_type_name, ..
        } => of_type(document_type_name, IndexLevels::of_removed_document),
        ContractUserModerationAction::ChangeDocumentFields {
            document_type_name, ..
        } => of_type(document_type_name, |document_type| {
            IndexLevels::of_changed_document(document_type, None)
        }),
        ContractUserModerationAction::RestoreDocument {
            document_type_name, ..
        } => contract
            .document_type_optional_for_name(document_type_name)
            .map_or(IndexLevels::default(), |document_type| {
                IndexLevels::of_new_document(contract, document_type, None)
            }),
        // The last approval deletes a document, and the approval does not tell of which type.
        ContractUserModerationAction::ApproveTeamAction { .. } => contract
            .document_types()
            .values()
            .map(|document_type| IndexLevels::of_removed_document(document_type.as_ref()))
            .max_by_key(|levels| levels.removed)
            .unwrap_or_default(),
        ContractUserModerationAction::Ban { .. }
        | ContractUserModerationAction::Unban { .. }
        | ContractUserModerationAction::Suspend { .. }
        | ContractUserModerationAction::Unsuspend { .. }
        | ContractUserModerationAction::Warn { .. }
        | ContractUserModerationAction::ClearWarnings { .. } => IndexLevels::default(),
    }
}

/// The types of which an entry in an index may change or go. The last approval of a team deletes a
/// document of any.
fn types_of_moderation<'a>(
    contract: &'a DataContract,
    action: &ContractUserModerationAction,
) -> Vec<DocumentTypeRef<'a>> {
    let of_type = |name: &str| contract.document_type_optional_for_name(name);
    match action {
        ContractUserModerationAction::DeleteDocument {
            document_type_name, ..
        }
        | ContractUserModerationAction::DeleteSettledDocument {
            document_type_name, ..
        }
        | ContractUserModerationAction::ChangeDocumentFields {
            document_type_name, ..
        }
        | ContractUserModerationAction::RestoreDocument {
            document_type_name, ..
        } => of_type(document_type_name).into_iter().collect(),
        ContractUserModerationAction::ApproveTeamAction { .. } => {
            let types = contract.document_types().values();
            types.map(|one| one.as_ref()).collect()
        }
        ContractUserModerationAction::Ban { .. }
        | ContractUserModerationAction::Unban { .. }
        | ContractUserModerationAction::Suspend { .. }
        | ContractUserModerationAction::Unsuspend { .. }
        | ContractUserModerationAction::Warn { .. }
        | ContractUserModerationAction::ClearWarnings { .. } => Vec::new(),
    }
}

/// What the documents hold at most to which moderators do something, and how often a block goes through
/// them.
fn content_of_moderation(
    contract: &DataContract,
    action: &ContractUserModerationAction,
    costs: &OrderCosts,
    platform_version: &PlatformVersion,
) -> (Content, u32) {
    let of_type = |name: &str| {
        let document_type = contract.document_type_optional_for_name(name);
        document_type.map_or(Content::default(), |one| {
            Content::most_of(contract, one, platform_version)
        })
    };
    match action {
        ContractUserModerationAction::DeleteDocument {
            document_type_name, ..
        }
        | ContractUserModerationAction::DeleteSettledDocument {
            document_type_name, ..
        } => (of_type(document_type_name), costs.passes_of_a_deletion),
        ContractUserModerationAction::ChangeDocumentFields {
            document_type_name, ..
        } => (of_type(document_type_name), costs.passes_of_a_change),
        ContractUserModerationAction::RestoreDocument {
            document_type_name, ..
        } => (of_type(document_type_name), costs.passes_of_a_creation),
        // It may delete one, and does not tell of which type.
        ContractUserModerationAction::ApproveTeamAction { .. } => (
            Content::most_in(contract, platform_version),
            costs.passes_of_a_deletion,
        ),
        ContractUserModerationAction::Ban { .. }
        | ContractUserModerationAction::Unban { .. }
        | ContractUserModerationAction::Suspend { .. }
        | ContractUserModerationAction::Unsuspend { .. }
        | ContractUserModerationAction::Warn { .. }
        | ContractUserModerationAction::ClearWarnings { .. } => (Content::default(), 0),
    }
}

/// The type of the document that a moderator writes back, changed or restored.
fn written_by_moderation<'a>(
    contract: &'a DataContract,
    action: &ContractUserModerationAction,
) -> Option<DocumentTypeRef<'a>> {
    match action {
        ContractUserModerationAction::ChangeDocumentFields {
            document_type_name, ..
        }
        | ContractUserModerationAction::RestoreDocument {
            document_type_name, ..
        } => contract.document_type_optional_for_name(document_type_name),
        ContractUserModerationAction::DeleteDocument { .. }
        | ContractUserModerationAction::DeleteSettledDocument { .. }
        | ContractUserModerationAction::ApproveTeamAction { .. }
        | ContractUserModerationAction::Ban { .. }
        | ContractUserModerationAction::Unban { .. }
        | ContractUserModerationAction::Suspend { .. }
        | ContractUserModerationAction::Unsuspend { .. }
        | ContractUserModerationAction::Warn { .. }
        | ContractUserModerationAction::ClearWarnings { .. } => None,
    }
}

/// How much a new document or a changed one may have to look up.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct Lookups {
    references: u64,
    /// The documents among which it has to be the first.
    candidates: u64,
}

/// Those of the references of a type, each of which may have to be compared with so many documents.
fn lookups_of(
    document_type: DocumentTypeRef<'_>,
    most_candidates: u64,
    data: SentValues<'_>,
) -> Lookups {
    let mut lookups = Lookups::default();
    for (holder, reference) in document_type.reference_declarations() {
        let values = values_of(holder, &reference, data);
        let leaves = reference.target().map(|target| target.leaves());
        let leaves = leaves.unwrap_or_default();
        let each = values.saturating_mul(leaves.len().max(1) as u64);
        lookups.references = lookups.references.saturating_add(each);
        let chooses = |leaf: &&&DocumentPropertyReferenceTarget| {
            let lookup = leaf.as_any_document_reference();
            let lookup = lookup.and_then(|reference| reference.lookup);
            lookup.is_some_and(|lookup| lookup.choose_first.is_some())
        };
        let choosing = leaves.iter().filter(chooses).count() as u64;
        let candidates = choosing
            .saturating_mul(values)
            .saturating_mul(most_candidates);
        lookups.candidates = lookups.candidates.saturating_add(candidates);
    }
    lookups
}

/// What the patterns take that decide whether a new document is contested.
fn steps_of_a_contest(document_type: DocumentTypeRef<'_>) -> u64 {
    steps_of_contests(document_type, steps_of_contest_pattern)
}

fn steps_of_contests(document_type: DocumentTypeRef<'_>, steps: fn(&str) -> u64) -> u64 {
    let contested = document_type.indexes().values();
    let contested = contested.filter_map(|index| index.contested_index.as_ref());
    let matches = contested.flat_map(|index| index.field_matches.values());
    let steps = matches.map(|one| match one {
        ContestedIndexFieldMatch::Regex(regex) => steps(regex.as_str()),
        ContestedIndexFieldMatch::PositiveIntegerMatch(_) => 0,
    });
    steps.fold(0, u64::saturating_add)
}

/// The bytes that the strings of a stored document may have at most. Moderators change some properties
/// by themselves, so no transition holds all of them, only each.
fn most_texts_size(document_type: DocumentTypeRef<'_>, platform_version: &PlatformVersion) -> u64 {
    let properties = document_type.properties().values();
    let sizes =
        properties.map(|property| most_text_size(&property.property_type, platform_version));
    sizes.fold(0, u64::saturating_add)
}

fn most_text_size(kind: &DocumentPropertyType, platform_version: &PlatformVersion) -> u64 {
    let most = platform_version.system_limits.max_state_transition_size;
    let of_a_list = |has_strings: bool| if has_strings { most } else { 0 };
    let is_string = |kind: &ArrayItemType| matches!(kind, ArrayItemType::String(..));
    let size = match kind {
        DocumentPropertyType::String(_) => {
            let size = kind.max_byte_size(platform_version).ok().flatten();
            size.map_or(most, u64::from)
        }
        DocumentPropertyType::Object(fields) => {
            let fields = fields.values();
            let sizes = fields.map(|field| most_text_size(&field.property_type, platform_version));
            sizes.fold(0, u64::saturating_add)
        }
        DocumentPropertyType::TypedArray(list) => {
            let one = most_text_size(&list.item_type, platform_version);
            one.saturating_mul(list.max_items.into())
        }
        DocumentPropertyType::Array(item) => of_a_list(is_string(item)),
        DocumentPropertyType::VariableTypeArray(items) => of_a_list(items.iter().any(is_string)),
        _ => 0,
    };
    size.min(most)
}

fn texts_size(data: &BTreeMap<String, Value>) -> u64 {
    data.values().map(text_size).sum()
}

/// The bytes of all strings in a value.
fn text_size(value: &Value) -> u64 {
    match value {
        Value::Text(text) => text.len() as u64,
        Value::Array(values) => values.iter().map(text_size).sum(),
        Value::Map(entries) => entries.iter().map(|(_, value)| text_size(value)).sum(),
        _ => 0,
    }
}

/// How many epochs a claim may read, if evonodes share the tokens by their blocks: `least` or a whole
/// cycle.
fn claimed_epochs(token: &TokenConfiguration, least: u16) -> u64 {
    let Some(distribution) = token.distribution_rules().perpetual_distribution() else {
        return 0;
    };
    match distribution.distribution_recipient() {
        TokenDistributionRecipient::EvonodesByParticipation => {
            match distribution.distribution_type().interval() {
                RewardDistributionMoment::EpochBasedMoment(cycle) => cycle.max(least).into(),
                _ => 0,
            }
        }
        _ => 0,
    }
}

/// The other contracts that one names which is to be registered. Nothing of those that no schema can
/// be made of, as they are refused.
fn named_by_contract(
    contract: &DataContractInSerializationFormat,
    platform_version: &PlatformVersion,
) -> BTreeSet<Identifier> {
    let mut named = BTreeSet::new();
    let definitions = contract.document_definitions().into_iter().flatten();
    let schemas = definitions.filter_map(|(_, one)| one.to_schema(platform_version).ok());
    let shared = contract.definitions();
    let shared = shared.and_then(|one| one.to_schema_defs(platform_version).ok());
    for schema in schemas.chain(shared.into_iter().flat_map(BTreeMap::into_values)) {
        let mut pending = vec![&schema];
        while let Some(value) = pending.pop() {
            match value {
                Value::Map(entries) => {
                    for (key, inner) in entries {
                        if key.as_text() == Some("contractId") {
                            named.extend(inner.to_identifier().ok());
                        }
                        pending.push(inner);
                    }
                }
                Value::Array(values) => pending.extend(values),
                _ => {}
            }
        }
    }
    let roles = contract.config().roles().into_iter().flatten();
    let roles = roles.filter_map(|(_, role)| {
        let role = compile_role(role.declaration(), platform_version).ok();
        role?.ok()
    });
    named.extend(roles.flat_map(|role| named_by_role(&role)));
    named.remove(&contract.id());
    named
}

/// The contracts that the values of a document name.
fn named_by_values(
    document_type: DocumentTypeRef<'_>,
    data: &BTreeMap<String, Value>,
) -> BTreeSet<Identifier> {
    let mut named = BTreeSet::new();
    for (holder, reference) in document_type.reference_declarations() {
        let leaves = reference.target().map(|target| target.leaves());
        for leaf in leaves.into_iter().flatten() {
            let path = match (leaf, holder) {
                (
                    DocumentPropertyReferenceTarget::Contract { .. },
                    ReferenceHolder::Property(path),
                ) => path,
                (DocumentPropertyReferenceTarget::DynamicDocument(dynamic), _) => {
                    &dynamic.contract_id_property
                }
                _ => continue,
            };
            let values = match data.get_optional_at_path(path).ok().flatten() {
                Some(Value::Array(values)) => values.iter().collect(),
                value => Vec::from_iter(value),
            };
            named.extend(values.iter().filter_map(|value| value.to_identifier().ok()));
        }
    }
    named
}

#[cfg(test)]
mod tests {
    use super::*;
    use drive::config::DEFAULT_DATA_CONTRACTS_CACHE_MEMORY_BYTES;
    use dpp::data_contract::associated_token::token_configuration::v0::TokenConfigurationV0;
    use dpp::data_contract::associated_token::token_distribution_rules::accessors::v0::TokenDistributionRulesV0Setters;
    use dpp::data_contract::associated_token::token_perpetual_distribution::distribution_function::DistributionFunction;
    use dpp::data_contract::associated_token::token_perpetual_distribution::reward_distribution_type::RewardDistributionType;
    use dpp::data_contract::associated_token::token_perpetual_distribution::v0::TokenPerpetualDistributionV0;
    use dpp::data_contract::associated_token::token_perpetual_distribution::TokenPerpetualDistribution;
    use dpp::data_contract::conversion::json::DataContractJsonConversionMethodsV0;
    use dpp::system_data_contracts::{load_system_data_contract, SystemDataContract};
    use dpp::state_transition::batch_transition::batched_transition::document_create_transition::DocumentCreateTransitionV0;
    use dpp::state_transition::batch_transition::batched_transition::document_replace_transition::DocumentReplaceTransitionV0;
    use dpp::state_transition::batch_transition::batched_transition::{
        DocumentCreateTransition, DocumentPurchaseTransition, DocumentReplaceTransition,
        DocumentTransferTransition, DocumentUpdatePriceTransition,
    };
    use rand::rngs::StdRng;
    use rand::{Rng, SeedableRng};
    use serde_json::json;

    /// What contracts add that were in the cache.
    fn adds(total: u64) -> Result<ReadCost, ()> {
        Ok(ReadCost {
            total,
            ..Default::default()
        })
    }

    fn costs() -> OrderCosts {
        PlatformVersion::latest().consensus.ordering.unwrap().costs
    }

    /// That of a block which may run a long transition.
    fn empty_room() -> RunRoom<'static> {
        RunRoom::new(costs(), LONG_TURNS, PlatformVersion::latest())
    }

    fn levels(written: u64, removed: u64) -> IndexLevels {
        IndexLevels {
            written,
            removed,
            ranked: 0,
        }
    }

    /// Whoever wrote such a document before must be able to go on, by itself. This goes with the
    /// numbers: when they rise, so has the longest.
    #[test]
    fn should_have_time_for_the_dearest_document_that_a_type_allows() {
        let costs = costs();
        let limits = &PlatformVersion::latest().system_limits;
        // An index has ten properties at most.
        let levels = u64::from(limits.max_index_entries_per_document.unwrap()) * 10;
        let references = u64::from(limits.max_references_per_document);
        // Those of its references and those of its roles.
        let lookups = 2 * references * u64::from(costs.reference);
        let named = limits.max_referenced_contracts_per_document.unwrap();
        let contracts = u64::from(named) * u64::from(costs.contract_loaded);
        let around = usual_limit(&costs) + lookups + contracts;
        let written = levels * u64::from(costs.index_level_written);
        let removed = levels * u64::from(costs.index_level_removed);
        // Each of its properties can rank, but not the time that its windows are of.
        let ranked = levels * 9 / 10;
        let passed = ranked * (2 * levels - ranked) / 2;
        let ranking = passed * u64::from(costs.write_before_ranking_nanos) / 1_000;
        for (action, own) in [
            ("create", written + ranking),
            ("replace", written + removed + ranking),
            ("delete", removed),
        ] {
            let most = around + own;
            assert!(most <= costs.longest.into(), "{action}: {most}");
        }

        // One exception: the strings of such a document may also be held to as many patterns as a
        // contract may have, each as long as it may be. With all of that nobody can create or replace
        // it with long strings, only delete it or shorten them. A delete checks none.
        let patterns = u64::from(limits.max_contract_schema_patterns);
        // An empty branch takes the least room for what it counts: 36 bytes for two states.
        let states = u64::from(limits.max_schema_pattern_compiled_size) / 18;
        let of_strings = |bytes: u64| {
            let steps = patterns * (60_000 + bytes * (states + 130));
            steps.div_ceil(1_000) * u64::from(costs.pattern_steps)
        };
        let replace = around + written + removed + ranking;
        assert!(replace + of_strings(STRINGS_THAT_FIT + 10) > costs.longest.into());
        assert!(replace + of_strings(STRINGS_THAT_FIT) <= costs.longest.into());
    }

    /// So many bytes of strings fit into the dearest document under all patterns there can be, where all
    /// of its indexes rank.
    const STRINGS_THAT_FIT: u64 = 60;

    /// Posts with one index, likes with two preallocated ones of two levels and of one, and orders
    /// that consume a voucher with two indexes of three levels in all.
    fn shop() -> DataContract {
        let id = |position: u8, target: serde_json::Value| {
            json!({
                "type": "array", "byteArray": true, "minItems": 32, "maxItems": 32,
                "contentMediaType": "application/x.dash.dpp.identifier",
                "position": position, "refersTo": target,
            })
        };
        let tag = json!({ "type": "string", "minLength": 1, "maxLength": 63, "position": 0 });
        let to_post = json!({
            "type": "permanentDocument", "documentType": "post", "where": { "tag": "tag" },
        });
        let to_voucher = json!({
            "type": "deletableDocument", "documentType": "voucher", "findBy": { "code": "." },
            "where": { "$ownerId": "$ownerId" }, "constraints": { "minimumAgeBlocks": 1 },
            "consume": true,
        });
        let mut code = id(0, json!(null));
        code.as_object_mut().unwrap().remove("refersTo");
        let mut each = id(0, to_voucher.clone());
        each.as_object_mut().unwrap().remove("position");
        let preallocated = |name: &str, properties: serde_json::Value| {
            json!({
                "name": name, "properties": properties, "terminal": "$ownerId",
                "countable": "countable", "rangeCountable": true, "preallocated": true,
            })
        };
        let content = json!({
            "$formatVersion": "1",
            "id": Identifier::from([1; 32]),
            "ownerId": Identifier::from([2; 32]),
            "version": 1,
            "documentSchemas": {
                "post": {
                    "type": "object", "documentsMutable": false, "canBeDeleted": false,
                    "properties": { "tag": tag },
                    "indices": [{ "name": "byTag", "properties": [{ "tag": "asc" }] }],
                    "additionalProperties": false,
                },
                "like": {
                    "type": "object", "indexOnly": true, "documentsMutable": false,
                    "canBeDeleted": true,
                    "properties": { "tag": tag, "postId": id(1, to_post) },
                    "indices": [
                        preallocated("byTagPost", json!([{ "tag": "asc" }, { "postId": "asc" }])),
                        preallocated("byPost", json!([{ "postId": "asc" }])),
                    ],
                    "required": ["tag", "postId"],
                    "additionalProperties": false,
                },
                "voucher": {
                    "type": "object", "documentsMutable": false, "canBeDeleted": true,
                    "properties": { "code": code },
                    "indices": [
                        { "name": "byCode", "properties": [{ "code": "asc" }], "unique": true },
                        {
                            "name": "byOwner",
                            "properties": [{ "$ownerId": "asc" }, { "code": "asc" }],
                        },
                    ],
                    "required": ["$createdAtBlockHeight", "code"],
                    "additionalProperties": false,
                },
                "order": {
                    "type": "object", "documentsMutable": false, "canBeDeleted": false,
                    "properties": { "code": id(0, to_voucher.clone()) },
                    "required": ["code"],
                    "additionalProperties": false,
                },
                "orders": {
                    "type": "object", "documentsMutable": false, "canBeDeleted": false,
                    "properties": {
                        "codes": {
                            "type": "array", "maxItems": 5, "position": 0, "items": each,
                        },
                        "code": id(1, to_voucher),
                    },
                    "required": ["code", "codes"],
                    "additionalProperties": false,
                },
            },
        });
        DataContract::from_json(content, true, PlatformVersion::latest()).unwrap()
    }

    #[test]
    fn should_count_what_a_new_document_does_to_the_indexes_of_others() {
        let shop = shop();
        let of = |name: &str| {
            let document_type = shop.document_type_for_name(name).unwrap();
            IndexLevels::of_new_document(&shop, document_type, None)
        };
        assert_eq!(of("post"), levels(1 + 2 + 1, 0), "those of its likes too");
        assert_eq!(of("like"), levels(3, 0));
        assert_eq!(of("voucher"), levels(3, 0));
        assert_eq!(of("order"), levels(0, 3), "the voucher goes");
        assert_eq!(of("orders"), levels(0, 5 * 3 + 3), "each voucher goes");
        let orders = shop.document_type_for_name("orders").unwrap();
        let two = Value::Array(vec![Value::Identifier([1; 32]), Value::Identifier([2; 32])]);
        let two = BTreeMap::from([("codes".to_string(), two)]);
        let of_two = IndexLevels::of_new_document(&shop, orders, Some(&two));
        assert_eq!(of_two, levels(0, 2 * 3 + 3), "it names no more");
    }

    #[test]
    fn should_count_what_a_change_of_a_document_does_to_its_indexes() {
        let shop = shop();
        let changes = [
            DocumentTransition::Transfer(DocumentTransferTransition::V0(Default::default())),
            DocumentTransition::UpdatePrice(DocumentUpdatePriceTransition::V0(Default::default())),
            DocumentTransition::Purchase(DocumentPurchaseTransition::V0(Default::default())),
        ];
        let voucher = shop.document_type_for_name("voucher").unwrap();
        for change in changes {
            assert_eq!(levels_of(&change, &shop, voucher), levels(3, 3));
        }
    }

    /// The next block writes the indexes that have a value which it draws, and later changes write all.
    #[test]
    fn should_not_count_for_a_new_document_what_its_draw_writes() {
        let index = |name: &str, properties: [&str; 2], skips: bool| {
            let properties = properties.map(|property| json!({ property: "asc" }));
            match skips {
                true => {
                    json!({ "name": name, "properties": properties, "skipIfAbsent": ["drawn"] })
                }
                false => json!({ "name": name, "properties": properties }),
            }
        };
        let content = json!({
            "$formatVersion": "1", "id": Identifier::from([9; 32]),
            "ownerId": Identifier::from([9; 32]), "version": 1,
            "documentSchemas": { "card": {
                "type": "object", "ttl": 3_600,
                "properties": {
                    "tag": { "type": "string", "maxLength": 9, "position": 0 },
                    "drawn": {
                        "type": "integer", "minimum": 1, "maximum": 9, "position": 1,
                        "generatedFrom": { "function": "sys.random.uniform", "params": [] },
                    },
                },
                "indices": [
                    index("plain", ["$ownerId", "tag"], false),
                    index("first", ["drawn", "tag"], true),
                    index("last", ["tag", "drawn"], true),
                ],
                "required": ["tag", "$createdAt"], "additionalProperties": false,
            } },
        });
        let contract = DataContract::from_json(content, true, PlatformVersion::latest()).unwrap();
        let card = contract.document_type_for_name("card").unwrap();
        let sent = BTreeMap::from([("tag".to_string(), Value::Text("a".to_string()))]);
        let new = IndexLevels::of_new_document(&contract, card, Some(&sent));
        assert_eq!(new, levels(2, 0));
        let changed = IndexLevels::of_changed_document(card, Some(&sent));
        assert_eq!(changed, levels(6, 6));
        assert_eq!(
            own_levels(card, Some(&sent)),
            6,
            "what a later block deletes"
        );
    }

    /// Nothing is written there, as far as the transition tells which values the document has.
    #[test]
    fn should_not_count_an_index_that_leaves_the_document_out() {
        let text = |position: u8| json!({ "type": "string", "maxLength": 9, "position": position });
        let content = json!({
            "$formatVersion": "1", "id": Identifier::from([9; 32]),
            "ownerId": Identifier::from([9; 32]), "version": 1,
            "documentSchemas": { "note": {
                "type": "object", "properties": { "tag": text(0), "group": text(1) },
                "indices": [
                    { "name": "byTag", "properties": [{ "tag": "asc" }] },
                    {
                        "name": "byGroup", "skipIfAbsent": true,
                        "properties": [{ "group": "asc" }, { "tag": "asc" }],
                    },
                ],
                "required": ["tag"], "additionalProperties": false,
            } },
        });
        let contract = DataContract::from_json(content, true, PlatformVersion::latest()).unwrap();
        let note = contract.document_type_for_name("note").unwrap();
        for (names, written) in [(vec!["tag"], 1), (vec!["tag", "group"], 3)] {
            let text = |name: &&str| (name.to_string(), Value::Text("a".to_string()));
            let data: BTreeMap<_, _> = names.iter().map(text).collect();
            let create = DocumentTransition::Create(DocumentCreateTransition::V0(
                DocumentCreateTransitionV0 {
                    data: data.clone(),
                    ..Default::default()
                },
            ));
            assert_eq!(levels_of(&create, &contract, note), levels(written, 0));
            let replace = DocumentTransition::Replace(DocumentReplaceTransition::V0(
                DocumentReplaceTransitionV0 {
                    data,
                    ..Default::default()
                },
            ));
            assert_eq!(levels_of(&replace, &contract, note), levels(written, 3));
        }
        let change = ContractUserModerationAction::ChangeDocumentFields {
            document_type_name: "note".to_string(),
            document_id: Default::default(),
            fields: Default::default(),
            reason: Default::default(),
        };
        assert_eq!(levels_of_moderation(&contract, &change), levels(3, 3));
    }

    #[test]
    fn should_count_what_moderators_do_to_documents() {
        let shop = shop();
        let (name, id) = (|name: &str| name.to_string(), Identifier::default());
        let delete = |of: &str| ContractUserModerationAction::DeleteDocument {
            document_type_name: name(of),
            document_id: id,
            reason: Default::default(),
        };
        let settled = ContractUserModerationAction::DeleteSettledDocument {
            document_type_name: name("voucher"),
            document_id: id,
            reason: Default::default(),
        };
        let change = ContractUserModerationAction::ChangeDocumentFields {
            document_type_name: name("post"),
            document_id: id,
            fields: Default::default(),
            reason: Default::default(),
        };
        let restore = ContractUserModerationAction::RestoreDocument {
            document_type_name: name("post"),
            document: Default::default(),
        };
        let approve = ContractUserModerationAction::ApproveTeamAction { action_id: id };
        let unban = ContractUserModerationAction::Unban { identity_id: id };
        let cases = [
            (delete("post"), levels(0, 1)),
            (delete("voucher"), levels(0, 3)),
            (delete("unknown"), levels(0, 0)),
            (settled, levels(0, 3)),
            (change, levels(1, 1)),
            (restore, levels(4, 0)),
            (approve, levels(0, 3)),
            (unban, levels(0, 0)),
        ];
        for (action, expected) in cases {
            assert_eq!(levels_of_moderation(&shop, &action), expected, "{action:?}");
        }
    }

    #[test]
    fn should_count_what_a_document_refers_to() {
        let shop = shop();
        let of = |name: &str| {
            let document_type = shop.document_type_for_name(name).unwrap();
            lookups_of(document_type, 1_000, None).references
        };
        assert_eq!((of("post"), of("like"), of("order")), (0, 1, 1));

        let property = |position: u8, target: serde_json::Value| {
            json!({
                "type": "array", "byteArray": true, "minItems": 32, "maxItems": 32,
                "contentMediaType": "application/x.dash.dpp.identifier",
                "position": position, "refersTo": target,
            })
        };
        let elsewhere = json!({
            "type": "permanentDocument", "documentType": "post",
            "contractId": Identifier::from([9; 32]),
        });
        let content = json!({
            "$formatVersion": "1",
            "id": Identifier::from([1; 32]),
            "ownerId": Identifier::from([2; 32]),
            "version": 1,
            "documentSchemas": { "note": {
                "type": "object",
                "properties": {
                    "who": property(0, json!({ "type": "identity" })),
                    "contract": property(1, json!({ "type": "contract" })),
                    "post": property(2, elsewhere),
                },
                "additionalProperties": false,
            } },
        });
        let version = PlatformVersion::latest();
        let contract = DataContract::from_json(content, false, version).unwrap();
        let note = contract.document_type_for_name("note").unwrap();
        assert_eq!(lookups_of(note, 1_000, None).references, 3);
        let named = Identifier::from([9; 32]);
        assert_eq!(named_by_document_type(note), BTreeSet::from([named]));
        let who = Identifier::from([7; 32]);
        let other = Identifier::from([8; 32]);
        let data = BTreeMap::from([
            ("who".to_string(), Value::Identifier(who.to_buffer())),
            ("contract".to_string(), Value::Identifier(other.to_buffer())),
        ]);
        assert_eq!(named_by_values(note, &data), BTreeSet::from([other]));
        assert!(named_by_values(note, &BTreeMap::new()).is_empty());
    }

    #[test]
    fn should_count_what_decides_whether_a_name_is_contested() {
        let version = PlatformVersion::latest();
        let names = load_system_data_contract(SystemDataContract::DPNS, version).unwrap();
        let of_type = |name| steps_of_a_contest(names.document_type_for_name(name).unwrap());
        assert_eq!(of_type("preorder"), 0);
        let pattern = "^[a-zA-Z01-]{3,19}$";
        assert_eq!(of_type("domain"), steps_of_contest_pattern(pattern));
        // Each load compiles it.
        let load = |contract: &DataContract| load_of_so_many(contract, 0, &costs());
        let mut without = names.clone();
        let types = without.document_types_mut();
        types.remove("domain").unwrap();
        let domain = names.document_type_for_name("domain").unwrap();
        let properties = (domain.flattened_properties().len() + PROPERTIES_OF_A_TYPE) as u64;
        let compiled = part(
            steps_to_compile_contest_pattern(pattern).div_ceil(1_000),
            costs().pattern_steps,
        );
        assert!(compiled > 0);
        assert!(names.is_held_as_definitions());
        let types = part(properties, costs().contract_property_built);
        assert_eq!(load(&names) - load(&without), types + compiled);
    }

    /// One load of each contract is enough only as long as the cache holds all that an order loads. By its
    /// estimate the heaviest ones are those of types with one property: 21.5 kB for each type, which
    /// takes 9 microseconds to load.
    #[test]
    fn should_load_no_more_in_an_order_than_the_cache_holds() {
        let costs = costs();
        let kept = u64::from(costs.contracts_kept);
        let each = u64::from(costs.transition + costs.kilobyte) + kept;
        let loads = u64::from(costs.limit) / each * kept;
        assert!(loads / 9 * 21_500 <= DEFAULT_DATA_CONTRACTS_CACHE_MEMORY_BYTES);
    }

    #[test]
    fn should_count_the_epochs_that_evonodes_may_claim() {
        let claimed = |cycle, distribution_recipient| {
            let mut token =
                TokenConfiguration::V0(TokenConfigurationV0::default_most_restrictive());
            let distribution_type = RewardDistributionType::EpochBasedDistribution {
                interval: cycle,
                function: DistributionFunction::FixedAmount { amount: 1 },
            };
            let distribution = TokenPerpetualDistribution::V0(TokenPerpetualDistributionV0 {
                distribution_type,
                distribution_recipient,
            });
            let rules = token.distribution_rules_mut();
            rules.set_perpetual_distribution(Some(distribution));
            claimed_epochs(&token, 100)
        };
        let evonodes = TokenDistributionRecipient::EvonodesByParticipation;
        assert_eq!(claimed(1, evonodes), 100);
        assert_eq!(claimed(300, evonodes), 300);
        assert_eq!(claimed(300, TokenDistributionRecipient::ContractOwner), 0);
    }

    #[test]
    fn should_find_the_contracts_that_a_new_one_names() {
        let version = PlatformVersion::latest();
        let other = |id: u8| {
            json!({
                "type": "array", "byteArray": true, "minItems": 32, "maxItems": 32,
                "contentMediaType": "application/x.dash.dpp.identifier", "position": 0,
                "refersTo": {
                    "type": "permanentDocument", "documentType": "post",
                    "contractId": Identifier::from([id; 32]),
                },
            })
        };
        let note = |id| {
            json!({
                "type": "object",
                "properties": { "post": other(id) },
                "additionalProperties": false,
            })
        };
        let role_of = |id: u8| {
            json!({
                "$formatVersion": "0", "documentType": "member",
                "contractId": Identifier::from([id; 32]),
                "findBy": { "identityId": "$actorId" },
            })
        };
        let content = json!({
            "$formatVersion": "1",
            "id": Identifier::from([1; 32]),
            "ownerId": Identifier::from([2; 32]),
            "version": 1,
            "documentSchemas": { "one": note(8), "two": note(9), "three": note(9) },
            "config": {
                "$formatVersion": "3",
                "roles": { "member": role_of(9), "editor": role_of(10) },
            },
        });
        let contract = DataContract::from_json(content, false, version).unwrap();
        let carried = DataContractInSerializationFormat::try_from_data_contract_for_transition(
            &contract, version,
        );
        let named = named_by_contract(&carried.unwrap(), version);
        assert_eq!(
            named,
            [[8; 32], [9; 32], [10; 32]].map(Identifier::from).into()
        );
    }

    /// Voters see to it that all together seem to cost no more than the limit.
    #[test]
    fn should_never_run_more_than_an_order_and_one_long_transition() {
        let costs = costs();
        let (limit, longest) = (u64::from(costs.limit), u64::from(costs.longest));
        let mut random = StdRng::seed_from_u64(1);
        for _ in 0..10_000 {
            let mut room = empty_room();
            // What contracts add is known piece by piece, the largest of which takes so long.
            let piece = 30_000;
            let (mut left, mut ran, mut long, mut looked_at) = (limit, 0, 0, 0);
            let mut all = Vec::new();
            loop {
                let stated = random.gen_range(1..=limit / 4);
                if stated > left {
                    break;
                }
                left -= stated;
                let read = match random.gen_range(0..4) {
                    0 => random.gen_range(limit..=2 * longest),
                    1 => random.gen_range(0..=limit),
                    _ => 0,
                };
                let entry = room.enter(stated, |most| {
                    let total = read.min(most + piece);
                    looked_at += total;
                    Ok::<_, ()>(ReadCost {
                        total,
                        loaded: total,
                        ..Default::default()
                    })
                });
                if entry.unwrap() == Entry::LeftOut {
                    continue;
                }
                all.push((stated, read));
                match (RunCost {
                    stated,
                    read,
                    ..Default::default()
                })
                .is_long(&costs)
                {
                    true => {
                        ran += stated;
                        long += 1;
                    }
                    false => ran += stated + read,
                }
            }
            assert!(long <= 1 && ran <= limit);
            assert!(looked_at <= longest + limit + 2 * piece, "{looked_at}");

            // Whichever of these a block has, it runs all of them again.
            all.retain(|_| random.gen_bool(0.7));
            let mut room = empty_room();
            for (stated, read) in all {
                assert_eq!(room.enter(stated, |_| adds(read)), Ok(Entry::Runs));
            }
        }
    }

    /// Outside of its turn no long transition runs, whoever made the order, and the others do.
    #[test]
    fn should_run_a_long_transition_only_in_the_blocks_whose_turn_it_is() {
        let limit = u64::from(costs().limit);
        for height in 1..=2 * LONG_TURNS {
            let mut room = RunRoom::new(costs(), height, PlatformVersion::latest());
            let entry = match height == LONG_TURNS || height == 2 * LONG_TURNS {
                true => Entry::Runs,
                false => Entry::LeftOut,
            };
            assert_eq!(room.enter(1, |_| adds(limit)), Ok(entry), "{height}");
            assert_eq!(room.enter(1, |_| adds(1_000)), Ok(Entry::Runs));
        }
    }

    /// One that creates many trees which expire has only each fourth of these turns.
    #[test]
    fn should_run_what_creates_many_trees_only_in_fewer_blocks() {
        let version = PlatformVersion::latest();
        let limits = &version.system_limits;
        let few = u64::from(limits.max_expiring_trees_in_each_long_turn.unwrap());
        for height in 1..=2 * MANY_TREES_TURNS {
            for (trees, turns) in [(few, LONG_TURNS), (few + 1, MANY_TREES_TURNS)] {
                let mut room = RunRoom::new(costs(), height, version);
                let entry = match height.is_multiple_of(turns) {
                    true => Entry::Runs,
                    false => Entry::LeftOut,
                };
                let found = room.enter(1, |_| {
                    Ok::<_, ()>(ReadCost {
                        total: costs().limit.into(),
                        trees,
                        ..Default::default()
                    })
                });
                assert_eq!(found, Ok(entry), "{trees} at {height}");
            }
        }
    }

    /// Blocks remove what expires at least as fast as anybody can create it. Whoever changes one of these
    /// limits or costs has to see to that. It is an upper bound, as whatever creates such a tree counts at
    /// least the tree.
    #[test]
    fn should_remove_what_expires_as_fast_as_it_can_come() {
        let version = PlatformVersion::latest();
        let (costs, limits) = (costs(), &version.system_limits);
        let usual = (costs.limit - costs.transition) / costs.expiring_tree;
        let go = limits.max_time_range_ttl_drops_per_block.unwrap();
        assert!(usual <= go.into(), "{usual}");
        // Beside those, each long transition creates as many as it may in its turn.
        let few = u64::from(limits.max_expiring_trees_in_each_long_turn.unwrap());
        let others = MANY_TREES_TURNS / LONG_TURNS - 1;
        let come = MANY_TREES_TURNS * u64::from(usual) + most_trees(version) + others * few;
        let go =
            MANY_TREES_TURNS * u64::from(limits.max_time_range_ttl_drops_per_late_block.unwrap());
        assert!(come <= go, "{come}");
        assert_eq!((come, go), (15_920, 16_384));
    }

    /// The weight of each document that expires and has room in an order, and the least that it has counted
    /// in all of its transitions together. Moderators change or restore only what has counted so much.
    /// The draw of a value writes the levels of the indexes that have it, which count only the deletion. It
    /// takes a unit of work for each of these levels and for each entry, of ten levels at most, one for the
    /// value, one for the document and three for each eight levels of the other indexes.
    fn documents_that_expire() -> impl Iterator<Item = (u32, u32)> {
        let costs = costs();
        let limits = &PlatformVersion::latest().system_limits;
        let in_a_batch = u32::from(limits.max_transitions_in_documents_batch);
        let most_work = limits.max_random_draw_work_per_document.unwrap();
        let of = move |drawn: u32| {
            let all = (0..).map(move |others: u32| {
                let written = (others * costs.index_level_written).max(costs.batch_member);
                let weight = 1 + others + drawn;
                let deleted = weight * costs.expiring_weight + drawn * costs.expiring_drawn_level;
                let time = costs.transition / in_a_batch + written + deleted;
                let work = 2 + drawn + drawn.div_ceil(10) + (3 * others).div_ceil(8);
                (weight, time, if drawn == 0 { 0 } else { work })
            });
            let all =
                all.take_while(move |(_, time, work)| *time <= costs.limit && *work <= most_work);
            all.map(|(weight, time, _)| (weight, time))
        };
        (0..most_work).flat_map(of)
    }

    /// So do they delete documents that expire, whatever these are and in whatever order they go.
    ///
    /// It is an upper bound, as a block ends only before a document with which it would delete more than it
    /// may: so all blocks together delete less than all documents weigh, if those with which a block begins
    /// weigh twice. There is one of these to a block, so they may have a price, whatever that is, and an
    /// order brings no more than if all of its documents were those that are worth most for their time.
    #[test]
    fn should_delete_documents_as_fast_as_they_can_come_to_expire() {
        let limits = &PlatformVersion::latest().system_limits;
        let most = limits.max_document_expiration_weight_per_block;
        let in_a_batch = u32::from(limits.max_transitions_in_documents_batch);
        // A block also ends after so many documents, which then are worth as much as it may delete.
        let least = most.div_ceil(limits.max_document_expirations_per_block.into());
        let blocks = |price: u32| {
            let worth = |weight: u32| weight + weight.min(most).saturating_sub(price);
            let for_its_time = documents_that_expire()
                .map(|(weight, time)| f64::from(worth(weight).max(least)) / f64::from(time));
            let of_an_order = for_its_time.fold(0.0, f64::max) * f64::from(costs().limit);
            // The long transition in each turn brings at most a batch of what a block deletes, a large
            // document and small ones at worst, or one that has a block of its own and ends the one before.
            let small_ones = (least.max(2) - 2) * (in_a_batch - 1);
            let of_a_long_one = 2 * most - price + small_ones;
            let come = LONG_TURNS as f64 * of_an_order + f64::from(of_a_long_one);
            come / f64::from(most - price)
        };
        let blocks = (1..most).map(blocks).fold(f64::MAX, f64::min);
        assert!(blocks < LONG_TURNS as f64, "{blocks}");
        assert_eq!((100.0 * blocks).ceil(), 776.0);
    }

    #[test]
    fn should_leave_out_what_creates_too_many_trees() {
        let most = most_trees(PlatformVersion::latest());
        let room = || RunRoom::new(costs(), MANY_TREES_TURNS, PlatformVersion::latest());
        for (trees, entry) in [(most, Entry::Runs), (most + 1, Entry::LeftOut)] {
            for total in [0, u64::from(costs().limit)] {
                let found = room().enter(1, |_| {
                    Ok::<_, ()>(ReadCost {
                        total,
                        trees,
                        ..Default::default()
                    })
                });
                assert_eq!(found, Ok(entry), "{trees} in {total}");
            }
        }
    }

    #[test]
    fn should_leave_out_a_batch_whose_documents_expire_faster_than_they_can_go() {
        let most = most_weight(PlatformVersion::latest());
        for (weight, entry) in [(most, Entry::Runs), (most + 1, Entry::LeftOut)] {
            let found = empty_room().enter(1, |_| {
                Ok::<_, ()>(ReadCost {
                    weight,
                    ..Default::default()
                })
            });
            assert_eq!(found, Ok(entry), "{weight}");
        }
    }

    /// Whoever sees that there is no room any more reads no contract.
    #[test]
    fn should_not_ask_what_a_contract_adds_when_that_does_not_matter() {
        let costs = costs();
        let limit = u64::from(costs.limit);
        let mut room = empty_room();
        for _ in 0..2 {
            let entry = room.enter(1, |_| adds(limit / 2 - 1));
            assert_eq!(entry, Ok(Entry::Runs));
        }
        let asked = room.enter::<()>(1, |_| panic!("asked"));
        assert_eq!(asked, Ok(Entry::LeftOut));
    }

    /// What it takes to delete its documents counts for the order that creates them, and not for how long
    /// its own block takes.
    #[test]
    fn should_count_the_deletion_of_documents_in_the_order_that_creates_them() {
        let costs = costs();
        let (limit, longest) = (u64::from(costs.limit), u64::from(costs.longest));
        let mut room = RunRoom::new(costs, 1, PlatformVersion::latest());
        let writes = |later: u64| {
            move |_| {
                Ok::<_, ()>(ReadCost {
                    total: 1_000,
                    later,
                    ..Default::default()
                })
            }
        };
        let half = limit / 2 - 1_001;
        assert_eq!(room.enter(1, writes(half)), Ok(Entry::Runs));
        assert_eq!(room.last(), 1_001);
        assert_eq!(room.enter(1, writes(half + 1)), Ok(Entry::LeftOut));
        assert_eq!(room.enter(1, writes(half - 1)), Ok(Entry::Runs));
        // It makes a transition one of those that take long, but never too long.
        assert_eq!(room.enter(1, writes(limit)), Ok(Entry::LeftOut));
        assert_eq!(empty_room().enter(1, writes(2 * longest)), Ok(Entry::Runs));
    }

    /// A block goes on after one that it has no room for.
    #[test]
    fn should_count_no_more_of_what_stays_out_than_it_took_to_look() {
        let costs = costs();
        let limit = u64::from(costs.limit);
        let mut room = empty_room();
        for (read, loaded, entry) in [
            (limit, 0, Entry::Runs),
            (limit, 5_000, Entry::LeftOut),
            (limit / 2, 0, Entry::Runs),
            (limit / 2, 0, Entry::LeftOut),
            (limit / 2 - 5_100, 0, Entry::Runs),
            (1, 0, Entry::Runs),
            (100, 0, Entry::LeftOut),
        ] {
            let total = read;
            let found = room.enter(1, |_| {
                Ok::<_, ()>(ReadCost {
                    total,
                    loaded,
                    ..Default::default()
                })
            });
            assert_eq!(found, Ok(entry), "{read}");
        }
    }

    #[test]
    fn should_run_what_comes_alone_unless_all_would_wait_for_it() {
        let costs = costs();
        let (limit, longest) = (u64::from(costs.limit), u64::from(costs.longest));
        let runs = |stated, read| empty_room().enter(stated, |_| adds(read)) == Ok(Entry::Runs);
        assert!(runs(limit, 0) && runs(limit + 1, 0) && runs(1, limit) && runs(1, longest - 1));
        assert!(!runs(1, longest));
    }
}
