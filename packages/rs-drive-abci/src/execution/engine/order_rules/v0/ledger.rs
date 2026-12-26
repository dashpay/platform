use crate::error::Error;
use crate::execution::validation::state_transition::processor::identity_balance::StateTransitionIdentityBalanceValidationV0;
use crate::execution::validation::state_transition::processor::prefunded_specialized_balance::StateTransitionPrefundedSpecializedBalanceValidationV0;
use dpp::consensus::state::state_error::StateError;
use dpp::consensus::ConsensusError;
use dpp::data_contract::accessors::v0::DataContractV0Getters;
use dpp::fee::archive_fee::ArchiveBytes;
use dpp::fee::Credits;
use dpp::identity::PartialIdentity;
use dpp::platform_value::Identifier;
use dpp::state_transition::batch_transition::accessors::DocumentsBatchTransitionAccessorsV0;
use dpp::state_transition::batch_transition::batched_transition::token_transition::TokenTransition;
use dpp::state_transition::batch_transition::batched_transition::BatchedTransitionRef;
use dpp::state_transition::batch_transition::BatchTransition;
use dpp::state_transition::data_contract_update_transition::accessors::DataContractUpdateTransitionAccessorsV0;
use dpp::state_transition::masternode_vote_transition::accessors::MasternodeVoteTransitionAccessorsV0;
use dpp::state_transition::private_document_create_from_shielded_pool_transition::accessors::PrivateDocumentCreateFromShieldedPoolTransitionAccessorsV0;
use dpp::state_transition::token_purchase_from_shielded_pool_transition::accessors::TokenPurchaseFromShieldedPoolTransitionAccessorsV0;
use dpp::state_transition::token_shielded_transfer_with_shielded_fee_transition::accessors::TokenShieldedTransferWithShieldedFeeTransitionAccessorsV0;
use dpp::state_transition::token_unshield_with_shielded_fee_transition::accessors::TokenUnshieldWithShieldedFeeTransitionAccessorsV0;
use dpp::state_transition::{
    StateTransition, StateTransitionEstimatedFeeValidation, StateTransitionOwned,
};
use dpp::validation::SimpleConsensusValidationResult;
use dpp::version::PlatformVersion;
use drive::drive::Drive;
use std::collections::{BTreeMap, BTreeSet};

/// When the last blocks left out more transitions of somebody than this, a proposer is careful: they
/// cost everybody work that nobody paid for.
const MOST_LEFT_OUT: u32 = 3;

/// So many open transitions a sponsor may pay for whose signers could not pay for a refusal. When one
/// of them is refused, nobody pays, and a sponsor can be asked for many that exclude each other.
const MOST_UNFUNDED: u32 = 8;

/// The same after too many were left out. It is not zero, or any stranger could shut out a sponsor.
const MOST_UNFUNDED_WITH_CARE: u32 = 1;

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
    /// What the signer has to own to pay for a refusal, if a sponsor pays when all goes well.
    unsponsored: Option<Credits>,
    /// What others pay at least.
    paid_by_others: Vec<(Payer, Credits)>,
    /// The identities, contracts and tokens whose rules it goes by.
    needed: Vec<Identifier>,
    /// Those whose rules it changes.
    changed: Vec<Identifier>,
}

impl Claims {
    /// The signer and the sponsors.
    fn parties(&self) -> impl Iterator<Item = Party> + '_ {
        let sponsors = self
            .paid_by_others
            .iter()
            .filter_map(|(payer, _)| match payer {
                Payer::Identity(id) => Some(Party::Sponsor(*id)),
                Payer::Poll(_) => None,
            });
        self.signer.map(Party::Signer).into_iter().chain(sponsors)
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
}

impl<'a> Ledger<'a> {
    pub(super) fn new(drive: &'a Drive, platform_version: &'a PlatformVersion) -> Self {
        Self {
            drive,
            platform_version,
            used: BTreeSet::new(),
            spent: BTreeMap::new(),
            changed: BTreeSet::new(),
            left_out: BTreeMap::new(),
            unfunded: BTreeMap::new(),
            balances: BTreeMap::new(),
        }
    }

    /// Takes in a transition that was ordered and that nobody paid for. That counts against its
    /// signer, and against a sponsor only when the signer could not pay. A poll has no part in it:
    /// one voter could stop the votes of all others.
    pub(super) fn blame(&mut self, transition: &StateTransition) -> Result<(), Error> {
        let claims = self.claims(transition)?;
        let is_funded = match (claims.signer, claims.unsponsored) {
            (Some(signer), Some(amount)) => self.balance(Payer::Identity(signer))? >= amount,
            _ => true,
        };
        let parties = claims.parties();
        for party in parties.filter(|party| !is_funded || matches!(party, Party::Signer(_))) {
            *self.left_out.entry(party).or_default() += 1;
        }
        Ok(())
    }

    /// Takes in a transition that is ordered.
    pub(super) fn book(&mut self, transition: &StateTransition) -> Result<(), Error> {
        let claims = self.claims(transition)?;
        let (booking, _) = self.booking(claims)?;
        self.enter(booking);
        Ok(())
    }

    /// Whether a transition can run after those before it, and who pays for it.
    pub(super) fn judge(&mut self, transition: &StateTransition) -> Result<Verdict, Error> {
        let claims = self.claims(transition)?;
        let is_taken = claims.used.iter().any(|one| self.used.contains(one));
        // Whoever goes by new rules waits until they are in the state.
        let is_changed = claims.needed.iter().any(|one| self.changed.contains(one));
        if is_taken || is_changed {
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
        for (payer, amount) in booking.spent {
            let spent = self.spent.entry(payer).or_default();
            *spent = spent.saturating_add(amount);
        }
    }

    fn is_blamed(&self, party: Party) -> bool {
        let left_out = self.left_out.get(&party);
        left_out.is_some_and(|count| *count > MOST_LEFT_OUT)
    }

    /// What to enter for a transition, and whether all who pay can do so.
    fn booking(&mut self, claims: Claims) -> Result<(Booking, bool), Error> {
        let mut booking = Booking {
            spent: claims.paid_by_others.clone(),
            ..Default::default()
        };
        if let Some(signer) = claims.signer {
            let payer = Payer::Identity(signer);
            let security = match self.is_blamed(Party::Signer(signer)) {
                true => SECURITY,
                false => 0,
            };
            let amount = claims.unsponsored.unwrap_or(claims.principal).max(security);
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

    fn claims(&mut self, transition: &StateTransition) -> Result<Claims, Error> {
        let mut claims = Claims {
            used: transition.unique_identifiers(),
            ..Default::default()
        };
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
        } else if let Some(owner) = owner {
            claims.signer = Some(owner.to_buffer());
            claims.principal = self.least_balance(transition, owner)?;
        }
        // It is signed with one of its owner's keys.
        claims.needed.extend(owner);
        match transition {
            StateTransition::IdentityUpdate(_) | StateTransition::IdentityKeyLimitsUpdate(_) => {
                claims.changed.extend(owner);
            }
            StateTransition::DataContractUpdate(update) => {
                claims.changed.push(update.data_contract().id());
            }
            StateTransition::Batch(batch) => self.add_batch(batch, &mut claims)?,
            StateTransition::TokenShieldedTransferWithShieldedFee(one) => {
                claims.needed.push(one.data_contract_id());
            }
            StateTransition::TokenUnshieldWithShieldedFee(one) => {
                claims.needed.push(one.data_contract_id());
            }
            StateTransition::TokenPurchaseFromShieldedPool(one) => {
                claims.needed.push(one.data_contract_id());
            }
            StateTransition::PrivateDocumentCreateFromShieldedPool(one) => {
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

    fn add_batch(&mut self, batch: &BatchTransition, claims: &mut Claims) -> Result<(), Error> {
        for member in batch.transitions_iter() {
            let contract = member.data_contract_id();
            claims.needed.push(contract);
            let changes_rules = matches!(
                member,
                BatchedTransitionRef::Token(
                    TokenTransition::ConfigUpdate(_)
                        | TokenTransition::EmergencyAction(_)
                        | TokenTransition::Freeze(_)
                        | TokenTransition::Unfreeze(_)
                        | TokenTransition::SetPriceForDirectPurchase(_)
                )
            );
            claims.changed.extend(changes_rules.then_some(contract));
        }
        if !batch.requests_gas_sponsorship() {
            return Ok(());
        }
        // Many strangers can ask the same owner to pay.
        let contracts: BTreeSet<_> = claims.needed.iter().copied().collect();
        let fee = batch.calculate_min_required_fee(self.platform_version)?;
        let unsponsored =
            batch.validate_estimated_fee_with_shielded_compute(0, self.platform_version)?;
        claims.unsponsored = Some(required_balance(&unsponsored));
        for contract in contracts {
            let found = self.drive.get_contract_with_fetch_info(
                contract.to_buffer(),
                false,
                None,
                self.platform_version,
            )?;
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

/// The balance that is missing, when nothing else is wrong.
fn required_balance(result: &SimpleConsensusValidationResult) -> Credits {
    match result.errors.first() {
        Some(ConsensusError::StateError(StateError::IdentityInsufficientBalanceError(error))) => {
            error.required_balance()
        }
        _ => 0,
    }
}
