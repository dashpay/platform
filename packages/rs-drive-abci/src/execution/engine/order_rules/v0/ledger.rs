use crate::error::Error;
use crate::execution::engine::order_rules::bill::{Bill, Owed, Payer};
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
use dpp::fee::Credits;
use dpp::balances::credits::TokenAmount;
use dpp::group::action_taker::{ActionGoal, ActionTaker};
use dpp::identity::identity_nonce::{validate_identity_nonce_update, MAX_MISSING_IDENTITY_REVISIONS};
use dpp::identity::state_transition::asset_lock_proof::AssetLockProof;
use dpp::identity::state_transition::OptionallyAssetLockProved;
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
use dpp::voting::votes::emergency_switch_vote::EmergencySwitchVote;
use dpp::voting::votes::Vote;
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
use dpp::state_transition::{StateTransition, StateTransitionOwned};
use dpp::version::PlatformVersion;
use drive::drive::contract::DataContractFetchInfo;
use drive::drive::system::block_schedule::{BlockMarks, BLOCK_SCHEDULE_LAG};
use drive::drive::Drive;
use drive::state_transition_action::batch::batched_transition::token_transition::token_direct_purchase_transition_action::required_direct_purchase_price;
use std::sync::Arc;
use std::collections::{BTreeMap, BTreeSet};

/// The heights for which an anchor has to last longer than the blocks that are ordered: a block may
/// take its time, and orders go on meanwhile.
const SPARE_HEIGHTS: u64 = 12;

/// An identity, and the contract for which it counts, if it does so for one.
type NonceHolder = (Identifier, Option<Identifier>);

/// What a transition takes, needs or changes.
#[derive(Debug, Default)]
struct Claims {
    /// What nobody else can use any more: nonces, outpoints and nullifiers.
    used: Vec<String>,
    /// The nonces of identities among them. Those of an identity at a contract count apart.
    nonces: Vec<(NonceHolder, IdentityNonce)>,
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
}

/// What to enter in the ledger for a transition.
#[derive(Debug, Default)]
pub(super) struct Booking {
    claims: Claims,
    owed: Vec<Owed>,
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
    /// What each may have to pay for open transitions: what they ask for, and what they need.
    spent: BTreeMap<Payer, (Credits, Credits)>,
    changed: BTreeSet<Identifier>,
    /// Those with whose transitions something went wrong lately, though somebody was to pay for them:
    /// signers, and for what a shielded pool pays, the contracts that it goes by.
    blamed: BTreeSet<[u8; 32]>,
    /// Whoever may have to pay for an open transition of which this node has no bill.
    unknown: BTreeSet<[u8; 32]>,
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
            blamed: BTreeSet::new(),
            unknown: BTreeSet::new(),
            balances: BTreeMap::new(),
            made: BTreeMap::new(),
            time_ms,
            until: height + BLOCK_SCHEDULE_LAG as u64 + SPARE_HEIGHTS,
            marks: None,
        }
    }

    /// Takes in a transition that nobody paid for in the end, though this node had found that somebody
    /// would. Nobody looks at the signatures in an order, so one that never waited here can be a
    /// forgery, and is no fault of the one it names. Nor is one that cannot run any more: a proposer
    /// can order old ones of others again.
    pub(super) fn blame(&mut self, transition: &StateTransition) -> Result<(), Error> {
        let claims = self.claims(transition)?;
        if self.is_over(transition, &claims)? {
            return Ok(());
        }
        match claims.is_pooled {
            true => self
                .blamed
                .extend(claims.needed.iter().map(Identifier::to_buffer)),
            false => self.blamed.extend(signer(transition)),
        }
        Ok(())
    }

    /// Whether something went wrong lately with whoever stands behind a transition.
    pub(super) fn is_blamed(&mut self, transition: &StateTransition) -> Result<bool, Error> {
        let claims = self.claims(transition)?;
        Ok(self.is_one_blamed(transition, &claims))
    }

    fn is_one_blamed(&self, transition: &StateTransition, claims: &Claims) -> bool {
        match claims.is_pooled {
            true => {
                let mut needed = claims.needed.iter();
                needed.any(|one| self.blamed.contains(&one.to_buffer()))
            }
            false => signer(transition).is_some_and(|signer| self.blamed.contains(&signer)),
        }
    }

    /// Whether something that a transition can use only once is used.
    fn is_over(&self, transition: &StateTransition, claims: &Claims) -> Result<bool, Error> {
        let (drive, version) = (self.drive, self.platform_version);
        for ((identity, contract), nonce) in &claims.nonces {
            let identity = *identity;
            let last = match contract {
                Some(contract) => drive.fetch_identity_contract_nonce(
                    identity.to_buffer(),
                    contract.to_buffer(),
                    true,
                    None,
                    version,
                ),
                None => drive.fetch_identity_nonce(identity.to_buffer(), true, None, version),
            }?;
            let is_free = |last| validate_identity_nonce_update(last, *nonce, identity).is_valid();
            if last.is_some_and(|last| !is_free(last)) {
                return Ok(true);
            }
        }
        for (token, nullifier) in nullifiers(transition) {
            let mut operations = Vec::new();
            let is_spent = match token {
                None => drive.has_nullifier(&nullifier, None, &mut operations, version),
                Some(token) => drive.has_token_pool_nullifier(
                    token.as_bytes(),
                    &nullifier,
                    None,
                    &mut operations,
                    version,
                ),
            };
            if is_spent? {
                return Ok(true);
            }
        }
        Ok(false)
    }

    /// Takes in a transition that is ordered.
    pub(super) fn book(
        &mut self,
        transition: &StateTransition,
        bill: Option<&Bill>,
    ) -> Result<(), Error> {
        let claims = self.claims(transition)?;
        let owed = match bill {
            Some(bill) => {
                let can_pay = self.can_pay_for_a_refusal(bill)?;
                self.reserved(bill, can_pay)
            }
            None => {
                self.unknown.extend(signer(transition));
                if let StateTransition::MasternodeVote(vote) = transition {
                    let poll = vote.vote().vote_poll_unique_id(self.platform_version)?;
                    self.unknown.insert(poll.to_buffer());
                }
                for contract in &claims.needed {
                    let known = self.contract(*contract)?;
                    self.unknown
                        .extend(known.map(|known| known.contract.owner_id().to_buffer()));
                }
                Vec::new()
            }
        };
        self.enter(Booking { claims, owed });
        Ok(())
    }

    /// Takes in a transition that has run. Others that wait may not have been checked again since, so
    /// they still must not use what it used up.
    pub(super) fn book_run(&mut self, transition: &StateTransition) -> Result<(), Error> {
        let mut claims = self.claims(transition)?;
        claims.made.clear();
        self.enter(Booking {
            claims,
            owed: Vec::new(),
        });
        Ok(())
    }

    /// Whether a transition can run after those before it, and who pays for it.
    pub(super) fn judge(
        &mut self,
        transition: &StateTransition,
        bill: Option<&Bill>,
    ) -> Result<Verdict, Error> {
        let claims = self.claims(transition)?;
        let is_taken = claims.used.iter().any(|one| self.used.contains(one));
        let is_late = claims.nonces.iter().any(|(holder, nonce)| {
            let highest = self.nonces.get(holder).copied().unwrap_or_default();
            highest.saturating_sub(*nonce) >= MAX_MISSING_IDENTITY_REVISIONS
        });
        // Whoever goes by new rules waits until they are in the state.
        let is_changed = claims.needed.iter().any(|one| self.changed.contains(one));
        let expires_at = bill.and_then(|bill| bill.expires_at);
        let is_expired = expires_at.is_some_and(|end| self.time_ms >= end);
        if is_taken || is_late || is_changed || is_expired {
            return Ok(Verdict::Refused);
        }
        if !self.has_supply(&claims)? || !self.has_anchors(&claims)? {
            return Ok(Verdict::Refused);
        }
        let Some(bill) = bill else {
            let owed = Vec::new();
            return Ok(Verdict::Doubtful(Booking { claims, owed }));
        };
        let mut is_doubtful = bill.is_tight;
        for owed in &bill.owed {
            is_doubtful |= self.unknown.contains(&owed.payer.id());
            // `check_tx` found that there is enough for one, maybe before the last block.
            let (can_pay, can_surely_pay) = self.can_pay(owed)?;
            if !can_pay {
                return Ok(Verdict::Refused);
            }
            is_doubtful |= !can_surely_pay;
        }
        // Nobody knows how many tokens a claim makes, or what those who went wrong got wrong.
        let is_unknown = |token| self.made.get(token).is_some_and(Option::is_none);
        is_doubtful |= claims.is_pooled && claims.made.iter().any(|(token, _)| is_unknown(token));
        is_doubtful |= self.is_one_blamed(transition, &claims);
        let can_pay = self.can_pay_for_a_refusal(bill)?;
        let owed = self.reserved(bill, can_pay);
        let booking = Booking { claims, owed };
        Ok(match is_doubtful || !can_pay {
            true => Verdict::Doubtful(booking),
            false => Verdict::Funded(booking),
        })
    }

    pub(super) fn enter(&mut self, booking: Booking) {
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
        for owed in booking.owed {
            let (asked, needs) = self.spent.entry(owed.payer).or_default();
            *asked = asked.saturating_add(owed.asked);
            *needs = needs.saturating_add(owed.needs);
        }
    }

    /// Whether somebody has what is asked for beside all that it may have to pay before, and whether
    /// it has enough to be sure.
    fn can_pay(&mut self, owed: &Owed) -> Result<(bool, bool), Error> {
        let payer = owed.payer;
        let balance = match self.balances.get(&payer) {
            Some(balance) => *balance,
            None => {
                let balance = payer.balance(self.drive, self.platform_version)?;
                self.balances.insert(payer, balance);
                balance
            }
        };
        let (asked, needs) = self.spent.get(&payer).copied().unwrap_or_default();
        Ok((
            balance >= asked.saturating_add(owed.asked),
            balance >= needs.saturating_add(owed.needs),
        ))
    }

    fn can_pay_for_a_refusal(&mut self, bill: &Bill) -> Result<bool, Error> {
        for owed in &bill.refusal {
            if !self.can_pay(owed)?.1 {
                return Ok(false);
            }
        }
        Ok(true)
    }

    /// What to keep of each for a transition. Nothing is kept for a refusal that its signer
    /// cannot pay for.
    fn reserved(&self, bill: &Bill, can_pay_for_a_refusal: bool) -> Vec<Owed> {
        let refusal = bill.refusal.iter().filter(|_| can_pay_for_a_refusal);
        let mut reserved = bill.owed.clone();
        for owed in refusal {
            for own in reserved.iter_mut().filter(|own| own.payer == owed.payer) {
                own.needs = own.needs.max(owed.needs);
            }
        }
        reserved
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

    fn claims(&mut self, transition: &StateTransition) -> Result<Claims, Error> {
        let mut claims = Claims {
            used: transition.unique_identifiers(),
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
        let new_keys = new_keys(transition).iter();
        // A block reads the contract that a key is bound to, and bills it by its size.
        let bounds = new_keys.clone().filter_map(|key| key.contract_bounds());
        claims
            .needed
            .extend(bounds.map(|bounds| *bounds.identifier()));
        // Somebody else can register a key of the other types too.
        for key in new_keys.filter(|key| key.key_type().is_unique_key_type()) {
            claims
                .used
                .push(format!("key-{}", hex::encode(key.hash()?)));
        }
        // It is signed with one of its owner's keys.
        let owner = transition.owner_id();
        claims.needed.extend(owner);
        match transition {
            StateTransition::MasternodeVote(vote) => {
                let place = match vote.vote() {
                    Vote::EmergencySwitchVote(EmergencySwitchVote::V0(flip)) => {
                        format!("switch-{:?}", flip.switch)
                    }
                    vote => format!("{}", vote.vote_poll_unique_id(self.platform_version)?),
                };
                claims.used.push(format!("{place}-{}", vote.pro_tx_hash()));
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
                BatchedTransitionRef::Document(_) | BatchedTransitionRef::Share(_) => continue,
            };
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
        Ok(())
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

/// The identity that signed a transition.
pub(super) fn signer(transition: &StateTransition) -> Option<[u8; 32]> {
    // Anybody can top up an identity.
    let signer = transition
        .signature_public_key_id()
        .and_then(|_| transition.owner_id());
    signer.map(|signer| signer.to_buffer())
}

/// What a transition uses up of the pools, of credits or of a token, where it goes by a contract.
fn nullifiers(transition: &StateTransition) -> Vec<(Option<Identifier>, [u8; 32])> {
    let (token, of_token, of_credits) = match transition {
        StateTransition::TokenShieldedTransferWithShieldedFee(one) => (
            Some(one.token_id()),
            one.token_nullifiers(),
            one.fee_nullifiers(),
        ),
        StateTransition::TokenUnshieldWithShieldedFee(one) => (
            Some(one.token_id()),
            one.token_nullifiers(),
            one.fee_nullifiers(),
        ),
        StateTransition::TokenPurchaseFromShieldedPool(one) => (
            Some(one.token_id()),
            one.token_nullifiers(),
            one.fee_nullifiers(),
        ),
        StateTransition::PrivateDocumentCreateFromShieldedPool(one) => {
            (None, Vec::new(), one.nullifiers())
        }
        StateTransition::IdentityCreateFromShieldedPool(one) => {
            (None, Vec::new(), one.nullifiers())
        }
        _ => return Vec::new(),
    };
    let of_token = of_token.into_iter().map(|one| (token, one));
    of_token
        .chain(of_credits.into_iter().map(|one| (None, one)))
        .collect()
}

/// The keys that a transition registers, each of which an identity can have for itself.
pub(in crate::execution::engine::order_rules) fn new_keys(
    transition: &StateTransition,
) -> &[IdentityPublicKeyInCreation] {
    match transition {
        StateTransition::IdentityCreate(one) => one.public_keys(),
        StateTransition::IdentityCreateFromAddresses(one) => one.public_keys(),
        StateTransition::IdentityCreateFromShieldedPool(one) => one.public_keys(),
        StateTransition::IdentityUpdate(one) => one.public_keys_to_add(),
        _ => &[],
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Blocks can stand still for some seconds while a proposer is away.
    #[test]
    fn should_order_nothing_whose_anchor_ends_within_seconds() {
        let ordering = PlatformVersion::latest().consensus.ordering;
        let interval = u64::from(ordering.expect("orders").block_interval_ms);
        assert!(SPARE_HEIGHTS * interval >= 3_600);
    }
}
