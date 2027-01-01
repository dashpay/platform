//! What a transition can cost, and whom. `check_tx` works that out as a block does, and it is kept
//! until the transition is ordered and has run. So whoever makes an order has to find out nothing
//! about fees again.

use crate::error::Error;
use crate::execution::types::execution_event::ExecutionEvent;
use crate::execution::validation::state_transition::processor::identity_balance::StateTransitionIdentityBalanceValidationV0;
use dpp::address_funds::fee_strategy::deduct_fee_from_inputs_and_outputs::deduct_fee_from_outputs_or_remaining_balance_of_inputs;
use dpp::consensus::state::state_error::StateError;
use dpp::consensus::ConsensusError;
use dpp::fee::archive_fee::ArchiveBytes;
use dpp::fee::fee_result::FeeResult;
use dpp::fee::Credits;
use dpp::identity::identity_public_key::accessors::v1::IdentityPublicKeyGettersV1;
use dpp::identity::{KeyID, PartialIdentity};
use dpp::platform_value::Identifier;
use dpp::prelude::{TimestampMillis, UserFeeIncrease};
use dpp::state_transition::batch_transition::accessors::DocumentsBatchTransitionAccessorsV0;
use dpp::state_transition::batch_transition::batched_transition::share_transition::ShareTransition;
use dpp::state_transition::batch_transition::batched_transition::BatchedTransitionRef;
use dpp::state_transition::batch_transition::share_purchase_transition::v0::v0_methods::SharePurchaseTransitionV0Methods;
use dpp::state_transition::contract_user_moderation_transition::accessors::ContractUserModerationTransitionAccessorsV0;
use dpp::state_transition::contract_user_moderation_transition::ContractUserModerationAction;
use dpp::state_transition::masternode_vote_transition::accessors::MasternodeVoteTransitionAccessorsV0;
use dpp::state_transition::StateTransition;
use dpp::version::PlatformVersion;
use drive::drive::identity::key::fetch::{IdentityKeysRequest, KeyIDIdentityPublicKeyPairBTreeMap};
use drive::drive::Drive;
use drive::state_transition_action::batch::action_fees_total;
use drive::state_transition_action::batch::batched_transition::share_transition::ShareTransitionAction;
use drive::state_transition_action::batch::batched_transition::BatchedTransitionAction;
use drive::state_transition_action::batch::batched_transition::share_transition::share_purchase_transition_action::v0::SharePurchaseTransitionActionAccessorsV0;
use drive::state_transition_action::StateTransitionAction;
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::mem;
use std::sync::{Arc, Mutex, PoisonError};

/// How many times its fee somebody has to have to pay for sure. A block also bills what it reads to
/// judge the state, and what others changed meanwhile. Whoever has less than that is not refused, but
/// waits behind the others.
const TIMES: u64 = 2;
/// What it has to have on top of that, for the small fees.
const SPARE: Credits = 12_000_000;

/// What it may cost to delete a document, in queries. The most that was measured is seven.
const WRITES_OF_A_DELETION: u64 = 20;

/// How many bills to keep, twice. It is far more than transitions wait. Those that wait are checked
/// again after each block, so nobody can push their bills out.
const MOST_BILLS: usize = 16_384;

/// Who pays for a transition.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(super) enum Payer {
    Identity([u8; 32]),
    /// What was paid in for the votes on a poll.
    Poll([u8; 32]),
    /// The budget of a key of an identity.
    Key([u8; 32], KeyID),
}

impl Payer {
    pub(super) fn id(&self) -> [u8; 32] {
        match self {
            Self::Identity(id) | Self::Poll(id) | Self::Key(id, _) => *id,
        }
    }

    pub(super) fn balance(
        &self,
        drive: &Drive,
        platform_version: &PlatformVersion,
    ) -> Result<Credits, Error> {
        let balance = match *self {
            Self::Identity(id) => drive.fetch_identity_balance(id, None, platform_version),
            Self::Poll(id) => drive.fetch_prefunded_specialized_balance(id, None, platform_version),
            Self::Key(id, key) => {
                drive.fetch_identity_key_remaining_budget(id, key, None, platform_version)
            }
        };
        Ok(balance?.unwrap_or_default())
    }
}

/// What somebody can have to pay for a transition.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Owed {
    pub(super) payer: Payer,
    /// What `check_tx` asks for. With less, a block refuses it.
    pub(super) asked: Credits,
    /// What it has to have to pay for sure. It can be less than what is asked, since some of that is
    /// only to be there.
    pub(super) needs: Credits,
}

/// What one payer of a batch may have to pay by the estimates.
#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct Charge {
    /// All of it, without what a signer adds to be first.
    pub(crate) total: Credits,
    /// The part that depends on what a block does.
    pub(crate) metered: Credits,
}

/// What `check_tx` found that a batch of several items may cost.
#[derive(Debug, Clone)]
pub(crate) struct BatchCharges {
    pub(crate) signer: Identifier,
    /// What `check_tx` asks for of the signer, whether all goes well or an item is refused.
    pub(crate) asked: Credits,
    /// The same of the budget of its key.
    pub(crate) budget: Credits,
    /// What it takes to check the batch as a whole.
    pub(crate) overhead: Credits,
    pub(crate) own: Charge,
    pub(crate) sponsors: Vec<(Identifier, Charge)>,
    pub(crate) increase: UserFeeIncrease,
}

/// What a transition can cost, and whom.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Bill {
    pub(super) owed: Vec<Owed>,
    /// What a refusal can cost its signer, and the key of that, where a sponsor pays when all goes
    /// well.
    pub(super) refusal: Vec<Owed>,
    /// Whether what is paid in with it might be too little.
    pub(super) is_tight: bool,
    /// From when on its key signs nothing any more.
    pub(super) expires_at: Option<TimestampMillis>,
    /// Whether it takes nearly all the time that an order may, or more.
    pub(crate) is_long: bool,
    /// Whether it also creates so many trees that expire that it runs in fewer blocks than others.
    pub(crate) has_many_trees: bool,
}

impl Bill {
    /// `estimate` is what fee validation makes of the event, and `reads` a bound on what a block may
    /// bill for reading the state on top of it.
    pub(in crate::execution) fn new(
        drive: &Drive,
        transition: &StateTransition,
        event: &ExecutionEvent,
        estimate: &FeeResult,
        reads: Credits,
        platform_version: &PlatformVersion,
    ) -> Result<Self, Error> {
        let total = estimate.total_base_fee();
        let reads = reads.saturating_add(carrying_out(transition, platform_version));
        // What a payer needs beyond a fee, and how much of that the signer adds to be first.
        let cushion = |fixed: Credits, increase: UserFeeIncrease| {
            let metered = estimate.processing_fee.saturating_sub(fixed);
            let bid = part_of_increase(metered, increase);
            let fee = total.saturating_sub(fixed).saturating_sub(bid);
            let spare = fee
                .saturating_mul(TIMES - 1)
                .saturating_add(SPARE)
                .saturating_add(reads);
            (spare, bid, raised(spare, increase) - spare)
        };
        // The credits that are used up with a transition. Nothing else can have taken of them, but
        // the fee can rise while it waits.
        let paid_in = |amount: Credits, fixed: Credits, increase: UserFeeIncrease| {
            let (spare, _, raise) = cushion(fixed, increase);
            let needs = total.saturating_add(spare).saturating_add(raise);
            Self {
                is_tight: needs > amount,
                ..Self::default()
            }
        };
        Ok(match event {
            ExecutionEvent::Paid {
                identity,
                removed_balance,
                additional_fixed_fee_cost,
                user_fee_increase,
                gas_sponsor,
                action_fees,
                ..
            } => {
                let fixed = additional_fixed_fee_cost.unwrap_or_default();
                let (spare, increase, raise) = cushion(fixed, *user_fee_increase);
                // What the signer adds to be first, which no sponsor pays.
                let bid = increase.saturating_add(raise);
                let gas = total.saturating_add(spare).saturating_add(raise);
                let principal = removed_balance.unwrap_or_default();
                let rise = agreed_for_shares(transition).saturating_sub(principal);

                let mut sponsor = None;
                if let Some(one) = gas_sponsor {
                    let fees = action_fees_total(&one.identity_id, action_fees)?;
                    // As fee validation decides it.
                    if one.covers(total.saturating_sub(increase).saturating_add(fees)) {
                        sponsor = Some((one.identity_id, fees));
                    }
                }
                let id = identity.id;
                let (own, of_key) = match sponsor {
                    Some(_) => {
                        let own = principal.saturating_add(bid);
                        (own, own)
                    }
                    None => {
                        let own = principal.saturating_add(action_fees_total(&id, action_fees)?);
                        // The metered part may take a key over its budget.
                        let rest = estimate
                            .storage_fee
                            .saturating_add(estimate.archive_fee)
                            .saturating_add(fixed)
                            .saturating_add(bid);
                        (own.saturating_add(gas), own.saturating_add(rest))
                    }
                };
                let signer = Payer::Identity(id.to_buffer());
                let least = least_balance(transition, id, platform_version)?;
                let key = signing_key(drive, transition, id, platform_version)?;
                // Neither of these is in what `check_tx` found.
                let surplus = match sponsor {
                    Some(_) => raise,
                    None => spare.saturating_add(raise),
                };
                let mut owed = vec![Owed {
                    payer: signer,
                    asked: own.saturating_sub(surplus).max(least),
                    needs: own.saturating_add(rise),
                }];
                if let Some(id) = key.budgeted {
                    owed.push(Owed {
                        payer: Payer::Key(signer.id(), id),
                        asked: of_key.saturating_sub(raise),
                        needs: of_key.saturating_add(rise),
                    });
                }
                // The metered part may take a key over its budget here too.
                let refusal = owed.iter().filter(|_| sponsor.is_some()).map(|own| Owed {
                    payer: own.payer,
                    asked: 0,
                    needs: match own.payer {
                        Payer::Key(..) => estimate
                            .storage_fee
                            .saturating_add(estimate.archive_fee)
                            .saturating_add(bid),
                        _ => gas,
                    },
                });
                let refusal = refusal.collect();
                owed.extend(sponsor.map(|(id, fees)| {
                    let amount = gas.saturating_sub(bid).saturating_add(fees);
                    Owed {
                        payer: Payer::Identity(id.to_buffer()),
                        asked: amount.saturating_sub(spare),
                        needs: amount,
                    }
                }));
                Self {
                    refusal,
                    is_tight: false,
                    expires_at: key.expires_at,
                    is_long: false,
                    has_many_trees: false,
                    owed,
                }
            }
            ExecutionEvent::PaidFixedCost {
                fees_to_add_to_pool,
                ..
            } => {
                let mut bill = Self::default();
                if let StateTransition::MasternodeVote(vote) = transition {
                    let poll = vote.vote().vote_poll_unique_id(platform_version)?;
                    bill.owed.push(Owed {
                        payer: Payer::Poll(poll.to_buffer()),
                        asked: *fees_to_add_to_pool,
                        needs: *fees_to_add_to_pool,
                    });
                }
                bill
            }
            ExecutionEvent::PaidFromAssetLock {
                identity,
                added_balance,
                user_fee_increase,
                ..
            } => {
                // The balance of a new identity is all that was paid in for it.
                let is_new = *added_balance == 0;
                let amount = match is_new {
                    true => identity.balance.unwrap_or_default(),
                    false => *added_balance,
                };
                let mut bill = paid_in(amount, 0, *user_fee_increase);
                // An identity pays what the locked coins do not, whoever tops it up.
                if bill.is_tight && !is_new {
                    let (spare, _, raise) = cushion(0, *user_fee_increase);
                    let needs = total.saturating_add(spare).saturating_add(raise);
                    bill.owed.push(Owed {
                        payer: Payer::Identity(identity.id.to_buffer()),
                        asked: total.saturating_sub(amount),
                        needs: needs.saturating_sub(amount),
                    });
                }
                bill
            }
            ExecutionEvent::PaidFromAddressInputs {
                input_current_balances,
                added_to_balance_outputs,
                fee_strategy,
                additional_fixed_fee_cost,
                user_fee_increase,
                ..
            } => {
                let fixed = additional_fixed_fee_cost.unwrap_or_default();
                let (spare, _, raise) = cushion(fixed, *user_fee_increase);
                // As fee validation decides it.
                let deduction = deduct_fee_from_outputs_or_remaining_balance_of_inputs(
                    input_current_balances.clone(),
                    added_to_balance_outputs.clone(),
                    fee_strategy,
                    total.saturating_add(spare).saturating_add(raise),
                    platform_version,
                )?;
                Self {
                    is_tight: !deduction.fee_fully_covered,
                    ..Self::default()
                }
            }
            ExecutionEvent::PaidFromShieldedPoolToNewIdentity {
                denomination,
                additional_fixed_fee_cost,
                ..
            } => paid_in(
                *denomination,
                additional_fixed_fee_cost.unwrap_or_default(),
                0,
            ),
            // The bytes of these tell the whole fee.
            ExecutionEvent::PaidFromShieldedPool { .. }
            | ExecutionEvent::PaidFromAssetLockWithoutIdentity { .. }
            | ExecutionEvent::PaidFromAssetLockToPool { .. }
            | ExecutionEvent::Free { .. } => Self::default(),
        })
    }

    /// The same for a batch of several items, which may have several sponsors. Its signer has to hold
    /// what a refusal costs, however much sponsors pay when all goes well. `shares` is what the shares
    /// that it buys cost by the offers of now.
    pub(in crate::execution) fn of_batch(
        drive: &Drive,
        transition: &StateTransition,
        charges: BatchCharges,
        shares: Credits,
        reads: Credits,
        platform_version: &PlatformVersion,
    ) -> Result<Self, Error> {
        let spare = |metered: Credits| {
            metered
                .saturating_add(charges.overhead)
                .saturating_mul(TIMES - 1)
                .saturating_add(SPARE)
                .saturating_add(reads)
        };
        let sponsored = charges.sponsors.iter().map(|(_, charge)| charge.metered);
        let metered = sponsored.fold(charges.own.metered, u64::saturating_add);
        let raised = raised(spare(metered), charges.increase);
        let raise = raised.saturating_sub(spare(metered));
        let rise = agreed_for_shares(transition).saturating_sub(shares);
        let least = least_balance(transition, charges.signer, platform_version)?;
        let key = signing_key(drive, transition, charges.signer, platform_version)?;
        let signer = Payer::Identity(charges.signer.to_buffer());
        let own = Owed {
            payer: signer,
            asked: charges.asked.max(least),
            needs: charges
                .asked
                .max(least)
                .saturating_add(raised)
                .saturating_add(rise),
        };
        let mut owed = vec![own];
        owed.extend(key.budgeted.map(|id| Owed {
            payer: Payer::Key(signer.id(), id),
            asked: charges.budget,
            needs: charges.budget.saturating_add(raise).saturating_add(rise),
        }));
        let refusal = match charges.sponsors.is_empty() {
            true => Vec::new(),
            false => vec![Owed { asked: 0, ..own }],
        };
        owed.extend(charges.sponsors.iter().map(|(id, charge)| Owed {
            payer: Payer::Identity(id.to_buffer()),
            asked: charge.total,
            needs: charge.total.saturating_add(spare(charge.metered)),
        }));
        Ok(Self {
            owed,
            refusal,
            is_tight: false,
            expires_at: key.expires_at,
            is_long: false,
            has_many_trees: false,
        })
    }

    /// Takes what an earlier check of the same transition found, where that is more. One that waits
    /// is checked with less work, and its estimate lacks what that would cost.
    fn keep(&mut self, earlier: &Self) {
        let keep = |own: &mut [Owed], earlier: &[Owed]| {
            for own in own {
                for old in earlier.iter().filter(|old| old.payer == own.payer) {
                    own.needs = own.needs.max(old.needs);
                }
            }
        };
        keep(&mut self.owed, &earlier.owed);
        keep(&mut self.refusal, &earlier.refusal);
        self.is_tight |= earlier.is_tight;
    }

    /// Who is to pay when all goes well.
    pub(super) fn payer(&self) -> Option<[u8; 32]> {
        let first = self.owed.first().map(|owed| owed.payer.id());
        self.sponsor().or(first)
    }

    /// Who pays in place of the signer when all goes well.
    pub(super) fn sponsor(&self) -> Option<[u8; 32]> {
        let signer = self.refusal.first()?.payer;
        let mut identities = self.owed.iter().map(|owed| owed.payer);
        let sponsor =
            identities.find(|payer| matches!(payer, Payer::Identity(_)) && *payer != signer);
        sponsor.map(|payer| payer.id())
    }
}

/// What it may cost to carry out what a team of moderators approves. The last approval does that, and
/// the others may run while it waits.
fn carrying_out(transition: &StateTransition, platform_version: &PlatformVersion) -> Credits {
    let StateTransition::ContractUserModeration(moderation) = transition else {
        return 0;
    };
    let fees = &platform_version.fee_version.document_reference;
    match moderation.action() {
        ContractUserModerationAction::ApproveTeamAction { .. } => fees
            .lookup_query_credits_reserved
            .saturating_mul(WRITES_OF_A_DELETION),
        _ => 0,
    }
}

/// The most that a signer agrees to pay for shares of the fees of contracts. Until the block runs their
/// sellers can ask for as much, and nobody pays for the refusal when the signer does not have it.
fn agreed_for_shares(transition: &StateTransition) -> Credits {
    let StateTransition::Batch(batch) = transition else {
        return 0;
    };
    let agreed = batch.transitions_iter().filter_map(|one| match one {
        BatchedTransitionRef::Share(ShareTransition::Purchase(purchase)) => {
            Some(purchase.total_agreed_price())
        }
        _ => None,
    });
    agreed.fold(0, Credits::saturating_add)
}

/// What such shares cost by the offers that `check_tx` found.
pub(crate) fn price_of_shares(action: &StateTransitionAction) -> Credits {
    let StateTransitionAction::BatchAction(batch) = action else {
        return 0;
    };
    let prices = batch.transitions().iter().filter_map(|one| match one {
        BatchedTransitionAction::ShareAction(ShareTransitionAction::PurchaseAction(purchase)) => {
            Some(purchase.price())
        }
        _ => None,
    });
    prices.fold(0, Credits::saturating_add)
}

/// What a signer adds to a fee.
fn raised(fee: Credits, increase: UserFeeIncrease) -> Credits {
    let mut raised = FeeResult::new_from_processing_fee(fee);
    raised.apply_user_fee_increase(increase);
    raised.processing_fee
}

/// How much of a raised fee is the increase, or one credit more.
fn part_of_increase(raised: Credits, increase: UserFeeIncrease) -> Credits {
    let whole = 100 + u128::from(increase);
    let part = (u128::from(raised) * u128::from(increase)).div_ceil(whole);
    part as Credits
}

struct SigningKey {
    /// The key, if it has a budget.
    budgeted: Option<KeyID>,
    expires_at: Option<TimestampMillis>,
}

fn signing_key(
    drive: &Drive,
    transition: &StateTransition,
    signer: Identifier,
    platform_version: &PlatformVersion,
) -> Result<SigningKey, Error> {
    let mut found = SigningKey {
        budgeted: None,
        expires_at: None,
    };
    if let Some(id) = transition.signature_public_key_id() {
        let keys: KeyIDIdentityPublicKeyPairBTreeMap = drive.fetch_identity_keys(
            IdentityKeysRequest::new_specific_key_query(signer.as_bytes(), id),
            None,
            platform_version,
        )?;
        if let Some(key) = keys.get(&id) {
            found.budgeted = key.total_budget().map(|_| id);
            found.expires_at = key.expires_at();
        }
    }
    Ok(found)
}

/// The balance without which an identity cannot have a transition run.
fn least_balance(
    transition: &StateTransition,
    signer: Identifier,
    platform_version: &PlatformVersion,
) -> Result<Credits, Error> {
    let penniless = PartialIdentity {
        id: signer,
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
        platform_version,
    )?;
    Ok(match result.errors.first() {
        Some(ConsensusError::StateError(StateError::IdentityInsufficientBalanceError(error))) => {
            error.required_balance()
        }
        _ => 0,
    })
}

/// The bills of the transitions that this node checked lately, by the hashes of these.
#[derive(Default)]
pub(crate) struct Bills(Mutex<Kept>);

#[derive(Default)]
struct Kept {
    new: HashMap<[u8; 32], Arc<Bill>>,
    old: HashMap<[u8; 32], Arc<Bill>>,
}

impl Kept {
    fn insert(&mut self, transaction: [u8; 32], bill: Arc<Bill>) {
        if self.new.len() >= MOST_BILLS {
            self.old = mem::take(&mut self.new);
        }
        self.new.insert(transaction, bill);
    }
}

impl Bills {
    /// Keeps a bill, unless it `is_current` no more. A block that is committed after that answer
    /// forgets the bills of what it ran.
    pub(crate) fn insert(
        &self,
        transaction: [u8; 32],
        mut bill: Bill,
        is_current: impl FnOnce() -> bool,
    ) -> Option<Arc<Bill>> {
        if let Some(earlier) = self.get(&transaction) {
            bill.keep(&earlier);
        }
        let mut kept = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        if !is_current() {
            return None;
        }
        let bill = Arc::new(bill);
        kept.insert(transaction, bill.clone());
        Some(bill)
    }

    pub(crate) fn get(&self, transaction: &[u8; 32]) -> Option<Arc<Bill>> {
        let mut kept = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        // What somebody still asks for stays: nobody works out the bill of a waiting lock again.
        if !kept.new.contains_key(transaction) {
            if let Some(bill) = kept.old.remove(transaction) {
                kept.insert(*transaction, bill);
            }
        }
        kept.new.get(transaction).cloned()
    }

    /// Forgets the bill of a transition that has run. Whoever orders it again wastes room in his own
    /// order, and that is no fault of the one who signed it.
    pub(crate) fn forget(&self, transaction: &[u8; 32]) {
        let mut kept = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        kept.new.remove(transaction);
        kept.old.remove(transaction);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use dpp::address_funds::{AddressFundsFeeStrategyStep, PlatformAddress};
    use dpp::state_transition::contract_user_moderation_transition::v0::ContractUserModerationTransitionV0;
    use dpp::state_transition::contract_user_moderation_transition::ContractUserModerationTransition;
    use dpp::state_transition::masternode_vote_transition::v0::MasternodeVoteTransitionV0;
    use dpp::state_transition::masternode_vote_transition::MasternodeVoteTransition;
    use dpp::voting::vote_choices::resource_vote_choice::ResourceVoteChoice;
    use dpp::voting::vote_polls::contested_document_resource_vote_poll::ContestedDocumentResourceVotePoll;
    use dpp::voting::vote_polls::VotePoll;
    use dpp::voting::votes::resource_vote::v0::ResourceVoteV0;
    use dpp::voting::votes::resource_vote::ResourceVote;
    use dpp::voting::votes::Vote;
    use drive::util::test_helpers::setup::setup_drive_with_initial_state_structure;

    #[test]
    fn should_find_the_part_of_an_increase() {
        for fee in [0, 1, 99, 100, 286_000_123, 7_000_000_000] {
            for increase in [0, 1, 50, 100, 1_000, u16::MAX] {
                let raised = raised(fee, increase);
                let part = part_of_increase(raised, increase);
                assert!(part >= raised - fee && part <= raised - fee + 1);
            }
        }
    }

    /// Nobody else pays for the votes on a poll.
    #[test]
    fn should_charge_a_poll_for_a_vote() {
        let version = PlatformVersion::latest();
        let poll = VotePoll::ContestedDocumentResourceVotePoll(ContestedDocumentResourceVotePoll {
            contract_id: Identifier::from([9; 32]),
            document_type_name: "domain".to_string(),
            index_name: "parentNameAndLabel".to_string(),
            index_values: vec!["dash".into(), "name".into()],
        });
        let payer = Payer::Poll(poll.unique_id(version).unwrap().to_buffer());
        let vote = MasternodeVoteTransition::V0(MasternodeVoteTransitionV0 {
            vote: Vote::ResourceVote(ResourceVote::V0(ResourceVoteV0 {
                vote_poll: poll,
                resource_vote_choice: ResourceVoteChoice::Abstain,
            })),
            ..Default::default()
        });
        let event = ExecutionEvent::PaidFixedCost {
            operations: Vec::new(),
            fees_to_add_to_pool: 77,
        };
        let drive = setup_drive_with_initial_state_structure(None);
        let fee = FeeResult::default();
        let bill = Bill::new(&drive, &vote.into(), &event, &fee, 0, version).unwrap();
        let (asked, needs) = (77, 77);
        let owed = vec![Owed {
            payer,
            asked,
            needs,
        }];
        assert_eq!(
            bill,
            Bill {
                owed,
                ..Bill::default()
            }
        );
    }

    /// It may be the last one that a deletion needs, whatever the others are when it is checked.
    #[test]
    fn should_doubt_an_approval_without_the_credits_for_what_it_approves() {
        let version = PlatformVersion::latest();
        let drive = setup_drive_with_initial_state_structure(None);
        let estimate = FeeResult::default_with_fees(10_000_000, 20_000_000);
        let needs = |action| {
            let moderation = ContractUserModerationTransitionV0 {
                owner_id: Identifier::from([4; 32]),
                action,
                ..Default::default()
            };
            let moderation = ContractUserModerationTransition::V0(moderation);
            let event = ExecutionEvent::Paid {
                archive_fee: 0,
                identity: PartialIdentity {
                    id: Identifier::from([4; 32]),
                    loaded_public_keys: BTreeMap::new(),
                    balance: Some(1),
                    revision: None,
                    not_found_public_keys: BTreeSet::new(),
                },
                removed_balance: None,
                added_to_balance_outputs: None,
                operations: vec![],
                execution_operations: vec![],
                additional_fixed_fee_cost: None,
                user_fee_increase: 0,
                signing_key_limits: None,
                gas_sponsor: None,
                action_fees: vec![],
            };
            let bill = Bill::new(&drive, &moderation.into(), &event, &estimate, 0, version);
            bill.unwrap().owed[0].needs
        };
        let ban = ContractUserModerationAction::Unban {
            identity_id: Identifier::from([5; 32]),
        };
        let approval = ContractUserModerationAction::ApproveTeamAction {
            action_id: Identifier::from([6; 32]),
        };
        assert_eq!(needs(ban), 60_000_000 + SPARE);
        assert_eq!(needs(approval), 60_000_000 + SPARE + 240_000_000);
    }

    /// What is paid in has to cover the fee and more, since that can rise until it runs.
    #[test]
    fn should_doubt_what_little_more_than_the_fee_is_paid_in_for() {
        let version = PlatformVersion::latest();
        let drive = setup_drive_with_initial_state_structure(None);
        let estimate = FeeResult::default_with_fees(30_000_000, 60_000_000);
        let (fixed, id) = (10_000_000, Identifier::from([4; 32]));
        // The fixed part never rises.
        let (needs, with_fixed) = (180_000_000 + SPARE, 170_000_000 + SPARE);
        let event = |kind, amount| {
            let identity = PartialIdentity {
                id,
                loaded_public_keys: BTreeMap::new(),
                balance: Some(amount),
                revision: None,
                not_found_public_keys: BTreeSet::new(),
            };
            let address = PlatformAddress::P2pkh([5; 20]);
            match kind {
                "lock" | "top up" => ExecutionEvent::PaidFromAssetLock {
                    archive_fee: 0,
                    identity,
                    added_balance: if kind == "lock" { 0 } else { amount },
                    operations: vec![],
                    execution_operations: vec![],
                    user_fee_increase: 0,
                },
                "pool" => ExecutionEvent::PaidFromShieldedPoolToNewIdentity {
                    archive_fee: 0,
                    identity,
                    operations: vec![],
                    execution_operations: vec![],
                    denomination: amount,
                    additional_fixed_fee_cost: Some(fixed),
                },
                _ => ExecutionEvent::PaidFromAddressInputs {
                    archive_fee: 0,
                    input_current_balances: BTreeMap::from([(address, (1, amount))]),
                    added_to_balance_outputs: BTreeMap::new(),
                    fee_strategy: vec![AddressFundsFeeStrategyStep::DeductFromInput(0)],
                    operations: vec![],
                    execution_operations: vec![],
                    additional_fixed_fee_cost: Some(fixed),
                    user_fee_increase: 0,
                },
            }
        };
        let vote = MasternodeVoteTransition::default_versioned(version).unwrap();
        let vote = StateTransition::MasternodeVote(vote);
        for (kind, needs) in [
            ("lock", needs),
            ("top up", needs),
            ("pool", with_fixed),
            ("address", with_fixed),
        ] {
            for (amount, is_tight) in [(needs, false), (needs - 1, true)] {
                let event = event(kind, amount);
                let bill = Bill::new(&drive, &vote, &event, &estimate, 0, version).unwrap();
                assert_eq!(bill.is_tight, is_tight, "{kind}");
                // Its identity pays the rest, and may have other plans for its credits.
                let rest = (kind == "top up" && is_tight).then_some(Owed {
                    payer: Payer::Identity(id.to_buffer()),
                    asked: 0,
                    needs: 1,
                });
                assert_eq!(bill.owed, Vec::from_iter(rest), "{kind}");
            }
        }
    }

    #[test]
    fn should_keep_what_an_earlier_check_found() {
        let bill = |payer: u8, [asked, needs]: [Credits; 2]| {
            let owed = Owed {
                payer: Payer::Identity([payer; 32]),
                asked,
                needs,
            };
            Bill {
                owed: vec![owed],
                refusal: vec![owed],
                ..Bill::default()
            }
        };
        let bills = Bills::default();
        let insert = |bill| (*bills.insert([1; 32], bill, || true).unwrap()).clone();
        insert(bill(1, [5, 7]));
        assert_eq!(insert(bill(1, [4, 5])), bill(1, [4, 7]));
        assert_eq!(insert(bill(1, [4, 9])), bill(1, [4, 9]));
        let other = bill(2, [1, 1]);
        assert_eq!(insert(other.clone()), other);
    }

    #[test]
    fn should_keep_the_bills_that_somebody_asks_for() {
        let bills = Bills::default();
        let hash = |number: usize| {
            let mut hash = [0; 32];
            hash[..8].copy_from_slice(&number.to_le_bytes());
            hash
        };
        for number in 0..5 * MOST_BILLS {
            bills.insert(hash(number), Bill::default(), || true);
            assert!(bills.get(&hash(0)).is_some());
        }
        for number in 4 * MOST_BILLS + 10..5 * MOST_BILLS {
            let kept = bills.0.lock().unwrap();
            let has = |bills: &HashMap<_, _>| bills.contains_key(&hash(number));
            assert!(has(&kept.new) || has(&kept.old));
        }
        assert!(bills.get(&hash(1)).is_none());
        {
            let kept = bills.0.lock().unwrap();
            assert!(kept.new.len() + kept.old.len() <= 2 * MOST_BILLS);
        }
        bills.forget(&hash(0));
        assert!(bills.get(&hash(0)).is_none());
    }
}
