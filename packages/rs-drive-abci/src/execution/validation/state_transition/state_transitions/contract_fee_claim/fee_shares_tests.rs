//! The claim of a holding of a contract's fee shares, through the whole processing pipeline:
//! each holder is paid exactly what its holding is owed out of the owner pot, whatever the
//! order of the claims, the pot always covers what is owed, a refusal is paid for and changes
//! nothing else, and the proof of a claim shows the claimant's balance and holding.
//!
//! No protocol version admits a contract that declares fee shares yet, so these run under the
//! test version that selects them.

use crate::execution::check_tx::CheckTxLevel;
use crate::execution::validation::state_transition::state_transitions::contract_user_moderation::tests::{
    assert_paid_with_code, assert_success, Actor, CRITICAL_KEY_ID,
};
use crate::platform_types::platform::PlatformRef;
use crate::platform_types::platform_state::PlatformStateV0Methods;
use crate::platform_types::state_transitions_processing_result::StateTransitionExecutionResult;
use crate::rpc::core::MockCoreRPCLike;
use crate::test::helpers::setup::{TempPlatform, TestPlatformBuilder};
use dpp::balances::credits::MAX_CREDITS;
use dpp::block::block_info::BlockInfo;
use dpp::block::epoch::{Epoch, EpochIndex};
use dpp::consensus::codes::ErrorWithCode;
use dpp::data_contract::accessors::v0::{DataContractV0Getters, DataContractV0Setters};
use dpp::data_contract::config::fee_shares::accounting::fee_shares_index;
use dpp::data_contract::config::moderation::{ContractModerationConfig, ContractModerators};
use dpp::data_contract::config::fee_shares::v0::ContractFeeSharesV0;
use dpp::data_contract::config::fee_shares::{
    ContractFeeShareAllocation, ContractFeeShareClaimState, ContractFeeShares, FeeSharesIndex,
    FeeSharesPaidOut,
};
use dpp::data_contract::document_type::action_fees::{ContractFeePot, ContractFeePotLastClaim};
use dpp::data_contract::DataContract;
use dpp::fee::Credits;
use dpp::identity::accessors::IdentityGettersV0;
use dpp::platform_value::Identifier;
use dpp::prelude::IdentityNonce;
use dpp::serialization::PlatformSerializable;
use dpp::state_transition::contract_fee_claim_transition::methods::ContractFeeClaimTransitionMethodsV0;
use dpp::state_transition::contract_fee_claim_transition::ContractFeeClaimTransition;
use dpp::state_transition::data_contract_create_transition::methods::DataContractCreateTransitionMethodsV0;
use dpp::state_transition::data_contract_create_transition::DataContractCreateTransition;
use dpp::state_transition::data_contract_update_transition::methods::DataContractUpdateTransitionMethodsV0;
use dpp::state_transition::data_contract_update_transition::DataContractUpdateTransition;
use dpp::state_transition::proof_result::{
    EntryState, StateEntry, StateKey, StateTransitionProofOutcome, StateTransitionProofResult,
    StateValue,
};
use dpp::state_transition::StateTransition;
use dpp::tests::fixtures::get_data_contract_fixture;
use dpp::tests::json_document::written_for_protocol_version;
use dpp::version::PlatformVersion;
use drive::drive::contract::fee_pots::types::{
    encode_fee_shares_paid_out, ContractFeeShareHolding,
};
use drive::drive::contract::paths::{contract_fee_shares_path, CONTRACT_FEE_SHARES_PAID_OUT_KEY};
use drive::drive::Drive;
use drive::grovedb::{Element, Transaction};
use drive::util::batch::drive_op_batch::ContractFeePotOperationType;
use drive::util::batch::DriveOperation;
use platform_version::version::mocks::v10_test::TEST_PLATFORM_V10;
use std::collections::BTreeMap;
use std::sync::Arc;

const CONTRACT_FEES_ALREADY_CLAIMED_THIS_EPOCH: u32 = 41111;
const CONTRACT_FEES_NOTHING_TO_CLAIM: u32 = 41112;
const CONTRACT_FEE_CLAIM_NOT_ALLOWED: u32 = 41113;

/// The platform version that selects fee shares. No network runs it.
fn version() -> &'static PlatformVersion {
    &TEST_PLATFORM_V10
}

/// A platform with a contract owner, two partners and a stranger, and one contract the owner
/// created.
struct Setup {
    platform: TempPlatform<MockCoreRPCLike>,
    owner: Actor,
    partner_a: Actor,
    partner_b: Actor,
    stranger: Actor,
    contract: DataContract,
    platform_version: &'static PlatformVersion,
}

/// What a holder holds and was paid, for the checks after each step
struct Books {
    pot: Credits,
    paid_out: FeeSharesPaidOut,
    holdings: Vec<Option<ContractFeeShareHolding>>,
}

impl Setup {
    /// A contract whose fee shares the owner and the two partners hold: `shares` of each, in
    /// that order, an identity with 0 getting no allocation. No fee shares at all when every
    /// number is 0.
    async fn new(shares: [u32; 3]) -> Self {
        Self::new_at(shares, false, version()).await
    }

    /// [`Self::new`] at `platform_version`, with the two partners appointed as the contract's
    /// moderation team when `moderated`.
    async fn new_at(
        shares: [u32; 3],
        moderated: bool,
        platform_version: &'static PlatformVersion,
    ) -> Self {
        let mut platform = TestPlatformBuilder::new()
            .with_initial_protocol_version(platform_version.protocol_version)
            .build_with_mock_rpc()
            .set_genesis_state();
        let owner = Actor::new(&mut platform, 31);
        let partner_a = Actor::new(&mut platform, 32);
        let partner_b = Actor::new(&mut platform, 33);
        let stranger = Actor::new(&mut platform, 34);

        let identity_nonce = 1;
        let mut contract = get_data_contract_fixture(
            Some(owner.id()),
            identity_nonce,
            platform_version.protocol_version,
        )
        .data_contract_owned();
        let declaration = declaration(&[
            (owner.id(), shares[0]),
            (partner_a.id(), shares[1]),
            (partner_b.id(), shares[2]),
        ]);
        contract.set_config(contract.config().clone().with_fee_shares(declaration));
        if moderated {
            contract.set_config(contract.config().clone().with_moderation(Some(
                ContractModerationConfig {
                    banlist: true,
                    suspensions: false,
                    moderators: ContractModerators::AppointedModerators(
                        [partner_a.id(), partner_b.id()].into(),
                    ),
                    warnings: false,
                },
            )));
        }

        let setup = Self {
            platform,
            owner,
            partner_a,
            partner_b,
            stranger,
            contract,
            platform_version,
        };

        let create = DataContractCreateTransition::new_from_data_contract(
            setup.contract.clone(),
            identity_nonce,
            &setup.owner.identity.clone().into_partial_identity_info(),
            CRITICAL_KEY_ID,
            &setup.owner.signer,
            platform_version,
            None,
        )
        .await
        .expect("expected to build the contract create");
        let transaction = setup.platform.drive.grove.start_transaction();
        assert_success(&setup.process(&create, 0, &transaction));
        setup.commit(transaction);
        // The create sets the owner's nonce for the contract to the identity nonce it used.
        setup.owner.next_contract_nonce.set(identity_nonce + 1);
        setup
    }

    fn holders(&self) -> [&Actor; 3] {
        [&self.owner, &self.partner_a, &self.partner_b]
    }

    /// Puts `credits` in the owner pot, as the owner part of document action fees would
    fn fill(&self, credits: Credits, transaction: Option<&Transaction<'_>>) {
        self.fill_pot(ContractFeePot::Owner, credits, transaction);
    }

    fn fill_pot(
        &self,
        pot: ContractFeePot,
        credits: Credits,
        transaction: Option<&Transaction<'_>>,
    ) {
        self.apply(
            vec![DriveOperation::ContractFeePotOperation(
                ContractFeePotOperationType::AddToPot {
                    contract_id: self.contract.id(),
                    pot,
                    amount: credits,
                },
            )],
            transaction,
        );
    }

    /// Adds `credits` to what the shareholders were paid out, as claims would have
    fn add_to_paid_out(&self, credits: Credits) {
        self.apply(
            vec![DriveOperation::ContractFeePotOperation(
                ContractFeePotOperationType::AddToFeeSharesPaidOut {
                    contract_id: self.contract.id(),
                    amount: credits,
                },
            )],
            None,
        );
    }

    /// Writes what the shareholders were paid out as it is given, as a long life of claims
    /// would leave it: more than one addition of credits can reach
    fn set_paid_out(&self, paid_out: FeeSharesPaidOut) {
        self.platform
            .drive
            .grove
            .insert(
                &contract_fee_shares_path(self.contract.id().as_slice()),
                CONTRACT_FEE_SHARES_PAID_OUT_KEY,
                Element::new_item(encode_fee_shares_paid_out(paid_out)),
                None,
                None,
                &self.platform_version.drive.grove_version,
            )
            .unwrap()
            .expect("expected to write what was paid out");
    }

    /// Writes `actor`'s holding as it is given, as a transfer of shares would leave it
    fn set_holding(&self, actor: &Actor, holding: ContractFeeShareHolding) {
        self.apply(
            vec![DriveOperation::ContractFeePotOperation(
                ContractFeePotOperationType::SetFeeShareHolding {
                    contract_id: self.contract.id(),
                    identity_id: actor.id(),
                    holding,
                },
            )],
            None,
        );
    }

    fn apply(&self, operations: Vec<DriveOperation>, transaction: Option<&Transaction<'_>>) {
        self.platform
            .drive
            .apply_drive_operations(
                operations,
                true,
                &BlockInfo::default(),
                transaction,
                self.platform_version,
            )
            .expect("expected to apply the operations");
    }

    /// A claim of the owner pot by `actor`, signed with its CRITICAL key
    async fn claim(&self, actor: &Actor) -> StateTransition {
        self.claim_of(actor, ContractFeePot::Owner).await
    }

    async fn claim_of(&self, actor: &Actor, pot: ContractFeePot) -> StateTransition {
        ContractFeeClaimTransition::try_from_identity_with_signer(
            &actor.identity,
            &CRITICAL_KEY_ID,
            self.contract.id(),
            pot,
            actor.contract_nonce(),
            0,
            &actor.signer,
            self.platform_version,
            None,
        )
        .await
        .expect("expected to build the claim")
    }

    fn process(
        &self,
        transition: &StateTransition,
        epoch_index: EpochIndex,
        transaction: &Transaction<'_>,
    ) -> StateTransitionExecutionResult {
        let state = self.platform.state.load();
        let platform_version = state.current_platform_version().expect("version");
        let result = self
            .platform
            .platform
            .process_raw_state_transitions(
                &vec![transition
                    .serialize_to_bytes()
                    .expect("expected to serialize")],
                &state,
                &BlockInfo {
                    time_ms: 1_700_000_000_000 + u64::from(epoch_index) * 1_000,
                    epoch: Epoch::new(epoch_index).expect("expected an epoch"),
                    ..Default::default()
                },
                transaction,
                platform_version,
                false,
                None,
            )
            .expect("expected to process the state transition");
        result.execution_results()[0].clone()
    }

    fn commit(&self, transaction: Transaction<'_>) {
        self.platform
            .drive
            .grove
            .commit_transaction(transaction)
            .unwrap()
            .expect("expected to commit");
    }

    /// The consensus codes check tx answers with at `level`, against committed state
    fn check_tx_codes(&self, transition: &StateTransition, level: CheckTxLevel) -> Vec<u32> {
        let state = self.platform.state.load();
        let platform_ref = PlatformRef {
            drive: &self.platform.drive,
            state: &state,
            config: &self.platform.config,
            core_rpc: &self.platform.core_rpc,
        };
        let raw = transition
            .serialize_to_bytes()
            .expect("expected to serialize");
        self.platform
            .check_tx(&raw, level, &platform_ref, self.platform_version)
            .expect("expected to check tx")
            .errors
            .iter()
            .map(|error| error.code())
            .collect()
    }

    fn pot(&self, transaction: Option<&Transaction<'_>>) -> Credits {
        self.platform
            .drive
            .fetch_contract_fee_pot_credits(
                self.contract.id(),
                ContractFeePot::Owner,
                transaction,
                self.platform_version,
            )
            .expect("expected to fetch the pot")
    }

    fn paid_out(&self, transaction: Option<&Transaction<'_>>) -> FeeSharesPaidOut {
        self.platform
            .drive
            .fetch_contract_fee_shares_paid_out(
                self.contract.id(),
                transaction,
                self.platform_version,
            )
            .expect("expected to fetch what was paid out")
            .expect("expected a contract with fee shares")
    }

    fn holding(
        &self,
        actor: &Actor,
        transaction: Option<&Transaction<'_>>,
    ) -> Option<ContractFeeShareHolding> {
        self.platform
            .drive
            .fetch_contract_fee_share_holding(
                self.contract.id(),
                actor.id(),
                transaction,
                self.platform_version,
            )
            .expect("expected to fetch the holding")
    }

    fn credits(&self, actor: &Actor, transaction: Option<&Transaction<'_>>) -> Credits {
        self.platform
            .drive
            .fetch_identity_balance(actor.id().to_buffer(), transaction, self.platform_version)
            .expect("expected to fetch the balance")
            .expect("expected a balance")
    }

    fn contract_nonce(
        &self,
        actor: &Actor,
        transaction: Option<&Transaction<'_>>,
    ) -> IdentityNonce {
        self.platform
            .drive
            .fetch_identity_contract_nonce(
                actor.id().to_buffer(),
                self.contract.id().to_buffer(),
                true,
                transaction,
                self.platform_version,
            )
            .expect("expected to fetch the contract nonce")
            .unwrap_or_default()
    }

    fn credits_in_trees(&self, transaction: &Transaction<'_>) -> Credits {
        self.platform
            .drive
            .calculate_total_credits_balance(Some(transaction), &self.platform_version.drive)
            .expect("expected to sum the credits")
            .total_in_trees()
            .expect("expected the credits to add up")
    }

    fn books(&self, transaction: Option<&Transaction<'_>>) -> Books {
        Books {
            pot: self.pot(transaction),
            paid_out: self.paid_out(transaction),
            holdings: self
                .holders()
                .iter()
                .chain([&&self.stranger])
                .map(|actor| self.holding(actor, transaction))
                .collect(),
        }
    }

    /// What `actor`'s holding is owed, 0 without a holding
    fn owed(&self, actor: &Actor, total: u32, transaction: Option<&Transaction<'_>>) -> Credits {
        let index = fee_shares_index(self.pot(transaction), self.paid_out(transaction), total)
            .expect("expected an index");
        self.holding(actor, transaction).map_or(0, |holding| {
            holding
                .owed_at(index)
                .expect("expected the owed amount to fit")
        })
    }

    /// The pot covers what all the holdings are owed together, and what the pot ever took in
    /// is what is in it and what was paid out.
    fn assert_the_pot_covers_what_is_owed(
        &self,
        total: u32,
        received: Credits,
        transaction: Option<&Transaction<'_>>,
    ) {
        let pot = self.pot(transaction);
        let owed: Credits = self
            .holders()
            .iter()
            .chain([&&self.stranger])
            .map(|actor| self.owed(actor, total, transaction))
            .sum();
        assert!(
            owed <= pot,
            "the holdings are owed {owed} and the pot holds {pot}"
        );
        assert!(
            pot - owed < Credits::from(total),
            "more than the remainder waits in the pot: {} of {total} shares",
            pot - owed
        );
        assert_eq!(
            u128::from(pot) + self.paid_out(transaction),
            u128::from(received)
        );
    }

    /// Processes a claim by `actor` that must pay it exactly `expected`, and checks that the
    /// credits only moved from the pot to its balance: what left the trees is the gas.
    async fn claim_paying(
        &self,
        actor: &Actor,
        expected: Credits,
        epoch_index: EpochIndex,
        transaction: &Transaction<'_>,
    ) {
        let claim = self.claim(actor).await;
        self.process_claim_paying(&claim, actor, expected, epoch_index, transaction);
    }

    /// [`Self::claim_paying`] for a claim already built.
    fn process_claim_paying(
        &self,
        claim: &StateTransition,
        actor: &Actor,
        expected: Credits,
        epoch_index: EpochIndex,
        transaction: &Transaction<'_>,
    ) {
        let credits_before = self.credits_in_trees(transaction);
        let balance_before = self.credits(actor, Some(transaction));
        let before = self.books(Some(transaction));
        let others_before: Vec<Credits> = self
            .everyone_but(actor)
            .iter()
            .map(|other| self.credits(other, Some(transaction)))
            .collect();

        let result = self.process(claim, epoch_index, transaction);

        assert_success(&result);
        let gas = gas(&result);
        assert_eq!(
            self.credits(actor, Some(transaction)),
            balance_before - gas + expected,
            "the claimant is paid what its holding was owed"
        );
        assert_eq!(self.pot(Some(transaction)), before.pot - expected);
        assert_eq!(
            self.paid_out(Some(transaction)),
            before.paid_out + u128::from(expected)
        );
        // Nobody else is paid.
        let others_after: Vec<Credits> = self
            .everyone_but(actor)
            .iter()
            .map(|other| self.credits(other, Some(transaction)))
            .collect();
        assert_eq!(others_after, others_before);
        // The block's total credits check: the credits in the trees fell by the gas alone,
        // which reaches the fee pools at the end of the block.
        assert_eq!(credits_before - self.credits_in_trees(transaction), gas);
    }

    fn everyone_but(&self, actor: &Actor) -> Vec<&Actor> {
        [
            &self.owner,
            &self.partner_a,
            &self.partner_b,
            &self.stranger,
        ]
        .into_iter()
        .filter(|other| other.id() != actor.id())
        .collect()
    }

    /// Processes a claim by `actor` that must be refused with `code`, paid, with the nonce
    /// bumped and nothing else changed. Check tx answers with the same code, first and on
    /// recheck.
    async fn claim_refused(&self, actor: &Actor, code: u32, epoch_index: EpochIndex) {
        let claim = self.claim(actor).await;
        assert_eq!(
            self.check_tx_codes(&claim, CheckTxLevel::FirstTimeCheck),
            vec![code]
        );
        assert_eq!(
            self.check_tx_codes(&claim, CheckTxLevel::Recheck),
            vec![code]
        );

        let transaction = self.platform.drive.grove.start_transaction();
        let before = self.books(Some(&transaction));
        let balance_before = self.credits(actor, Some(&transaction));
        let nonce_before = self.contract_nonce(actor, Some(&transaction));
        let credits_before = self.credits_in_trees(&transaction);

        let result = self.process(&claim, epoch_index, &transaction);

        assert_paid_with_code(&result, code);
        let gas = gas(&result);
        assert!(gas > 0, "a refused claim is paid for");
        assert_eq!(
            self.credits(actor, Some(&transaction)),
            balance_before - gas
        );
        assert!(
            self.contract_nonce(actor, Some(&transaction)) > nonce_before,
            "a refused claim bumps the nonce"
        );
        let after = self.books(Some(&transaction));
        assert_eq!(after.pot, before.pot);
        assert_eq!(after.paid_out, before.paid_out);
        assert_eq!(after.holdings, before.holdings);
        assert_eq!(credits_before - self.credits_in_trees(&transaction), gas);
        self.commit(transaction);
    }

    /// The proof of `claim`'s execution against committed state, and what a client that holds
    /// the contract verifies it as: the root hash and the result.
    fn prove_and_verify(
        &self,
        claim: &StateTransition,
    ) -> (Vec<u8>, [u8; 32], StateTransitionProofResult) {
        let proof = self.prove(claim);
        let (root_hash, outcome) = self
            .verify(claim, &proof)
            .expect("expected the proof to verify");
        assert!(
            !outcome.is_execution_proved(),
            "expected the affected state, got {outcome:?}"
        );
        (proof, root_hash, outcome.into_result())
    }

    fn verify(
        &self,
        claim: &StateTransition,
        proof: &[u8],
    ) -> Result<([u8; 32], StateTransitionProofOutcome), drive::error::Error> {
        self.verify_knowing(&self.contract, claim, proof)
    }

    /// What a client that holds `contract`, some revision of the setup's contract, verifies
    /// `proof` as.
    fn verify_knowing(
        &self,
        contract: &DataContract,
        claim: &StateTransition,
        proof: &[u8],
    ) -> Result<([u8; 32], StateTransitionProofOutcome), drive::error::Error> {
        let contract = Arc::new(contract.clone());
        Drive::verify_state_transition_was_executed_with_proof(
            claim,
            &BlockInfo::default(),
            proof,
            &|id| Ok((*id == contract.id()).then(|| contract.clone())),
            self.platform_version,
        )
    }

    /// The proof of `transition`'s keys in committed state.
    fn prove(&self, transition: &StateTransition) -> Vec<u8> {
        self.platform
            .drive
            .prove_state_transition(transition, None, self.platform_version)
            .expect("expected to prove the state transition")
            .into_data()
            .expect("expected proof bytes")
    }

    /// The entries the reader of the state before a block gives for `proof`, a proof of
    /// `claim`'s keys, to a client that holds `contract`, with the root the proof leads to.
    fn read_entries_knowing(
        &self,
        contract: &DataContract,
        claim: &StateTransition,
        proof: &[u8],
    ) -> ([u8; 32], Vec<StateEntry>) {
        let contract = Arc::new(contract.clone());
        let (root_hash, outcome) = Drive::verify_state_transition_prior_state_with_proof(
            claim,
            &BlockInfo::default(),
            proof,
            &|id| Ok((*id == contract.id()).then(|| contract.clone())),
            self.platform_version,
            self.platform_version,
        )
        .expect("expected the proof to verify")
        .expect("expected the state before a claim to be readable");
        assert!(!outcome.is_execution_proved());
        let StateTransitionProofResult::VerifiedStateEntries(entries) = outcome.into_result()
        else {
            panic!("expected the state entries");
        };
        (root_hash, entries)
    }

    /// What the proof of a claim of a holding by `actor` shows in committed state, when its
    /// holding is `holding` and it is owed `owed`.
    fn claim_state(
        &self,
        actor: &Actor,
        holding: Option<ContractFeeShareHolding>,
        owed: Credits,
    ) -> StateTransitionProofResult {
        StateTransitionProofResult::VerifiedContractFeeShareClaim(ContractFeeShareClaimState {
            contract_id: self.contract.id(),
            claimant_id: actor.id(),
            balance: self.credits(actor, None),
            holding,
            pot_credits: self.pot(None),
            paid_out: self.paid_out(None),
            owed,
            last_claim: None,
        })
    }

    fn root_hash(&self) -> [u8; 32] {
        self.platform
            .drive
            .grove
            .root_hash(None, &self.platform_version.drive.grove_version)
            .unwrap()
            .expect("expected a root hash")
    }
}

/// A declaration giving each identity its shares, an identity with 0 left out; `None` when
/// nobody gets any.
fn declaration(shares: &[(Identifier, u32)]) -> Option<ContractFeeShares> {
    let allocations: Vec<ContractFeeShareAllocation> = shares
        .iter()
        .filter(|(_, shares)| *shares != 0)
        .map(|(identity, shares)| ContractFeeShareAllocation {
            identity: *identity,
            shares: *shares,
            release: None,
        })
        .collect();
    (!allocations.is_empty()).then(|| {
        ContractFeeShares::V0(ContractFeeSharesV0 {
            total: allocations.iter().map(|allocation| allocation.shares).sum(),
            locked_until: None,
            allocations,
        })
    })
}

fn gas(execution: &StateTransitionExecutionResult) -> Credits {
    match execution {
        StateTransitionExecutionResult::SuccessfulExecution { fee_result, .. } => {
            fee_result.total_base_fee()
        }
        StateTransitionExecutionResult::PaidConsensusError { actual_fees, .. } => {
            actual_fees.total_base_fee()
        }
        other => panic!("expected a paid result, got {other:?}"),
    }
}

fn held(shares: u32, settled_index: FeeSharesIndex) -> Option<ContractFeeShareHolding> {
    Some(ContractFeeShareHolding {
        shares,
        settled_index,
        unclaimed: 0,
    })
}

/// Three holders of one share each claim in different orders, before and after more fees
/// arrive: each ends with exactly its third, the pot covers what is owed after every step,
/// and the remainder waits in the pot until more comes in.
#[tokio::test]
async fn should_pay_each_holder_exactly_its_share_whatever_the_order_of_claims() {
    let setup = Setup::new([1, 1, 1]).await;
    let transaction = setup.platform.drive.grove.start_transaction();
    let tx = Some(&transaction);
    setup.assert_the_pot_covers_what_is_owed(3, 0, tx);

    // 1,001 credits arrive: 333 for each share, and 2 that no share can be given yet.
    setup.fill(1_001, tx);
    setup.assert_the_pot_covers_what_is_owed(3, 1_001, tx);
    setup
        .claim_paying(&setup.partner_b, 333, 0, &transaction)
        .await;
    setup.assert_the_pot_covers_what_is_owed(3, 1_001, tx);
    assert_eq!(setup.holding(&setup.partner_b, tx), held(1, 333));
    // The others are untouched: their earnings wait in the pot.
    assert_eq!(setup.holding(&setup.partner_a, tx), held(1, 0));
    assert_eq!(setup.holding(&setup.owner, tx), held(1, 0));
    setup
        .claim_paying(&setup.partner_a, 333, 0, &transaction)
        .await;
    setup.assert_the_pot_covers_what_is_owed(3, 1_001, tx);

    // One more credit completes the remainder: one more credit for each share.
    setup.fill(1, tx);
    setup.assert_the_pot_covers_what_is_owed(3, 1_002, tx);
    setup
        .claim_paying(&setup.partner_b, 1, 0, &transaction)
        .await;
    // The owner never claimed yet and gets everything its share earned so far at once.
    setup.claim_paying(&setup.owner, 334, 0, &transaction).await;
    setup
        .claim_paying(&setup.partner_a, 1, 0, &transaction)
        .await;
    setup.assert_the_pot_covers_what_is_owed(3, 1_002, tx);
    assert_eq!(setup.pot(tx), 0);

    // 5 more: one for each share, and 2 wait.
    setup.fill(5, tx);
    for holder in [&setup.owner, &setup.partner_b, &setup.partner_a] {
        setup.claim_paying(holder, 1, 0, &transaction).await;
        setup.assert_the_pot_covers_what_is_owed(3, 1_007, tx);
    }
    assert_eq!(setup.pot(tx), 2, "the remainder waits in the pot");
    assert_eq!(setup.paid_out(tx), 1_005);
    for holder in setup.holders() {
        assert_eq!(setup.holding(holder, tx), held(1, 335));
    }
}

/// Uneven holdings: 600,000, 300,000 and 100,000 of a million shares.
#[tokio::test]
async fn should_pay_holders_in_proportion_to_their_shares() {
    let setup = Setup::new([600_000, 300_000, 100_000]).await;
    let transaction = setup.platform.drive.grove.start_transaction();
    let tx = Some(&transaction);

    // 0.00012345 Dash arrives: 12 credits for each share, 345,000 left over.
    setup.fill(12_345_000, tx);
    setup.assert_the_pot_covers_what_is_owed(1_000_000, 12_345_000, tx);
    setup
        .claim_paying(&setup.partner_a, 3_600_000, 0, &transaction)
        .await;
    setup
        .claim_paying(&setup.owner, 7_200_000, 0, &transaction)
        .await;
    setup.assert_the_pot_covers_what_is_owed(1_000_000, 12_345_000, tx);

    // 655,000 more: the index reaches 13.
    setup.fill(655_000, tx);
    setup
        .claim_paying(&setup.partner_b, 1_300_000, 0, &transaction)
        .await;
    setup
        .claim_paying(&setup.owner, 600_000, 0, &transaction)
        .await;
    setup
        .claim_paying(&setup.partner_a, 300_000, 0, &transaction)
        .await;
    setup.assert_the_pot_covers_what_is_owed(1_000_000, 13_000_000, tx);
    assert_eq!(setup.pot(tx), 0);
}

/// The once-per-epoch rule of a pot does not apply to a holding: a holder claims again in the
/// same epoch once more fees arrived, and the pot's last claim is never written.
#[tokio::test]
async fn should_let_a_holder_claim_twice_in_one_epoch_when_more_fees_arrived() {
    let setup = Setup::new([1, 1, 0]).await;
    let transaction = setup.platform.drive.grove.start_transaction();
    let tx = Some(&transaction);

    setup.fill(1_000, tx);
    setup
        .claim_paying(&setup.partner_a, 500, 7, &transaction)
        .await;
    setup.fill(600, tx);
    setup
        .claim_paying(&setup.partner_a, 300, 7, &transaction)
        .await;
    // The other holder claims in the same epoch too.
    setup.claim_paying(&setup.owner, 800, 7, &transaction).await;

    let pot = setup
        .platform
        .drive
        .fetch_contract_fee_pot(setup.contract.id(), ContractFeePot::Owner, tx, version())
        .expect("expected to fetch the pot");
    assert_eq!(pot.credits, 0);
    assert_eq!(
        pot.last_claim, None,
        "the claim of a holding records no last claim of the pot"
    );
}

/// A last claim left by an owner who claimed before the shares were declared does not hold a
/// holder back: it is not read.
#[tokio::test]
async fn should_ignore_a_last_claim_of_the_owner_pot_in_the_same_epoch() {
    let setup = Setup::new([0, 0, 0]).await;
    setup.fill(100, None);
    let owner_claim = setup.claim(&setup.owner).await;
    let transaction = setup.platform.drive.grove.start_transaction();
    assert_success(&setup.process(&owner_claim, 4, &transaction));
    setup.commit(transaction);
    // Without fee shares the owner pot is paid out once per epoch, as ever.
    setup.fill(100, None);
    let again = setup.claim(&setup.owner).await;
    let transaction = setup.platform.drive.grove.start_transaction();
    assert_paid_with_code(
        &setup.process(&again, 4, &transaction),
        CONTRACT_FEES_ALREADY_CLAIMED_THIS_EPOCH,
    );
    setup.commit(transaction);

    let setup = add_fee_shares(setup, [1, 1, 0]).await;
    let transaction = setup.platform.drive.grove.start_transaction();
    setup.claim_paying(&setup.owner, 50, 4, &transaction).await;
    setup
        .claim_paying(&setup.partner_a, 50, 4, &transaction)
        .await;
}

/// The update that adds fee shares to the contract of `setup`, which declared none, and the
/// contract it leaves.
async fn fee_shares_update(setup: &Setup, shares: [u32; 3]) -> (StateTransition, DataContract) {
    let mut updated = setup.contract.clone();
    updated.set_version(setup.contract.version() + 1);
    updated.set_config(updated.config().clone().with_fee_shares(declaration(&[
        (setup.owner.id(), shares[0]),
        (setup.partner_a.id(), shares[1]),
        (setup.partner_b.id(), shares[2]),
    ])));
    // From protocol version 16 an update names the type each integer property is stored as
    let updated = written_for_protocol_version(updated, version())
        .expect("expected the contract to name its integer types");
    let update = DataContractUpdateTransition::new_from_data_contract(
        updated.clone(),
        &setup.owner.identity.clone().into_partial_identity_info(),
        CRITICAL_KEY_ID,
        setup.owner.contract_nonce(),
        0,
        &setup.owner.signer,
        version(),
        None,
    )
    .await
    .expect("expected to build the contract update");
    (update, updated)
}

/// Adds fee shares to the contract of `setup`, which declared none, through a block.
async fn add_fee_shares(mut setup: Setup, shares: [u32; 3]) -> Setup {
    let (update, updated) = fee_shares_update(&setup, shares).await;
    let transaction = setup.platform.drive.grove.start_transaction();
    assert_success(&setup.process(&update, 0, &transaction));
    setup.commit(transaction);
    setup.contract = updated;
    setup
}

/// What was in the owner pot when an update added the shares belongs to the holders: the
/// owner, who could have claimed all of it before, now gets its shares of it.
#[tokio::test]
async fn should_give_the_fees_in_the_pot_when_shares_were_added_to_the_holders() {
    let setup = Setup::new([0, 0, 0]).await;
    setup.fill(900, None);

    let setup = add_fee_shares(setup, [1, 2, 0]).await;
    assert_eq!(setup.pot(None), 900);
    assert_eq!(setup.paid_out(None), 0);
    setup.assert_the_pot_covers_what_is_owed(3, 900, None);
    assert_eq!(setup.owed(&setup.owner, 3, None), 300);
    assert_eq!(setup.owed(&setup.partner_a, 3, None), 600);

    let transaction = setup.platform.drive.grove.start_transaction();
    setup
        .claim_paying(&setup.partner_a, 600, 0, &transaction)
        .await;
    setup.claim_paying(&setup.owner, 300, 0, &transaction).await;
    assert_eq!(setup.pot(Some(&transaction)), 0);
}

/// A signer without a holding is refused as not allowed, the contract owner like a stranger:
/// the owner has no claim on the pot beyond the shares it holds.
#[tokio::test]
async fn should_refuse_a_signer_without_a_holding_the_owner_included() {
    // The partners hold every share. The owner holds none.
    let setup = Setup::new([0, 3, 1]).await;
    setup.fill(4_000, None);

    setup
        .claim_refused(&setup.stranger, CONTRACT_FEE_CLAIM_NOT_ALLOWED, 0)
        .await;
    setup
        .claim_refused(&setup.owner, CONTRACT_FEE_CLAIM_NOT_ALLOWED, 0)
        .await;

    // The holders are paid all the same.
    let transaction = setup.platform.drive.grove.start_transaction();
    setup
        .claim_paying(&setup.partner_a, 3_000, 0, &transaction)
        .await;
    setup
        .claim_paying(&setup.partner_b, 1_000, 0, &transaction)
        .await;
}

/// A holder owed nothing is refused: before any fee arrived, right after its own claim, and
/// while what arrived is less than a credit per share.
#[tokio::test]
async fn should_refuse_a_holder_that_is_owed_nothing() {
    let setup = Setup::new([1, 1, 1]).await;

    // Nothing was ever paid into the pot.
    setup
        .claim_refused(&setup.partner_a, CONTRACT_FEES_NOTHING_TO_CLAIM, 0)
        .await;

    // 2 credits for 3 shares: no share earned a credit yet.
    setup.fill(2, None);
    setup
        .claim_refused(&setup.partner_a, CONTRACT_FEES_NOTHING_TO_CLAIM, 0)
        .await;

    // A third credit: one each. Claimed once, there is nothing more until fees arrive.
    setup.fill(1, None);
    let transaction = setup.platform.drive.grove.start_transaction();
    setup
        .claim_paying(&setup.partner_a, 1, 0, &transaction)
        .await;
    setup.commit(transaction);
    setup
        .claim_refused(&setup.partner_a, CONTRACT_FEES_NOTHING_TO_CLAIM, 0)
        .await;
    // In a later epoch too: the rule is what is owed, not the epoch.
    setup
        .claim_refused(&setup.partner_a, CONTRACT_FEES_NOTHING_TO_CLAIM, 9)
        .await;
}

/// A claim that would be paid passes check tx, first and on recheck.
#[tokio::test]
async fn should_admit_a_claim_that_is_owed_something_to_the_mempool() {
    let setup = Setup::new([1, 1, 0]).await;
    setup.fill(10, None);
    let claim = setup.claim(&setup.partner_a).await;
    assert_eq!(
        setup.check_tx_codes(&claim, CheckTxLevel::FirstTimeCheck),
        Vec::<u32>::new()
    );
    assert_eq!(
        setup.check_tx_codes(&claim, CheckTxLevel::Recheck),
        Vec::<u32>::new()
    );
}

/// A holding left with no shares still claims what it had earned, and is removed by that
/// claim: it has nothing more to earn.
#[tokio::test]
async fn should_remove_a_holding_without_shares_once_it_claimed_what_was_left() {
    let setup = Setup::new([0, 1, 1]).await;
    setup.fill(400, None);
    // As a transfer of partner A's share to partner B at index 200 leaves the two holdings:
    // both settled, A with what its share had earned and no share, B with both shares.
    setup.set_holding(
        &setup.partner_a,
        ContractFeeShareHolding {
            shares: 0,
            settled_index: 200,
            unclaimed: 200,
        },
    );
    setup.set_holding(
        &setup.partner_b,
        ContractFeeShareHolding {
            shares: 2,
            settled_index: 200,
            unclaimed: 200,
        },
    );
    setup.assert_the_pot_covers_what_is_owed(2, 400, None);

    let transaction = setup.platform.drive.grove.start_transaction();
    setup
        .claim_paying(&setup.partner_a, 200, 0, &transaction)
        .await;
    assert_eq!(setup.holding(&setup.partner_a, Some(&transaction)), None);
    setup.commit(transaction);
    setup.assert_the_pot_covers_what_is_owed(2, 400, None);

    // Without a holding it is a stranger to the pot from then on.
    setup
        .claim_refused(&setup.partner_a, CONTRACT_FEE_CLAIM_NOT_ALLOWED, 0)
        .await;

    // What arrives later is all partner B's.
    setup.fill(100, None);
    let transaction = setup.platform.drive.grove.start_transaction();
    setup
        .claim_paying(&setup.partner_b, 300, 0, &transaction)
        .await;
    assert_eq!(
        setup.holding(&setup.partner_b, Some(&transaction)),
        held(2, 250)
    );
    assert_eq!(setup.pot(Some(&transaction)), 0);
}

/// The moderators pot of a contract with fee shares is no holder's: it is claimed as on any
/// other contract, and this contract declares no moderation, so by nobody.
#[tokio::test]
async fn should_leave_the_moderators_pot_of_a_contract_with_fee_shares_to_its_team() {
    let setup = Setup::new([1, 1, 0]).await;
    setup.apply(
        vec![DriveOperation::ContractFeePotOperation(
            ContractFeePotOperationType::AddToPot {
                contract_id: setup.contract.id(),
                pot: ContractFeePot::Moderators,
                amount: 1_000,
            },
        )],
        None,
    );
    for actor in [&setup.partner_a, &setup.owner] {
        let claim = setup.claim_of(actor, ContractFeePot::Moderators).await;
        let transaction = setup.platform.drive.grove.start_transaction();
        assert_paid_with_code(
            &setup.process(&claim, 0, &transaction),
            CONTRACT_FEE_CLAIM_NOT_ALLOWED,
        );
    }
}

/// The largest declaration, a pot near the most credits there can be, and a holder of one
/// share: each is paid to the credit, and less than a credit per share waits.
#[tokio::test]
async fn should_pay_out_the_largest_pot_between_a_million_shares() {
    const TOTAL: u32 = 1_000_000;
    let setup = Setup::new([1, TOTAL - 2, 1]).await;
    let transaction = setup.platform.drive.grove.start_transaction();
    let tx = Some(&transaction);

    // The most a pot can hold, less 1,000 Dash for what the identities of this platform hold:
    // the credits of a chain all fit under the maximum together.
    let received = MAX_CREDITS - 100_000_000_000_000;
    setup.fill(received, tx);
    setup.assert_the_pot_covers_what_is_owed(TOTAL, received, tx);
    let per_share = received / Credits::from(TOTAL);
    assert_eq!(per_share, 9_223_272_036_854);

    // One share.
    setup
        .claim_paying(&setup.owner, per_share, 0, &transaction)
        .await;
    setup.assert_the_pot_covers_what_is_owed(TOTAL, received, tx);
    // 999,998 shares.
    setup
        .claim_paying(
            &setup.partner_a,
            per_share * Credits::from(TOTAL - 2),
            0,
            &transaction,
        )
        .await;
    setup.assert_the_pot_covers_what_is_owed(TOTAL, received, tx);
    setup
        .claim_paying(&setup.partner_b, per_share, 0, &transaction)
        .await;

    let remainder = received - per_share * Credits::from(TOTAL);
    assert_eq!(setup.pot(tx), remainder);
    assert!(remainder < Credits::from(TOTAL));
    assert_eq!(setup.paid_out(tx), u128::from(received - remainder));
    assert_eq!(
        setup.holding(&setup.owner, tx),
        held(1, u128::from(per_share))
    );
}

/// A contract of one share: its holder is owed everything the pot takes in, to the credit.
#[tokio::test]
async fn should_pay_the_holder_of_the_only_share_everything() {
    let setup = Setup::new([0, 1, 0]).await;
    let transaction = setup.platform.drive.grove.start_transaction();
    let tx = Some(&transaction);
    setup.fill(1, tx);
    setup
        .claim_paying(&setup.partner_a, 1, 0, &transaction)
        .await;
    setup.fill(987_654_321, tx);
    setup
        .claim_paying(&setup.partner_a, 987_654_321, 0, &transaction)
        .await;
    assert_eq!(setup.pot(tx), 0);
    assert_eq!(setup.holding(&setup.partner_a, tx), held(1, 987_654_322));
}

/// The proof of a claim shows the claimant's balance and holding, the pot and what was paid
/// out, read from one state, and what the holding is owed there: nothing, right after a claim.
#[tokio::test]
async fn should_prove_the_claimants_balance_and_holding_with_the_pot_and_what_was_paid_out() {
    let setup = Setup::new([1, 2, 0]).await;
    setup.fill(900, None);
    let claim = setup.claim(&setup.partner_a).await;
    let transaction = setup.platform.drive.grove.start_transaction();
    assert_success(&setup.process(&claim, 5, &transaction));
    setup.commit(transaction);

    let (_, root_hash, result) = setup.prove_and_verify(&claim);

    assert_eq!(root_hash, setup.root_hash());
    assert_eq!((setup.pot(None), setup.paid_out(None)), (300, 600));
    assert_eq!(result, setup.claim_state(&setup.partner_a, held(2, 300), 0));
}

/// A fee that reaches the pot after the claim, in the same block or a later one, is owed to
/// the same holding again. The proof of the claim then shows an amount owed, although the
/// claim executed: the verifier reports it and requires nothing of it.
#[tokio::test]
async fn should_show_what_a_later_fee_left_owed_without_refusing_the_proof() {
    let setup = Setup::new([1, 2, 0]).await;
    setup.fill(900, None);
    let claim = setup.claim(&setup.partner_a).await;
    let transaction = setup.platform.drive.grove.start_transaction();
    assert_success(&setup.process(&claim, 5, &transaction));
    // 30 more credits arrive in the block of the claim, after it: 10 a share.
    setup.fill(30, Some(&transaction));
    setup.commit(transaction);

    let (_, root_hash, result) = setup.prove_and_verify(&claim);

    assert_eq!(root_hash, setup.root_hash());
    assert_eq!((setup.pot(None), setup.paid_out(None)), (330, 600));
    assert_eq!(
        result,
        setup.claim_state(&setup.partner_a, held(2, 300), 20)
    );

    // A holder that never claimed shows the same kind of state: what it is owed, 310, tells
    // nobody whether a claim executed.
    let by_the_owner = setup.claim(&setup.owner).await;
    let (_, _, result) = setup.prove_and_verify(&by_the_owner);
    assert_eq!(result, setup.claim_state(&setup.owner, held(1, 0), 310));
}

/// Once the claim removed the holding, the proof shows that the claimant holds none.
#[tokio::test]
async fn should_prove_that_a_removed_holding_is_gone() {
    let setup = Setup::new([0, 1, 1]).await;
    setup.fill(100, None);
    setup.set_holding(
        &setup.partner_a,
        ContractFeeShareHolding {
            shares: 0,
            settled_index: 50,
            unclaimed: 50,
        },
    );
    setup.set_holding(
        &setup.partner_b,
        ContractFeeShareHolding {
            shares: 2,
            settled_index: 50,
            unclaimed: 50,
        },
    );
    let claim = setup.claim(&setup.partner_a).await;
    let transaction = setup.platform.drive.grove.start_transaction();
    assert_success(&setup.process(&claim, 0, &transaction));
    setup.commit(transaction);

    let (_, root_hash, result) = setup.prove_and_verify(&claim);

    assert_eq!(root_hash, setup.root_hash());
    assert_eq!((setup.pot(None), setup.paid_out(None)), (50, 50));
    assert_eq!(result, setup.claim_state(&setup.partner_a, None, 0));

    // An identity that never held a share is proved the same way: its balance, and that it
    // holds none.
    let by_a_stranger = setup.claim(&setup.stranger).await;
    let (_, _, result) = setup.prove_and_verify(&by_a_stranger);
    assert_eq!(result, setup.claim_state(&setup.stranger, None, 0));
}

/// A proof altered anywhere no longer leads to the state's root hash, and the proof of
/// another holder's claim does not verify for this one.
#[tokio::test]
async fn should_not_verify_a_tampered_proof_or_the_proof_of_another_claim() {
    let setup = Setup::new([1, 2, 0]).await;
    setup.fill(900, None);
    let claim = setup.claim(&setup.partner_a).await;
    let other_claim = setup.claim(&setup.owner).await;
    let transaction = setup.platform.drive.grove.start_transaction();
    assert_success(&setup.process(&claim, 0, &transaction));
    assert_success(&setup.process(&other_claim, 0, &transaction));
    setup.commit(transaction);
    let state_root_hash = setup.root_hash();

    let (proof, root_hash, result) = setup.prove_and_verify(&claim);
    assert_eq!(root_hash, state_root_hash);

    // Every byte of the proof matters: flipped, it either does not verify, or leads to
    // another root hash than the one the block signs, or no longer shows this result.
    for position in 0..proof.len() {
        let mut tampered = proof.clone();
        tampered[position] ^= 0x01;
        match setup.verify(&claim, &tampered) {
            Err(_) => {}
            Ok((tampered_root_hash, outcome)) => assert!(
                tampered_root_hash != state_root_hash || outcome.into_result() != result,
                "the proof verifies to the same state with byte {position} flipped"
            ),
        }
    }

    // The proof of the owner's claim holds the owner's balance and holding, not partner A's.
    let (other_proof, _, other_result) = setup.prove_and_verify(&other_claim);
    assert_eq!(
        other_result,
        setup.claim_state(&setup.owner, held(1, 300), 0)
    );
    assert!(
        setup.verify(&claim, &other_proof).is_err(),
        "the proof of another holder's claim verified for this one"
    );
}

/// The proof of a claim of an owner pot is of the same keys whatever the contract declares,
/// so it verifies with the contract from before it declared fee shares too. That contract
/// cannot say how many shares there are, so the proof is read as the payout of the whole pot
/// there: refused, as ever, for a pot that was never paid out whole, and saying why.
#[tokio::test]
async fn should_tell_a_verifier_whose_contract_is_from_before_the_fee_shares() {
    let setup = Setup::new([1, 2, 0]).await;
    setup.fill(900, None);
    let claim = setup.claim(&setup.partner_a).await;
    let transaction = setup.platform.drive.grove.start_transaction();
    assert_success(&setup.process(&claim, 0, &transaction));
    setup.commit(transaction);
    let proof = setup.prove(&claim);
    let mut stale = setup.contract.clone();
    stale.set_config(stale.config().clone().with_fee_shares(None));

    let error = setup
        .verify_knowing(&stale, &claim, &proof)
        .expect_err("no payout of the whole pot is shown");
    assert!(
        matches!(
            &error,
            drive::error::Error::Proof(drive::error::proof::ProofError::IncorrectProof(message))
                if message.contains("from before the fee shares")
        ),
        "{error}"
    );

    // The state before a block is read alike with either contract: the keys are the same.
    assert_eq!(
        setup.read_entries_knowing(&stale, &claim, &proof),
        setup.read_entries_knowing(&setup.contract, &claim, &proof)
    );
}

/// The state before a claim is read from the same keys, each a value or absent: the
/// claimant's balance, the pot, its last claim, what was paid out and the claimant's holding.
#[tokio::test]
async fn should_read_the_state_before_a_claim_as_the_five_keys_of_the_claim() {
    let setup = Setup::new([1, 2, 0]).await;
    setup.fill(900, None);
    let claim = setup.claim(&setup.partner_a).await;
    let by_a_stranger = setup.claim(&setup.stranger).await;

    // The pot's last claim is absent for both: nobody was ever paid the whole pot. A stranger
    // has no holding either.
    for (transition, claimant, absent) in [
        (&claim, &setup.partner_a, 1),
        (&by_a_stranger, &setup.stranger, 2),
    ] {
        let proof = setup.prove(transition);
        let (root_hash, entries) = setup.read_entries_knowing(&setup.contract, transition, &proof);

        assert_eq!(root_hash, setup.root_hash());
        assert_eq!(entries.len(), 5, "{entries:?}");
        assert_eq!(
            entries
                .iter()
                .filter(|entry| matches!(entry.state, EntryState::Absent))
                .count(),
            absent,
            "{entries:?}"
        );
        assert!(
            entries.iter().any(|entry| entry.key
                == StateKey::IdentityCreditBalance {
                    identity_id: claimant.id()
                }
                && entry.state
                    == EntryState::Value(StateValue::Credits(setup.credits(claimant, None)))),
            "{entries:?}"
        );
    }
}

/// An owner claims the whole pot, and an update adds fee shares to the contract, in one
/// block. The state before that block holds no fee shares and the state after it does, and
/// the two proofs of the claim are of the same keys all the same, so both are read with the
/// contract from before the update and with the one after it.
#[tokio::test]
async fn should_read_both_sides_of_the_block_that_pays_the_owner_and_then_adds_fee_shares() {
    let setup = Setup::new([0, 0, 0]).await;
    setup.fill(900, None);
    let before_update = setup.contract.clone();
    let claim = setup.claim(&setup.owner).await;
    let (update, after_update) = fee_shares_update(&setup, [1, 2, 0]).await;

    // The state the block before left: the pot, and no fee shares.
    let proof_before = setup.prove(&claim);
    let root_before = setup.root_hash();
    let owner_balance_before = setup.credits(&setup.owner, None);

    // One block: the claim, then the first declaration of fee shares.
    const EPOCH: EpochIndex = 3;
    let transaction = setup.platform.drive.grove.start_transaction();
    let claimed = setup.process(&claim, EPOCH, &transaction);
    assert_success(&claimed);
    let updated = setup.process(&update, EPOCH, &transaction);
    assert_success(&updated);
    setup.commit(transaction);
    let proof_after = setup.prove(&claim);
    let root_after = setup.root_hash();
    assert_ne!(root_before, root_after);
    assert_eq!(setup.pot(None), 0);
    assert_eq!(setup.paid_out(None), 0);
    let owner_balance_after = setup.credits(&setup.owner, None);
    let last_claim = ContractFeePotLastClaim {
        epoch_index: EPOCH,
        time_ms: 1_700_000_000_000 + u64::from(EPOCH) * 1_000,
        claimant_id: setup.owner.id(),
    };

    for (known, known_contract) in [
        ("the contract from before the update", &before_update),
        ("the updated contract", &after_update),
    ] {
        // Before the block, with either contract: the owner's balance and the pot, and
        // neither a last claim nor anything of fee shares.
        let (root_hash, entries) =
            setup.read_entries_knowing(known_contract, &claim, &proof_before);
        assert_eq!(root_hash, root_before, "{known}");
        assert_eq!(entries.len(), 5, "{known}: {entries:?}");
        assert_eq!(
            entries
                .iter()
                .filter(|entry| matches!(entry.state, EntryState::Absent))
                .count(),
            3,
            "{known}: {entries:?}"
        );
        assert!(
            entries.contains(&StateEntry {
                key: StateKey::IdentityCreditBalance {
                    identity_id: setup.owner.id()
                },
                state: EntryState::Value(StateValue::Credits(owner_balance_before)),
            }),
            "{known}: {entries:?}"
        );

        // The same reader takes the state after the block, of the same five keys: now only
        // the owner's balance, the pot, its last claim, what was paid out and the holding
        // the declaration gave the owner.
        let (root_hash, entries) = setup.read_entries_knowing(known_contract, &claim, &proof_after);
        assert_eq!(root_hash, root_after, "{known}");
        assert_eq!(entries.len(), 5, "{known}: {entries:?}");
        assert!(
            entries
                .iter()
                .all(|entry| !matches!(entry.state, EntryState::Absent)),
            "{known}: {entries:?}"
        );
    }

    // After the block, with the contract from before the update: the payout of the whole pot,
    // whose last claim names this claimant and this block.
    let (root_hash, outcome) = setup
        .verify_knowing(&before_update, &claim, &proof_after)
        .expect("expected the proof to verify with the contract from before the update");
    assert_eq!(root_hash, root_after);
    assert!(!outcome.is_execution_proved());
    assert_eq!(
        outcome.into_result(),
        StateTransitionProofResult::VerifiedContractFeeClaim(
            setup.contract.id(),
            ContractFeePot::Owner,
            last_claim,
            0,
            BTreeMap::from([(setup.owner.id(), owner_balance_after)]),
        )
    );

    // With the updated contract: the fee shares the block left, and the same last claim.
    let (root_hash, outcome) = setup
        .verify_knowing(&after_update, &claim, &proof_after)
        .expect("expected the proof to verify with the updated contract");
    assert_eq!(root_hash, root_after);
    assert!(!outcome.is_execution_proved());
    assert_eq!(
        outcome.into_result(),
        StateTransitionProofResult::VerifiedContractFeeShareClaim(ContractFeeShareClaimState {
            contract_id: setup.contract.id(),
            claimant_id: setup.owner.id(),
            balance: owner_balance_after,
            holding: held(1, 0),
            pot_credits: 0,
            paid_out: 0,
            owed: 0,
            last_claim: Some(last_claim),
        })
    );
    // The owner was paid the pot, and paid for the claim and for the update.
    assert_eq!(
        owner_balance_after,
        owner_balance_before + 900 - gas(&claimed) - gas(&updated)
    );

    // The state before the block holds no fee shares, so the updated contract reads a proof
    // of the block's own state before the update as the payout of the whole pot too: here
    // there is none yet, and it says so as a producer before fee shares does.
    let error = setup
        .verify_knowing(&after_update, &claim, &proof_before)
        .expect_err("nothing was claimed before the block");
    assert!(
        error
            .to_string()
            .contains("does not show a claim of the owner fee pot"),
        "{error}"
    );
}

/// The credits one share has earned pass 64 bits once the pot of a contract of one share
/// took in more than 64 bits hold over its life. A claim there is paid like any other,
/// through check tx and a block: it used to be refused for good.
#[tokio::test]
async fn should_still_pay_a_claim_after_a_lifetime_turnover_above_64_bits() {
    let setup = Setup::new([0, 1, 0]).await;
    let old_limit = u128::from(u64::MAX);
    // Everything the pot ever took in was claimed by the one holder: 10 credits short of
    // what 64 bits hold.
    setup.set_paid_out(old_limit - 10);
    setup.set_holding(
        &setup.partner_a,
        ContractFeeShareHolding {
            shares: 1,
            settled_index: old_limit - 10,
            unclaimed: 0,
        },
    );
    // 100 more credits arrive: the index is 2^64 + 89.
    setup.fill(100, None);
    assert_eq!(fee_shares_index(100, old_limit - 10, 1), Ok(old_limit + 90));

    let claim = setup.claim(&setup.partner_a).await;
    assert_eq!(
        setup.check_tx_codes(&claim, CheckTxLevel::FirstTimeCheck),
        Vec::<u32>::new()
    );
    assert_eq!(
        setup.check_tx_codes(&claim, CheckTxLevel::Recheck),
        Vec::<u32>::new()
    );
    let transaction = setup.platform.drive.grove.start_transaction();
    setup.process_claim_paying(&claim, &setup.partner_a, 100, 0, &transaction);
    setup.commit(transaction);
    assert_eq!(setup.pot(None), 0);
    assert_eq!(setup.paid_out(None), old_limit + 90);
    assert_eq!(
        setup.holding(&setup.partner_a, None),
        held(1, old_limit + 90)
    );

    // And again, from a state that is above 64 bits already.
    setup.fill(7, None);
    let transaction = setup.platform.drive.grove.start_transaction();
    setup
        .claim_paying(&setup.partner_a, 7, 0, &transaction)
        .await;
    setup.commit(transaction);
    assert_eq!(setup.paid_out(None), old_limit + 97);

    // The proof of the claim carries the wide numbers as they are.
    let again = setup.claim(&setup.partner_a).await;
    let (_, _, result) = setup.prove_and_verify(&again);
    assert_eq!(
        result,
        setup.claim_state(&setup.partner_a, held(1, old_limit + 97), 0)
    );
}

/// Two holders of a contract whose shareholders were paid a thousand times what 64 bits hold:
/// each is paid its part of what came in since it was settled, to the credit, and the pot
/// covers what is owed at every step.
#[tokio::test]
async fn should_pay_holders_settled_above_64_bits_each_its_part() {
    let setup = Setup::new([0, 1, 1]).await;
    let paid_out_before = u128::from(u64::MAX) * 1_000;
    setup.set_paid_out(paid_out_before);
    let settled_index = fee_shares_index(0, paid_out_before, 2).expect("expected an index");
    assert!(settled_index > u128::from(u64::MAX));
    for partner in [&setup.partner_a, &setup.partner_b] {
        setup.set_holding(
            partner,
            ContractFeeShareHolding {
                shares: 1,
                settled_index,
                unclaimed: 0,
            },
        );
    }
    setup.fill(101, None);
    assert_eq!(setup.owed(&setup.partner_a, 2, None), 50);
    assert_eq!(setup.owed(&setup.partner_b, 2, None), 50);

    let transaction = setup.platform.drive.grove.start_transaction();
    let tx = Some(&transaction);
    setup
        .claim_paying(&setup.partner_b, 50, 0, &transaction)
        .await;
    assert_eq!(setup.owed(&setup.partner_a, 2, tx), 50);
    assert_eq!(setup.owed(&setup.partner_b, 2, tx), 0);
    setup
        .claim_paying(&setup.partner_a, 50, 0, &transaction)
        .await;
    // The credit the division left over waits in the pot.
    assert_eq!(setup.pot(tx), 1);
    assert_eq!(setup.paid_out(tx), paid_out_before + 100);
    assert_eq!(
        setup.holding(&setup.partner_a, tx),
        held(1, settled_index + 50)
    );
    setup.commit(transaction);

    // Owed nothing now, each is refused like any holder owed nothing.
    setup
        .claim_refused(&setup.partner_a, CONTRACT_FEES_NOTHING_TO_CLAIM, 0)
        .await;
}

/// No number of claims fills 128 bits, so a total paid out that cannot take what is in the
/// pot, or that makes a holding owed more than credits hold, is state nothing writes: an
/// internal error of the transition, never a refusal the signer pays for, a payout or a panic.
#[tokio::test]
async fn should_answer_a_paid_out_total_that_does_not_fit_with_an_internal_error() {
    for paid_out in [
        // With the 10 credits in the pot, more than 128 bits hold.
        u128::MAX,
        // With them, the largest number there is: one of two shares is then owed half of it.
        u128::MAX - 10,
    ] {
        let setup = Setup::new([0, 1, 1]).await;
        setup.set_paid_out(paid_out);
        setup.fill(10, None);
        let claim = setup.claim(&setup.partner_a).await;
        let transaction = setup.platform.drive.grove.start_transaction();
        let balance_before = setup.credits(&setup.partner_a, Some(&transaction));

        let result = setup.process(&claim, 0, &transaction);

        assert!(
            matches!(result, StateTransitionExecutionResult::InternalError(_)),
            "expected an internal error, got {result:?}"
        );
        assert_eq!(
            setup.credits(&setup.partner_a, Some(&transaction)),
            balance_before
        );
        assert_eq!(setup.pot(Some(&transaction)), 10);
        assert_eq!(setup.paid_out(Some(&transaction)), paid_out);
        assert_eq!(
            setup.holding(&setup.partner_a, Some(&transaction)),
            held(1, 0)
        );
    }
}

/// State that nothing writes (a holding settled above the index, a holding owed more than the
/// pot holds) is an internal error of the transition, never a panic and never a payout.
#[tokio::test]
async fn should_answer_corrupted_holdings_with_an_internal_error() {
    for corrupted in [
        // Settled above the index.
        ContractFeeShareHolding {
            shares: 1,
            settled_index: 1_000,
            unclaimed: 0,
        },
        // Owed more than the pot holds.
        ContractFeeShareHolding {
            shares: 1,
            settled_index: 0,
            unclaimed: 1_000,
        },
    ] {
        let setup = Setup::new([0, 1, 1]).await;
        setup.fill(10, None);
        setup.set_holding(&setup.partner_a, corrupted);
        let claim = setup.claim(&setup.partner_a).await;
        let transaction = setup.platform.drive.grove.start_transaction();
        let balance_before = setup.credits(&setup.partner_a, Some(&transaction));

        let result = setup.process(&claim, 0, &transaction);

        assert!(
            matches!(result, StateTransitionExecutionResult::InternalError(_)),
            "expected an internal error, got {result:?}"
        );
        assert_eq!(
            setup.credits(&setup.partner_a, Some(&transaction)),
            balance_before
        );
        assert_eq!(setup.pot(Some(&transaction)), 10);
        assert_eq!(setup.paid_out(Some(&transaction)), 0);
    }
}

/// Generation 1 of the claim against generation 0, the one protocol versions 14 and 15 run:
/// for the moderators pot, and for the owner pot of a contract without fee shares, the two
/// give the same outcome, bill the same operations and lead to the same Drive operations.
mod generations {
    use super::*;
    use crate::execution::types::execution_operation::ValidationOperation;
    use crate::execution::types::state_transition_execution_context::{
        StateTransitionExecutionContext, StateTransitionExecutionContextMethodsV0,
    };
    use crate::execution::validation::state_transition::contract_fee_claim::state::v0::ContractFeeClaimStateTransitionStateValidationV0;
    use crate::execution::validation::state_transition::contract_fee_claim::state::v1::ContractFeeClaimStateTransitionStateValidationV1;
    use dpp::prelude::ConsensusValidationResult;
    use dpp::version::DefaultForPlatformVersion;
    use drive::state_transition_action::action_convert_to_operations::DriveHighLevelOperationConverter;
    use drive::state_transition_action::contract::contract_fee_claim::v0::ContractFeeShareClaimSettlement;
    use drive::state_transition_action::StateTransitionAction;

    /// Builds the action of `transition` against committed state by generation 0 or 1, with
    /// the operations that billed.
    fn transform(
        setup: &Setup,
        transition: &StateTransition,
        generation: u16,
        epoch_index: EpochIndex,
    ) -> (
        ConsensusValidationResult<StateTransitionAction>,
        Vec<ValidationOperation>,
    ) {
        let StateTransition::ContractFeeClaim(claim) = transition else {
            panic!("expected a contract fee claim");
        };
        let state = setup.platform.state.load();
        let platform_ref = PlatformRef {
            drive: &setup.platform.drive,
            state: &state,
            config: &setup.platform.config,
            core_rpc: &setup.platform.core_rpc,
        };
        let block_info = BlockInfo {
            epoch: Epoch::new(epoch_index).expect("expected an epoch"),
            ..Default::default()
        };
        let mut execution_context =
            StateTransitionExecutionContext::default_for_platform_version(setup.platform_version)
                .expect("expected an execution context");
        let result = match generation {
            0 => claim.transform_into_action_v0(
                &platform_ref,
                &block_info,
                &mut execution_context,
                None,
                setup.platform_version,
            ),
            1 => claim.transform_into_action_v1(
                &platform_ref,
                &block_info,
                &mut execution_context,
                None,
                setup.platform_version,
            ),
            other => panic!("no generation {other}"),
        }
        .expect("expected the claim to be judged");
        (result, execution_context.operations_consume())
    }

    /// The Drive operations of `action` under generation 0 or 1 of the claim's conversion
    fn drive_operations(setup: &Setup, action: &StateTransitionAction, generation: u16) -> String {
        let mut platform_version = setup.platform_version.clone();
        platform_version
            .drive
            .methods
            .state_transitions
            .convert_to_high_level_operations
            .contract_fee_claim_transition = generation;
        let operations = action
            .clone()
            .into_high_level_drive_operations(&Epoch::new(0).expect("epoch"), &platform_version)
            .expect("expected the action to convert");
        format!("{operations:?}")
    }

    /// Judges `transition` by both generations and holds them to the same result, the same
    /// billed operations and the same Drive operations. Returns the consensus codes.
    fn assert_judged_alike(
        setup: &Setup,
        transition: &StateTransition,
        epoch_index: EpochIndex,
    ) -> Vec<u32> {
        let (result_0, billed_0) = transform(setup, transition, 0, epoch_index);
        let (result_1, billed_1) = transform(setup, transition, 1, epoch_index);

        assert_eq!(result_1.errors, result_0.errors);
        assert_eq!(billed_1, billed_0, "the generations bill different reads");
        let action_0 = result_0.data.expect("expected an action");
        let action_1 = result_1.data.expect("expected an action");
        assert_eq!(format!("{action_1:?}"), format!("{action_0:?}"));
        // Either conversion of either action: all four are one list of operations.
        let expected = drive_operations(setup, &action_0, 0);
        assert_eq!(drive_operations(setup, &action_0, 1), expected);
        assert_eq!(drive_operations(setup, &action_1, 0), expected);
        assert_eq!(drive_operations(setup, &action_1, 1), expected);
        result_0.errors.iter().map(|error| error.code()).collect()
    }

    #[tokio::test]
    async fn should_claim_the_owner_pot_of_a_contract_without_fee_shares_as_generation_0_does() {
        for platform_version in [PlatformVersion::latest(), version()] {
            let setup = Setup::new_at([0, 0, 0], false, platform_version).await;

            // An empty pot.
            let claim = setup.claim(&setup.owner).await;
            assert_eq!(
                assert_judged_alike(&setup, &claim, 2),
                vec![CONTRACT_FEES_NOTHING_TO_CLAIM]
            );

            setup.fill(500, None);
            // The owner is paid the whole pot.
            let claim = setup.claim(&setup.owner).await;
            assert_eq!(assert_judged_alike(&setup, &claim, 2), Vec::<u32>::new());
            // Nobody else may claim it.
            let by_a_stranger = setup.claim(&setup.stranger).await;
            assert_eq!(
                assert_judged_alike(&setup, &by_a_stranger, 2),
                vec![CONTRACT_FEE_CLAIM_NOT_ALLOWED]
            );

            // Once claimed, not again in the same epoch, and again in the next.
            let transaction = setup.platform.drive.grove.start_transaction();
            assert_success(&setup.process(&claim, 2, &transaction));
            setup.commit(transaction);
            setup.fill(500, None);
            let again = setup.claim(&setup.owner).await;
            assert_eq!(
                assert_judged_alike(&setup, &again, 2),
                vec![CONTRACT_FEES_ALREADY_CLAIMED_THIS_EPOCH]
            );
            assert_eq!(assert_judged_alike(&setup, &again, 3), Vec::<u32>::new());
        }
    }

    #[tokio::test]
    async fn should_claim_the_moderators_pot_as_generation_0_does() {
        // Without fee shares at both versions, and with them where they can be declared.
        for (platform_version, shares) in [
            (PlatformVersion::latest(), [0, 0, 0]),
            (version(), [0, 0, 0]),
            (version(), [1, 1, 1]),
        ] {
            let setup = Setup::new_at(shares, true, platform_version).await;
            setup.fill_pot(ContractFeePot::Moderators, 1_001, None);

            // A member of the team claims for the team.
            let claim = setup
                .claim_of(&setup.partner_a, ContractFeePot::Moderators)
                .await;
            assert_eq!(assert_judged_alike(&setup, &claim, 2), Vec::<u32>::new());
            // The owner is not on the team, with or without shares.
            let by_the_owner = setup
                .claim_of(&setup.owner, ContractFeePot::Moderators)
                .await;
            assert_eq!(
                assert_judged_alike(&setup, &by_the_owner, 2),
                vec![CONTRACT_FEE_CLAIM_NOT_ALLOWED]
            );

            let transaction = setup.platform.drive.grove.start_transaction();
            assert_success(&setup.process(&claim, 2, &transaction));
            setup.commit(transaction);
            setup.fill_pot(ContractFeePot::Moderators, 1_001, None);
            let again = setup
                .claim_of(&setup.partner_b, ContractFeePot::Moderators)
                .await;
            assert_eq!(
                assert_judged_alike(&setup, &again, 2),
                vec![CONTRACT_FEES_ALREADY_CLAIMED_THIS_EPOCH]
            );
            assert_eq!(assert_judged_alike(&setup, &again, 3), Vec::<u32>::new());
        }
    }

    /// The two generations part only on the owner pot of a contract that declares fee shares:
    /// generation 0 would pay the whole pot to the owner, generation 1 pays a holder its own.
    #[tokio::test]
    async fn should_part_from_generation_0_only_on_the_owner_pot_of_a_contract_with_fee_shares() {
        let setup = Setup::new([1, 3, 0]).await;
        setup.fill(400, None);

        let claim = setup.claim(&setup.partner_a).await;
        let (result_0, _) = transform(&setup, &claim, 0, 0);
        let (result_1, _) = transform(&setup, &claim, 1, 0);
        assert_eq!(
            result_0
                .errors
                .iter()
                .map(|error| error.code())
                .collect::<Vec<_>>(),
            vec![CONTRACT_FEE_CLAIM_NOT_ALLOWED],
            "generation 0 knows the owner alone"
        );
        assert!(result_1.errors.is_empty(), "{:?}", result_1.errors);
        let Some(StateTransitionAction::ContractFeeClaimAction(action)) = result_1.data else {
            panic!("expected a claim action");
        };
        assert_eq!(
            action.payouts(),
            &BTreeMap::from([(setup.partner_a.id(), 300)])
        );
        assert_eq!(
            action.fee_share_settlement(),
            held(3, 100).map(ContractFeeShareClaimSettlement::Updated)
        );
    }
}
