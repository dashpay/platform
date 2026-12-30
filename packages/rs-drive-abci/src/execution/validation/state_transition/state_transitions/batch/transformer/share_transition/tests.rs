//! The transfer of fee shares, through the whole processing pipeline: both holdings are
//! settled before the shares move, the lock and release rules of the declaration hold, a
//! refusal is paid for and changes nothing else, a batch of several items lets each item see
//! what the ones before it left, check tx reserves what a block bills, and the proof shows
//! both holdings.
//!
//! Fee shares exist from protocol version 16: these run under the latest protocol version.

use super::{share_transition_reservation, transform_share_transitions_within_contract};
use crate::error::execution::ExecutionError;
use crate::error::Error;
use crate::execution::check_tx::CheckTxLevel;
use crate::execution::types::check_tx_reservation::CheckTxReservation;
use crate::execution::types::execution_operation::ValidationOperation;
use crate::execution::types::state_transition_execution_context::StateTransitionExecutionContext;
use crate::execution::validation::state_transition::processor::v1::tests::signed_with;
use crate::execution::validation::state_transition::state_transitions::contract_user_moderation::tests::{
    assert_paid_with_code, assert_success, assert_unpaid_with_code, Actor, CRITICAL_KEY_ID,
};
use crate::execution::validation::state_transition::processor::advanced_structure_with_state::StateTransitionStructureKnownInStateValidationV0;
use crate::execution::validation::state_transition::transformer::StateTransitionSignerAwareActionTransformer;
use crate::execution::validation::state_transition::ValidationMode;
use crate::platform_types::platform::PlatformRef;
use crate::platform_types::platform_state::PlatformStateV0Methods;
use crate::platform_types::state_transitions_processing_result::StateTransitionExecutionResult;
use crate::rpc::core::MockCoreRPCLike;
use crate::test::helpers::setup::{TempPlatform, TestPlatformBuilder};
use dpp::block::block_info::BlockInfo;
use dpp::block::epoch::Epoch;
use dpp::consensus::codes::ErrorWithCode;
use dpp::data_contract::accessors::v0::{DataContractV0Getters, DataContractV0Setters};
use dpp::data_contract::config::fee_shares::accounting::fee_shares_index;
use dpp::data_contract::config::fee_shares::v0::ContractFeeSharesV0;
use dpp::data_contract::config::fee_shares::{
    ContractFeeShareAllocation, ContractFeeShareTransferState, ContractFeeShares,
    FeeShareReleaseRule, GradualFeeShareRelease,
};
use dpp::data_contract::document_type::action_fees::ContractFeePot;
use dpp::data_contract::DataContract;
use dpp::fee::Credits;
use dpp::identity::accessors::IdentityGettersV0;
use dpp::identity::identity_public_key::accessors::v0::IdentityPublicKeyGettersV0;
use dpp::identity::contract_bounds::ContractBounds;
use dpp::identity::{IdentityPublicKey, KeyType, Purpose, SecurityLevel, TimestampMillis};
use dpp::platform_value::Identifier;
use dpp::prelude::IdentityNonce;
use dpp::serialization::PlatformSerializable;
use dpp::state_transition::batch_transition::batched_transition::share_transition::ShareTransition;
use dpp::state_transition::batch_transition::batched_transition::BatchedTransition;
use dpp::state_transition::batch_transition::share_base_transition::v0::ShareBaseTransitionV0;
use dpp::state_transition::batch_transition::share_base_transition::ShareBaseTransition;
use dpp::state_transition::batch_transition::share_transfer_transition::{
    ShareTransferTransition, ShareTransferTransitionV0,
};
use dpp::state_transition::batch_transition::{BatchTransition, BatchTransitionV1};
use dpp::state_transition::contract_fee_claim_transition::methods::ContractFeeClaimTransitionMethodsV0;
use dpp::state_transition::contract_fee_claim_transition::ContractFeeClaimTransition;
use dpp::state_transition::data_contract_create_transition::methods::DataContractCreateTransitionMethodsV0;
use dpp::state_transition::data_contract_create_transition::DataContractCreateTransition;
use dpp::state_transition::proof_result::{
    BatchItemKind, EntryState, StateKey, StateTransitionProofOutcome, StateTransitionProofResult,
    StateValue,
};
use dpp::state_transition::StateTransition;
use dpp::tests::fixtures::get_data_contract_fixture;
use dpp::version::PlatformVersion;
use drive::drive::contract::fee_pots::types::ContractFeeShareHolding;
use dpp::data_contract::config::fee_shares::{FeeShareHoldingAfterTransfer, FeeShareTransferSettlement};
use dpp::version::DefaultForPlatformVersion;
use drive::state_transition_action::batch::batched_transition::share_transition::share_transfer_transition_action::ShareTransferTransitionAction;
use drive::state_transition_action::batch::batched_transition::share_transition::ShareTransitionAction;
use drive::state_transition_action::batch::batched_transition::BatchedTransitionAction;
use drive::state_transition_action::batch::v0::BatchTransitionActionV0;
use drive::state_transition_action::batch::BatchTransitionAction;
use drive::state_transition_action::StateTransitionAction;
use drive::drive::Drive;
use drive::grovedb::Transaction;
use drive::util::batch::drive_op_batch::ContractFeePotOperationType;
use drive::util::batch::DriveOperation;
use rand::rngs::StdRng;
use rand::SeedableRng;
use std::collections::BTreeMap;
use std::sync::Arc;

const DATA_CONTRACT_NOT_PRESENT: u32 = 10400;
const MAX_TRANSITIONS_EXCEEDED: u32 = 10412;
const NON_INCREASING_BATCH_NONCE: u32 = 10429;
const NOT_ACTIVE: u32 = 10603;
const INVALID_SIGNATURE_PUBLIC_KEY_SECURITY_LEVEL: u32 = 20004;
const CONTRACT_BOUNDED_KEY_OUT_OF_BOUNDS: u32 = 20014;
const INVALID_FEE_SHARE_AMOUNT: u32 = 10907;
const FEE_SHARE_TRANSFER_TO_OURSELF: u32 = 10908;
const RECIPIENT_IDENTITY_DOES_NOT_EXIST: u32 = 40216;
const CONTRACT_FEE_CLAIM_NOT_ALLOWED: u32 = 41113;
const FEE_SHARES_NOT_DECLARED: u32 = 41126;
const FEE_SHARE_HOLDING_INSUFFICIENT: u32 = 41127;
const FEE_SHARES_LOCKED: u32 = 41128;
const FEE_SHARES_NOT_RELEASED: u32 = 41129;

/// The time of the blocks, unless a test is about time
const NOW: TimestampMillis = 1_700_000_000_000;

/// The latest protocol version, which selects fee shares.
fn version() -> &'static PlatformVersion {
    PlatformVersion::latest()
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
}

/// The fee shares state of the contract, for the checks around a step
#[derive(Debug, PartialEq)]
struct Books {
    pot: Credits,
    paid_out: Option<u128>,
    holdings: Vec<Option<ContractFeeShareHolding>>,
}

fn held(shares: u32, settled_index: u128, unclaimed: Credits) -> Option<ContractFeeShareHolding> {
    Some(ContractFeeShareHolding {
        shares,
        settled_index,
        unclaimed,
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

fn share_item(
    contract_id: Identifier,
    nonce: IdentityNonce,
    recipient: Identifier,
    shares: u32,
) -> BatchedTransition {
    BatchedTransition::Share(ShareTransition::Transfer(ShareTransferTransition::V0(
        ShareTransferTransitionV0 {
            base: ShareBaseTransition::V0(ShareBaseTransitionV0 {
                identity_contract_nonce: nonce,
                data_contract_id: contract_id,
            }),
            recipient_id: recipient,
            shares,
        },
    )))
}

/// A version 1 batch of `items` signed by `sender` with its CRITICAL key
async fn signed_batch(sender: &Actor, items: Vec<BatchedTransition>) -> StateTransition {
    let transition: StateTransition = BatchTransition::V1(BatchTransitionV1 {
        owner_id: sender.id(),
        transitions: items,
        user_fee_increase: 0,
        signature_public_key_id: sender.key.id(),
        signature: Default::default(),
    })
    .into();
    signed_with(transition, &sender.signer, &sender.key).await
}

impl Setup {
    /// A contract whose fee shares the owner and the two partners hold: `shares` of each, in
    /// that order, an identity with 0 getting no allocation. No fee shares at all when every
    /// number is 0.
    async fn new(shares: [u32; 3]) -> Self {
        Self::with_rules(shares, None, [None, None, None]).await
    }

    /// [`Self::new`] with the contract-wide lock and a release rule for each allocation.
    async fn with_rules(
        shares: [u32; 3],
        locked_until: Option<TimestampMillis>,
        releases: [Option<FeeShareReleaseRule>; 3],
    ) -> Self {
        let platform_version = version();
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
        let allocations: Vec<ContractFeeShareAllocation> =
            [owner.id(), partner_a.id(), partner_b.id()]
                .into_iter()
                .zip(shares)
                .zip(releases)
                .filter(|((_, shares), _)| *shares != 0)
                .map(|((identity, shares), release)| ContractFeeShareAllocation {
                    identity,
                    shares,
                    release,
                })
                .collect();
        let declaration = (!allocations.is_empty()).then(|| {
            ContractFeeShares::V0(ContractFeeSharesV0 {
                total: allocations.iter().map(|allocation| allocation.shares).sum(),
                locked_until,
                allocations,
            })
        });
        contract.set_config(contract.config().clone().with_fee_shares(declaration));

        let setup = Self {
            platform,
            owner,
            partner_a,
            partner_b,
            stranger,
            contract,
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
        assert_success(&setup.process(&create, NOW, &transaction));
        setup.commit(transaction);
        // The create sets the owner's nonce for the contract to the identity nonce it used.
        setup.owner.next_contract_nonce.set(identity_nonce + 1);
        setup
    }

    fn everyone(&self) -> [&Actor; 4] {
        [
            &self.owner,
            &self.partner_a,
            &self.partner_b,
            &self.stranger,
        ]
    }

    /// Puts `credits` in the owner pot, as the owner part of document action fees would
    fn fill(&self, credits: Credits, transaction: Option<&Transaction<'_>>) {
        self.platform
            .drive
            .apply_drive_operations(
                vec![DriveOperation::ContractFeePotOperation(
                    ContractFeePotOperationType::AddToPot {
                        contract_id: self.contract.id(),
                        pot: ContractFeePot::Owner,
                        amount: credits,
                    },
                )],
                true,
                &BlockInfo::default(),
                transaction,
                version(),
            )
            .expect("expected to fill the pot");
    }

    /// A batch of one transfer of `shares` of the contract's fee shares from `sender`
    async fn transfer(
        &self,
        sender: &Actor,
        recipient: Identifier,
        shares: u32,
    ) -> StateTransition {
        self.transfers(sender, &[(recipient, shares)]).await
    }

    /// A batch of one transfer for each of `items`, in that order, with increasing nonces
    async fn transfers(&self, sender: &Actor, items: &[(Identifier, u32)]) -> StateTransition {
        let items = items
            .iter()
            .map(|(recipient, shares)| {
                share_item(
                    self.contract.id(),
                    sender.contract_nonce(),
                    *recipient,
                    *shares,
                )
            })
            .collect();
        signed_batch(sender, items).await
    }

    async fn claim(&self, actor: &Actor) -> StateTransition {
        ContractFeeClaimTransition::try_from_identity_with_signer(
            &actor.identity,
            &CRITICAL_KEY_ID,
            self.contract.id(),
            ContractFeePot::Owner,
            actor.contract_nonce(),
            0,
            &actor.signer,
            version(),
            None,
        )
        .await
        .expect("expected to build the claim")
    }

    /// Processes `transition` alone in a block at `time_ms`
    fn process(
        &self,
        transition: &StateTransition,
        time_ms: TimestampMillis,
        transaction: &Transaction<'_>,
    ) -> StateTransitionExecutionResult {
        self.process_block(&[transition], time_ms, transaction, version())
            .remove(0)
    }

    /// Processes `transitions` as one block at `time_ms`, under `platform_version`
    fn process_block(
        &self,
        transitions: &[&StateTransition],
        time_ms: TimestampMillis,
        transaction: &Transaction<'_>,
        platform_version: &PlatformVersion,
    ) -> Vec<StateTransitionExecutionResult> {
        let state = self.platform.state.load();
        let raw: Vec<Vec<u8>> = transitions
            .iter()
            .map(|transition| {
                transition
                    .serialize_to_bytes()
                    .expect("expected to serialize")
            })
            .collect();
        self.platform
            .platform
            .process_raw_state_transitions(
                &raw,
                &state,
                &BlockInfo {
                    time_ms,
                    epoch: Epoch::new(0).expect("expected an epoch"),
                    ..Default::default()
                },
                transaction,
                platform_version,
                false,
                None,
            )
            .expect("expected to process the state transitions")
            .into_execution_results()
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
    fn check_tx_codes(
        &self,
        transition: &StateTransition,
        level: CheckTxLevel,
        platform_version: &PlatformVersion,
    ) -> Vec<u32> {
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
            .check_tx(&raw, level, &platform_ref, platform_version)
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
                version(),
            )
            .expect("expected to fetch the pot")
    }

    fn paid_out(&self, transaction: Option<&Transaction<'_>>) -> Option<u128> {
        self.platform
            .drive
            .fetch_contract_fee_shares_paid_out(self.contract.id(), transaction, version())
            .expect("expected to fetch what was paid out")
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
                version(),
            )
            .expect("expected to fetch the holding")
    }

    fn credits(&self, actor: &Actor, transaction: Option<&Transaction<'_>>) -> Credits {
        self.platform
            .drive
            .fetch_identity_balance(actor.id().to_buffer(), transaction, version())
            .expect("expected to fetch the balance")
            .expect("expected a balance")
    }

    fn set_credits(&self, actor: &Actor, balance: Credits) {
        let id = actor.id().to_buffer();
        let drive = &self.platform.drive;
        let held = self.credits(actor, None);
        if balance > held {
            drive
                .add_to_identity_balance(
                    id,
                    balance - held,
                    &BlockInfo::default(),
                    true,
                    None,
                    version(),
                )
                .expect("expected to add to the balance");
        } else if held > balance {
            drive
                .remove_from_identity_balance(
                    id,
                    held - balance,
                    &BlockInfo::default(),
                    true,
                    None,
                    version(),
                )
                .expect("expected to take from the balance");
        }
    }

    fn contract_nonce(
        &self,
        actor: &Actor,
        contract_id: Identifier,
        transaction: Option<&Transaction<'_>>,
    ) -> IdentityNonce {
        self.platform
            .drive
            .fetch_identity_contract_nonce(
                actor.id().to_buffer(),
                contract_id.to_buffer(),
                true,
                transaction,
                version(),
            )
            .expect("expected to fetch the contract nonce")
            .unwrap_or_default()
    }

    fn credits_in_trees(&self, transaction: &Transaction<'_>) -> Credits {
        self.platform
            .drive
            .calculate_total_credits_balance(Some(transaction), &version().drive)
            .expect("expected to sum the credits")
            .total_in_trees()
            .expect("expected the credits to add up")
    }

    fn books(&self, transaction: Option<&Transaction<'_>>) -> Books {
        Books {
            pot: self.pot(transaction),
            paid_out: self.paid_out(transaction),
            holdings: self
                .everyone()
                .iter()
                .map(|actor| self.holding(actor, transaction))
                .collect(),
        }
    }

    /// What `actor`'s holding is owed, 0 without a holding
    fn owed(&self, actor: &Actor, total: u32, transaction: Option<&Transaction<'_>>) -> Credits {
        let index = fee_shares_index(
            self.pot(transaction),
            self.paid_out(transaction).unwrap_or_default(),
            total,
        )
        .expect("expected an index");
        self.holding(actor, transaction).map_or(0, |holding| {
            holding
                .owed_at(index)
                .expect("expected the owed amount to fit")
        })
    }

    /// The holdings add up to the contract's shares, the pot covers what they are owed
    /// together with less than one credit per share to spare, and what the pot ever took in
    /// is what is in it and what was paid out.
    fn assert_the_books_balance(
        &self,
        total: u32,
        received: Credits,
        transaction: Option<&Transaction<'_>>,
    ) {
        let shares: u32 = self
            .everyone()
            .iter()
            .filter_map(|actor| self.holding(actor, transaction))
            .map(|holding| holding.shares)
            .sum();
        assert_eq!(
            shares, total,
            "the holdings add up to the contract's shares"
        );
        let pot = self.pot(transaction);
        let owed: Credits = self
            .everyone()
            .iter()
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
            u128::from(pot) + self.paid_out(transaction).unwrap_or_default(),
            u128::from(received)
        );
    }

    /// Processes a transfer that must succeed, and checks that no credits moved but the gas:
    /// the pot, what was paid out and every other balance are as before, and the block's total
    /// credits check holds.
    async fn transfer_moving(
        &self,
        sender: &Actor,
        recipient: &Actor,
        shares: u32,
        time_ms: TimestampMillis,
        transaction: &Transaction<'_>,
    ) -> StateTransitionExecutionResult {
        let transfer = self.transfer(sender, recipient.id(), shares).await;
        let tx = Some(transaction);
        let credits_before = self.credits_in_trees(transaction);
        let before = self.books(tx);
        let balances_before: Vec<Credits> = self
            .everyone()
            .iter()
            .map(|actor| self.credits(actor, tx))
            .collect();

        let result = self.process(&transfer, time_ms, transaction);

        assert_success(&result);
        let gas = gas(&result);
        let after = self.books(tx);
        assert_eq!(after.pot, before.pot);
        assert_eq!(after.paid_out, before.paid_out);
        for (actor, balance_before) in self.everyone().iter().zip(balances_before) {
            let paid = if actor.id() == sender.id() { gas } else { 0 };
            assert_eq!(self.credits(actor, tx), balance_before - paid);
        }
        // The block's total credits check: the credits in the trees fell by the gas alone,
        // which reaches the fee pools at the end of the block.
        assert_eq!(credits_before - self.credits_in_trees(transaction), gas);
        result
    }

    /// Processes a transfer by `sender` that must be refused with `code`, paid, with the nonce
    /// bumped and nothing else changed, and commits it. Check tx, which validates no state,
    /// answers with `mempool_codes`, first and on recheck.
    #[allow(clippy::too_many_arguments)]
    async fn transfer_refused(
        &self,
        sender: &Actor,
        contract_id: Identifier,
        recipient: Identifier,
        shares: u32,
        time_ms: TimestampMillis,
        code: u32,
        mempool_codes: &[u32],
    ) {
        let transfer = signed_batch(
            sender,
            vec![share_item(
                contract_id,
                sender.contract_nonce(),
                recipient,
                shares,
            )],
        )
        .await;
        for level in [CheckTxLevel::FirstTimeCheck, CheckTxLevel::Recheck] {
            assert_eq!(
                self.check_tx_codes(&transfer, level, version()),
                mempool_codes,
                "check tx at {level:?}"
            );
        }

        let transaction = self.platform.drive.grove.start_transaction();
        let tx = Some(&transaction);
        let before = self.books(tx);
        let balance_before = self.credits(sender, tx);
        let nonce_before = self.contract_nonce(sender, contract_id, tx);
        let credits_before = self.credits_in_trees(&transaction);

        let result = self.process(&transfer, time_ms, &transaction);

        assert_paid_with_code(&result, code);
        let gas = gas(&result);
        assert!(gas > 0, "a refused transfer is paid for");
        assert_eq!(self.credits(sender, tx), balance_before - gas);
        assert!(
            self.contract_nonce(sender, contract_id, tx) > nonce_before,
            "a refused transfer bumps the nonce"
        );
        assert_eq!(self.books(tx), before);
        assert_eq!(credits_before - self.credits_in_trees(&transaction), gas);
        self.commit(transaction);
    }

    /// Processes a transfer by `sender` that must be refused with `code` without a fee, by
    /// check tx and by a block, leaving the nonce and the balance alone.
    async fn transfer_refused_unpaid(
        &self,
        sender: &Actor,
        recipient: Identifier,
        shares: u32,
        code: u32,
    ) {
        // Refused before its nonce is used, so the next transfer may take it again
        let nonce = sender.next_contract_nonce.get();
        let transfer = signed_batch(
            sender,
            vec![share_item(self.contract.id(), nonce, recipient, shares)],
        )
        .await;
        assert_eq!(
            self.check_tx_codes(&transfer, CheckTxLevel::FirstTimeCheck, version()),
            vec![code]
        );

        let transaction = self.platform.drive.grove.start_transaction();
        let tx = Some(&transaction);
        let before = self.books(tx);
        let balance_before = self.credits(sender, tx);
        let nonce_before = self.contract_nonce(sender, self.contract.id(), tx);

        let result = self.process(&transfer, NOW, &transaction);

        assert_unpaid_with_code(&result, code);
        assert_eq!(self.credits(sender, tx), balance_before);
        assert_eq!(
            self.contract_nonce(sender, self.contract.id(), tx),
            nonce_before
        );
        assert_eq!(self.books(tx), before);
    }

    fn known_contracts(&self, contract: &DataContract) -> BTreeMap<Identifier, DataContract> {
        BTreeMap::from([(contract.id(), contract.clone())])
    }

    /// The proof of `transition` against committed state
    fn prove(&self, transition: &StateTransition, platform_version: &PlatformVersion) -> Vec<u8> {
        self.platform
            .drive
            .prove_state_transition(transition, None, platform_version)
            .expect("expected to prove the state transition")
            .into_data()
            .expect("expected proof bytes")
    }

    /// What a client holding `contract` verifies `proof` as for `transition`
    fn verify(
        &self,
        transition: &StateTransition,
        proof: &[u8],
        contract: &DataContract,
        platform_version: &PlatformVersion,
    ) -> Result<([u8; 32], StateTransitionProofOutcome), drive::error::Error> {
        let known_contracts = self.known_contracts(contract);
        Drive::verify_state_transition_was_executed_with_proof(
            transition,
            &BlockInfo::default(),
            proof,
            &|id| Ok(known_contracts.get(id).cloned().map(Arc::new)),
            platform_version,
        )
    }

    fn root_hash(&self) -> [u8; 32] {
        self.platform
            .drive
            .grove
            .root_hash(None, &version().drive.grove_version)
            .unwrap()
            .expect("expected a root hash")
    }
}

/// The owner holds 600,000 of a million shares and the pot has taken in 12 credits a share
/// when it hands 100,000 shares to an identity that holds none: both holdings are settled at
/// 12, what the 600,000 shares earned stays the owner's, the newcomer starts with nothing
/// owed, and no credits move. What arrives afterwards follows the shares.
#[tokio::test]
async fn should_settle_both_holdings_and_leave_what_was_earned_with_the_sender() {
    let setup = Setup::new([600_000, 300_000, 100_000]).await;
    let transaction = setup.platform.drive.grove.start_transaction();
    let tx = Some(&transaction);
    setup.fill(12_345_000, tx);
    let owed_before = setup.owed(&setup.owner, 1_000_000, tx);
    assert_eq!(owed_before, 7_200_000);

    setup
        .transfer_moving(&setup.owner, &setup.stranger, 100_000, NOW, &transaction)
        .await;

    assert_eq!(
        setup.holding(&setup.owner, tx),
        held(500_000, 12, 7_200_000)
    );
    assert_eq!(setup.holding(&setup.stranger, tx), held(100_000, 12, 0));
    // Nobody else's holding is touched: the partners' are not even settled.
    assert_eq!(setup.holding(&setup.partner_a, tx), held(300_000, 0, 0));
    assert_eq!(setup.holding(&setup.partner_b, tx), held(100_000, 0, 0));
    assert_eq!(setup.owed(&setup.owner, 1_000_000, tx), owed_before);
    assert_eq!(setup.owed(&setup.stranger, 1_000_000, tx), 0);
    setup.assert_the_books_balance(1_000_000, 12_345_000, tx);

    // 655,000 more arrive: 13 credits a share. The thirteenth goes to who holds the shares
    // now.
    setup.fill(655_000, tx);
    assert_eq!(
        setup.owed(&setup.owner, 1_000_000, tx),
        owed_before + 500_000
    );
    assert_eq!(setup.owed(&setup.stranger, 1_000_000, tx), 100_000);
    setup.assert_the_books_balance(1_000_000, 13_000_000, tx);
}

/// Fees arrive, shares change hands and holders claim, in turn. Each identity ends up paid
/// exactly its shares of each fee at the time the fee arrived, whoever held them later, the
/// pot covers what is owed after every step, and every block's total credits check holds.
#[tokio::test]
async fn should_pay_each_holder_what_its_shares_earned_while_it_held_them() {
    const TOTAL: u32 = 1_000_000;
    let setup = Setup::new([600_000, 300_000, 100_000]).await;
    let transaction = setup.platform.drive.grove.start_transaction();
    let tx = Some(&transaction);
    let actors = setup.everyone();
    // What each of the four holds, what each has earned and what each was paid, kept here
    // without the index: a fee of `per_share` credits a share pays each its shares of it.
    let mut shares = [600_000u64, 300_000, 100_000, 0];
    let mut earned = [0u64; 4];
    let mut paid = [0u64; 4];
    let mut received = 0u64;

    macro_rules! fee {
        ($per_share:expr) => {{
            let credits = $per_share * u64::from(TOTAL);
            setup.fill(credits, tx);
            received += credits;
            for (earned, shares) in earned.iter_mut().zip(shares) {
                *earned += shares * $per_share;
            }
            setup.assert_the_books_balance(TOTAL, received, tx);
        }};
    }
    macro_rules! transfer {
        ($from:expr, $to:expr, $shares:expr) => {{
            setup
                .transfer_moving(actors[$from], actors[$to], $shares, NOW, &transaction)
                .await;
            shares[$from] -= u64::from($shares as u32);
            shares[$to] += u64::from($shares as u32);
            setup.assert_the_books_balance(TOTAL, received, tx);
            for (index, actor) in actors.iter().enumerate() {
                assert_eq!(
                    setup.owed(actor, TOTAL, tx),
                    earned[index] - paid[index],
                    "what holder {index} is owed after a transfer"
                );
            }
        }};
    }
    macro_rules! claim {
        ($holder:expr) => {{
            let actor = actors[$holder];
            let owed = earned[$holder] - paid[$holder];
            let claim = setup.claim(actor).await;
            let balance_before = setup.credits(actor, tx);
            let credits_before = setup.credits_in_trees(&transaction);
            let result = setup.process(&claim, NOW, &transaction);
            assert_success(&result);
            let gas = gas(&result);
            assert_eq!(setup.credits(actor, tx), balance_before - gas + owed);
            assert_eq!(credits_before - setup.credits_in_trees(&transaction), gas);
            paid[$holder] += owed;
            setup.assert_the_books_balance(TOTAL, received, tx);
        }};
    }

    fee!(3);
    transfer!(0, 1, 200_000);
    fee!(5);
    claim!(0);
    transfer!(1, 3, 500_000);
    fee!(2);
    // The stranger hands everything on: it keeps what its shares earned, without a share.
    transfer!(3, 2, 500_000);
    assert_eq!(setup.holding(&setup.stranger, tx), held(0, 10, 1_000_000));
    fee!(7);
    transfer!(2, 0, 1);
    claim!(3);
    // Claimed, the stranger's holding without shares is gone.
    assert_eq!(setup.holding(&setup.stranger, tx), None);
    claim!(1);
    claim!(2);
    claim!(0);

    // Everybody was paid exactly what its shares earned while it held them, and the fees
    // were whole credits a share, so nothing waits in the pot.
    assert_eq!(paid, earned);
    assert_eq!(shares, [400_001, 0, 599_999, 0]);
    assert_eq!(paid.iter().sum::<u64>(), received);
    assert_eq!(setup.pot(tx), 0);
    assert_eq!(setup.paid_out(tx), Some(u128::from(received)));
    assert_eq!(
        earned,
        [
            600_000 * 3 + 400_000 * 5 + 400_000 * 2 + 400_000 * 7,
            300_000 * 3 + 500_000 * 5,
            100_000 * (3 + 5 + 2) + 600_000 * 7,
            500_000 * 2,
        ]
    );
}

/// A gradual release over four seconds with a first release after one: nothing moves one
/// millisecond before the first release, a quarter at it, half midway and everything at the
/// end. What the rule locks is the allocation less what it has freed, so shares already moved
/// count against what is free.
#[tokio::test]
async fn should_hold_an_original_holder_to_the_release_rule_of_its_allocation() {
    let rule = FeeShareReleaseRule::Gradual(GradualFeeShareRelease {
        start: NOW + 1_000,
        first_release: NOW + 2_000,
        end: NOW + 5_000,
    });
    let setup = Setup::with_rules([600, 400, 0], None, [None, Some(rule), None]).await;
    let partner = &setup.partner_a;
    let recipient = setup.stranger.id();
    let contract_id = setup.contract.id();
    let refused = |shares: u32, time_ms: TimestampMillis| {
        setup.transfer_refused(
            partner,
            contract_id,
            recipient,
            shares,
            time_ms,
            FEE_SHARES_NOT_RELEASED,
            &[],
        )
    };
    let setup_ref = &setup;
    let moved = |shares: u32, time_ms: TimestampMillis| async move {
        let transaction = setup_ref.platform.drive.grove.start_transaction();
        setup_ref
            .transfer_moving(partner, &setup_ref.stranger, shares, time_ms, &transaction)
            .await;
        setup_ref.commit(transaction);
    };

    // One millisecond before the first release: not one share.
    refused(1, NOW + 1_999).await;
    // At the first release a quarter of the time has passed: 100 of the 400 are free.
    refused(101, NOW + 2_000).await;
    moved(100, NOW + 2_000).await;
    // It holds 300 now, all of them still locked.
    refused(1, NOW + 2_000).await;
    // Midway half are free, 100 of which it has moved already.
    refused(101, NOW + 3_000).await;
    moved(100, NOW + 3_000).await;
    // One millisecond before the end one share is still locked.
    refused(200, NOW + 4_999).await;
    // At the end everything is free.
    moved(200, NOW + 5_000).await;

    assert_eq!(setup.holding(partner, None), None);
    assert_eq!(setup.holding(&setup.stranger, None), held(400, 0, 0));
    // The owner's allocation has no rule: it moves at any time.
    let transaction = setup.platform.drive.grove.start_transaction();
    setup
        .transfer_moving(&setup.owner, &setup.partner_b, 600, NOW, &transaction)
        .await;
}

/// Before the contract's `lockedUntil` no share of the contract moves, whoever holds it and
/// whatever its own rule says; from that time on it does.
#[tokio::test]
async fn should_move_no_share_before_the_time_the_contract_locks_them_until() {
    let setup = Setup::with_rules([600, 400, 0], Some(NOW + 10_000), [None, None, None]).await;

    for sender in [&setup.owner, &setup.partner_a] {
        setup
            .transfer_refused(
                sender,
                setup.contract.id(),
                setup.stranger.id(),
                1,
                NOW + 9_999,
                FEE_SHARES_LOCKED,
                &[],
            )
            .await;
    }

    let transaction = setup.platform.drive.grove.start_transaction();
    setup
        .transfer_moving(
            &setup.owner,
            &setup.stranger,
            600,
            NOW + 10_000,
            &transaction,
        )
        .await;
    assert_eq!(
        setup.holding(&setup.stranger, Some(&transaction)),
        held(600, 0, 0)
    );
}

/// A rule locks what the declaration allocated to an identity, and nothing else: shares an
/// original holder receives later are free on top of what its rule has released, and shares
/// in the hands of an identity the declaration allocates nothing to are free for good.
#[tokio::test]
async fn should_leave_shares_that_changed_hands_free() {
    let rule = FeeShareReleaseRule::Gradual(GradualFeeShareRelease {
        start: NOW + 1_000,
        first_release: NOW + 2_000,
        end: NOW + 5_000,
    });
    let setup = Setup::with_rules([600, 400, 0], None, [None, Some(rule), None]).await;
    // Before the first release the partner's 400 are all locked. The owner hands it 50.
    let transaction = setup.platform.drive.grove.start_transaction();
    setup
        .transfer_moving(&setup.owner, &setup.partner_a, 50, NOW, &transaction)
        .await;
    setup.commit(transaction);
    assert_eq!(setup.holding(&setup.partner_a, None), held(450, 0, 0));

    // The partner may move those 50, and not one more.
    setup
        .transfer_refused(
            &setup.partner_a,
            setup.contract.id(),
            setup.stranger.id(),
            51,
            NOW,
            FEE_SHARES_NOT_RELEASED,
            &[],
        )
        .await;
    let transaction = setup.platform.drive.grove.start_transaction();
    setup
        .transfer_moving(&setup.partner_a, &setup.stranger, 50, NOW, &transaction)
        .await;
    // The stranger has no allocation: what it holds moves at once.
    setup
        .transfer_moving(&setup.stranger, &setup.partner_b, 50, NOW, &transaction)
        .await;
    let tx = Some(&transaction);
    assert_eq!(setup.holding(&setup.partner_a, tx), held(400, 0, 0));
    assert_eq!(setup.holding(&setup.stranger, tx), None);
    assert_eq!(setup.holding(&setup.partner_b, tx), held(50, 0, 0));
}

/// Each state rule refuses with its own code, with a fee and a nonce bump, and changes
/// nothing else. Check tx validates no state for a batch, so it admits what only the state
/// refuses, and refuses with the block's code what the contract alone shows.
#[tokio::test]
async fn should_refuse_a_transfer_the_state_does_not_allow_with_a_fee_and_a_nonce_bump() {
    let setup = Setup::new([600_000, 300_000, 100_000]).await;
    let contract_id = setup.contract.id();
    let stranger = setup.stranger.id();

    // An identity without a holding holds no shares.
    setup
        .transfer_refused(
            &setup.stranger,
            contract_id,
            setup.owner.id(),
            1,
            NOW,
            FEE_SHARE_HOLDING_INSUFFICIENT,
            &[],
        )
        .await;
    // One share more than the holding.
    setup
        .transfer_refused(
            &setup.partner_b,
            contract_id,
            stranger,
            100_001,
            NOW,
            FEE_SHARE_HOLDING_INSUFFICIENT,
            &[],
        )
        .await;
    // A recipient that is no identity could never claim.
    setup
        .transfer_refused(
            &setup.owner,
            contract_id,
            Identifier::from([0x5a; 32]),
            1,
            NOW,
            RECIPIENT_IDENTITY_DOES_NOT_EXIST,
            &[],
        )
        .await;
    // A contract that does not exist: the lookup happened and the signer is known, so it is
    // paid for too, with the nonce of that contract bumped.
    let missing = Identifier::from([0x6b; 32]);
    setup
        .transfer_refused(
            &setup.partner_a,
            missing,
            stranger,
            1,
            NOW,
            DATA_CONTRACT_NOT_PRESENT,
            &[DATA_CONTRACT_NOT_PRESENT],
        )
        .await;

    // Nothing moved in all of that.
    assert_eq!(
        setup.books(None),
        Books {
            pot: 0,
            paid_out: Some(0),
            holdings: vec![
                held(600_000, 0, 0),
                held(300_000, 0, 0),
                held(100_000, 0, 0),
                None
            ],
        }
    );
}

/// A contract that declares no fee shares has none to transfer: refused with a fee, by a
/// block and, since the contract alone shows it, by check tx with the same code.
#[tokio::test]
async fn should_refuse_a_transfer_on_a_contract_without_fee_shares() {
    let setup = Setup::new([0, 0, 0]).await;
    assert_eq!(setup.paid_out(None), None);
    setup
        .transfer_refused(
            &setup.owner,
            setup.contract.id(),
            setup.stranger.id(),
            1,
            NOW,
            FEE_SHARES_NOT_DECLARED,
            &[FEE_SHARES_NOT_DECLARED],
        )
        .await;
}

/// The pure-data rules refuse without a fee, in check tx and in a block: no shares, more
/// shares than a contract can have, and a transfer to the signer.
#[tokio::test]
async fn should_refuse_a_transfer_that_breaks_a_structure_rule_without_a_fee() {
    let setup = Setup::new([600_000, 300_000, 100_000]).await;
    let max_shares = version().system_limits.max_contract_fee_shares;
    let stranger = setup.stranger.id();
    setup
        .transfer_refused_unpaid(&setup.owner, stranger, 0, INVALID_FEE_SHARE_AMOUNT)
        .await;
    setup
        .transfer_refused_unpaid(
            &setup.owner,
            stranger,
            max_shares + 1,
            INVALID_FEE_SHARE_AMOUNT,
        )
        .await;
    setup
        .transfer_refused_unpaid(
            &setup.owner,
            setup.owner.id(),
            1,
            FEE_SHARE_TRANSFER_TO_OURSELF,
        )
        .await;
}

/// A sender left with no shares and nothing unclaimed is removed, and has nothing to claim
/// or to transfer afterwards.
#[tokio::test]
async fn should_remove_a_holding_the_transfer_empties_when_nothing_is_unclaimed() {
    let setup = Setup::new([600_000, 300_000, 100_000]).await;
    let transaction = setup.platform.drive.grove.start_transaction();
    setup
        .transfer_moving(
            &setup.partner_b,
            &setup.stranger,
            100_000,
            NOW,
            &transaction,
        )
        .await;
    assert_eq!(setup.holding(&setup.partner_b, Some(&transaction)), None);
    assert_eq!(
        setup.holding(&setup.stranger, Some(&transaction)),
        held(100_000, 0, 0)
    );
    setup.commit(transaction);

    let claim = setup.claim(&setup.partner_b).await;
    let transaction = setup.platform.drive.grove.start_transaction();
    assert_paid_with_code(
        &setup.process(&claim, NOW, &transaction),
        CONTRACT_FEE_CLAIM_NOT_ALLOWED,
    );
    setup.commit(transaction);
    setup
        .transfer_refused(
            &setup.partner_b,
            setup.contract.id(),
            setup.stranger.id(),
            1,
            NOW,
            FEE_SHARE_HOLDING_INSUFFICIENT,
            &[],
        )
        .await;
}

/// A sender left with no shares keeps its holding while it has credits to claim: the claim
/// pays them and removes it.
#[tokio::test]
async fn should_keep_a_holding_the_transfer_empties_until_its_credits_are_claimed() {
    let setup = Setup::new([600_000, 300_000, 100_000]).await;
    let transaction = setup.platform.drive.grove.start_transaction();
    let tx = Some(&transaction);
    setup.fill(2_000_000, tx);
    setup
        .transfer_moving(
            &setup.partner_b,
            &setup.stranger,
            100_000,
            NOW,
            &transaction,
        )
        .await;
    assert_eq!(setup.holding(&setup.partner_b, tx), held(0, 2, 200_000));
    assert_eq!(setup.holding(&setup.stranger, tx), held(100_000, 2, 0));

    // More arrives: none of it is the emptied holding's.
    setup.fill(1_000_000, tx);
    assert_eq!(setup.owed(&setup.partner_b, 1_000_000, tx), 200_000);

    let claim = setup.claim(&setup.partner_b).await;
    let balance_before = setup.credits(&setup.partner_b, tx);
    let result = setup.process(&claim, NOW, &transaction);
    assert_success(&result);
    assert_eq!(
        setup.credits(&setup.partner_b, tx),
        balance_before - gas(&result) + 200_000
    );
    assert_eq!(setup.holding(&setup.partner_b, tx), None);
    setup.assert_the_books_balance(1_000_000, 3_000_000, tx);
}

/// Two transfers of one holder in one batch: each item is judged against what the one before
/// it left, and the sender's holding, which both write, ends as both left it. The same
/// recipient may be named twice.
#[tokio::test]
async fn should_execute_two_transfers_of_one_holder_in_one_batch() {
    let platform_version = version();
    let setup = Setup::new([600_000, 300_000, 100_000]).await;
    setup.fill(3_000_000, None);
    let batch = setup
        .transfers(
            &setup.owner,
            &[
                (setup.partner_a.id(), 100_000),
                (setup.stranger.id(), 50_000),
                (setup.stranger.id(), 25_000),
            ],
        )
        .await;
    for level in [CheckTxLevel::FirstTimeCheck, CheckTxLevel::Recheck] {
        assert_eq!(
            setup.check_tx_codes(&batch, level, &platform_version),
            Vec::<u32>::new()
        );
    }
    let transaction = setup.platform.drive.grove.start_transaction();
    let tx = Some(&transaction);
    let credits_before = setup.credits_in_trees(&transaction);
    let balance_before = setup.credits(&setup.owner, tx);

    let result = setup
        .process_block(&[&batch], NOW, &transaction, &platform_version)
        .remove(0);

    assert_success(&result);
    let gas = gas(&result);
    assert_eq!(setup.holding(&setup.owner, tx), held(425_000, 3, 1_800_000));
    assert_eq!(
        setup.holding(&setup.partner_a, tx),
        held(400_000, 3, 900_000)
    );
    assert_eq!(setup.holding(&setup.stranger, tx), held(75_000, 3, 0));
    assert_eq!(setup.holding(&setup.partner_b, tx), held(100_000, 0, 0));
    assert_eq!(setup.credits(&setup.owner, tx), balance_before - gas);
    assert_eq!(credits_before - setup.credits_in_trees(&transaction), gas);
    setup.assert_the_books_balance(1_000_000, 3_000_000, tx);
}

/// The most items a batch takes at protocol version 16, ten, all transfers of one holder: the
/// least balance check tx admits the batch with, on arrival and on recheck, pays for it in the
/// block, every item is applied against what the ones before it left, and one proof shows what
/// the ten leave.
#[tokio::test]
async fn should_execute_and_prove_a_batch_of_as_many_transfers_as_a_batch_takes() {
    let platform_version = version();
    let most = usize::from(
        platform_version
            .system_limits
            .max_transitions_in_documents_batch,
    );
    assert_eq!(most, 10);
    for level in [CheckTxLevel::FirstTimeCheck, CheckTxLevel::Recheck] {
        let setup = Setup::new([600_000, 300_000, 100_000]).await;
        setup.fill(3_000_000, None);
        // To a newcomer first, which costs the storage of a holding, then to everyone in turn
        let recipients = [&setup.stranger, &setup.partner_a, &setup.partner_b];
        let items: Vec<(Identifier, u32)> = (0..most)
            .map(|index| (recipients[index % 3].id(), 10_000 + index as u32))
            .collect();
        let moved: u32 = items.iter().map(|(_, shares)| shares).sum();
        let batch = setup.transfers(&setup.owner, &items).await;

        let admitted = |balance: Credits| {
            setup.set_credits(&setup.owner, balance);
            setup
                .check_tx_codes(&batch, level, platform_version)
                .is_empty()
        };
        let (mut refused, mut enough) = (0, setup.credits(&setup.owner, None));
        assert!(admitted(enough));
        while enough - refused > 1 {
            let middle = refused + (enough - refused) / 2;
            if admitted(middle) {
                enough = middle;
            } else {
                refused = middle;
            }
        }
        assert!(refused > 0, "check tx admits the batch for nothing");
        setup.set_credits(&setup.owner, enough);

        let transaction = setup.platform.drive.grove.start_transaction();
        let tx = Some(&transaction);
        let credits_before = setup.credits_in_trees(&transaction);
        let result = setup
            .process_block(&[&batch], NOW, &transaction, platform_version)
            .remove(0);
        assert!(
            matches!(
                result,
                StateTransitionExecutionResult::SuccessfulExecution { .. }
            ),
            "{level:?}: admitted with {enough} credits and the block answered {result:?}"
        );
        let gas = gas(&result);
        assert!(gas <= enough, "{level:?}: {gas} spent of {enough}");
        assert_eq!(credits_before - setup.credits_in_trees(&transaction), gas);
        // The first item settled the sender at the index, and nine more took shares from it
        assert_eq!(
            setup.holding(&setup.owner, tx),
            held(600_000 - moved, 3, 1_800_000)
        );
        let received = |recipient: &Actor| -> u32 {
            items
                .iter()
                .filter(|(id, _)| *id == recipient.id())
                .map(|(_, shares)| shares)
                .sum()
        };
        assert_eq!(
            setup.holding(&setup.stranger, tx),
            held(received(&setup.stranger), 3, 0)
        );
        assert_eq!(
            setup.holding(&setup.partner_a, tx),
            held(300_000 + received(&setup.partner_a), 3, 900_000)
        );
        assert_eq!(
            setup.holding(&setup.partner_b, tx),
            held(100_000 + received(&setup.partner_b), 3, 300_000)
        );
        setup.assert_the_books_balance(1_000_000, 3_000_000, tx);
        setup.commit(transaction);

        let proof = setup.prove(&batch, platform_version);
        let (root_hash, outcome) = setup
            .verify(&batch, &proof, &setup.contract, platform_version)
            .expect("expected the proof to verify");
        assert_eq!(root_hash, setup.root_hash());
        let StateTransitionProofResult::VerifiedBatchFinalState(state) = outcome.into_result()
        else {
            panic!("expected the final state of the batch");
        };
        assert_eq!(state.items.len(), most);
        assert!(state
            .items
            .iter()
            .all(|item| item.kind == BatchItemKind::ShareTransfer && item.entries.len() == 3));
    }
}

/// Shares go there and back in one block: the owner's batch hands shares to a partner, and
/// the partner's batch, later in the block, hands some back in two items. Every item sees
/// the holdings as the items before it left them.
#[tokio::test]
async fn should_move_shares_there_and_back_in_one_block() {
    let platform_version = version();
    let setup = Setup::new([600_000, 300_000, 100_000]).await;
    setup.fill(1_000_000, None);
    let there = setup
        .transfers(
            &setup.owner,
            &[
                (setup.partner_b.id(), 500_000),
                (setup.partner_b.id(), 100_000),
            ],
        )
        .await;
    // More than the partner holds before the owner's batch: only what that batch leaves
    // makes these two valid.
    let back = setup
        .transfers(
            &setup.partner_b,
            &[(setup.owner.id(), 400_000), (setup.owner.id(), 300_000)],
        )
        .await;
    let transaction = setup.platform.drive.grove.start_transaction();
    let tx = Some(&transaction);

    let results = setup.process_block(&[&there, &back], NOW, &transaction, &platform_version);

    assert_success(&results[0]);
    assert_success(&results[1]);
    // The owner was emptied by its own batch with 600,000 credits unclaimed, and the
    // partner's batch gave it shares again.
    assert_eq!(setup.holding(&setup.owner, tx), held(700_000, 1, 600_000));
    assert_eq!(setup.holding(&setup.partner_b, tx), held(0, 1, 100_000));
    assert_eq!(setup.holding(&setup.partner_a, tx), held(300_000, 0, 0));
    setup.assert_the_books_balance(1_000_000, 1_000_000, tx);
}

/// A batch whose last item is refused changes nothing but the signer's balance and the
/// nonce of its first item: what the items before the refused one wrote is undone.
#[tokio::test]
async fn should_leave_nothing_changed_by_a_batch_whose_last_item_is_refused() {
    let platform_version = version();
    let setup = Setup::new([600_000, 300_000, 100_000]).await;
    setup.fill(1_000_000, None);
    let first_nonce = setup.owner.next_contract_nonce.get();
    // The second item asks for the 600,000 shares the owner holds before the batch, of which
    // the first item leaves 500,000.
    let batch = setup
        .transfers(
            &setup.owner,
            &[
                (setup.partner_a.id(), 100_000),
                (setup.stranger.id(), 600_000),
            ],
        )
        .await;
    assert_eq!(
        setup.check_tx_codes(&batch, CheckTxLevel::FirstTimeCheck, &platform_version),
        Vec::<u32>::new()
    );
    let transaction = setup.platform.drive.grove.start_transaction();
    let tx = Some(&transaction);
    let before = setup.books(tx);
    let balance_before = setup.credits(&setup.owner, tx);
    let credits_before = setup.credits_in_trees(&transaction);

    let result = setup
        .process_block(&[&batch], NOW, &transaction, &platform_version)
        .remove(0);

    let StateTransitionExecutionResult::PaidConsensusError {
        error, item_index, ..
    } = &result
    else {
        panic!("expected a paid refusal, got {result:?}");
    };
    assert_eq!(error.code(), FEE_SHARE_HOLDING_INSUFFICIENT);
    assert_eq!(*item_index, Some(1));
    let gas = gas(&result);
    assert_eq!(setup.books(tx), before);
    assert_eq!(setup.credits(&setup.owner, tx), balance_before - gas);
    assert_eq!(credits_before - setup.credits_in_trees(&transaction), gas);
    // The first item's nonce is used, so the batch cannot be sent again.
    let nonce = setup.contract_nonce(&setup.owner, setup.contract.id(), tx);
    assert_eq!(
        nonce & dpp::identity::identity_nonce::IDENTITY_NONCE_VALUE_FILTER,
        first_nonce
    );
}

/// The rules every batch is held to hold for the new kind: no more items than a batch takes
/// (10 at protocol version 16), and nonces that increase within a contract.
#[tokio::test]
async fn should_hold_share_items_to_the_item_count_and_nonce_order_of_a_batch() {
    let setup = Setup::new([600_000, 300_000, 100_000]).await;
    let transaction = setup.platform.drive.grove.start_transaction();
    let most = version().system_limits.max_transitions_in_documents_batch;
    assert_eq!(most, 10);
    let too_many = signed_batch(
        &setup.owner,
        (0..=IdentityNonce::from(most))
            .map(|index| share_item(setup.contract.id(), 2 + index, setup.stranger.id(), 1))
            .collect(),
    )
    .await;
    assert_eq!(
        setup.check_tx_codes(&too_many, CheckTxLevel::FirstTimeCheck, version()),
        vec![MAX_TRANSITIONS_EXCEEDED]
    );
    assert_unpaid_with_code(
        &setup.process(&too_many, NOW, &transaction),
        MAX_TRANSITIONS_EXCEEDED,
    );

    let platform_version = version();
    let out_of_order = signed_batch(
        &setup.owner,
        vec![
            share_item(setup.contract.id(), 3, setup.stranger.id(), 1),
            share_item(setup.contract.id(), 2, setup.stranger.id(), 1),
        ],
    )
    .await;
    assert_eq!(
        setup.check_tx_codes(
            &out_of_order,
            CheckTxLevel::FirstTimeCheck,
            &platform_version
        ),
        vec![NON_INCREASING_BATCH_NONCE]
    );
    assert_unpaid_with_code(
        &setup
            .process_block(&[&out_of_order], NOW, &transaction, &platform_version)
            .remove(0),
        NON_INCREASING_BATCH_NONCE,
    );
    assert_eq!(
        setup.holding(&setup.owner, Some(&transaction)),
        held(600_000, 0, 0)
    );
}

/// Fee shares exist from protocol version 16. On every protocol version before it a batch
/// carrying a transfer is refused as not active, without a fee, by check tx and by a block,
/// and neither the nonce nor the balance of its signer moves: what released software, which
/// cannot decode the item, gives. Protocol version 16 takes the same bytes and judges them:
/// here the contract does not exist, which the signer pays for.
#[tokio::test]
async fn should_refuse_a_transfer_as_not_active_before_protocol_version_16_and_take_it_from_16() {
    for protocol_version in 1..=PlatformVersion::latest().protocol_version {
        let active = protocol_version >= 16;
        let platform_version = PlatformVersion::get(protocol_version).expect("known version");
        let mut platform = TestPlatformBuilder::new()
            .with_initial_protocol_version(protocol_version)
            .build_with_mock_rpc()
            .set_genesis_state();
        let sender = Actor::new(&mut platform, 41);
        let contract_id = Identifier::from([0x7c; 32]);
        let transfer = signed_batch(
            &sender,
            vec![share_item(contract_id, 1, Identifier::from([0x7d; 32]), 5)],
        )
        .await;
        let raw = transfer
            .serialize_to_bytes()
            .expect("expected to serialize");
        let state = platform.state.load();
        let balance = |transaction: Option<&Transaction<'_>>| {
            platform
                .drive
                .fetch_identity_balance(sender.id().to_buffer(), transaction, platform_version)
                .expect("expected to fetch the balance")
        };
        let nonce = |transaction: Option<&Transaction<'_>>| {
            platform
                .drive
                .fetch_identity_contract_nonce(
                    sender.id().to_buffer(),
                    contract_id.to_buffer(),
                    true,
                    transaction,
                    platform_version,
                )
                .expect("expected to fetch the contract nonce")
        };
        let balance_before = balance(None);

        for level in [CheckTxLevel::FirstTimeCheck, CheckTxLevel::Recheck] {
            let platform_ref = PlatformRef {
                drive: &platform.drive,
                state: &state,
                config: &platform.config,
                core_rpc: &platform.core_rpc,
            };
            let codes: Vec<u32> = platform
                .check_tx(&raw, level, &platform_ref, platform_version)
                .expect("expected to check tx")
                .errors
                .iter()
                .map(|error| error.code())
                .collect();
            assert_eq!(
                codes,
                if active {
                    vec![DATA_CONTRACT_NOT_PRESENT]
                } else {
                    vec![NOT_ACTIVE]
                },
                "protocol version {protocol_version}, {level:?}"
            );
        }

        let transaction = platform.drive.grove.start_transaction();
        let result = platform
            .platform
            .process_raw_state_transitions(
                &[raw],
                &state,
                &BlockInfo::default(),
                &transaction,
                platform_version,
                false,
                None,
            )
            .expect("expected to process the state transition")
            .into_execution_results()
            .remove(0);

        if active {
            assert_paid_with_code(&result, DATA_CONTRACT_NOT_PRESENT);
            assert!(balance(Some(&transaction)) < balance_before);
            assert!(nonce(Some(&transaction)).is_some());
            continue;
        }
        assert_unpaid_with_code(&result, NOT_ACTIVE);
        assert_eq!(balance(Some(&transaction)), balance_before);
        assert_eq!(nonce(Some(&transaction)), None);
    }
}

/// Check tx validates no state for a transfer, so it reserves what a block bills for the
/// reads of its state rules: the least balance check tx admits a transfer with, on arrival
/// and on recheck, pays for it in the block. For a recipient that gets a new holding, which
/// costs storage, and for one that holds shares already.
#[tokio::test]
async fn should_admit_no_transfer_in_check_tx_that_its_signer_cannot_pay_for_in_the_block() {
    for to_a_newcomer in [true, false] {
        for level in [CheckTxLevel::FirstTimeCheck, CheckTxLevel::Recheck] {
            let setup = Setup::new([600_000, 300_000, 100_000]).await;
            setup.fill(5_000_000, None);
            let recipient = if to_a_newcomer {
                &setup.stranger
            } else {
                &setup.partner_a
            };
            let transfer = setup.transfer(&setup.owner, recipient.id(), 100_000).await;
            let admitted = |balance: Credits| {
                setup.set_credits(&setup.owner, balance);
                setup.check_tx_codes(&transfer, level, version()).is_empty()
            };

            let (mut refused, mut enough) = (0, setup.credits(&setup.owner, None));
            assert!(admitted(enough));
            while enough - refused > 1 {
                let middle = refused + (enough - refused) / 2;
                if admitted(middle) {
                    enough = middle;
                } else {
                    refused = middle;
                }
            }
            assert!(refused > 0, "check tx admits a transfer for nothing");

            setup.set_credits(&setup.owner, enough);
            let transaction = setup.platform.drive.grove.start_transaction();
            let result = setup.process(&transfer, NOW, &transaction);
            assert!(
                matches!(
                    result,
                    StateTransitionExecutionResult::SuccessfulExecution { .. }
                ),
                "to a newcomer: {to_a_newcomer}, {level:?}: admitted with {enough} credits and \
                 the block answered {result:?}"
            );
            let spent = gas(&result);
            assert!(
                spent <= enough,
                "to a newcomer: {to_a_newcomer}, {level:?}: {spent} spent of {enough}"
            );
        }
    }
}

/// The proof of a transfer shows both holdings, leads to the root hash of the state, and is
/// the affected state, with the signer's balance beside it. A verifier holding the contract
/// as it was before it declared fee shares reads the same keys and gets the same result.
#[tokio::test]
async fn should_prove_both_holdings_of_a_transfer() {
    let setup = Setup::new([600_000, 300_000, 100_000]).await;
    setup.fill(2_000_000, None);
    let transfer = setup
        .transfer(&setup.owner, setup.stranger.id(), 100_000)
        .await;
    // The state before the transfer, as a client waiting for it is shown.
    let proof_before = setup.prove(&transfer, version());
    let root_hash_before = setup.root_hash();

    let transaction = setup.platform.drive.grove.start_transaction();
    assert_success(&setup.process(&transfer, NOW, &transaction));
    setup.commit(transaction);

    let proof = setup.prove(&transfer, version());
    let mut without_fee_shares = setup.contract.clone();
    without_fee_shares.set_config(without_fee_shares.config().clone().with_fee_shares(None));
    for contract in [&setup.contract, &without_fee_shares] {
        let (root_hash, outcome) = setup
            .verify(&transfer, &proof, contract, version())
            .expect("expected the proof to verify");
        assert_eq!(root_hash, setup.root_hash());
        assert!(!outcome.is_execution_proved());
        assert_eq!(
            outcome.owner_balance(),
            Some(setup.credits(&setup.owner, None))
        );
        assert_eq!(
            outcome.into_result(),
            StateTransitionProofResult::VerifiedContractFeeShareTransfer(
                ContractFeeShareTransferState {
                    contract_id: setup.contract.id(),
                    sender_id: setup.owner.id(),
                    sender_holding: held(500_000, 2, 1_200_000),
                    sender_offer: None,
                    recipient_id: setup.stranger.id(),
                    recipient_holding: held(100_000, 2, 0),
                }
            )
        );
    }

    // The same transfer, read from the proof of the block before it: the sender's holding
    // as it was and the recipient's absence.
    assert!(
        Drive::state_transition_prior_state_is_readable(&transfer, version())
            .expect("expected an answer")
    );
    let known_contracts = setup.known_contracts(&setup.contract);
    let (root_hash, outcome) = Drive::verify_state_transition_prior_state_with_proof(
        &transfer,
        &BlockInfo::default(),
        &proof_before,
        &|id| Ok(known_contracts.get(id).cloned().map(Arc::new)),
        version(),
        version(),
    )
    .expect("expected the proof of the state before to verify")
    .expect("expected the state before a transfer to be read");
    assert_eq!(root_hash, root_hash_before);
    let StateTransitionProofResult::VerifiedBatchFinalState(state) = outcome.into_result() else {
        panic!("expected the entries of the batch");
    };
    assert_eq!(state.items.len(), 1);
    assert_eq!(state.items[0].kind, BatchItemKind::ShareTransfer);
    // The two holdings, and the sender's offer of shares for sale: it has none.
    assert_eq!(state.items[0].entries.len(), 3);
    let entries: BTreeMap<Identifier, &EntryState> = state.items[0]
        .entries
        .iter()
        .filter_map(|entry| match &entry.key {
            StateKey::FeeShareHolding {
                contract_id,
                identity_id,
            } => {
                assert_eq!(*contract_id, setup.contract.id());
                Some((*identity_id, &entry.state))
            }
            StateKey::FeeShareOffer {
                contract_id,
                identity_id,
            } => {
                assert_eq!(*contract_id, setup.contract.id());
                assert_eq!(*identity_id, setup.owner.id());
                assert_eq!(entry.state, EntryState::Absent);
                None
            }
            other => panic!("expected a fee share holding or offer, got {other:?}"),
        })
        .collect();
    assert_eq!(entries.len(), 2);
    assert_eq!(
        entries[&setup.owner.id()],
        &EntryState::Value(StateValue::FeeShareHolding(
            held(600_000, 0, 0).expect("a holding")
        ))
    );
    assert_eq!(entries[&setup.stranger.id()], &EntryState::Absent);
}

/// The proof of a transfer that emptied its sender shows that the sender holds nothing.
#[tokio::test]
async fn should_prove_that_an_emptied_sender_holds_nothing() {
    let setup = Setup::new([600_000, 300_000, 100_000]).await;
    let transfer = setup
        .transfer(&setup.partner_b, setup.partner_a.id(), 100_000)
        .await;
    let transaction = setup.platform.drive.grove.start_transaction();
    assert_success(&setup.process(&transfer, NOW, &transaction));
    setup.commit(transaction);

    let proof = setup.prove(&transfer, version());
    let (root_hash, outcome) = setup
        .verify(&transfer, &proof, &setup.contract, version())
        .expect("expected the proof to verify");
    assert_eq!(root_hash, setup.root_hash());
    assert_eq!(
        outcome.into_result(),
        StateTransitionProofResult::VerifiedContractFeeShareTransfer(
            ContractFeeShareTransferState {
                contract_id: setup.contract.id(),
                sender_id: setup.partner_b.id(),
                sender_holding: None,
                sender_offer: None,
                recipient_id: setup.partner_a.id(),
                recipient_holding: held(400_000, 0, 0),
            }
        )
    );
}

/// A proof with any one byte changed does not verify to the same state and result, and the
/// proof of one transfer is not the proof of another.
#[tokio::test]
async fn should_not_verify_a_tampered_proof_or_the_proof_of_another_transfer() {
    let setup = Setup::new([600_000, 300_000, 100_000]).await;
    let transfer = setup
        .transfer(&setup.owner, setup.stranger.id(), 100_000)
        .await;
    let transaction = setup.platform.drive.grove.start_transaction();
    assert_success(&setup.process(&transfer, NOW, &transaction));
    setup.commit(transaction);
    let proof = setup.prove(&transfer, version());
    let (root_hash, outcome) = setup
        .verify(&transfer, &proof, &setup.contract, version())
        .expect("expected the proof to verify");
    let result = outcome.into_result();

    for position in 0..proof.len() {
        let mut tampered = proof.clone();
        tampered[position] ^= 0x01;
        match setup.verify(&transfer, &tampered, &setup.contract, version()) {
            Err(_) => {}
            Ok((tampered_root_hash, outcome)) => assert!(
                tampered_root_hash != root_hash || outcome.into_result() != result,
                "the proof verifies to the same state with byte {position} flipped"
            ),
        }
    }

    // A transfer to another recipient names another holding, which this proof does not hold.
    let other = setup
        .transfer(&setup.owner, setup.partner_b.id(), 100_000)
        .await;
    assert!(setup
        .verify(&other, &proof, &setup.contract, version())
        .is_err());
    // And a verifier that does not know the contract is told so.
    let unknown =
        get_data_contract_fixture(None, 0, version().protocol_version).data_contract_owned();
    assert!(setup
        .verify(&transfer, &proof, &unknown, version())
        .is_err());
}

/// The proof of a batch of several transfers is the state each item's keys are left in: the
/// two holdings of each, read once from one proof.
#[tokio::test]
async fn should_prove_the_holdings_a_batch_of_transfers_leaves() {
    let platform_version = version();
    let setup = Setup::new([600_000, 300_000, 100_000]).await;
    let batch = setup
        .transfers(
            &setup.owner,
            &[
                (setup.partner_a.id(), 100_000),
                (setup.stranger.id(), 50_000),
            ],
        )
        .await;
    let transaction = setup.platform.drive.grove.start_transaction();
    assert_success(
        &setup
            .process_block(&[&batch], NOW, &transaction, &platform_version)
            .remove(0),
    );
    setup.commit(transaction);

    let proof = setup.prove(&batch, &platform_version);
    let (root_hash, outcome) = setup
        .verify(&batch, &proof, &setup.contract, &platform_version)
        .expect("expected the proof to verify");
    assert_eq!(root_hash, setup.root_hash());
    assert!(!outcome.is_execution_proved());
    let StateTransitionProofResult::VerifiedBatchFinalState(state) = outcome.into_result() else {
        panic!("expected the final state of the batch");
    };
    let holdings: Vec<Vec<(Identifier, Option<ContractFeeShareHolding>)>> = state
        .items
        .iter()
        .map(|item| {
            assert_eq!(item.kind, BatchItemKind::ShareTransfer);
            // The two holdings, and the sender's offer of shares for sale: it has none.
            assert_eq!(item.entries.len(), 3);
            let mut holdings: Vec<_> = item
                .entries
                .iter()
                .filter_map(|entry| {
                    let identity_id = match &entry.key {
                        StateKey::FeeShareHolding { identity_id, .. } => identity_id,
                        StateKey::FeeShareOffer { identity_id, .. } => {
                            assert_eq!(*identity_id, setup.owner.id());
                            assert_eq!(entry.state, EntryState::Absent);
                            return None;
                        }
                        other => panic!("expected a fee share holding or offer, got {other:?}"),
                    };
                    let holding = match &entry.state {
                        EntryState::Value(StateValue::FeeShareHolding(holding)) => Some(*holding),
                        EntryState::Absent => None,
                        other => panic!("expected a holding or its absence, got {other:?}"),
                    };
                    Some((*identity_id, holding))
                })
                .collect();
            holdings.sort_by_key(|(identity, _)| *identity != setup.owner.id());
            holdings
        })
        .collect();
    assert_eq!(
        holdings,
        vec![
            vec![
                (setup.owner.id(), held(450_000, 0, 0)),
                (setup.partner_a.id(), held(400_000, 0, 0)),
            ],
            vec![
                (setup.owner.id(), held(450_000, 0, 0)),
                (setup.stranger.id(), held(50_000, 0, 0)),
            ],
        ]
    );
}

/// On a contract that declares no fee shares nobody holds any: the keys of a transfer's proof
/// are the same two, and the proof shows both absent, from a state that has no fee shares
/// tree at all. A contract may gain its fee shares in the very block a client waits on.
#[tokio::test]
async fn should_prove_that_nobody_holds_shares_of_a_contract_without_fee_shares() {
    let setup = Setup::new([0, 0, 0]).await;
    let transfer = setup.transfer(&setup.owner, setup.stranger.id(), 1).await;

    let proof = setup.prove(&transfer, version());
    let (root_hash, outcome) = setup
        .verify(&transfer, &proof, &setup.contract, version())
        .expect("expected the proof to verify");
    assert_eq!(root_hash, setup.root_hash());
    assert_eq!(
        outcome.into_result(),
        StateTransitionProofResult::VerifiedContractFeeShareTransfer(
            ContractFeeShareTransferState {
                contract_id: setup.contract.id(),
                sender_id: setup.owner.id(),
                sender_holding: None,
                sender_offer: None,
                recipient_id: setup.stranger.id(),
                recipient_holding: None,
            }
        )
    );
}

/// A transfer of fee shares is signed for as a token transfer is: a CRITICAL key signs it, and
/// the MASTER key of the same identity is refused, without a fee, before anything is read.
#[tokio::test]
async fn should_refuse_a_transfer_signed_with_the_master_key() {
    let setup = Setup::new([600_000, 300_000, 100_000]).await;
    let master_key = setup
        .owner
        .identity
        .public_keys()
        .get(&0)
        .expect("expected the master key")
        .clone();
    let transition: StateTransition = BatchTransition::V1(BatchTransitionV1 {
        owner_id: setup.owner.id(),
        transitions: vec![share_item(
            setup.contract.id(),
            setup.owner.next_contract_nonce.get(),
            setup.stranger.id(),
            1,
        )],
        user_fee_increase: 0,
        signature_public_key_id: master_key.id(),
        signature: Default::default(),
    })
    .into();
    let transfer = signed_with(transition, &setup.owner.signer, &master_key).await;
    let transaction = setup.platform.drive.grove.start_transaction();
    let balance_before = setup.credits(&setup.owner, Some(&transaction));

    let result = setup.process(&transfer, NOW, &transaction);

    assert_unpaid_with_code(&result, INVALID_SIGNATURE_PUBLIC_KEY_SECURITY_LEVEL);
    assert_eq!(
        setup.credits(&setup.owner, Some(&transaction)),
        balance_before
    );
    assert_eq!(
        setup.holding(&setup.owner, Some(&transaction)),
        held(600_000, 0, 0)
    );
}

/// A HIGH key signs documents, and no fee share item: the transfer is refused with its
/// signature, so nothing is charged and nothing moves.
#[tokio::test]
async fn should_refuse_a_transfer_signed_with_a_high_key_without_a_fee() {
    let setup = Setup::new([600_000, 300_000, 100_000]).await;
    let (high_key, private_key) = IdentityPublicKey::random_key_with_known_attributes(
        10,
        &mut StdRng::seed_from_u64(77),
        Purpose::AUTHENTICATION,
        SecurityLevel::HIGH,
        KeyType::ECDSA_SECP256K1,
        None,
        version(),
    )
    .expect("expected a key");
    let mut signer = setup.owner.signer.clone();
    signer.add_identity_public_key(high_key.clone(), private_key);
    setup
        .platform
        .drive
        .add_new_unique_keys_to_identity(
            setup.owner.id().to_buffer(),
            vec![high_key.clone()],
            &BlockInfo::default(),
            true,
            None,
            version(),
        )
        .expect("expected to add the key");
    let transition: StateTransition = BatchTransition::V1(BatchTransitionV1 {
        owner_id: setup.owner.id(),
        transitions: vec![share_item(
            setup.contract.id(),
            setup.owner.next_contract_nonce.get(),
            setup.stranger.id(),
            1,
        )],
        user_fee_increase: 0,
        signature_public_key_id: high_key.id(),
        signature: Default::default(),
    })
    .into();
    let transfer = signed_with(transition, &signer, &high_key).await;
    let transaction = setup.platform.drive.grove.start_transaction();
    let balance_before = setup.credits(&setup.owner, Some(&transaction));

    let result = setup.process(&transfer, NOW, &transaction);

    assert_unpaid_with_code(&result, INVALID_SIGNATURE_PUBLIC_KEY_SECURITY_LEVEL);
    assert_eq!(
        setup.credits(&setup.owner, Some(&transaction)),
        balance_before
    );
    assert_eq!(
        setup.holding(&setup.owner, Some(&transaction)),
        held(600_000, 0, 0)
    );
}

/// A contract group has no fee shares among its members, so a key bound to one covers no
/// transfer whatever the group holds: the refusal is paid, and the memberships of the
/// contract, which could not change it, are not read.
#[tokio::test]
async fn should_refuse_a_group_bound_key_without_reading_the_memberships() {
    let setup = Setup::new([600_000, 300_000, 100_000]).await;
    let transfer = setup.transfer(&setup.owner, setup.stranger.id(), 1).await;
    let mut signer = setup.owner.identity.clone().into_partial_identity_info();
    let Some(IdentityPublicKey::V0(key)) = signer.loaded_public_keys.get_mut(&setup.owner.key.id())
    else {
        panic!("expected the signing key");
    };
    key.contract_bounds = Some(ContractBounds::ContractGroup {
        id: Identifier::from([0x61; 32]),
    });
    let state = setup.platform.state.load();
    let platform_ref = PlatformRef {
        drive: &setup.platform.drive,
        state: &state,
        config: &setup.platform.config,
        core_rpc: &setup.platform.core_rpc,
    };
    let mut execution_context =
        StateTransitionExecutionContext::default_for_platform_version(version())
            .expect("expected an execution context");

    let action = transfer
        .transform_into_action_for_signer(
            &platform_ref,
            &BlockInfo::default(),
            &None,
            Some(&signer),
            ValidationMode::Validator,
            &mut execution_context,
            None,
        )
        .expect("expected to transform the batch")
        .into_data()
        .expect("expected an action");
    let StateTransitionAction::BatchAction(batch) = &action else {
        panic!("expected a batch action, got {action:?}");
    };
    assert!(batch
        .contract_group_memberships(&setup.contract.id())
        .is_none());

    let result = transfer
        .validate_advanced_structure_from_state(
            &BlockInfo::default(),
            setup.platform.config.network,
            &action,
            Some(&signer),
            &mut execution_context,
            version(),
        )
        .expect("expected a verdict, not an internal error");
    assert_eq!(
        result
            .errors
            .iter()
            .map(|error| error.code())
            .collect::<Vec<_>>(),
        vec![CONTRACT_BOUNDED_KEY_OUT_OF_BOUNDS]
    );
    assert!(matches!(
        result.data,
        Some(StateTransitionAction::BumpIdentityDataContractNonceAction(
            _
        ))
    ));
}

/// What check tx reserves follows the action it built: for a transfer whose state was not
/// read, the recipient's lookup, which every accepted transfer is billed, and an allowance
/// for each of the five reads of the fee shares; nothing for one whose reads are billed
/// already, and nothing for a batch without a transfer. It follows the generation of the
/// state rules: one it does not know is an error, never a reservation of other reads.
#[tokio::test]
async fn should_reserve_the_reads_of_a_transfer_whose_state_was_not_read() {
    let transfer = ShareTransferTransition::V0(ShareTransferTransitionV0 {
        base: ShareBaseTransition::V0(ShareBaseTransitionV0 {
            identity_contract_nonce: 1,
            data_contract_id: Identifier::from([1; 32]),
        }),
        recipient_id: Identifier::from([2; 32]),
        shares: 5,
    });
    let batch_of = |action: ShareTransferTransitionAction| {
        StateTransitionAction::BatchAction(BatchTransitionAction::V0(BatchTransitionActionV0 {
            owner_id: Identifier::from([3; 32]),
            transitions: vec![BatchedTransitionAction::ShareAction(
                ShareTransitionAction::TransferAction(action),
            )],
            ..Default::default()
        }))
    };
    let unread =
        batch_of(ShareTransferTransitionAction::from_borrowed_transition_for_estimation(&transfer));
    let read = batch_of(
        ShareTransferTransitionAction::from_borrowed_transition_with_settlement(
            &transfer,
            FeeShareTransferSettlement {
                sender: FeeShareHoldingAfterTransfer::Removed,
                recipient: ContractFeeShareHolding::new_allocated(5),
            },
            None,
        ),
    );
    let empty = StateTransitionAction::BatchAction(BatchTransitionAction::V0(
        BatchTransitionActionV0::default(),
    ));

    let reserved =
        share_transition_reservation(&unread, version()).expect("expected a reservation");
    assert!(matches!(
        reserved.billed.as_slice(),
        [ValidationOperation::RetrieveIdentity(_)]
    ));
    let allowance = version()
        .fee_version
        .document_reference
        .lookup_query_credits_reserved;
    assert_eq!(reserved.bounds.len(), 5);
    assert!(reserved.bounds.iter().all(|operation| matches!(
        operation,
        ValidationOperation::PrecalculatedOperation(fee) if fee.processing_fee == allowance
    )));
    assert_eq!(reserved.unreserved_reads, None);

    for action in [&read, &empty] {
        assert_eq!(
            share_transition_reservation(action, version()).expect("expected a reservation"),
            CheckTxReservation::default()
        );
    }

    let mut unknown = PlatformVersion::latest().clone();
    unknown
        .drive_abci
        .validation_and_processing
        .state_transitions
        .batch_state_transition
        .share_transfer_transition_state_validation = Some(1);
    assert!(matches!(
        share_transition_reservation(&unread, &unknown),
        Err(Error::Execution(ExecutionError::UnknownVersionMismatch {
            received: 1,
            ..
        }))
    ));
    // A batch without a transfer asks no generation.
    assert_eq!(
        share_transition_reservation(&empty, &unknown).expect("expected a reservation"),
        CheckTxReservation::default()
    );
}

/// An action writes the holdings as it read them, so two items of one contract cannot be
/// judged against one state to be applied together: asked for that, the transformer answers
/// with an error of the build instead of two actions that would overwrite each other. No
/// batch a version's tables admit brings it there: several items are executed one by one.
#[tokio::test]
async fn should_refuse_to_judge_two_items_of_one_contract_against_one_state() {
    let setup = Setup::new([600_000, 300_000, 100_000]).await;
    let items: Vec<ShareTransition> = [setup.partner_a.id(), setup.stranger.id()]
        .into_iter()
        .zip(2..)
        .map(|(recipient, nonce)| {
            let BatchedTransition::Share(item) =
                share_item(setup.contract.id(), nonce, recipient, 100_000)
            else {
                unreachable!("share_item builds a share item");
            };
            item
        })
        .collect();
    let items: Vec<&ShareTransition> = items.iter().collect();
    let state = setup.platform.state.load();
    let platform_ref = PlatformRef {
        drive: &setup.platform.drive,
        state: &state,
        config: &setup.platform.config,
        core_rpc: &setup.platform.core_rpc,
    };
    let transform = |validate_against_state: bool| {
        let mut execution_context =
            StateTransitionExecutionContext::default_for_platform_version(version())
                .expect("expected an execution context");
        transform_share_transitions_within_contract(
            &(&platform_ref).into(),
            &setup.contract.id(),
            &BlockInfo::default(),
            validate_against_state,
            setup.owner.id(),
            &items,
            0,
            &mut execution_context,
            None,
            version(),
        )
    };

    assert!(matches!(
        transform(true),
        Err(Error::Execution(ExecutionError::CorruptedCodeExecution(_)))
    ));
    // Without reading the state, as the mempool does, each item only says what it costs.
    let estimated = transform(false).expect("expected the items to be transformed");
    assert!(estimated.is_valid());
    assert_eq!(estimated.into_data().expect("expected actions").len(), 2);
}

/// The sale of fee shares (`setPrice` and `purchase`), on the same harness: a child module, so
/// it reads the helpers above as they are.
mod sale;
