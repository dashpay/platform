use crate::error::Error;
use crate::execution::validation::state_transition::processor::identity_balance::StateTransitionIdentityBalanceValidationV0;
use crate::execution::validation::state_transition::processor::prefunded_specialized_balance::StateTransitionPrefundedSpecializedBalanceValidationV0;
use dpp::consensus::state::state_error::StateError;
use dpp::consensus::ConsensusError;
use dpp::data_contract::accessors::v0::DataContractV0Getters;
use dpp::data_contract::accessors::v1::DataContractV1Getters;
use dpp::data_contract::associated_token::token_configuration::accessors::v0::TokenConfigurationV0Getters;
use dpp::data_contract::associated_token::token_distribution_rules::accessors::v0::TokenDistributionRulesV0Getters;
use dpp::data_contract::associated_token::token_configuration::TokenConfiguration;
use dpp::data_contract::associated_token::token_distribution_key::TokenDistributionType;
use dpp::data_contract::associated_token::token_distribution_rules::accessors::v1::TokenDistributionRulesV1Getters;
use dpp::data_contract::associated_token::token_once_per_identity_distribution::accessors::v0::TokenOncePerIdentityDistributionV0Methods;
use dpp::data_contract::associated_token::token_perpetual_distribution::distribution_recipient::TokenDistributionRecipient;
use dpp::data_contract::associated_token::token_perpetual_distribution::methods::v0::TokenPerpetualDistributionV0Accessors;
use dpp::data_contract::associated_token::token_pre_programmed_distribution::accessors::v0::TokenPreProgrammedDistributionV0Methods;
use dpp::data_contract::change_control_rules::ChangeControlRules;
use dpp::fee::archive_fee::ArchiveBytes;
use dpp::fee::Credits;
use dpp::balances::credits::TokenAmount;
use dpp::group::action_taker::{ActionGoal, ActionTaker};
use dpp::identity::identity_nonce::MAX_MISSING_IDENTITY_REVISIONS;
use dpp::identity::state_transition::asset_lock_proof::AssetLockProof;
use dpp::identity::state_transition::OptionallyAssetLockProved;
use dpp::identity::identity_public_key::accessors::v1::IdentityPublicKeyGettersV1;
use dpp::identity::{KeyID, PartialIdentity};
use dpp::platform_value::Identifier;
use dpp::prelude::{IdentityNonce, TimestampMillis};
use dpp::state_transition::address_funding_from_asset_lock_transition::accessors::AddressFundingFromAssetLockTransitionAccessorsV0;
use dpp::state_transition::batch_transition::token_claim_to_pool_transition::v0::v0_methods::TokenClaimToPoolTransitionV0Methods;
use dpp::state_transition::batch_transition::token_claim_transition::v0::v0_methods::TokenClaimTransitionV0Methods;
use dpp::state_transition::contract_fee_claim_transition::accessors::ContractFeeClaimTransitionAccessorsV0;
use dpp::state_transition::contract_user_moderation_transition::accessors::ContractUserModerationTransitionAccessorsV0;
use dpp::state_transition::data_contract_create_transition::accessors::DataContractCreateTransitionAccessorsV0;
use dpp::state_transition::identity_credit_transfer_to_addresses_transition::accessors::IdentityCreditTransferToAddressesTransitionAccessorsV0;
use dpp::state_transition::identity_credit_transfer_transition::accessors::IdentityCreditTransferTransitionAccessorsV0;
use dpp::state_transition::identity_credit_withdrawal_transition::accessors::IdentityCreditWithdrawalTransitionAccessorsV0;
use dpp::state_transition::identity_key_limits_update_transition::accessors::IdentityKeyLimitsUpdateTransitionAccessorsV0;
use dpp::state_transition::shield_from_identity_transition::accessors::ShieldFromIdentityTransitionAccessorsV0;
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
use dpp::state_transition::batch_transition::batched_transition::document_transition::{DocumentTransition, DocumentTransitionV0Methods};
use dpp::state_transition::batch_transition::document_base_transition::v0::v0_methods::DocumentBaseTransitionV0Methods;
use dpp::state_transition::batch_transition::document_base_transition::v1::v1_methods::DocumentBaseTransitionV1Methods;
use dpp::data_contract::document_type::accessors::DocumentTypeV1Getters;
use dpp::state_transition::StateTransitionHasUserFeeIncrease;
use dpp::balances::credits::CREDITS_PER_DUFF;
use dpp::tokens::gas_fees_paid_by::GasFeesPaidBy;
use dpp::tokens::token_payment_info::v0::v0_accessors::TokenPaymentInfoAccessorsV0;
use dpp::voting::votes::emergency_switch_vote::EmergencySwitchVote;
use dpp::voting::votes::Vote;
use dpp::state_transition::batch_transition::document_base_transition::v2::v2_methods::DocumentBaseTransitionV2Methods;
use dpp::state_transition::public_key_in_creation::accessors::IdentityPublicKeyInCreationV0Getters;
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
use drive::drive::identity::key::fetch::{IdentityKeysRequest, KeyIDIdentityPublicKeyPairBTreeMap};
use drive::drive::Drive;
use drive::state_transition_action::batch::batched_transition::token_transition::token_direct_purchase_transition_action::required_direct_purchase_price;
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
const SECURITY: Credits = 1_000_000_000;

/// So many open transitions a signer may have then, whatever it owns: it loses nothing by a refusal
/// that nobody pays for. It is not one, since the ones left out can also be forgeries in its name.
const MOST_OPEN_WITH_CARE: u32 = 8;

/// The part of what a transition costs, one of so many, that has to be left over of a balance for the
/// proposer to be sure. A block can ask for a little more than `check_tx` found: it also bills what
/// it reads to judge the state.
const MARGIN: u64 = 64;

/// Who pays for a transition.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Payer {
    Identity([u8; 32]),
    /// What was paid in for the votes on a poll.
    Poll([u8; 32]),
    /// The budget of a key of an identity.
    Key([u8; 32], KeyID),
}

/// Who has a part in transitions that nobody might pay for.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Party {
    Signer([u8; 32]),
    Sponsor([u8; 32]),
    /// A contract by whose rules somebody without a name can fail, whom nobody can charge.
    Contract(Identifier),
}

/// An identity, and the contract for which it counts, if it does so for one.
type NonceHolder = (Identifier, Option<Identifier>);

/// How large a transition is, and what it costs.
#[derive(Debug, Clone, Copy)]
pub(super) struct Weight {
    pub(super) bytes: usize,
    /// What `check_tx` found that it costs, or zero if this node did not check it.
    pub(super) estimate: Credits,
}

/// What a transition takes, needs or changes.
#[derive(Debug, Default)]
struct Claims {
    /// What nobody else can use any more: nonces, outpoints and nullifiers.
    used: Vec<String>,
    /// The nonces of identities among them. Those of an identity at a contract count apart.
    nonces: Vec<(NonceHolder, IdentityNonce)>,
    /// Who signed it, if that is an identity which pays unless a sponsor does.
    signer: Option<[u8; 32]>,
    /// The key it is signed with, if that has a budget.
    budgeted_key: Option<KeyID>,
    /// Whether it is refused for sure: its key is no longer good then, or the sponsor that it insists
    /// on cannot pay.
    is_hopeless: bool,
    /// Whether somebody may have to pay who is not known to do so.
    is_doubtful: bool,
    /// What the signer pays at least, whoever pays the rest.
    principal: Credits,
    /// The part of the fee that a signer adds to be first, which no sponsor pays.
    increase: Credits,
    /// What contracts charge for the actions in it, if the signer pays.
    action_fees: Credits,
    /// The part of that which a sponsor owes. The owner of a contract does not pay itself.
    moderators_fees: Credits,
    /// What it costs to store the transition. Nobody knows yet what it stores, and one that stores
    /// what it holds costs at least this.
    storage: Credits,
    /// What `check_tx` found that it costs, or zero if this node did not check it.
    estimate: Credits,
    /// What the signer has to own to pay for a refusal, if a sponsor pays when all goes well.
    unsponsored: Option<Credits>,
    /// What others pay at least.
    paid_by_others: Vec<(Payer, Credits)>,
    /// The identities, contracts and tokens whose rules it goes by.
    needed: Vec<Identifier>,
    /// Those whose rules it changes.
    changed: Vec<Identifier>,
    /// Whether a shielded pool pays for it. Nobody does when it is refused: its proof is verified for
    /// nothing, and the same bytes can come again. The ledger looks at all that could be in its way.
    is_pooled: bool,
    /// The anchors that its proofs go by, with their pools.
    anchors: Vec<(Option<[u8; 32]>, [u8; 32])>,
    /// The tokens that it makes, or nothing for a number that its bytes do not tell.
    made: Vec<(Identifier, Option<TokenAmount>)>,
    /// The most that may ever be made of the token that it buys.
    supply_limit: Option<TokenAmount>,
}

impl Claims {
    fn take_pooled(&mut self, token: Option<Identifier>, anchor: [u8; 32]) {
        self.is_pooled = true;
        self.anchors
            .push((token.map(|token| token.to_buffer()), anchor));
    }

    /// The signer and the sponsors.
    fn parties(&self) -> BTreeSet<Party> {
        let sponsors = self
            .paid_by_others
            .iter()
            .filter_map(|(payer, _)| match payer {
                Payer::Identity(id) => Some(Party::Sponsor(*id)),
                Payer::Poll(_) | Payer::Key(..) => None,
            });
        let contracts = self.needed.iter().filter(|_| self.is_pooled);
        let contracts = contracts.map(|contract| Party::Contract(*contract));
        let signer = self.signer.map(Party::Signer);
        signer
            .into_iter()
            .chain(sponsors)
            .chain(contracts)
            .collect()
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

/// Whether all who are to pay for a transition can do so.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Cover {
    Sure,
    /// It is the first one of somebody who has too little by what the ledger counts.
    Unsure,
    Missing,
}

/// What a proposer finds about a transition.
#[derive(Debug)]
pub(super) enum Verdict {
    /// It can run after those before it, and somebody pays for it in any case.
    Funded(Booking),
    /// It can run after those before it, but nobody might pay for it.
    Doubtful(Booking),
    Refused,
}

/// What the transitions of orders do that have not run yet, as far as their bytes tell.
/// `check_tx` judges a transition by the last state, where nothing of that is to be seen. This is
/// no rule: a proposer that knows less wastes room in its own order.
pub(super) struct Ledger<'a> {
    drive: &'a Drive,
    platform_version: &'a PlatformVersion,
    used: BTreeSet<String>,
    /// The highest open nonce of each.
    nonces: BTreeMap<NonceHolder, IdentityNonce>,
    spent: BTreeMap<Payer, Credits>,
    changed: BTreeSet<Identifier>,
    left_out: BTreeMap<Party, u32>,
    unfunded: BTreeMap<Party, u32>,
    /// How many open transitions each signer has.
    open: BTreeMap<[u8; 32], u32>,
    balances: BTreeMap<Payer, Credits>,
    made: BTreeMap<Identifier, Option<TokenAmount>>,
    /// The time of the block that is ordered.
    time_ms: TimestampMillis,
    /// The last height that the transitions run at.
    until: u64,
    marks: Option<BlockMarks>,
}

impl<'a> Ledger<'a> {
    /// `height` is that of the last block in the state, and `time_ms` the time of the new order.
    pub(super) fn new(
        drive: &'a Drive,
        height: u64,
        time_ms: TimestampMillis,
        platform_version: &'a PlatformVersion,
    ) -> Self {
        Self {
            drive,
            platform_version,
            used: BTreeSet::new(),
            nonces: BTreeMap::new(),
            spent: BTreeMap::new(),
            changed: BTreeSet::new(),
            left_out: BTreeMap::new(),
            unfunded: BTreeMap::new(),
            open: BTreeMap::new(),
            balances: BTreeMap::new(),
            made: BTreeMap::new(),
            time_ms,
            until: height + BLOCK_SCHEDULE_LAG as u64 + SPARE_HEIGHTS,
            marks: None,
        }
    }

    /// Takes in a transition that was ordered and that nobody paid for. That counts against its
    /// signer, and against a sponsor only when the signer could not pay. A poll has no part in it:
    /// one voter could stop the votes of all others.
    pub(super) fn blame(
        &mut self,
        transition: &StateTransition,
        weight: Weight,
    ) -> Result<(), Error> {
        let claims = self.claims(transition, weight)?;
        let is_funded = match (claims.signer, claims.unsponsored) {
            (Some(signer), Some(amount)) => self.balance(Payer::Identity(signer))? >= amount,
            _ => true,
        };
        let parties = claims.parties().into_iter();
        for party in parties.filter(|party| !is_funded || !matches!(party, Party::Sponsor(_))) {
            *self.left_out.entry(party).or_default() += 1;
        }
        Ok(())
    }

    /// Takes in a transition that is ordered.
    pub(super) fn book(
        &mut self,
        transition: &StateTransition,
        weight: Weight,
    ) -> Result<(), Error> {
        let claims = self.claims(transition, weight)?;
        let (booking, _) = self.booking(claims)?;
        self.enter(booking);
        Ok(())
    }

    /// Whether a transition can run after those before it, and who pays for it.
    pub(super) fn judge(
        &mut self,
        transition: &StateTransition,
        weight: Weight,
    ) -> Result<Verdict, Error> {
        let claims = self.claims(transition, weight)?;
        let is_taken = claims.used.iter().any(|one| self.used.contains(one));
        let is_late = claims.nonces.iter().any(|(holder, nonce)| {
            let highest = self.nonces.get(holder).copied().unwrap_or_default();
            highest.saturating_sub(*nonce) >= MAX_MISSING_IDENTITY_REVISIONS
        });
        // Whoever goes by new rules waits until they are in the state.
        let is_changed = claims.needed.iter().any(|one| self.changed.contains(one));
        let is_crowded = claims.signer.is_some_and(|signer| {
            let open = self.open.get(&signer).copied().unwrap_or_default();
            open >= MOST_OPEN_WITH_CARE && self.is_blamed(Party::Signer(signer))
        });
        let is_excluded = is_taken || is_late || is_changed || is_crowded || claims.is_hopeless;
        if is_excluded || !self.has_supply(&claims)? || !self.has_anchors(&claims)? {
            return Ok(Verdict::Refused);
        }
        let signer = claims.signer.map(Party::Signer);
        let is_doubtful = claims.is_doubtful || signer.is_some_and(|signer| self.is_blamed(signer));
        let (booking, cover) = self.booking(claims)?;
        if cover == Cover::Missing {
            return Ok(Verdict::Refused);
        }
        if !booking.is_unfunded {
            return Ok(match cover == Cover::Sure && !is_doubtful {
                true => Verdict::Funded(booking),
                false => Verdict::Doubtful(booking),
            });
        }
        let is_full = |party: Party| {
            let most = match self.is_blamed(party) {
                true => MOST_UNFUNDED_WITH_CARE,
                false => MOST_UNFUNDED,
            };
            self.unfunded.get(&party).is_some_and(|open| *open >= most)
        };
        Ok(match !booking.claims.parties().into_iter().any(is_full) {
            true => Verdict::Doubtful(booking),
            false => Verdict::Refused,
        })
    }

    pub(super) fn enter(&mut self, booking: Booking) {
        if booking.is_unfunded {
            for party in booking.claims.parties() {
                *self.unfunded.entry(party).or_default() += 1;
            }
        }
        if let Some(signer) = booking.claims.signer {
            *self.open.entry(signer).or_default() += 1;
        }
        self.used.extend(booking.claims.used);
        for (holder, nonce) in booking.claims.nonces {
            let highest = self.nonces.entry(holder).or_default();
            *highest = nonce.max(*highest);
        }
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
    fn booking(&mut self, claims: Claims) -> Result<(Booking, Cover), Error> {
        let is_unknown = |token| self.made.get(token).is_some_and(Option::is_none);
        // Nobody knows how many tokens a claim makes, or what those who went wrong got wrong.
        let is_unsure = claims.is_pooled
            && (claims.made.iter().any(|(token, _)| is_unknown(token))
                || claims
                    .parties()
                    .into_iter()
                    .any(|party| self.is_blamed(party)));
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
            let gas = claims.estimate.max(claims.storage);
            let own = claims.principal.saturating_add(claims.action_fees);
            let own = own.saturating_add(gas);
            // What no sponsor pays.
            let rest = claims.principal.saturating_add(claims.increase);
            let amount = claims.unsponsored.map_or(own, |refusal| refusal.max(rest));
            let amount = amount.max(security);
            if claims.unsponsored.is_some() {
                let spent = self.spent.get(&payer).copied().unwrap_or_default();
                booking.is_unfunded = self.balance(payer)? < spent.saturating_add(amount);
            }
            booking.spent.push(match booking.is_unfunded {
                true => (payer, rest),
                false => (payer, amount),
            });
            if let Some(key) = claims.budgeted_key {
                let budget = match claims.unsponsored {
                    Some(_) => rest,
                    None => own,
                };
                booking.spent.push((Payer::Key(signer, key), budget));
            }
        }
        booking.claims = claims;
        let mut cover = Cover::Sure;
        for (payer, amount) in &booking.spent {
            let spent = self.spent.get(payer).copied().unwrap_or_default();
            let balance = self.balance(*payer)?;
            let total = spent.saturating_add(*amount);
            if balance >= total.saturating_add(amount / MARGIN) {
                continue;
            }
            // `check_tx` found that there is enough for one, maybe before the last block.
            if spent > 0 {
                return Ok((booking, Cover::Missing));
            }
            cover = Cover::Unsure;
        }
        Ok((booking, cover))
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
            Payer::Key(id, key) => {
                self.drive
                    .fetch_identity_key_remaining_budget(id, key, None, self.platform_version)
            }
        };
        let balance = balance?.unwrap_or_default();
        self.balances.insert(payer, balance);
        Ok(balance)
    }

    fn claims(&mut self, transition: &StateTransition, weight: Weight) -> Result<Claims, Error> {
        let mut claims = Claims {
            used: transition.unique_identifiers(),
            estimate: weight.estimate,
            ..Default::default()
        };
        if let Some(proof) = asset_lock(transition) {
            let outpoint = proof.create_identifier()?;
            claims.used.push(format!("lock-{outpoint}"));
        }
        for (address, (nonce, _)) in transition.inputs().into_iter().flatten() {
            claims.used.push(address.base64_string_with_nonce(*nonce));
        }
        claims.nonces = nonces(transition);
        for ((identity, contract), nonce) in &claims.nonces {
            let place = contract.map_or(String::new(), |contract| format!("{contract}"));
            claims
                .used
                .push(format!("nonce-{identity}-{place}-{nonce}"));
        }
        let storage = &self.platform_version.fee_version.storage;
        claims.storage = storage
            .storage_disk_usage_credit_per_byte
            .saturating_mul(weight.bytes as u64);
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
            if let Some(key) = transition.signature_public_key_id() {
                self.add_key(owner, key, &mut claims)?;
            }
        }
        // Somebody else can register a key of the other types too.
        let new_keys = new_keys(transition).iter();
        for key in new_keys.filter(|key| key.key_type().is_unique_key_type()) {
            claims
                .used
                .push(format!("key-{}", hex::encode(key.hash()?)));
        }
        // It is signed with one of its owner's keys.
        claims.needed.extend(owner);
        match transition {
            StateTransition::MasternodeVote(vote) => {
                if let Vote::EmergencySwitchVote(EmergencySwitchVote::V0(flip)) = vote.vote() {
                    let place = format!("switch-{:?}-{}", flip.switch, vote.pro_tx_hash());
                    claims.used.push(place);
                }
            }
            StateTransition::IdentityTopUp(_) => {
                // Its identity pays what the locked coins do not, whoever sent it.
                let locked = match asset_lock(transition) {
                    Some(AssetLockProof::Instant(proof)) => {
                        proof.output().map(|output| output.value)
                    }
                    _ => None,
                };
                let locked = match locked {
                    Some(duffs) => duffs.saturating_mul(CREDITS_PER_DUFF),
                    None => transition
                        .required_asset_lock_balance_for_processing_start(self.platform_version)?,
                };
                claims.is_doubtful = claims.estimate.max(claims.storage) > locked;
            }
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
                let targets = one.targets().into_iter();
                claims
                    .needed
                    .extend(targets.map(|target| target.data_contract_id));
            }
            _ => {}
        }
        Ok(claims)
    }

    /// Looks at the limits of the key that a transition is signed with.
    fn add_key(&self, owner: Identifier, id: KeyID, claims: &mut Claims) -> Result<(), Error> {
        let keys: KeyIDIdentityPublicKeyPairBTreeMap = self.drive.fetch_identity_keys(
            IdentityKeysRequest::new_specific_key_query(owner.as_bytes(), id),
            None,
            self.platform_version,
        )?;
        if let Some(key) = keys.get(&id) {
            claims.budgeted_key = key.total_budget().map(|_| id);
            claims.is_hopeless = key.expires_at().is_some_and(|end| self.time_ms >= end);
        }
        Ok(())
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

    /// What a member of a batch changes for others: the rules of its contract, and the tokens that
    /// it makes. `check_tx` does not look at whether its signer may do that, and strangers could keep
    /// everybody else out.
    fn effects(&self, member: &TokenTransition, signer: Identifier) -> Result<Effects, Error> {
        let mut effects = Effects::default();
        let Some(known) = self.contract(member.data_contract_id())? else {
            return Ok(effects);
        };
        let contract = &known.contract;
        let position = member.base().token_contract_position();
        let Ok(token) = contract.expected_token_configuration(position) else {
            return Ok(effects);
        };
        let (owner, group) = (contract.owner_id(), token.main_control_group());
        let taker = ActionTaker::SingleIdentity(signer);
        // Alone, or as one of a group.
        let goals = [
            ActionGoal::ActionCompletion,
            ActionGoal::ActionParticipation,
        ];
        let may = |rules: &ChangeControlRules| {
            goals
                .into_iter()
                .any(|goal| rules.can_make_change(&owner, group, contract.groups(), &taker, goal))
        };
        let distribution = token.distribution_rules();
        match member {
            TokenTransition::ConfigUpdate(update) => {
                let item = update.update_token_configuration_item();
                effects.changes_rules = goals.into_iter().any(|goal| {
                    token.can_apply_token_configuration_item(
                        item,
                        &owner,
                        group,
                        contract.groups(),
                        &taker,
                        goal,
                    )
                });
            }
            TokenTransition::EmergencyAction(_) => {
                effects.changes_rules = may(token.emergency_action_rules());
            }
            TokenTransition::Freeze(_) => effects.changes_rules = may(token.freeze_rules()),
            TokenTransition::Unfreeze(_) => effects.changes_rules = may(token.unfreeze_rules()),
            TokenTransition::SetPriceForDirectPurchase(_) => {
                effects.changes_rules = may(distribution.change_direct_purchase_pricing_rules());
            }
            TokenTransition::Mint(mint) => {
                let is_real = may(token.manual_minting_rules());
                effects.made = is_real.then(|| Some(mint.amount()));
            }
            TokenTransition::MintToPool(mint) => {
                let is_real = may(token.manual_minting_rules());
                effects.made = is_real.then(|| Some(mint.amount()));
            }
            TokenTransition::DirectPurchase(purchase) => {
                let (count, price) = (purchase.token_count(), purchase.total_agreed_price());
                let is_real = self.is_enough(member.token_id(), count, price)?;
                effects.made = is_real.then_some(Some(count));
            }
            TokenTransition::DirectPurchaseToPool(purchase) => {
                let (count, price) = (purchase.token_count(), purchase.total_agreed_price());
                let is_real = self.is_enough(member.token_id(), count, price)?;
                effects.made = is_real.then_some(Some(count));
            }
            TokenTransition::Claim(claim) => {
                effects.made = claimed(token, claim.distribution_type(), owner, signer);
            }
            TokenTransition::ClaimToPool(claim) => {
                effects.made = claimed(token, claim.distribution_type(), owner, signer);
            }
            _ => {}
        }
        Ok(effects)
    }

    /// Whether so many tokens are for sale at a price.
    fn is_enough(
        &self,
        token: Identifier,
        count: TokenAmount,
        price: Credits,
    ) -> Result<bool, Error> {
        let schedule = self.drive.fetch_token_direct_purchase_price(
            token.to_buffer(),
            None,
            self.platform_version,
        )?;
        Ok(schedule.is_some_and(|schedule| {
            required_direct_purchase_price(token, &schedule, count, price).is_ok()
        }))
    }

    fn add_batch(&mut self, batch: &BatchTransition, claims: &mut Claims) -> Result<(), Error> {
        for member in batch.transitions_iter() {
            let contract = member.data_contract_id();
            claims.needed.push(contract);
            let token = match member {
                BatchedTransitionRef::Token(token) => token,
                BatchedTransitionRef::Document(document) => {
                    if let Some(agreement) = document.base().action_fee_agreement() {
                        let fee = agreement.most()?;
                        let known = self.contract(contract)?;
                        let is_owner = known
                            .is_some_and(|known| known.contract.owner_id() == batch.owner_id());
                        let owed = match is_owner {
                            true => fee.moderators,
                            false => fee.moderators.saturating_add(fee.owner),
                        };
                        claims.action_fees = claims.action_fees.saturating_add(owed);
                        claims.moderators_fees =
                            claims.moderators_fees.saturating_add(fee.moderators);
                    }
                    continue;
                }
            };
            let price = match token {
                TokenTransition::DirectPurchase(purchase) => purchase.total_agreed_price(),
                TokenTransition::DirectPurchaseToPool(purchase) => purchase.total_agreed_price(),
                _ => 0,
            };
            claims.principal = claims.principal.saturating_add(price);
            // It succeeds only once.
            if claims_once(token) {
                claims
                    .used
                    .push(format!("claim-{}-{}", token.token_id(), batch.owner_id()));
            }
            let effects = self.effects(token, batch.owner_id())?;
            claims
                .changed
                .extend(effects.changes_rules.then_some(contract));
            let made = effects.made.map(|amount| (token.token_id(), amount));
            claims.made.extend(made);
        }
        let Some((sponsor, insists)) = self.sponsor(batch)? else {
            return Ok(());
        };
        let raise = u128::from(batch.user_fee_increase());
        let increase = u128::from(claims.estimate) * raise / (100 + raise);
        let increase = increase as Credits;
        let fee = batch.calculate_min_required_fee(self.platform_version)?;
        let fee = fee.max(claims.storage).max(claims.estimate - increase);
        let fee = fee.saturating_add(claims.moderators_fees);
        let payer = Payer::Identity(sponsor.to_buffer());
        // The signer pays for everything when the sponsor cannot.
        if self.balance(payer)? < fee {
            claims.is_hopeless |= insists;
            return Ok(());
        }
        let unsponsored =
            batch.validate_estimated_fee_with_shielded_compute(0, self.platform_version)?;
        claims.unsponsored = Some(required_balance(&unsponsored).max(claims.storage));
        claims.increase = increase;
        // Many strangers can ask the same owner to pay.
        claims.paid_by_others.push((payer, fee));
        Ok(())
    }

    /// Who pays for a batch in place of its signer, and whether it is refused when they cannot.
    /// This is what `resolve_gas_payer` finds once the batch runs.
    fn sponsor(&self, batch: &BatchTransition) -> Result<Option<(Identifier, bool)>, Error> {
        let mut sponsor = None;
        for member in batch.transitions_iter() {
            let BatchedTransitionRef::Document(document) = member else {
                return Ok(None);
            };
            let base = document.base();
            let Some(known) = self.contract(base.data_contract_id())? else {
                return Ok(None);
            };
            let kind = known
                .contract
                .document_type_optional_for_name(base.document_type_name());
            let cost = kind.and_then(|kind| match document {
                DocumentTransition::Create(_) => kind.document_creation_token_cost(),
                DocumentTransition::Replace(_) => kind.document_replacement_token_cost(),
                DocumentTransition::Delete(_) | DocumentTransition::IndexOnlyDelete(_) => {
                    kind.document_deletion_token_cost()
                }
                DocumentTransition::Transfer(_) => kind.document_transfer_token_cost(),
                DocumentTransition::UpdatePrice(_) => kind.document_update_price_token_cost(),
                DocumentTransition::Purchase(_) => kind.document_purchase_token_cost(),
                DocumentTransition::Erase(_) => None,
            });
            let offered = cost.map(|cost| cost.gas_fees_paid_by).unwrap_or_default();
            let requested = base.token_payment_info_ref().as_ref();
            let requested = requested.map(|info| info.gas_fees_paid_by());
            let insists = match GasFeesPaidBy::resolve(offered, requested.unwrap_or_default()) {
                None | Some(GasFeesPaidBy::DocumentOwner) => return Ok(None),
                Some(GasFeesPaidBy::PreferContractOwner) => false,
                Some(GasFeesPaidBy::ContractOwner) => true,
            };
            let owner = known.contract.owner_id();
            if owner == batch.owner_id() || sponsor.is_some_and(|(other, _)| other != owner) {
                return Ok(None);
            }
            sponsor = Some((
                owner,
                insists || sponsor.is_some_and(|(_, insists)| insists),
            ));
        }
        Ok(sponsor)
    }
}

/// What a member of a batch changes for others.
#[derive(Debug, Default)]
struct Effects {
    changes_rules: bool,
    /// The tokens that it makes, if it makes any, or nothing for a number that nobody knows yet.
    made: Option<Option<TokenAmount>>,
}

/// Whether an identity can claim something once and never again.
fn claims_once(member: &TokenTransition) -> bool {
    let distribution = match member {
        TokenTransition::Claim(claim) => claim.distribution_type(),
        TokenTransition::ClaimToPool(claim) => claim.distribution_type(),
        _ => return false,
    };
    distribution == TokenDistributionType::OncePerIdentity
}

/// The tokens that somebody may claim, if there are any for them.
fn claimed(
    token: &TokenConfiguration,
    distribution: TokenDistributionType,
    owner: Identifier,
    signer: Identifier,
) -> Option<Option<TokenAmount>> {
    let rules = token.distribution_rules();
    match distribution {
        TokenDistributionType::PreProgrammed => {
            let mut times = rules
                .pre_programmed_distribution()?
                .distributions()
                .values();
            times
                .any(|shares| shares.contains_key(&signer))
                .then_some(None)
        }
        TokenDistributionType::Perpetual => {
            let is_theirs = match rules.perpetual_distribution()?.distribution_recipient() {
                TokenDistributionRecipient::ContractOwner => signer == owner,
                TokenDistributionRecipient::Identity(id) => signer == id,
                TokenDistributionRecipient::EvonodesByParticipation => true,
            };
            is_theirs.then_some(None)
        }
        TokenDistributionType::OncePerIdentity => {
            Some(Some(rules.once_per_identity_distribution()?.amount()))
        }
    }
}

/// The locked coins that a transition spends.
fn asset_lock(transition: &StateTransition) -> Option<&AssetLockProof> {
    match transition {
        StateTransition::AddressFundingFromAssetLock(funding) => Some(funding.asset_lock_proof()),
        _ => transition.optional_asset_lock_proof(),
    }
}

/// The nonces of identities that a transition uses. One serves for all kinds of transitions.
fn nonces(transition: &StateTransition) -> Vec<(NonceHolder, IdentityNonce)> {
    let own = |identity, nonce| vec![((identity, None), nonce)];
    let at = |identity, contract, nonce| vec![((identity, Some(contract)), nonce)];
    match transition {
        StateTransition::DataContractCreate(one) => own(one.owner_id(), one.identity_nonce()),
        StateTransition::IdentityUpdate(one) => own(one.identity_id(), one.nonce()),
        StateTransition::IdentityKeyLimitsUpdate(one) => own(one.identity_id(), one.nonce()),
        StateTransition::IdentityCreditTransfer(one) => own(one.identity_id(), one.nonce()),
        StateTransition::IdentityCreditWithdrawal(one) => own(one.identity_id(), one.nonce()),
        StateTransition::IdentityCreditTransferToAddresses(one) => {
            own(one.identity_id(), one.nonce())
        }
        StateTransition::ShieldFromIdentity(one) => own(one.identity_id(), one.nonce()),
        StateTransition::MasternodeVote(one) => own(one.voter_identity_id(), one.nonce()),
        StateTransition::DataContractUpdate(one) => {
            let contract = one.data_contract();
            at(
                contract.owner_id(),
                contract.id(),
                one.identity_contract_nonce(),
            )
        }
        StateTransition::ContractUserModeration(one) => at(
            one.owner_id(),
            one.data_contract_id(),
            one.identity_contract_nonce(),
        ),
        StateTransition::ContractFeeClaim(one) => at(
            one.owner_id(),
            one.data_contract_id(),
            one.identity_contract_nonce(),
        ),
        StateTransition::Batch(batch) => {
            let members = batch.transitions_iter().map(|member| {
                let holder = (batch.owner_id(), Some(member.data_contract_id()));
                (holder, member.identity_contract_nonce())
            });
            members.collect()
        }
        _ => Vec::new(),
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
