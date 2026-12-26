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
use dpp::version::PlatformVersion;
use drive::drive::Drive;
use std::collections::{BTreeMap, BTreeSet};

/// So many transitions of a payer may be left out of the last blocks before a proposer takes no
/// more from it. They cost everybody work that nobody paid for.
const MOST_LEFT_OUT: u32 = 3;

/// So many open transitions a sponsor may pay for whose signers could not pay for a refusal. When one
/// of them is refused, nobody pays, and a sponsor can be asked for many that exclude each other.
const MOST_UNFUNDED: u32 = 8;

/// Who pays for a transition.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Payer {
    Identity([u8; 32]),
    /// What was paid in for the votes on a poll.
    Poll([u8; 32]),
}

/// What a transition takes, needs or changes.
#[derive(Debug, Default)]
struct Claims {
    /// What nobody else can use any more: nonces, outpoints and nullifiers.
    used: Vec<String>,
    /// What it takes at least, and from whom.
    spent: Vec<(Payer, Credits)>,
    /// Who pays only as long as nothing goes wrong, for a signer who cannot pay for a refusal.
    unfunded: Vec<Payer>,
    /// The identities, contracts and tokens whose rules it goes by.
    needed: Vec<Identifier>,
    /// Those whose rules it changes.
    changed: Vec<Identifier>,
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
    left_out: BTreeMap<Payer, u32>,
    unfunded: BTreeMap<Payer, u32>,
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

    /// Takes in a transition that is ordered.
    pub(super) fn book(&mut self, transition: &StateTransition) -> Result<(), Error> {
        let claims = self.claims(transition)?;
        self.book_claims(claims);
        Ok(())
    }

    /// Takes in a transition that was ordered and that nobody paid for.
    pub(super) fn blame(&mut self, transition: &StateTransition) -> Result<(), Error> {
        for (payer, _) in self.claims(transition)?.spent {
            *self.left_out.entry(payer).or_default() += 1;
        }
        Ok(())
    }

    /// Takes in a transition if it can still run after those before it.
    pub(super) fn admit(&mut self, transition: &StateTransition) -> Result<bool, Error> {
        let claims = self.claims(transition)?;
        let is_taken = claims.used.iter().any(|one| self.used.contains(one));
        // Whoever goes by new rules waits until they are in the state.
        let is_changed = claims.needed.iter().any(|one| self.changed.contains(one));
        if is_taken || is_changed {
            return Ok(false);
        }
        let is_full = |payer| {
            self.unfunded
                .get(payer)
                .is_some_and(|count| *count >= MOST_UNFUNDED)
        };
        if claims.unfunded.iter().any(is_full) {
            return Ok(false);
        }
        for (payer, amount) in &claims.spent {
            if self
                .left_out
                .get(payer)
                .is_some_and(|count| *count > MOST_LEFT_OUT)
            {
                return Ok(false);
            }
            let spent = self.spent.get(payer).copied().unwrap_or_default();
            // `check_tx` looked at a single one.
            if spent > 0 && self.balance(*payer)? < spent.saturating_add(*amount) {
                return Ok(false);
            }
        }
        self.book_claims(claims);
        Ok(true)
    }

    fn book_claims(&mut self, claims: Claims) {
        self.used.extend(claims.used);
        self.changed.extend(claims.changed);
        for payer in claims.unfunded {
            *self.unfunded.entry(payer).or_default() += 1;
        }
        for (payer, amount) in claims.spent {
            let spent = self.spent.entry(payer).or_default();
            *spent = spent.saturating_add(amount);
        }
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
                claims.spent.push((
                    Payer::Poll(poll.to_buffer()),
                    fees.contested_document_single_vote_cost,
                ));
            }
        } else if let Some(owner) = owner {
            claims.spent.push((
                Payer::Identity(owner.to_buffer()),
                self.least_balance(transition, owner)?,
            ));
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
        Ok(match result.errors.first() {
            Some(ConsensusError::StateError(StateError::IdentityInsufficientBalanceError(
                error,
            ))) => error.required_balance(),
            _ => 0,
        })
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
        let signer = self.balance(Payer::Identity(batch.owner_id().to_buffer()))?;
        let is_funded = batch
            .validate_estimated_fee_with_shielded_compute(signer, self.platform_version)?
            .is_valid();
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
            claims.spent.push((sponsor, fee));
            claims.unfunded.extend((!is_funded).then_some(sponsor));
        }
        Ok(())
    }
}
