use crate::error::Error;
use crate::execution::validation::state_transition::processor::identity_balance::StateTransitionIdentityBalanceValidationV0;
use crate::execution::validation::state_transition::processor::prefunded_specialized_balance::StateTransitionPrefundedSpecializedBalanceValidationV0;
use dpp::consensus::state::state_error::StateError;
use dpp::consensus::ConsensusError;
use dpp::data_contract::accessors::v0::DataContractV0Getters;
use dpp::data_contract::accessors::v1::DataContractV1Getters;
use dpp::data_contract::associated_token::token_configuration::accessors::v0::TokenConfigurationV0Getters;
use dpp::data_contract::associated_token::token_distribution_rules::accessors::v0::TokenDistributionRulesV0Getters;
use dpp::fee::archive_fee::ArchiveBytes;
use dpp::fee::Credits;
use dpp::balances::credits::TokenAmount;
use dpp::group::action_taker::{ActionGoal, ActionTaker};
use dpp::identity::PartialIdentity;
use dpp::platform_value::Identifier;
use dpp::state_transition::batch_transition::accessors::DocumentsBatchTransitionAccessorsV0;
use dpp::state_transition::batch_transition::batched_transition::token_transition::{
    TokenTransition, TokenTransitionV0Methods,
};
use dpp::state_transition::batch_transition::batched_transition::BatchedTransitionRef;
use dpp::state_transition::batch_transition::token_base_transition::v0::v0_methods::TokenBaseTransitionV0Methods;
use dpp::state_transition::batch_transition::token_config_update_transition::v0::v0_methods::TokenConfigUpdateTransitionV0Methods;
use dpp::state_transition::batch_transition::token_direct_purchase_to_pool_transition::v0::v0_methods::TokenDirectPurchaseToPoolTransitionV0Methods;
use dpp::state_transition::batch_transition::token_direct_purchase_transition::v0::v0_methods::TokenDirectPurchaseTransitionV0Methods;
use dpp::state_transition::batch_transition::token_mint_to_pool_transition::v0::v0_methods::TokenMintToPoolTransitionV0Methods;
use dpp::state_transition::batch_transition::token_mint_transition::v0::v0_methods::TokenMintTransitionV0Methods;
use dpp::state_transition::batch_transition::BatchTransition;
use dpp::state_transition::data_contract_update_transition::accessors::DataContractUpdateTransitionAccessorsV0;
use dpp::state_transition::identity_create_from_addresses_transition::accessors::IdentityCreateFromAddressesTransitionAccessorsV0;
use dpp::state_transition::identity_create_from_shielded_pool_transition::accessors::IdentityCreateFromShieldedPoolTransitionAccessorsV0;
use dpp::state_transition::identity_create_transition::accessors::IdentityCreateTransitionAccessorsV0;
use dpp::state_transition::identity_top_up_from_shielded_pool_transition::accessors::IdentityTopUpFromShieldedPoolTransitionAccessorsV0;
use dpp::state_transition::identity_update_transition::accessors::IdentityUpdateTransitionAccessorsV0;
use dpp::state_transition::masternode_vote_transition::accessors::MasternodeVoteTransitionAccessorsV0;
use dpp::state_transition::private_document_create_from_shielded_pool_transition::accessors::PrivateDocumentCreateFromShieldedPoolTransitionAccessorsV0;
use dpp::state_transition::public_key_in_creation::IdentityPublicKeyInCreation;
use dpp::state_transition::shielded_transfer_transition::accessors::ShieldedTransferTransitionAccessorsV0;
use dpp::state_transition::shielded_withdrawal_transition::accessors::ShieldedWithdrawalTransitionAccessorsV0;
use dpp::state_transition::token_purchase_from_shielded_pool_transition::accessors::TokenPurchaseFromShieldedPoolTransitionAccessorsV0;
use dpp::state_transition::token_shielded_transfer_with_shielded_fee_transition::accessors::TokenShieldedTransferWithShieldedFeeTransitionAccessorsV0;
use dpp::state_transition::token_unshield_with_shielded_fee_transition::accessors::TokenUnshieldWithShieldedFeeTransitionAccessorsV0;
use dpp::state_transition::unshield_transition::accessors::UnshieldTransitionAccessorsV0;
use dpp::state_transition::{
    StateTransition, StateTransitionEstimatedFeeValidation, StateTransitionOwned,
};
use dpp::validation::SimpleConsensusValidationResult;
use dpp::version::PlatformVersion;
use drive::drive::contract::DataContractFetchInfo;
use drive::drive::system::block_schedule::{BlockMarks, BLOCK_SCHEDULE_LAG};
use drive::drive::Drive;
use std::sync::Arc;
use std::collections::{BTreeMap, BTreeSet};

/// When the last blocks left out more transitions of somebody than this, a proposer is careful: they
/// cost everybody work that nobody paid for.
const MOST_LEFT_OUT: u32 = 3;

/// So many open transitions a sponsor may pay for whose signers could not pay for a refusal. When one
/// of them is refused, nobody pays, and a sponsor can be asked for many that exclude each other.
const MOST_UNFUNDED: u32 = 8;

/// The same after too many were left out. It is not zero, or any stranger could shut out a sponsor.
const MOST_UNFUNDED_WITH_CARE: u32 = 1;

/// The heights for which an anchor has to last longer than the blocks that are ordered: a block may
/// take its time, and orders go on meanwhile.
const SPARE_HEIGHTS: u64 = 8;

/// What a signer has to own for each of its open transitions after too many of them were left out.
/// It is more than nearly any transition costs, so the balance says how many of them can go wrong.
/// Whoever owns enough is not limited: the ones left out can also be forgeries in its name.
const SECURITY: Credits = 1_000_000_000;

/// Who pays for a transition.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Payer {
    Identity([u8; 32]),
    /// What was paid in for the votes on a poll.
    Poll([u8; 32]),
}

/// Who has a part in transitions that nobody might pay for.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Party {
    Signer([u8; 32]),
    Sponsor([u8; 32]),
    /// A contract by whose rules somebody without a name can fail, whom nobody can charge.
    Contract(Identifier),
}

/// How sure it is that a transition runs which a shielded pool pays for. Nobody pays when it is
/// refused: its proof is verified for nothing, and the same bytes can come again.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Pooled {
    /// The ledger sees all that could be in its way.
    Sure,
    /// It can be refused for something that the ledger does not see.
    Unsure,
}

/// What a transition takes, needs or changes.
#[derive(Debug, Default)]
struct Claims {
    /// What nobody else can use any more: nonces, outpoints and nullifiers.
    used: Vec<String>,
    /// Who signed it, if that is an identity which pays unless a sponsor does.
    signer: Option<[u8; 32]>,
    /// What the signer pays at least, whoever pays the rest.
    principal: Credits,
    /// What it costs to store the transition. Nobody knows yet what it stores, and one that stores
    /// what it holds costs at least this.
    storage: Credits,
    /// What the signer has to own to pay for a refusal, if a sponsor pays when all goes well.
    unsponsored: Option<Credits>,
    /// What others pay at least.
    paid_by_others: Vec<(Payer, Credits)>,
    /// The identities, contracts and tokens whose rules it goes by.
    needed: Vec<Identifier>,
    /// Those whose rules it changes.
    changed: Vec<Identifier>,
    /// Whether a shielded pool pays for it.
    pooled: Option<Pooled>,
    /// The anchors that its proofs go by, with their pools.
    anchors: Vec<(Option<[u8; 32]>, [u8; 32])>,
    /// The tokens that it makes, or nothing for a number that its bytes do not tell.
    made: Vec<(Identifier, Option<TokenAmount>)>,
    /// The most that may ever be made of the token that it buys.
    supply_limit: Option<TokenAmount>,
}

impl Claims {
    fn take_pooled(&mut self, token: Option<Identifier>, anchor: [u8; 32]) {
        self.pooled = Some(Pooled::Sure);
        self.anchors
            .push((token.map(|token| token.to_buffer()), anchor));
    }

    /// The signer and the sponsors.
    fn parties(&self) -> impl Iterator<Item = Party> + '_ {
        let sponsors = self
            .paid_by_others
            .iter()
            .filter_map(|(payer, _)| match payer {
                Payer::Identity(id) => Some(Party::Sponsor(*id)),
                Payer::Poll(_) => None,
            });
        let contracts = self.needed.iter().filter(|_| self.pooled.is_some());
        let contracts = contracts.map(|contract| Party::Contract(*contract));
        let signer = self.signer.map(Party::Signer);
        signer.into_iter().chain(sponsors).chain(contracts)
    }
}

/// What to enter in the ledger for a transition.
#[derive(Debug, Default)]
pub(super) struct Booking {
    claims: Claims,
    spent: Vec<(Payer, Credits)>,
    /// Whether nobody pays if it is refused.
    is_unfunded: bool,
}

/// What a proposer finds about a transition.
#[derive(Debug)]
pub(super) enum Verdict {
    /// It can run after those before it, and somebody pays for it in any case.
    Funded(Booking),
    /// It can run after those before it, but nobody pays if it is refused.
    Unfunded(Booking),
    Refused,
}

/// What the transitions of orders do that have not run yet, as far as their bytes tell.
/// `check_tx` judges a transition by the last state, where nothing of that is to be seen. This is
/// no rule: a proposer that knows less wastes room in its own order.
pub(super) struct Ledger<'a> {
    drive: &'a Drive,
    platform_version: &'a PlatformVersion,
    used: BTreeSet<String>,
    spent: BTreeMap<Payer, Credits>,
    changed: BTreeSet<Identifier>,
    left_out: BTreeMap<Party, u32>,
    unfunded: BTreeMap<Party, u32>,
    balances: BTreeMap<Payer, Credits>,
    made: BTreeMap<Identifier, Option<TokenAmount>>,
    /// The last height that the transitions run at.
    until: u64,
    marks: Option<BlockMarks>,
}

impl<'a> Ledger<'a> {
    /// `height` is that of the last block in the state.
    pub(super) fn new(
        drive: &'a Drive,
        height: u64,
        platform_version: &'a PlatformVersion,
    ) -> Self {
        Self {
            drive,
            platform_version,
            used: BTreeSet::new(),
            spent: BTreeMap::new(),
            changed: BTreeSet::new(),
            left_out: BTreeMap::new(),
            unfunded: BTreeMap::new(),
            balances: BTreeMap::new(),
            made: BTreeMap::new(),
            until: height + BLOCK_SCHEDULE_LAG as u64 + SPARE_HEIGHTS,
            marks: None,
        }
    }

    /// Takes in a transition that was ordered and that nobody paid for. That counts against its
    /// signer, and against a sponsor only when the signer could not pay. A poll has no part in it:
    /// one voter could stop the votes of all others.
    pub(super) fn blame(&mut self, transition: &StateTransition, size: usize) -> Result<(), Error> {
        let claims = self.claims(transition, size)?;
        let is_funded = match (claims.signer, claims.unsponsored) {
            (Some(signer), Some(amount)) => self.balance(Payer::Identity(signer))? >= amount,
            _ => true,
        };
        let parties = claims.parties();
        for party in parties.filter(|party| !is_funded || !matches!(party, Party::Sponsor(_))) {
            *self.left_out.entry(party).or_default() += 1;
        }
        Ok(())
    }

    /// Takes in a transition that is ordered.
    pub(super) fn book(&mut self, transition: &StateTransition, size: usize) -> Result<(), Error> {
        let claims = self.claims(transition, size)?;
        let (booking, _) = self.booking(claims)?;
        self.enter(booking);
        Ok(())
    }

    /// Whether a transition can run after those before it, and who pays for it.
    pub(super) fn judge(
        &mut self,
        transition: &StateTransition,
        size: usize,
    ) -> Result<Verdict, Error> {
        let claims = self.claims(transition, size)?;
        let is_taken = claims.used.iter().any(|one| self.used.contains(one));
        // Whoever goes by new rules waits until they are in the state.
        let is_changed = claims.needed.iter().any(|one| self.changed.contains(one));
        if is_taken || is_changed || !self.has_supply(&claims)? || !self.has_anchors(&claims)? {
            return Ok(Verdict::Refused);
        }
        let (booking, is_covered) = self.booking(claims)?;
        if !booking.is_unfunded {
            return Ok(match is_covered {
                true => Verdict::Funded(booking),
                false => Verdict::Refused,
            });
        }
        let is_full = |party: Party| {
            let most = match self.is_blamed(party) {
                true => MOST_UNFUNDED_WITH_CARE,
                false => MOST_UNFUNDED,
            };
            self.unfunded.get(&party).is_some_and(|open| *open >= most)
        };
        Ok(match is_covered && !booking.claims.parties().any(is_full) {
            true => Verdict::Unfunded(booking),
            false => Verdict::Refused,
        })
    }

    pub(super) fn enter(&mut self, booking: Booking) {
        if booking.is_unfunded {
            for party in booking.claims.parties() {
                *self.unfunded.entry(party).or_default() += 1;
            }
        }
        self.used.extend(booking.claims.used);
        self.changed.extend(booking.claims.changed);
        for (token, amount) in booking.claims.made {
            let made = self.made.entry(token).or_insert(Some(0));
            *made = made.zip(amount).map(|(made, own)| made.saturating_add(own));
        }
        for (payer, amount) in booking.spent {
            let spent = self.spent.entry(payer).or_default();
            *spent = spent.saturating_add(amount);
        }
    }

    fn is_blamed(&self, party: Party) -> bool {
        let left_out = self.left_out.get(&party);
        left_out.is_some_and(|count| *count > MOST_LEFT_OUT)
    }

    /// Whether there may still be as many tokens as a shielded pool pays for. Others pay when they
    /// ask for too many.
    fn has_supply(&self, claims: &Claims) -> Result<bool, Error> {
        let (Some(limit), Some((token, Some(own)))) = (claims.supply_limit, claims.made.first())
        else {
            return Ok(true);
        };
        let made = self.made.get(token).copied().flatten().unwrap_or_default();
        let supply =
            self.drive
                .fetch_token_total_supply(token.to_buffer(), None, self.platform_version)?;
        let after = supply.unwrap_or_default().saturating_add(made);
        Ok(after.saturating_add(*own) <= limit)
    }

    /// Whether the anchors of a transition that a shielded pool pays for are there until it runs.
    fn has_anchors(&mut self, claims: &Claims) -> Result<bool, Error> {
        if claims.anchors.is_empty() {
            return Ok(true);
        }
        if self.marks.is_none() {
            let marks = self.drive.fetch_block_marks(None, self.platform_version)?;
            self.marks = Some(marks.unwrap_or(BlockMarks::V0(Vec::new())));
        }
        let marks = self.marks.iter().next();
        let constants = &self.platform_version.drive_abci.validation_and_processing;
        let retained = constants.event_constants.shielded_anchor_retention_blocks;
        for (token, anchor) in &claims.anchors {
            let has_it = self.drive.has_pool_anchor_until(
                token.as_ref(),
                anchor,
                (self.until, retained),
                marks,
                self.platform_version,
            )?;
            if !has_it {
                return Ok(false);
            }
        }
        Ok(true)
    }

    /// What to enter for a transition, and whether all who pay can do so.
    fn booking(&mut self, claims: Claims) -> Result<(Booking, bool), Error> {
        let is_unknown = |token| self.made.get(token).is_some_and(Option::is_none);
        let is_unsure = match claims.pooled {
            None => false,
            Some(Pooled::Unsure) => true,
            Some(Pooled::Sure) => {
                claims.made.iter().any(|(token, _)| is_unknown(token))
                    || claims.parties().any(|party| self.is_blamed(party))
            }
        };
        let mut booking = Booking {
            spent: claims.paid_by_others.clone(),
            is_unfunded: is_unsure,
            ..Default::default()
        };
        if let Some(signer) = claims.signer {
            let payer = Payer::Identity(signer);
            let security = match self.is_blamed(Party::Signer(signer)) {
                true => SECURITY,
                false => 0,
            };
            let own = claims.principal.max(claims.storage);
            let amount = claims.unsponsored.unwrap_or(own).max(security);
            if claims.unsponsored.is_some() {
                let spent = self.spent.get(&payer).copied().unwrap_or_default();
                booking.is_unfunded = self.balance(payer)? < spent.saturating_add(amount);
            }
            booking.spent.push(match booking.is_unfunded {
                true => (payer, claims.principal),
                false => (payer, amount),
            });
        }
        booking.claims = claims;
        let mut is_covered = true;
        for (payer, amount) in &booking.spent {
            let spent = self.spent.get(payer).copied().unwrap_or_default();
            // `check_tx` looked at a single one.
            is_covered &= spent == 0 || self.balance(*payer)? >= spent.saturating_add(*amount);
        }
        Ok((booking, is_covered))
    }

    fn balance(&mut self, payer: Payer) -> Result<Credits, Error> {
        if let Some(balance) = self.balances.get(&payer) {
            return Ok(*balance);
        }
        let balance = match payer {
            Payer::Identity(id) => {
                self.drive
                    .fetch_identity_balance(id, None, self.platform_version)
            }
            Payer::Poll(id) => {
                self.drive
                    .fetch_prefunded_specialized_balance(id, None, self.platform_version)
            }
        };
        let balance = balance?.unwrap_or_default();
        self.balances.insert(payer, balance);
        Ok(balance)
    }

    fn claims(&mut self, transition: &StateTransition, size: usize) -> Result<Claims, Error> {
        let mut claims = Claims {
            used: transition.unique_identifiers(),
            ..Default::default()
        };
        let storage = &self.platform_version.fee_version.storage;
        claims.storage = storage
            .storage_disk_usage_credit_per_byte
            .saturating_mul(size as u64);
        let owner = transition.owner_id();
        if transition.uses_prefunded_specialized_balance_for_payment() {
            if let StateTransition::MasternodeVote(vote) = transition {
                let poll = vote.vote().vote_poll_unique_id(self.platform_version)?;
                let fees = &self.platform_version.fee_version.vote_resolution_fund_fees;
                claims.used.push(format!("{}-{poll}", vote.pro_tx_hash()));
                claims.paid_by_others.push((
                    Payer::Poll(poll.to_buffer()),
                    fees.contested_document_single_vote_cost,
                ));
            }
        } else if let Some(owner) = owner.filter(|_| !is_paid_by_asset_lock(transition)) {
            claims.signer = Some(owner.to_buffer());
            claims.principal = self.least_balance(transition, owner)?;
        }
        for key in new_keys(transition) {
            claims
                .used
                .push(format!("key-{}", hex::encode(key.hash()?)));
        }
        // It is signed with one of its owner's keys.
        claims.needed.extend(owner);
        match transition {
            StateTransition::IdentityUpdate(_) | StateTransition::IdentityKeyLimitsUpdate(_) => {
                claims.changed.extend(owner);
            }
            StateTransition::DataContractUpdate(update) => {
                let contract = update.data_contract();
                let is_owner = self
                    .contract(contract.id())?
                    .is_some_and(|known| known.contract.owner_id() == contract.owner_id());
                claims.changed.extend(is_owner.then_some(contract.id()));
            }
            StateTransition::Batch(batch) => self.add_batch(batch, &mut claims)?,
            StateTransition::ShieldedTransfer(one) => claims.take_pooled(None, one.anchor()),
            StateTransition::Unshield(one) => claims.take_pooled(None, one.anchor()),
            StateTransition::ShieldedWithdrawal(one) => claims.take_pooled(None, one.anchor()),
            StateTransition::IdentityCreateFromShieldedPool(one) => {
                claims.take_pooled(None, one.anchor());
            }
            StateTransition::IdentityTopUpFromShieldedPool(one) => {
                claims.take_pooled(None, one.anchor());
            }
            StateTransition::TokenShieldedTransferWithShieldedFee(one) => {
                claims.needed.push(one.data_contract_id());
                claims.take_pooled(Some(one.token_id()), one.token_anchor());
                claims.take_pooled(None, one.fee_anchor());
            }
            StateTransition::TokenUnshieldWithShieldedFee(one) => {
                claims.needed.push(one.data_contract_id());
                claims.take_pooled(Some(one.token_id()), one.token_anchor());
                claims.take_pooled(None, one.fee_anchor());
            }
            StateTransition::TokenPurchaseFromShieldedPool(one) => {
                claims.needed.push(one.data_contract_id());
                claims.take_pooled(None, one.fee_anchor());
                claims.made.push((one.token_id(), Some(one.token_count())));
                let position = one.token_contract_position();
                let limit = self.contract(one.data_contract_id())?.and_then(|known| {
                    let token = known.contract.expected_token_configuration(position).ok()?;
                    token.max_supply()
                });
                // The supply is kept in a signed number.
                let most = i64::MAX as TokenAmount;
                claims.supply_limit = Some(limit.unwrap_or(most).min(most));
            }
            StateTransition::PrivateDocumentCreateFromShieldedPool(one) => {
                claims.take_pooled(None, one.anchor());
                // Others can take the values that have to be unique.
                claims.pooled = Some(Pooled::Unsure);
                let targets = one.targets().into_iter();
                claims
                    .needed
                    .extend(targets.map(|target| target.data_contract_id));
            }
            _ => {}
        }
        Ok(claims)
    }

    /// The balance without which an identity cannot have a transition run.
    fn least_balance(
        &self,
        transition: &StateTransition,
        owner: Identifier,
    ) -> Result<Credits, Error> {
        let penniless = PartialIdentity {
            id: owner,
            loaded_public_keys: BTreeMap::new(),
            balance: Some(0),
            revision: None,
            not_found_public_keys: BTreeSet::new(),
        };
        let bytes = ArchiveBytes {
            tx_bytes: 0,
            declared_witness_bytes: 0,
        };
        let result = transition.validate_identity_minimum_balance_pre_check(
            &penniless,
            bytes,
            self.platform_version,
        )?;
        Ok(required_balance(&result))
    }

    fn contract(&self, id: Identifier) -> Result<Option<Arc<DataContractFetchInfo>>, Error> {
        Ok(self.drive.get_contract_with_fetch_info(
            id.to_buffer(),
            false,
            None,
            self.platform_version,
        )?)
    }

    /// Whether a member of a batch can change the rules of its contract. `check_tx` does not look
    /// at that, and strangers could keep everybody else out who goes by them.
    fn may_change_rules(
        &self,
        member: &TokenTransition,
        signer: Identifier,
    ) -> Result<bool, Error> {
        let changes_rules = matches!(
            member,
            TokenTransition::ConfigUpdate(_)
                | TokenTransition::EmergencyAction(_)
                | TokenTransition::Freeze(_)
                | TokenTransition::Unfreeze(_)
                | TokenTransition::SetPriceForDirectPurchase(_)
        );
        if !changes_rules {
            return Ok(false);
        }
        let Some(known) = self.contract(member.data_contract_id())? else {
            return Ok(false);
        };
        let contract = &known.contract;
        let position = member.base().token_contract_position();
        let Ok(token) = contract.expected_token_configuration(position) else {
            return Ok(false);
        };
        let (owner, group) = (contract.owner_id(), token.main_control_group());
        let signer = ActionTaker::SingleIdentity(signer);
        // Alone, or as one of a group.
        let mut goals = [
            ActionGoal::ActionCompletion,
            ActionGoal::ActionParticipation,
        ]
        .into_iter();
        let rules = match member {
            TokenTransition::ConfigUpdate(update) => {
                let item = update.update_token_configuration_item();
                return Ok(goals.any(|goal| {
                    token.can_apply_token_configuration_item(
                        item,
                        &owner,
                        group,
                        contract.groups(),
                        &signer,
                        goal,
                    )
                }));
            }
            TokenTransition::EmergencyAction(_) => token.emergency_action_rules(),
            TokenTransition::Freeze(_) => token.freeze_rules(),
            TokenTransition::Unfreeze(_) => token.unfreeze_rules(),
            _ => token
                .distribution_rules()
                .change_direct_purchase_pricing_rules(),
        };
        Ok(
            goals
                .any(|goal| rules.can_make_change(&owner, group, contract.groups(), &signer, goal)),
        )
    }

    fn add_batch(&mut self, batch: &BatchTransition, claims: &mut Claims) -> Result<(), Error> {
        for member in batch.transitions_iter() {
            let contract = member.data_contract_id();
            claims.needed.push(contract);
            let BatchedTransitionRef::Token(token) = member else {
                continue;
            };
            let is_change = self.may_change_rules(token, batch.owner_id())?;
            claims.changed.extend(is_change.then_some(contract));
            let made = match token {
                TokenTransition::Mint(mint) => Some(Some(mint.amount())),
                TokenTransition::MintToPool(mint) => Some(Some(mint.amount())),
                TokenTransition::DirectPurchase(purchase) => Some(Some(purchase.token_count())),
                TokenTransition::DirectPurchaseToPool(purchase) => {
                    Some(Some(purchase.token_count()))
                }
                TokenTransition::Claim(_) | TokenTransition::ClaimToPool(_) => Some(None),
                _ => None,
            };
            claims
                .made
                .extend(made.map(|amount| (token.token_id(), amount)));
        }
        if !batch.requests_gas_sponsorship() {
            return Ok(());
        }
        // Many strangers can ask the same owner to pay.
        let contracts: BTreeSet<_> = claims.needed.iter().copied().collect();
        let fee = batch.calculate_min_required_fee(self.platform_version)?;
        let fee = fee.max(claims.storage);
        let unsponsored =
            batch.validate_estimated_fee_with_shielded_compute(0, self.platform_version)?;
        claims.unsponsored = Some(required_balance(&unsponsored).max(claims.storage));
        for contract in contracts {
            let found = self.contract(contract)?;
            let sponsor = found.map(|found| found.contract.owner_id());
            let sponsor = sponsor.filter(|sponsor| *sponsor != batch.owner_id());
            let Some(sponsor) = sponsor.map(|sponsor| Payer::Identity(sponsor.to_buffer())) else {
                continue;
            };
            claims.paid_by_others.push((sponsor, fee));
        }
        Ok(())
    }
}

/// Whether the locked coins pay, also for a refusal.
fn is_paid_by_asset_lock(transition: &StateTransition) -> bool {
    matches!(
        transition,
        StateTransition::IdentityCreate(_) | StateTransition::IdentityTopUp(_)
    )
}

/// The keys that a transition registers, each of which an identity can have for itself.
fn new_keys(transition: &StateTransition) -> &[IdentityPublicKeyInCreation] {
    match transition {
        StateTransition::IdentityCreate(one) => one.public_keys(),
        StateTransition::IdentityCreateFromAddresses(one) => one.public_keys(),
        StateTransition::IdentityCreateFromShieldedPool(one) => one.public_keys(),
        StateTransition::IdentityUpdate(one) => one.public_keys_to_add(),
        _ => &[],
    }
}

/// The balance that is missing, when nothing else is wrong.
fn required_balance(result: &SimpleConsensusValidationResult) -> Credits {
    match result.errors.first() {
        Some(ConsensusError::StateError(StateError::IdentityInsufficientBalanceError(error))) => {
            error.required_balance()
        }
        _ => 0,
    }
}
