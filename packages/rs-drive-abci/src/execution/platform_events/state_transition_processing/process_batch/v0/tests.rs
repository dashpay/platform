use super::item::BatchItemView;
use super::settlement::Settlement;
use super::*;
use crate::abci::config::AbciConfig;
use crate::execution::check_tx::CheckTxLevel::FirstTimeCheck;
use crate::execution::platform_events::state_transition_processing::execute_event::BatchSettlement;
use crate::execution::platform_events::state_transition_processing::test_fault_injection::with_metered_overrun;
use crate::execution::types::execution_operation::ValidationOperation;
use crate::execution::types::state_transition_execution_context::StateTransitionExecutionContextMethodsV0;
use crate::execution::validation::state_transition::authorization::split_authorization_tests::sign;
use crate::execution::validation::state_transition::authorization::TransitionForm;
use crate::execution::validation::state_transition::processor::v1::tests::{
    note_contract, note_create, signed_with, state_at,
};
use crate::execution::validation::state_transition::tests::{
    create_token_contract_with_owner_identity, setup_identity, setup_identity_without_adding_it,
};
use crate::platform_types::event_execution_result::EventExecutionResult;
use crate::rpc::core::MockCoreRPCLike;
use crate::test::helpers::contract_groups::{register_group, single_owner_info};
use crate::test::helpers::setup::{TempPlatform, TestPlatformBuilder};
use dpp::consensus::signature::SignatureError;
use dpp::consensus::state::state_error::StateError;
use dpp::consensus::{basic::BasicError, ConsensusError};
use dpp::data_contract::accessors::{v0::DataContractV0Getters, v1::DataContractV1Getters};
use dpp::data_contract::associated_token::token_configuration::{
    accessors::v0::{TokenConfigurationV0Getters, TokenConfigurationV0Setters},
    TokenConfiguration,
};
use dpp::data_contract::associated_token::token_configuration_item::TokenConfigurationChangeItem;
use dpp::data_contract::change_control_rules::{
    authorized_action_takers::AuthorizedActionTakers, v0::ChangeControlRulesV0, ChangeControlRules,
};
use dpp::data_contract::DataContract;
use dpp::decision_proposal::multiple_choice_proposal_processing_fee;
use dpp::document::{Document, DocumentV0};
use dpp::fee::archive_fee::{archive_fee, ArchiveBytes};
use dpp::fee::epoch::GENESIS_EPOCH_INDEX;
use dpp::fee::fee_result::FeeResult;
use dpp::fee::Credits;
use dpp::identifier::Identifier;
use dpp::identity::PartialIdentity;
use dpp::identity::{
    accessors::IdentityGettersV0, identity_nonce::IDENTITY_NONCE_VALUE_FILTER, IdentityPublicKey,
};
use dpp::identity::{
    accessors::IdentitySettersV0, contract_bounds::ContractBounds,
    identity_public_key::accessors::v0::IdentityPublicKeyGettersV0, KeyType, Purpose,
    SecurityLevel,
};
use dpp::platform_value::string_encoding::{decode, Encoding};
use dpp::platform_value::Value;
use dpp::serialization::PlatformSerializable;
use dpp::state_transition::batch_transition::batched_transition::{
    document_transition::DocumentTransitionV0Methods, BatchedTransition,
};
use dpp::state_transition::batch_transition::document_base_transition::v1::v1_methods::DocumentBaseTransitionV1Methods;
use dpp::state_transition::batch_transition::{
    methods::{v0::DocumentsBatchTransitionMethodsV0, v1::DocumentsBatchTransitionMethodsV1},
    BatchTransition,
};
use dpp::state_transition::split_form::RawStateTransition;
use dpp::tokens::gas_fees_paid_by::GasFeesPaidBy;
use dpp::tokens::token_payment_info::{v0::TokenPaymentInfoV0, TokenPaymentInfo};
use dpp::version::TryIntoPlatformVersioned;
use drive::query::DriveDocumentQuery;
use drive::state_transition_action::batch::ResolvedGasSponsor;
use drive::util::object_size_info::{DocumentInfo::DocumentRefInfo, OwnedDocumentInfo};
use drive::util::storage_flags::StorageFlags;
use drive::util::test_helpers::setup_contract;
use platform_version::version::fee::v4::FEE_VERSION4;
use platform_version::version::fee::v5::FEE_VERSION5;
use platform_version::version::mocks::v8_test::TEST_PLATFORM_V8;
use rand::{rngs::StdRng, SeedableRng};
use simple_signer::signer::SimpleSigner;
use std::borrow::Cow;
use std::cell::Cell;
use std::collections::BTreeMap;
use tenderdash_abci::proto::abci::ExecTxResult;

thread_local! {
    pub(super) static CHECK_UNMARKED: Cell<bool> = const { Cell::new(false) };
    pub(super) static REWINDS: Cell<u16> = const { Cell::new(0) };
    pub(super) static FAIL_APPLY: Cell<bool> = const { Cell::new(false) };
    pub(super) static FAIL_REFUSAL: Cell<bool> = const { Cell::new(false) };
    pub(super) static REPORT_POISON: Cell<bool> = const { Cell::new(false) };
    pub(super) static FAIL_INNER_REWIND: Cell<bool> = const { Cell::new(false) };
    pub(super) static SKIP_FINISH: Cell<bool> = const { Cell::new(false) };
    pub(super) static EXTRA_FINISH: Cell<bool> = const { Cell::new(false) };
    /// Extra raw processing measured on the next applied batch member.
    static BATCH_ITEM_PROCESSING_OVERRUN: Cell<Option<Credits>> = const { Cell::new(None) };
}

/// Scope the extra processing to the next applied member, even if the trial unwinds.
pub(crate) fn with_batch_item_processing_overrun<T>(
    processing: Credits,
    execute: impl FnOnce() -> T,
) -> T {
    struct Reset;
    impl Drop for Reset {
        fn drop(&mut self) {
            BATCH_ITEM_PROCESSING_OVERRUN.set(None);
        }
    }
    assert!(
        BATCH_ITEM_PROCESSING_OVERRUN.get().is_none(),
        "nested batch overrun"
    );
    let _reset = Reset;
    BATCH_ITEM_PROCESSING_OVERRUN.set(Some(processing));
    let result = execute();
    assert!(
        BATCH_ITEM_PROCESSING_OVERRUN.get().is_none(),
        "expected an applied batch item"
    );
    result
}

pub(crate) fn take_batch_item_processing_overrun() -> Credits {
    BATCH_ITEM_PROCESSING_OVERRUN.take().unwrap_or_default()
}

#[test]
fn should_disarm_a_process_batch_overrun_after_an_early_exit() {
    for unwind in [false, true] {
        let result = std::panic::catch_unwind(|| {
            with_batch_item_processing_overrun(42, || {
                assert!(!unwind, "exit before applying the item");
            });
        });
        assert!(result.is_err());
        assert_eq!(take_batch_item_processing_overrun(), 0);
    }
}

pub(crate) fn version() -> PlatformVersion {
    let mut v = TEST_PLATFORM_V8;
    v.system_limits.max_transitions_in_documents_batch = 4;
    v.system_limits.max_paid_rewinds_per_block = Some(1);
    v.drive_abci
        .methods
        .state_transition_processing
        .process_batch = Some(0);
    v
}

struct Fixture {
    platform: TempPlatform<MockCoreRPCLike>,
    owner: Identifier,
    recipient: Identifier,
    signer: SimpleSigner,
    key: IdentityPublicKey,
    contract: Identifier,
    token: Identifier,
}

impl Fixture {
    fn new() -> Self {
        Self::funded(100_000_000_000, None)
    }

    fn funded(balance: u64, budget: Option<u64>) -> Self {
        Self::limited(balance, budget, None)
    }

    fn limited(balance: u64, budget: Option<u64>, expiry: Option<u64>) -> Self {
        Self::with_key(balance, budget, expiry, None)
    }

    fn with_key(
        balance: u64,
        budget: Option<u64>,
        expiry: Option<u64>,
        group: Option<Identifier>,
    ) -> Self {
        let mut platform = TestPlatformBuilder::new()
            .with_latest_protocol_version()
            .build_with_mock_rpc()
            .set_genesis_state();
        let (mut identity, signer, key) = setup_identity_without_adding_it(721, balance);
        let mut stored = key.clone();
        if let Some(id) = group {
            register_group(
                &platform,
                id,
                &single_owner_info(identity.id(), None, None),
                PlatformVersion::latest(),
            );
            let IdentityPublicKey::V0(ref mut inner) = stored else {
                panic!()
            };
            inner.contract_bounds = Some(ContractBounds::ContractGroup { id });
        }
        if budget.is_some() || expiry.is_some() {
            stored = stored.with_limits(budget, expiry);
        }
        identity.add_public_key(stored);
        platform
            .drive
            .add_new_identity(
                identity.clone(),
                false,
                &BlockInfo::default(),
                true,
                None,
                PlatformVersion::latest(),
            )
            .unwrap();
        let (recipient, _, _) = setup_identity(&mut platform, 722, 100_000_000_000);
        let (contract, token) = create_token_contract_with_owner_identity(
            &mut platform,
            identity.id(),
            Some(|config: &mut TokenConfiguration| {
                config.set_max_supply_change_rules(ChangeControlRules::V0(ChangeControlRulesV0 {
                    authorized_to_make_change: AuthorizedActionTakers::ContractOwner,
                    admin_action_takers: AuthorizedActionTakers::NoOne,
                    changing_authorized_action_takers_to_no_one_allowed: false,
                    changing_admin_action_takers_to_no_one_allowed: false,
                    self_changing_admin_action_takers_allowed: false,
                }));
            }),
            None,
            None,
            None,
            PlatformVersion::latest(),
        );
        Self {
            platform,
            owner: identity.id(),
            recipient: recipient.id(),
            signer,
            key,
            contract: contract.id(),
            token,
        }
    }

    fn use_new_token_owner(&mut self, seed: u64, balance: Credits) {
        let (owner, signer, key) = setup_identity(&mut self.platform, seed, balance);
        let (contract, token) = create_token_contract_with_owner_identity(
            &mut self.platform,
            owner.id(),
            None::<fn(&mut TokenConfiguration)>,
            None,
            None,
            None,
            PlatformVersion::latest(),
        );
        self.owner = owner.id();
        self.key = key;
        self.signer = signer;
        self.contract = contract.id();
        self.token = token;
    }

    async fn transfer(&self, amount: u64, nonce: u64) -> StateTransition {
        BatchTransition::new_token_transfer_transition(
            self.token,
            self.owner,
            self.contract,
            0,
            amount,
            self.recipient,
            None,
            None,
            None,
            &self.key,
            nonce,
            0,
            &self.signer,
            PlatformVersion::latest(),
            None,
        )
        .await
        .unwrap()
    }

    async fn pair(&self, mut first: StateTransition, second: StateTransition) -> StateTransition {
        let (
            StateTransition::Batch(BatchTransition::V1(a)),
            StateTransition::Batch(BatchTransition::V1(b)),
        ) = (&mut first, second)
        else {
            panic!("expected two batches")
        };
        a.transitions.extend(b.transitions);
        signed_with(first, &self.signer, &self.key).await
    }

    async fn batch(&self, amounts: [u64; 2], nonce: u64) -> Vec<u8> {
        self.pair(
            self.transfer(amounts[0], nonce).await,
            self.transfer(amounts[1], nonce + 1).await,
        )
        .await
        .serialize_to_bytes()
        .unwrap()
    }

    fn root(&self, tx: &Transaction) -> [u8; 32] {
        self.platform
            .drive
            .grove
            .root_hash(Some(tx), &version().drive.grove_version)
            .unwrap()
            .unwrap()
    }

    fn nonce(&self, contract: Identifier, tx: &Transaction) -> u64 {
        self.platform
            .drive
            .fetch_identity_contract_nonce(
                self.owner.to_buffer(),
                contract.to_buffer(),
                true,
                Some(tx),
                &version(),
            )
            .unwrap()
            .unwrap_or_default()
            & IDENTITY_NONCE_VALUE_FILTER
    }

    fn balance(&self, tx: &Transaction) -> i64 {
        self.platform
            .drive
            .fetch_identity_balance_include_debt(self.owner.to_buffer(), Some(tx), &version())
            .unwrap()
            .unwrap()
    }

    fn budget(&self, tx: &Transaction) -> u64 {
        self.platform
            .drive
            .fetch_identity_key_remaining_budget(
                self.owner.to_buffer(),
                self.key.id(),
                Some(tx),
                &version(),
            )
            .unwrap()
            .unwrap()
    }

    fn received(&self, tx: &Transaction) -> u64 {
        self.platform
            .drive
            .fetch_identity_token_balance(
                self.token.to_buffer(),
                self.recipient.to_buffer(),
                Some(tx),
                &version(),
            )
            .unwrap()
            .unwrap_or_default()
    }

    fn trial<'a>(
        &'a self,
        tx: &'a Transaction<'a>,
        rewinds: &'a mut BatchRewinds,
        v: &PlatformVersion,
    ) -> Trial<'a> {
        Trial {
            tx,
            entry_depth: tx.undo_scope_depth(),
            drive: &self.platform.drive,
            proposer: false,
            witness_budget_exceeded: false,
            owner: self.owner,
            paid_limit: v.system_limits.max_paid_rewinds_per_block.unwrap(),
            rewinds,
            inner: false,
            clean: true,
        }
    }

    fn run(
        &self,
        raw: &[Vec<u8>],
        tx: &Transaction,
        phase: BatchPhase<'_>,
        v: &PlatformVersion,
    ) -> Result<Vec<Outcome>, Error> {
        REWINDS.set(0);
        let state = state_at(&self.platform, v.protocol_version);
        let result = self.platform.process_raw_state_transitions(
            phase.block(raw),
            &state,
            &BlockInfo::default(),
            tx,
            v,
            phase.proposing(),
            None,
        )?;
        Ok(result.into_execution_results())
    }
}

pub(super) fn compare_direct_refusal<C: CoreRPCLike>(
    platform: &Platform<C>,
    event: ExecutionEvent,
    error: &ConsensusError,
    actual: &FeeResult,
    block_info: &BlockInfo,
    tx: &Transaction,
    platform_version: &PlatformVersion,
) {
    let direct = platform.drive.grove.start_transaction();
    let control = platform
        .execute_event(
            event,
            vec![error.clone()],
            block_info,
            &direct,
            None,
            &mut 0,
            platform_version,
        )
        .unwrap();
    let fees = match control {
        EventExecutionResult::UnsuccessfulPaidExecution(_, fees, _)
        | EventExecutionResult::SuccessfulPaidExecution(_, fees) => fees,
        other => panic!("expected direct paid settlement, got {other:?}"),
    };
    assert_eq!(&fees, actual);
    let root = |transaction: &Transaction| {
        platform
            .drive
            .grove
            .root_hash(Some(transaction), &platform_version.drive.grove_version)
            .unwrap()
            .unwrap()
    };
    assert_eq!(root(tx), root(&direct));
}

fn abci(result: Outcome) -> ExecTxResult {
    let response: Option<ExecTxResult> = result.try_into_platform_versioned(&version()).unwrap();
    response.unwrap()
}

#[tokio::test]
async fn should_rewind_only_late_paid_refusals_and_preserve_the_first_nonce() {
    let f = Fixture::new();
    for (amounts, index) in [([100_001, 1], 0), ([50_001, 50_000], 1)] {
        let raw = [f.batch(amounts, 2).await];
        let mut control = None;
        for proposer in [false, true] {
            let tx = f.platform.drive.grove.start_transaction();
            CHECK_UNMARKED.set(true);
            let results = f.run(&raw, &tx, proposer.into(), &version()).unwrap();
            assert!(!CHECK_UNMARKED.get(), "{results:?}");
            let [paid @ Outcome::PaidConsensusError {
                item_index: Some(i),
                ..
            }] = results.as_slice()
            else {
                panic!("{results:?}")
            };
            assert_eq!(*i, index);
            assert_eq!(u32::from(REWINDS.get()), index);
            assert_eq!(f.received(&tx), 0);
            assert_eq!(f.nonce(f.contract, &tx), 2);
            let mut plain = paid.clone();
            if let Outcome::PaidConsensusError { item_index, .. } = &mut plain {
                *item_index = None;
            }
            let with_index = abci(paid.clone());
            let without = abci(plain);
            assert_eq!(with_index.code, without.code);
            assert_eq!(with_index.log, without.log);
            let data = |result: &ExecTxResult| {
                let bytes = decode(&result.info, Encoding::Base64).unwrap();
                let value: ciborium::Value = ciborium::from_reader(&bytes[..]).unwrap();
                value.as_map().unwrap()[0].1.as_map().unwrap().clone()
            };
            let mut indexed = data(&with_index);
            let pos = indexed
                .iter()
                .position(|(k, _)| k.as_text() == Some("itemIndex"))
                .unwrap();
            assert_eq!(indexed.remove(pos).1, ciborium::Value::from(index));
            assert_eq!(indexed, data(&without));
            let outcome = (f.root(&tx), with_index);
            if let Some(expected) = &control {
                assert_eq!(&outcome, expected);
            }
            control = Some(outcome);
        }
    }
}

#[tokio::test]
async fn should_restore_clean_and_dirty_proposer_drops_with_exact_rewind_counts() {
    let f = Fixture::new();
    for (amounts, apply, refusal, expected) in [
        ([4, 5], true, false, 1),
        ([4, 100_001], false, true, 2),
        ([100_001, 4], false, true, 1),
    ] {
        let raw = [f.batch(amounts, 2).await];
        let tx = f.platform.drive.grove.start_transaction();
        let before = f.root(&tx);
        FAIL_APPLY.set(apply);
        FAIL_REFUSAL.set(refusal);
        let results = f.run(&raw, &tx, true.into(), &version()).unwrap();
        assert!(
            matches!(results.as_slice(), [Outcome::InternalError(_)]),
            "{results:?}"
        );
        assert_eq!(REWINDS.get(), expected);
        assert_eq!(f.root(&tx), before);
        f.platform
            .drive
            .grove
            .commit_transaction(tx)
            .unwrap()
            .unwrap();
    }
}

#[tokio::test]
async fn should_not_rewind_an_unpaid_trial_or_delay_unrelated_single_items() {
    let mut f = Fixture::new();
    let mut bad = f.batch([1, 2], 2).await;
    *bad.last_mut().unwrap() ^= 1;
    let tx = f.platform.drive.grove.start_transaction();
    let before = f.root(&tx);
    let results = f.run(&[bad], &tx, true.into(), &version()).unwrap();
    assert!(
        matches!(results.as_slice(), [Outcome::UnpaidConsensusError(_)]),
        "{results:?}"
    );
    assert_eq!(REWINDS.get(), 0);
    assert_eq!(f.root(&tx), before);
    drop(tx);
    f.platform.config.abci.proposer_batch_rewind_limit = 1;
    let raw = [
        f.batch([1, 2], 2).await,
        f.transfer(8, 2).await.serialize_to_bytes().unwrap(),
    ];
    let tx = f.platform.drive.grove.start_transaction();
    let results = f.run(&raw, &tx, true.into(), &version()).unwrap();
    assert!(
        matches!(
            results.as_slice(),
            [
                Outcome::NotExecuted(NotExecutedReason::ProposerRewindCapReached),
                Outcome::SuccessfulExecution { .. }
            ]
        ),
        "{results:?}"
    );
    assert_eq!(f.received(&tx), 8);
}

#[tokio::test]
async fn should_stop_the_validator_after_one_excess_rewind_and_delay_on_the_proposer() {
    let f = Fixture::new();
    let first = f.batch([1, 100_001], 2).await;
    let second = f.batch([1, 100_001], 3).await;
    let success = f.batch([2, 3], 3).await;
    for proposer in [true, false] {
        let tx = f.platform.drive.grove.start_transaction();
        let raw = [first.clone(), second.clone(), second.clone()];
        let results = f.run(&raw, &tx, proposer.into(), &version()).unwrap();
        assert!(
            matches!(
                results.first(),
                Some(Outcome::PaidConsensusError {
                    item_index: Some(1),
                    ..
                })
            ),
            "{results:?}"
        );
        if proposer {
            assert_eq!(results.len(), 3);
            assert_eq!(
                results[1],
                Outcome::NotExecuted(NotExecutedReason::ProposerRewindCapReached)
            );
            assert_eq!(REWINDS.get(), 1);
        } else {
            assert_eq!(results.len(), 2);
            assert_eq!(
                results[1],
                Outcome::NotExecuted(NotExecutedReason::PaidRewindLimitReached)
            );
            assert_eq!(REWINDS.get(), 2);
        }
    }
    let tx = f.platform.drive.grove.start_transaction();
    let before = f.root(&tx);
    let mut v = version();
    v.system_limits.max_paid_rewinds_per_block = Some(0);
    assert_eq!(
        f.run(std::slice::from_ref(&first), &tx, true.into(), &v)
            .unwrap(),
        [Outcome::NotExecuted(
            NotExecutedReason::PaidRewindLimitReached
        )]
    );
    assert_eq!(REWINDS.get(), 1);
    assert_eq!(f.root(&tx), before);
    let results = f
        .run(&[first, success], &tx, false.into(), &version())
        .unwrap();
    assert!(
        matches!(
            results.as_slice(),
            [
                Outcome::PaidConsensusError { .. },
                Outcome::SuccessfulExecution { .. }
            ]
        ),
        "{results:?}"
    );
    assert_eq!(f.received(&tx), 5);
    assert_eq!(f.nonce(f.contract, &tx), 4);
}

#[tokio::test]
async fn should_delay_a_second_proposer_identity_at_the_paid_rewind_limit() {
    let mut f = Fixture::new();
    let first = f.batch([1, 100_001], 2).await;
    f.use_new_token_owner(723, 100_000_000_000);
    let second = f.batch([1, 100_001], 2).await;
    let tx = f.platform.drive.grove.start_transaction();
    let control = f
        .run(std::slice::from_ref(&first), &tx, true.into(), &version())
        .unwrap();
    let root = f.root(&tx);
    drop(tx);
    let tx = f.platform.drive.grove.start_transaction();
    let results = f
        .run(&[first, second], &tx, true.into(), &version())
        .unwrap();
    assert!(matches!(
        control.as_slice(),
        [Outcome::PaidConsensusError {
            item_index: Some(1),
            ..
        }]
    ));
    assert_eq!(
        results,
        [
            control[0].clone(),
            Outcome::NotExecuted(NotExecutedReason::PaidRewindLimitReached)
        ]
    );
    assert_eq!(REWINDS.get(), 2);
    assert_eq!(f.root(&tx), root);
}

#[test]
fn should_keep_the_default_proposer_within_the_paid_rewind_budget() {
    let local = AbciConfig::default().proposer_batch_rewind_limit;
    let paid = PlatformVersion::latest()
        .system_limits
        .max_paid_rewinds_per_block
        .unwrap();
    // Each trial needs room for two rewinds, even when only one is used.
    assert!(local <= paid + 1, "local limit {local}, paid limit {paid}");
    assert_eq!((local, paid), (8, 7));
}

fn late_refusal_fees(result: &Outcome) -> &FeeResult {
    let Outcome::PaidConsensusError {
        error: ConsensusError::StateError(StateError::IdentityDoesNotHaveEnoughTokenBalanceError(_)),
        item_index: Some(1),
        actual_fees,
        ..
    } = result
    else {
        panic!("expected a paid refusal on the second item, got {result:?}")
    };
    actual_fees
}

#[tokio::test]
async fn should_charge_seven_rewinds_before_delaying_another_owners_valid_batch() {
    const BALANCE: Credits = 100_000_000_000;
    let v = PlatformVersion::latest();
    let mut f = Fixture::new();
    assert_eq!(f.platform.config.abci.proposer_batch_rewind_limit, 8);
    let mut owners = Vec::new();
    let mut block = Vec::new();
    for seed in 800..807 {
        f.use_new_token_owner(seed, BALANCE);
        owners.push(f.owner);
        // Each transfer fits on its own, but together they exceed the 100,000 supply.
        block.push(f.batch([50_001, 50_000], 2).await);
    }
    f.use_new_token_owner(807, BALANCE);
    block.push(f.batch([2, 3], 2).await);

    let tx = f.platform.drive.grove.start_transaction();
    let proposed = f.run(&block, &tx, true.into(), v).unwrap();
    assert_eq!(proposed.len(), 8);
    assert_eq!(REWINDS.get(), 7);
    assert_eq!(
        proposed[7],
        Outcome::NotExecuted(NotExecutedReason::ProposerRewindCapReached)
    );
    assert!(!proposed.contains(&Outcome::NotExecuted(
        NotExecutedReason::PaidRewindLimitReached
    )));

    // Isolate the surcharge from the metered work on the same seven prefixes.
    let mut unpriced = v.clone();
    unpriced.fee_version.batch_rewind_fee = 0;
    let control_tx = f.platform.drive.grove.start_transaction();
    let control = f
        .run(&block[..7], &control_tx, true.into(), &unpriced)
        .unwrap();
    assert_eq!(control.len(), 7);
    assert_eq!(v.fee_version.batch_rewind_fee, 19_000_000);
    for (i, owner) in owners.iter().enumerate() {
        let fees = late_refusal_fees(&proposed[i]);
        let mut expected = late_refusal_fees(&control[i]).clone();
        assert!(
            expected.processing_fee > 0 && expected.archive_fee > 0 && expected.storage_fee > 0
        );
        expected.processing_fee += v.fee_version.batch_rewind_fee;
        assert_eq!(fees, &expected);
        let balance = f
            .platform
            .drive
            .fetch_identity_balance(owner.to_buffer(), Some(&tx), v)
            .unwrap();
        assert_eq!(
            balance,
            Some(BALANCE - expected.checked_total_fee().unwrap())
        );
    }
    drop(control_tx);
    drop(tx);

    let tx = f.platform.drive.grove.start_transaction();
    let alone = f.run(&block[7..], &tx, true.into(), v).unwrap();
    assert!(
        matches!(alone.as_slice(), [Outcome::SuccessfulExecution { .. }]),
        "{alone:?}"
    );
}

#[tokio::test]
async fn should_stop_the_validator_at_the_eighth_refused_batch() {
    let mut f = Fixture::new();
    let mut block = Vec::new();
    for seed in 800..808 {
        f.use_new_token_owner(seed, 100_000_000_000);
        block.push(f.batch([50_001, 50_000], 2).await);
    }
    // A trailing success would appear in the results if validation continued.
    block.push(f.batch([2, 3], 2).await);
    let tx = f.platform.drive.grove.start_transaction();
    let validated = f
        .run(&block, &tx, false.into(), PlatformVersion::latest())
        .unwrap();
    assert_eq!(validated.len(), 8);
    for result in &validated[..7] {
        late_refusal_fees(result);
    }
    assert_eq!(
        validated[7],
        Outcome::NotExecuted(NotExecutedReason::PaidRewindLimitReached)
    );
    assert_eq!(REWINDS.get(), 8);
}

#[tokio::test]
async fn should_require_a_paid_rewind_limit_before_any_trial_writes() {
    let f = Fixture::new();
    let raw = [f.batch([1, 2], 2).await];
    let mut v = version();
    v.system_limits.max_paid_rewinds_per_block = None;
    for proposer in [false, true] {
        let tx = f.platform.drive.grove.start_transaction();
        let before = f.root(&tx);
        assert!(matches!(
            f.run(&raw, &tx, proposer.into(), &v),
            Err(Error::Execution(ExecutionError::CorruptedCodeExecution(
                "batch rewind limit is unset"
            )))
        ));
        assert_eq!(f.root(&tx), before);
        assert_eq!(REWINDS.get(), 0);
    }
}

#[tokio::test]
async fn should_abort_before_a_trial_when_the_transaction_reports_poison() {
    let f = Fixture::new();
    let raw = [f.batch([1, 2], 2).await];
    for proposer in [false, true] {
        let tx = f.platform.drive.grove.start_transaction();
        let before = f.root(&tx);
        REPORT_POISON.set(true);
        assert!(matches!(
            f.run(&raw, &tx, proposer.into(), &version()),
            Err(Error::Execution(
                ExecutionError::CandidateStateUnrecoverable
            ))
        ));
        assert_eq!(REWINDS.get(), 0);
        assert_eq!(before, f.root(&tx));
    }
}

#[tokio::test]
async fn should_reject_excess_undo_scope_depth_after_a_missing_close() {
    let f = Fixture::new();
    let raw = [f.batch([1, 2], 2).await];
    // On an apply error the proposer finishes its outer scope after rewinding the inner one.
    for (proposer, fail_apply) in [(false, false), (true, false), (true, true)] {
        let tx = f.platform.drive.grove.start_transaction();
        FAIL_APPLY.set(fail_apply);
        SKIP_FINISH.set(true);
        let result = f.run(&raw, &tx, proposer.into(), &version());
        assert_eq!(tx.undo_scope_depth(), 1);
        assert!(!tx.is_poisoned());
        assert!(
            matches!(
                result,
                Err(Error::Execution(
                    ExecutionError::CandidateStateUnrecoverable
                ))
            ),
            "{result:?}"
        );
    }
}

#[tokio::test]
async fn should_reject_reduced_undo_scope_depth_after_an_extra_close() {
    let f = Fixture::new();
    let raw = [f.batch([1, 2], 2).await];
    for proposer in [false, true] {
        let tx = f.platform.drive.grove.start_transaction();
        f.trial(&tx, &mut BatchRewinds::default(), &version())
            .begin()
            .unwrap();
        assert_eq!(tx.undo_scope_depth(), 1);
        EXTRA_FINISH.set(true);
        let result = f.run(&raw, &tx, proposer.into(), &version());
        assert_eq!(tx.undo_scope_depth(), 0);
        assert!(!tx.is_poisoned());
        assert!(
            matches!(
                result,
                Err(Error::Execution(
                    ExecutionError::CandidateStateUnrecoverable
                ))
            ),
            "{result:?}"
        );
    }
}

#[tokio::test]
async fn should_preserve_the_callers_undo_scope_depth() {
    let f = Fixture::new();
    let raw = [f.batch([1, 2], 2).await];
    for proposer in [false, true] {
        let tx = f.platform.drive.grove.start_transaction();
        let mut rewinds = BatchRewinds::default();
        let outer = f.trial(&tx, &mut rewinds, &version());
        outer.begin().unwrap();
        assert_eq!(tx.undo_scope_depth(), 1);
        let results = f.run(&raw, &tx, proposer.into(), &version()).unwrap();
        assert!(matches!(
            results.as_slice(),
            [Outcome::SuccessfulExecution { .. }]
        ));
        assert_eq!(tx.undo_scope_depth(), 1);
        assert!(!tx.is_poisoned());
        outer.finish().unwrap();
    }
}

#[tokio::test]
async fn should_abort_the_block_on_a_failed_journal_rewind() {
    let f = Fixture::new();
    let raw = [f.batch([1, 100_001], 2).await];
    for proposer in [false, true] {
        let tx = f.platform.drive.grove.start_transaction();
        FAIL_INNER_REWIND.set(true);
        assert!(matches!(
            f.run(&raw, &tx, proposer.into(), &version()),
            Err(Error::Execution(
                ExecutionError::CandidateStateUnrecoverable
            ))
        ));
        assert_eq!(REWINDS.get(), 1);
    }
}

#[tokio::test]
async fn should_filter_unregistered_storage_refunds_before_settling_a_batch_item() {
    let f = Fixture::new();
    let v = version();
    let drive = &f.platform.drive;
    let contract = setup_contract(
        drive,
        "tests/supporting_files/contract/delete-constraints/delete-constraints-billing-plain.json",
        None,
        Some(f.owner.to_buffer()),
        None::<fn(&mut DataContract)>,
        None,
        Some(&v),
    );
    let holder = [42; 32];
    let document = Document::V0(DocumentV0 {
        id: Identifier::new([43; 32]),
        owner_id: f.owner,
        properties: BTreeMap::from([("level".into(), Value::U8(0))]),
        ..Default::default()
    });
    drive
        .add_document(
            OwnedDocumentInfo {
                document_info: DocumentRefInfo((
                    &document,
                    Some(Cow::Owned(StorageFlags::new_single_epoch(0, Some(holder)))),
                )),
                owner_id: Some(f.owner.to_buffer()),
            },
            contract.id(),
            "entry",
            false,
            &BlockInfo::default(),
            true,
            None,
            &v,
        )
        .unwrap();
    let delete = BatchTransition::new_document_deletion_transition_from_document(
        document,
        contract.document_type_for_name("entry").unwrap(),
        &f.key,
        1,
        0,
        None,
        &f.signer,
        &v,
        None,
    )
    .await
    .unwrap();
    let batch = f
        .pair(f.transfer(27, 2).await, delete)
        .await
        .serialize_to_bytes()
        .unwrap();
    let tx = drive.grove.start_transaction();
    let results = f.run(&[batch], &tx, false.into(), &v).unwrap();
    let [Outcome::SuccessfulExecution { fee_result, .. }] = results.as_slice() else {
        panic!("expected a successful batch, got {results:?}");
    };
    assert!(fee_result.fee_refunds.0.is_empty());
    assert_eq!(
        drive.fetch_identity_balance(holder, Some(&tx), &v).unwrap(),
        None
    );
    assert_eq!(f.received(&tx), 27);
}

#[tokio::test]
async fn should_apply_a_document_and_token_in_wire_order_and_replay_split_without_witnesses() {
    let mut f = Fixture::new();
    let notes = note_contract(&mut f.platform, f.owner);
    let note = note_create(&notes, f.owner, &f.key, &f.signer, 1, 72).await;
    let st = f.pair(f.transfer(27, 2).await, note).await;
    let v = version();
    let signed = sign(st.clone(), &f.signer, &f.key).await;
    let split = RawStateTransition::split(&signed, None, &v).unwrap();
    let witnesses = [split.witness.unwrap()];
    let mut expected = None;
    for phase in [
        BatchPhase::PrepareProposal(&witnesses),
        BatchPhase::ProcessProposal(&witnesses),
        BatchPhase::FinalizeBlock(&witnesses),
        BatchPhase::FinalizeBlock(&[]),
        BatchPhase::ProcessProposalWithoutWitnesses,
    ] {
        let tx = f.platform.drive.grove.start_transaction();
        let results = f
            .run(std::slice::from_ref(&split.transaction), &tx, phase, &v)
            .unwrap();
        assert!(
            matches!(results.as_slice(), [Outcome::SuccessfulExecution { .. }]),
            "{results:?}"
        );
        assert_eq!(f.received(&tx), 27);
        assert_eq!(f.nonce(f.contract, &tx), 2);
        assert_eq!(f.nonce(notes.id(), &tx), 1);
        let query = DriveDocumentQuery::any_item_query(
            &notes,
            notes.document_type_for_name("note").unwrap(),
        );
        assert_eq!(
            query
                .execute_raw_results_no_proof(&f.platform.drive, None, Some(&tx), &v)
                .unwrap()
                .0
                .len(),
            1
        );
        let outcome = (f.root(&tx), abci(results[0].clone()), results);
        if let Some(control) = &expected {
            assert_eq!(control, &outcome);
        }
        expected = Some(outcome);
    }
    let tx = f.platform.drive.grove.start_transaction();
    let results = f.run(&[split.transaction], &tx, false.into(), &v).unwrap();
    assert!(
        matches!(results.as_slice(), [Outcome::UnpaidConsensusError(_)]),
        "{results:?}"
    );
    let results = f
        .run(&[st.serialize_to_bytes().unwrap()], &tx, true.into(), &v)
        .unwrap();
    assert!(
        matches!(results.as_slice(), [Outcome::SuccessfulExecution { .. }]),
        "{results:?}"
    );
    f.platform
        .drive
        .grove
        .commit_transaction(tx)
        .unwrap()
        .unwrap();
    assert_eq!(f.received(&f.platform.drive.grove.start_transaction()), 27);
}

#[tokio::test]
async fn should_delay_an_authorized_batch_that_exceeds_the_sidecar_budget_without_writes() {
    let f = Fixture::new();
    let v = version();
    let st = f.pair(f.transfer(1, 2).await, f.transfer(2, 3).await).await;
    let signed = sign(st, &f.signer, &f.key).await;
    let split = RawStateTransition::split(&signed, None, &v).unwrap();
    let witnesses = [split.witness.unwrap()];
    let txs = [split.transaction];
    let state = state_at(&f.platform, v.protocol_version);
    let mut block = BatchPhase::PrepareProposal(&witnesses).block(&txs);
    block.budget = 0;
    let tx = f.platform.drive.grove.start_transaction();
    let before = f.root(&tx);
    let result = f
        .platform
        .process_raw_state_transitions(block, &state, &BlockInfo::default(), &tx, &v, true, None)
        .unwrap()
        .into_execution_results();
    assert!(
        matches!(
            result.as_slice(),
            [Outcome::NotExecuted(
                NotExecutedReason::WitnessBudgetExceeded
            )]
        ),
        "{result:?}"
    );
    assert_eq!(f.root(&tx), before);
}

#[tokio::test]
async fn should_execute_a_split_form_batch_identically_with_and_without_its_witness() {
    let f = Fixture::new();
    let v = version();
    for index in 0..3 {
        let mut amounts = [1; 3];
        amounts[index] = 100_001;
        let prefix = f
            .pair(
                f.transfer(amounts[0], 2).await,
                f.transfer(amounts[1], 3).await,
            )
            .await;
        let st = f.pair(prefix, f.transfer(amounts[2], 4).await).await;
        let signed = sign(st, &f.signer, &f.key).await;
        let split = RawStateTransition::split(&signed, None, &v).unwrap();
        let witnesses = [split.witness.unwrap()];
        let mut control = None;
        for phase in [
            BatchPhase::PrepareProposal(&witnesses),
            BatchPhase::ProcessProposal(&witnesses),
            BatchPhase::FinalizeBlock(&witnesses),
            BatchPhase::FinalizeBlock(&[]),
            BatchPhase::ProcessProposalWithoutWitnesses,
        ] {
            let tx = f.platform.drive.grove.start_transaction();
            let results = f
                .run(std::slice::from_ref(&split.transaction), &tx, phase, &v)
                .unwrap();
            assert!(
                matches!(results.as_slice(), [Outcome::PaidConsensusError { item_index: Some(i), .. }] if *i as usize == index),
                "{results:?}"
            );
            let Outcome::PaidConsensusError { actual_fees, .. } = &results[0] else {
                panic!("expected paid refusal")
            };
            assert_eq!(
                actual_fees.archive_fee,
                archive_fee(
                    ArchiveBytes {
                        tx_bytes: split.transaction.len() as u64,
                        declared_witness_bytes: 66,
                    },
                    &v
                )
                .unwrap()
            );
            assert_eq!(f.received(&tx), 0);
            assert_eq!(f.nonce(f.contract, &tx), 2);
            assert_eq!(REWINDS.get(), u16::from(index > 0));
            let outcome = (f.root(&tx), abci(results[0].clone()), results);
            if let Some(expected) = &control {
                assert_eq!(expected, &outcome);
            }
            control = Some(outcome);
        }
    }
}

#[tokio::test]
async fn should_drop_rewritten_contracts_after_a_validator_rewinds() {
    let f = Fixture::new();
    let v = version();
    let update = BatchTransition::new_token_config_update_transition(
        f.token,
        f.owner,
        f.contract,
        0,
        TokenConfigurationChangeItem::MaxSupply(Some(1_000_000)),
        None,
        None,
        &f.key,
        2,
        0,
        &f.signer,
        PlatformVersion::latest(),
        None,
    )
    .await
    .unwrap();
    let supply = |tx: &Transaction| {
        f.platform
            .drive
            .get_contract_with_fetch_info_and_fee(f.contract.to_buffer(), None, true, Some(tx), &v)
            .unwrap()
            .1
            .unwrap()
            .contract
            .expected_token_configuration(0)
            .unwrap()
            .max_supply()
    };
    let tx = f.platform.drive.grove.start_transaction();
    let original = supply(&tx);
    assert_ne!(original, Some(1_000_000));
    let raw = f
        .pair(update.clone(), f.transfer(100_001, 3).await)
        .await
        .serialize_to_bytes()
        .unwrap();
    let results = f.run(&[raw], &tx, false.into(), &v).unwrap();
    assert!(
        matches!(
            results.as_slice(),
            [Outcome::PaidConsensusError {
                item_index: Some(1),
                ..
            }]
        ),
        "{results:?}"
    );
    let cache = &f.platform.drive.cache.data_contracts;
    assert!(cache.is_modified_in_block(f.contract.to_buffer()));
    assert!(cache.get(f.contract.to_buffer(), true).is_none());
    assert_eq!(supply(&tx), original);
    drop(tx);
    cache.clear_block_cache();
    let tx = f.platform.drive.grove.start_transaction();
    let raw = f
        .pair(update, f.transfer(1, 3).await)
        .await
        .serialize_to_bytes()
        .unwrap();
    let results = f.run(&[raw], &tx, true.into(), &v).unwrap();
    assert!(
        matches!(results.as_slice(), [Outcome::SuccessfulExecution { .. }]),
        "{results:?}"
    );
    assert_eq!(supply(&tx), Some(1_000_000));
}

#[tokio::test]
async fn should_keep_shipped_and_cap_one_paths_inert_and_refuse_genesis_unpaid() {
    let mut f = Fixture::new();
    let raw = [f.batch([1, 2], 2).await];
    let shipped = PlatformVersion::get(15).unwrap();
    let latest = PlatformVersion::latest();
    for (version, floor, execute, validate, batch) in
        [(shipped, 1, 2, 1, None), (latest, 2, 3, 2, Some(0))]
    {
        let processing = &version.drive_abci.methods.state_transition_processing;
        assert_eq!(processing.process_batch, batch);
        assert_eq!(processing.execute_event, execute);
        assert_eq!(processing.validate_fees_of_event, validate);
        assert_eq!(
            version
                .drive_abci
                .validation_and_processing
                .state_transitions
                .batch_state_transition
                .identity_minimum_balance_pre_check,
            floor
        );
    }
    assert_eq!(shipped.dpp.methods.archive_fee, None);
    assert_eq!(shipped.fee_version, FEE_VERSION4);
    assert_eq!(latest.dpp.methods.archive_fee, Some(0));
    assert_eq!(latest.fee_version, FEE_VERSION5);
    let mut capped = version();
    capped.system_limits.max_transitions_in_documents_batch = 1;
    f.platform.config.abci.proposer_batch_rewind_limit = 0;
    for v in [shipped, &capped] {
        for proposer in [true, false] {
            let tx = f.platform.drive.grove.start_transaction();
            let before = f.root(&tx);
            let results = f.run(&raw, &tx, proposer.into(), v).unwrap();
            assert!(
                matches!(
                    results.as_slice(),
                    [Outcome::UnpaidConsensusError(ConsensusError::BasicError(
                        BasicError::MaxDocumentsTransitionsExceededError(_)
                    ))]
                ),
                "{results:?}"
            );
            assert_eq!(f.root(&tx), before);
            assert_eq!(REWINDS.get(), 0);
        }
    }
    let st = f.pair(f.transfer(1, 2).await, f.transfer(2, 3).await).await;
    let split =
        RawStateTransition::split(&sign(st, &f.signer, &f.key).await, None, &version()).unwrap();
    let witnesses = [split.witness.unwrap()];
    for phase in [
        BatchPhase::PrepareProposal(&witnesses),
        BatchPhase::ProcessProposal(&witnesses),
    ] {
        let tx = f.platform.drive.grove.start_transaction();
        let before = f.root(&tx);
        let results = f
            .run(
                std::slice::from_ref(&split.transaction),
                &tx,
                phase,
                PlatformVersion::get(15).unwrap(),
            )
            .unwrap();
        assert!(
            matches!(
                results.as_slice(),
                [Outcome::UnpaidConsensusError(ConsensusError::BasicError(
                    BasicError::SerializedObjectParsingError(_)
                ))]
            ),
            "{results:?}"
        );
        assert_eq!(f.root(&tx), before);
        assert_eq!(REWINDS.get(), 0);
    }
    f.platform.config.abci.genesis_height = BlockInfo::default().height;
    let tx = f.platform.drive.grove.start_transaction();
    assert!(matches!(
        f.run(&raw, &tx, true.into(), &version())
            .unwrap()
            .as_slice(),
        [Outcome::UnpaidConsensusError(ConsensusError::BasicError(
            BasicError::MaxDocumentsTransitionsExceededError(_)
        ))]
    ));
    f.platform
        .drive
        .grove
        .commit_transaction(tx)
        .unwrap()
        .unwrap();
}

#[tokio::test]
async fn should_check_key_limits_once_and_contract_bounds_at_the_item() {
    let mut f = Fixture::new();
    let (mut identity, mut signer, key) = setup_identity_without_adding_it(737, 100_000_000_000);
    let notes = note_contract(&mut f.platform, identity.id());
    let mut rng = StdRng::seed_from_u64(738);
    let mut add = |id, level, bounds, budget, expiry| {
        let (public, private) = IdentityPublicKey::random_key_with_known_attributes(
            id,
            &mut rng,
            Purpose::AUTHENTICATION,
            level,
            KeyType::ECDSA_SECP256K1,
            bounds,
            PlatformVersion::latest(),
        )
        .unwrap();
        let public = public.with_limits(budget, expiry);
        signer.add_identity_public_key(public.clone(), private);
        identity.add_public_key(public.clone());
        public
    };
    let expired = add(
        2,
        SecurityLevel::HIGH,
        None,
        None,
        Some(BlockInfo::default().time_ms),
    );
    let spent = add(3, SecurityLevel::HIGH, None, Some(0), None);
    let high = add(4, SecurityLevel::HIGH, None, None, None);
    let bound = add(
        5,
        SecurityLevel::CRITICAL,
        Some(ContractBounds::SingleContract { id: notes.id() }),
        None,
        None,
    );
    f.platform
        .drive
        .add_new_identity(
            identity.clone(),
            false,
            &BlockInfo::default(),
            true,
            None,
            PlatformVersion::latest(),
        )
        .unwrap();
    let first = note_create(&notes, identity.id(), &key, &signer, 1, 5).await;
    let second = note_create(&notes, identity.id(), &key, &signer, 2, 6).await;
    for signing_key in [&expired, &spent, &high, &bound] {
        let mut st = first.clone();
        let next = if signing_key == &bound || signing_key == &high {
            f.transfer(1, 2).await
        } else {
            second.clone()
        };
        let (
            StateTransition::Batch(BatchTransition::V1(a)),
            StateTransition::Batch(BatchTransition::V1(b)),
        ) = (&mut st, next)
        else {
            panic!("expected batches")
        };
        a.transitions.extend(b.transitions);
        st.set_signature_public_key_id(signing_key.id());
        let raw = signed_with(st, &signer, signing_key)
            .await
            .serialize_to_bytes()
            .unwrap();
        let checked = check_tx::check(&f.platform, &raw, &[], FirstTimeCheck, &version()).unwrap();
        let tx = f.platform.drive.grove.start_transaction();
        let before = f.root(&tx);
        let results = f.run(&[raw], &tx, true.into(), &version()).unwrap();
        match &results[0] {
            Outcome::PaidConsensusError {
                error, item_index, ..
            } => {
                assert_eq!(checked.errors, vec![error.clone()]);
                assert_eq!(checked.data.unwrap().item_index, *item_index);
            }
            Outcome::UnpaidConsensusError(error) => {
                assert_eq!(checked.errors, vec![error.clone()]);
                assert_eq!(checked.data.unwrap().item_index, None);
            }
            other => panic!("{other:?}"),
        }
        if signing_key == &high {
            assert!(
                matches!(
                    results.as_slice(),
                    [Outcome::PaidConsensusError {
                        item_index: Some(1),
                        error: ConsensusError::SignatureError(
                            SignatureError::InvalidSignaturePublicKeySecurityLevelError(_)
                        ),
                        ..
                    }]
                ),
                "{results:?}"
            );
            assert_eq!(REWINDS.get(), 1);
        } else if signing_key == &bound {
            assert!(
                matches!(
                    results.as_slice(),
                    [Outcome::PaidConsensusError {
                        item_index: Some(1),
                        error: ConsensusError::SignatureError(
                            SignatureError::ContractBoundedKeyOutOfBoundsError(_)
                        ),
                        ..
                    }]
                ),
                "{results:?}"
            );
            assert_eq!(REWINDS.get(), 1);
        } else {
            assert!(
                matches!(
                    results.as_slice(),
                    [Outcome::UnpaidConsensusError(
                        ConsensusError::SignatureError(
                            SignatureError::PublicKeyExpiredError(_)
                                | SignatureError::PublicKeyBudgetExhaustedError(_)
                        )
                    )]
                ),
                "{results:?}"
            );
            assert_eq!(REWINDS.get(), 0);
            assert_eq!(f.root(&tx), before);
        }
    }
}

#[tokio::test]
async fn should_apply_the_fee_increase_once_to_each_batch_total() {
    let f = Fixture::new();
    let mut st = f.pair(f.transfer(2, 2).await, f.transfer(3, 3).await).await;
    let mut prices = Vec::new();
    for increase in [0, 100] {
        let StateTransition::Batch(BatchTransition::V1(batch)) = &mut st else {
            panic!("expected a batch")
        };
        batch.user_fee_increase = increase;
        let raw = signed_with(st.clone(), &f.signer, &f.key)
            .await
            .serialize_to_bytes()
            .unwrap();
        let tx = f.platform.drive.grove.start_transaction();
        let results = f.run(&[raw], &tx, false.into(), &version()).unwrap();
        let [Outcome::SuccessfulExecution {
            estimated_fees: Some(estimate),
            fee_result,
            ..
        }] = results.as_slice()
        else {
            panic!("{results:?}")
        };
        prices.push((estimate.processing_fee, fee_result.processing_fee));
    }
    assert_eq!(prices[1], (prices[0].0 * 2, prices[0].1 * 2));
}

fn sponsored_item(
    f: &Fixture,
    balance: u64,
    metered: u64,
    additional_fixed_fee_cost: Option<u64>,
) -> ExecutionEvent<'static> {
    ExecutionEvent::Paid {
        archive_fee: 0,
        identity: PartialIdentity {
            id: f.owner,
            balance: Some(100_000_000_000),
            revision: None,
            loaded_public_keys: Default::default(),
            not_found_public_keys: Default::default(),
        },
        removed_balance: None,
        added_to_balance_outputs: None,
        operations: vec![],
        execution_operations: vec![ValidationOperation::PrecalculatedOperation(
            FeeResult::new_from_processing_fee(metered),
        )],
        additional_fixed_fee_cost,
        user_fee_increase: 0,
        signing_key_limits: None,
        gas_sponsor: Some(ResolvedGasSponsor {
            identity_id: f.recipient,
            balance,
            strict: true,
        }),
        action_fees: vec![],
    }
}

#[tokio::test]
async fn should_charge_shared_overhead_to_a_sole_sponsor_only_when_fully_covered() {
    let f = Fixture::new();
    let v = version();
    let block = BlockInfo::default();
    let StateTransition::Batch(mut batch) =
        f.pair(f.transfer(1, 2).await, f.transfer(1, 3).await).await
    else {
        panic!()
    };
    let bytes = ArchiveBytes::legacy(200);
    let processing = 300;
    let archive = archive_fee(bytes, &v).unwrap();
    assert!(archive > 0);
    let overhead = processing + archive;
    let metered = 100;
    for (shortfall, increase) in [(0, 0), (1, 0), (0, 100)] {
        let BatchTransition::V1(inner) = &mut batch else {
            panic!()
        };
        inner.user_fee_increase = increase;
        let bid = if increase == 0 {
            0
        } else {
            2 * metered + processing
        };
        let opening = 2 * metered + overhead - shortfall;
        let tx = f.platform.drive.grove.start_transaction();
        let mut rewinds = BatchRewinds::default();
        let mut trial = f.trial(&tx, &mut rewinds, &v);
        let mut context =
            StateTransitionExecutionContext::default_for_platform_version(&v).unwrap();
        context.set_archive_bytes(bytes);
        context.add_operation(ValidationOperation::PrecalculatedOperation(
            FeeResult::new_from_processing_fee(processing),
        ));
        let first = sponsored_item(&f, opening, metered, None);
        let ExecutionEvent::Paid { identity, .. } = &first else {
            panic!()
        };
        let mut settlement = Settlement::new(
            [(f.recipient, opening)].into(),
            &batch,
            TransitionForm::Legacy,
            identity,
            &block.epoch,
            context,
            trial.drive,
            Some(trial.tx),
            &block,
            &v,
        )
        .unwrap();
        for event in [first, sponsored_item(&f, opening - metered, metered, None)] {
            assert_eq!(
                settlement
                    .apply(&f.platform, event, &mut trial, &block, &v)
                    .unwrap(),
                None
            );
        }
        let Outcome::SuccessfulExecution { fee_result, .. } =
            settlement.success(&f.platform, &trial, &block, &v).unwrap()
        else {
            panic!()
        };
        assert_eq!(fee_result.archive_fee, archive);
        assert_eq!(fee_result.processing_fee, 2 * metered + processing + bid);
        let signer_cost = if shortfall == 0 { bid } else { overhead + bid };
        assert_eq!(f.balance(&tx) as u64, 100_000_000_000 - signer_cost);
        assert_eq!(
            f.platform
                .drive
                .fetch_identity_balance(f.recipient.to_buffer(), Some(&tx), &v)
                .unwrap(),
            Some(100_000_000_000 - (2 * metered + overhead + bid - signer_cost))
        );
        trial.finish().unwrap();
    }
}

#[tokio::test]
async fn should_reserve_the_flat_proposal_fee_once_for_two_sponsored_items() {
    let f = Fixture::new();
    let v = version();
    let block = BlockInfo::default();
    let fixed = multiple_choice_proposal_processing_fee(&v);
    assert!(fixed > 0);
    let sponsor = f.recipient;
    // Isolate the reservation from storage estimates with a known metered cost per item.
    let metered = 100;
    let item = |balance, fixed| sponsored_item(&f, balance, metered, fixed);
    let StateTransition::Batch(mut batch) =
        f.pair(f.transfer(1, 2).await, f.transfer(1, 3).await).await
    else {
        panic!()
    };
    let BatchTransition::V1(inner) = &mut batch else {
        panic!()
    };
    inner.user_fee_increase = 100;
    let mut refusal_prices = Vec::new();
    for (shortfall, fixed) in [(0, fixed), (1, fixed), (1, 0)] {
        let opening = fixed + 2 * metered - shortfall;
        let tx = f.platform.drive.grove.start_transaction();
        let mut rewinds = BatchRewinds::default();
        let mut trial = f.trial(&tx, &mut rewinds, &v);
        let first = item(opening, Some(fixed));
        let ExecutionEvent::Paid { identity, .. } = &first else {
            panic!()
        };
        let mut settlement = Settlement::new(
            [(sponsor, opening)].into(),
            &batch,
            TransitionForm::Legacy,
            identity,
            &block.epoch,
            StateTransitionExecutionContext::default_for_platform_version(&v).unwrap(),
            trial.drive,
            Some(trial.tx),
            &block,
            &v,
        )
        .unwrap();
        assert_eq!(
            settlement
                .apply(&f.platform, first, &mut trial, &block, &v)
                .unwrap(),
            None
        );
        let second = item(settlement.sponsors[&sponsor], None);
        let refusal = settlement
            .apply(&f.platform, second, &mut trial, &block, &v)
            .unwrap();
        if shortfall == 0 {
            assert_eq!(refusal, None);
            assert_eq!(settlement.sponsors[&sponsor], 0);
            let result = settlement.success(&f.platform, &trial, &block, &v).unwrap();
            let Outcome::SuccessfulExecution {
                estimated_fees: Some(estimate),
                fee_result,
                ..
            } = result
            else {
                panic!()
            };
            assert_eq!(estimate.processing_fee, fixed + 4 * metered);
            assert_eq!(fee_result.processing_fee, fixed + 4 * metered);
            trial.finish().unwrap();
        } else {
            assert!(matches!(
                &refusal,
                Some(ConsensusError::StateError(
                    StateError::GasSponsorInsufficientBalanceError(_)
                ))
            ));
            assert_eq!(settlement.sponsors[&sponsor], metered - 1);
            trial.rewind().unwrap();
            let result = settlement
                .refuse(
                    &f.platform,
                    StateTransitionExecutionContext::default_for_platform_version(&v).unwrap(),
                    1,
                    refusal.unwrap(),
                    &trial,
                    &block,
                    &v,
                )
                .unwrap();
            let Outcome::PaidConsensusError { actual_fees, .. } = result else {
                panic!()
            };
            refusal_prices.push(actual_fees);
        }
    }
    assert_eq!(
        refusal_prices[0], refusal_prices[1],
        "a rewound proposal has no fixed charge"
    );
}

#[tokio::test]
async fn should_meter_the_sponsored_contract_read_in_batch_overhead() {
    let mut f = Fixture::new();
    let notes = note_contract(&mut f.platform, f.owner);
    let mut st = note_create(&notes, f.owner, &f.key, &f.signer, 1, 72).await;
    let StateTransition::Batch(BatchTransition::V1(batch)) = &mut st else {
        panic!("expected a batch")
    };
    let [BatchedTransition::Document(doc)] = &mut batch.transitions[..] else {
        panic!("expected a document")
    };
    doc.base_mut()
        .set_token_payment_info(TokenPaymentInfo::V0(TokenPaymentInfoV0 {
            payment_token_contract_id: None,
            token_contract_position: 0,
            minimum_token_cost: None,
            maximum_token_cost: None,
            gas_fees_paid_by: GasFeesPaidBy::ContractOwner,
        }));
    let v = version();
    let input =
        ExecutionInput::from_legacy_form(&st, st.serialize_to_bytes().unwrap().len() as u64, &v)
            .unwrap();
    let tx = f.platform.drive.grove.start_transaction();
    let platform = PlatformRef {
        drive: &f.platform.drive,
        state: &f.platform.state.load(),
        config: &f.platform.config,
        core_rpc: &f.platform.core_rpc,
    };
    let block = BlockInfo::default();
    let mut context = StateTransitionExecutionContext::default_for_platform_version(&v).unwrap();
    // The signer owns the contract, so no separate sponsor balance read contributes to the fee.
    let sponsors = gates::opening_balances(
        &platform,
        &[BatchItemView::new(&input, 0).unwrap()],
        &block,
        &mut context,
        Some(&tx),
        &v,
    )
    .unwrap();
    assert!(sponsors.is_empty());
    let (fee, _) = platform
        .drive
        .get_contract_with_fetch_info_and_fee(
            notes.id().to_buffer(),
            Some(&block.epoch),
            false,
            Some(&tx),
            &v,
        )
        .unwrap();
    let fee = fee.unwrap();
    assert!(fee.processing_fee > 0);
    assert_eq!(context.fee_cost(&v).unwrap(), fee);
}

#[tokio::test]
async fn should_charge_archive_bytes_once_on_batch_success_and_refusal() {
    let f = Fixture::new();
    let v = version();
    for amount in [2, 100_001] {
        let raw = f.batch([1, amount], 2).await;
        let expected = archive_fee(
            ArchiveBytes {
                tx_bytes: raw.len() as u64,
                declared_witness_bytes: 0,
            },
            &v,
        )
        .unwrap();
        assert!(expected > 0);
        let tx = f.platform.drive.grove.start_transaction();
        let results = f.run(&[raw], &tx, false.into(), &v).unwrap();
        match results.as_slice() {
            [Outcome::SuccessfulExecution {
                estimated_fees: Some(estimate),
                fee_result,
                ..
            }] if amount == 2 => {
                assert_eq!(estimate.archive_fee, expected);
                assert_eq!(fee_result.archive_fee, expected);
            }
            [Outcome::PaidConsensusError {
                actual_fees,
                item_index: Some(1),
                ..
            }] if amount == 100_001 => assert_eq!(actual_fees.archive_fee, expected),
            _ => panic!("{results:?}"),
        }
    }
}

#[tokio::test]
async fn should_charge_up_to_the_balance_when_the_refused_item_costs_more_than_was_reserved() {
    let mut v = version();
    v.fee_version.batch_rewind_fee = 17;
    let control = Fixture::funded(100_000_000_000, Some(100_000_000_000));
    let raw = [control.batch([1, 100_001], 2).await];
    let tx = control.platform.drive.grove.start_transaction();
    let results = control.run(&raw, &tx, true.into(), &v).unwrap();
    let [Outcome::PaidConsensusError {
        actual_fees: base, ..
    }] = results.as_slice()
    else {
        panic!("{results:?}")
    };
    assert!(base.archive_fee > 0);
    let extra = 1_000_000_000;
    let q = base.checked_total_fee().unwrap() + extra;
    for (balance, budget) in [(q + 100, q + 200), (q - 1, q + 200), (q + 100, q - 1)] {
        let f = Fixture::funded(balance, Some(budget));
        let tx = f.platform.drive.grove.start_transaction();
        let result = with_metered_overrun(0, extra, || f.run(&raw, &tx, true.into(), &v)).unwrap();
        let [Outcome::PaidConsensusError {
            actual_fees,
            item_index: Some(1),
            ..
        }] = result.as_slice()
        else {
            panic!("{result:?}")
        };
        assert_eq!(actual_fees.archive_fee, base.archive_fee);
        assert_eq!(actual_fees.checked_total_fee().unwrap(), q.min(balance));
        assert_eq!(f.balance(&tx), balance as i64 - q as i64);
        assert_eq!(f.budget(&tx), budget.saturating_sub(q));
        assert_eq!(REWINDS.get(), 1);
    }
}

#[tokio::test]
async fn should_require_storage_and_archive_before_charging_processing_to_debt() {
    let balance = 1_000_000_000;
    let f = Fixture::funded(balance, None);
    let raw = [f.batch([1, 100_001], 2).await];
    for archive in [None, Some(0)] {
        let mut v = version();
        v.dpp.methods.archive_fee = archive;
        let tx = f.platform.drive.grove.start_transaction();
        let control = f.run(&raw, &tx, true.into(), &v).unwrap();
        let [Outcome::PaidConsensusError {
            actual_fees: base, ..
        }] = control.as_slice()
        else {
            panic!("{control:?}")
        };
        for excess in [0, 1] {
            let tx = f.platform.drive.grove.start_transaction();
            let before = f.root(&tx);
            let extra = balance - base.storage_fee - base.archive_fee + excess;
            let result =
                with_metered_overrun(extra, 0, || f.run(&raw, &tx, true.into(), &v)).unwrap();
            if excess == 0 {
                let [Outcome::PaidConsensusError { actual_fees, .. }] = result.as_slice() else {
                    panic!("{result:?}")
                };
                assert_eq!(actual_fees.processing_fee, 0);
                assert_eq!(actual_fees.archive_fee, base.archive_fee);
                assert_eq!(actual_fees.storage_fee, balance - base.archive_fee);
                assert_eq!(f.balance(&tx), -(base.processing_fee as i64));
                assert_eq!(REWINDS.get(), 1);
            } else {
                assert!(
                    matches!(result.as_slice(), [Outcome::InternalError(_)]),
                    "{result:?}"
                );
                assert_eq!(REWINDS.get(), 2);
                assert_eq!(f.root(&tx), before);
            }
        }
    }
}

#[tokio::test]
async fn should_charge_only_a_rewound_prefix_the_flat_fee_and_raise_it_once() {
    let f = Fixture::new();
    for (first, second, expected) in [(100_001, 1, 0), (1, 100_001, 1)] {
        let mut st = f
            .pair(f.transfer(first, 2).await, f.transfer(second, 3).await)
            .await;
        let StateTransition::Batch(BatchTransition::V1(batch)) = &mut st else {
            panic!()
        };
        batch.user_fee_increase = 100;
        let raw = [signed_with(st, &f.signer, &f.key)
            .await
            .serialize_to_bytes()
            .unwrap()];
        let prices = [0, 293].map(|rewind| {
            let mut v = version();
            v.fee_version.batch_rewind_fee = rewind;
            let tx = f.platform.drive.grove.start_transaction();
            let results = f.run(&raw, &tx, true.into(), &v).unwrap();
            let [Outcome::PaidConsensusError {
                actual_fees,
                item_index: Some(index),
                ..
            }] = results.as_slice()
            else {
                panic!("{results:?}")
            };
            assert_eq!(*index, expected);
            actual_fees.processing_fee
        });
        assert_eq!(prices[1] - prices[0], 2 * 293 * u64::from(expected));
    }
}

#[tokio::test]
async fn should_bill_witness_bytes_only_at_the_unscaled_archive_rate() {
    let f = Fixture::funded(100_000_000_000, Some(100_000_000_000));
    for (first, second) in [(1, 1), (100_001, 1), (1, 100_001)] {
        let mut st = f
            .pair(f.transfer(first, 2).await, f.transfer(second, 3).await)
            .await;
        let StateTransition::Batch(BatchTransition::V1(batch)) = &mut st else {
            panic!()
        };
        batch.user_fee_increase = 100;
        let signed = sign(st, &f.signer, &f.key).await;
        let raw = RawStateTransition::split(&signed, None, &version()).unwrap();
        let mut v = version();
        let prices = [0, 13].map(|rate| {
            v.fee_version.archive.witness_credit_per_byte = rate;
            let expected_archive = archive_fee(
                ArchiveBytes {
                    tx_bytes: raw.transaction.len() as u64,
                    declared_witness_bytes: 66,
                },
                &v,
            )
            .unwrap();
            let tx = f.platform.drive.grove.start_transaction();
            let result = f
                .run(
                    std::slice::from_ref(&raw.transaction),
                    &tx,
                    BatchPhase::ProcessProposalWithoutWitnesses,
                    &v,
                )
                .unwrap();
            let fees = match result.as_slice() {
                [Outcome::SuccessfulExecution { fee_result, .. }] if first == 1 && second == 1 => {
                    fee_result
                }
                [Outcome::PaidConsensusError { actual_fees, .. }] if first != 1 || second != 1 => {
                    actual_fees
                }
                _ => panic!("{result:?}"),
            };
            assert_eq!(fees.archive_fee, expected_archive);
            let debit = fees.checked_total_fee().unwrap();
            assert_eq!(f.balance(&tx) as u64, 100_000_000_000 - debit);
            assert_eq!(f.budget(&tx), 100_000_000_000 - debit);
            debit
        });
        assert_eq!(prices[1] - prices[0], 66 * 13);
    }
}

#[tokio::test]
async fn should_settle_a_successful_batches_processing_overrun_without_archive_debt() {
    let balance = 1_000_000_000;
    let f = Fixture::funded(balance, Some(3 * balance));
    let raw = [f.batch([1, 1], 2).await];
    let v = version();
    let tx = f.platform.drive.grove.start_transaction();
    let result = f.run(&raw, &tx, false.into(), &v).unwrap();
    let [Outcome::SuccessfulExecution {
        fee_result: base, ..
    }] = result.as_slice()
    else {
        panic!("{result:?}")
    };
    let tx = f.platform.drive.grove.start_transaction();
    let result = with_metered_overrun(0, balance, || f.run(&raw, &tx, false.into(), &v)).unwrap();
    let [Outcome::SuccessfulExecution { fee_result, .. }] = result.as_slice() else {
        panic!("{result:?}")
    };
    assert!(base.archive_fee > 0);
    assert_eq!(fee_result.archive_fee, base.archive_fee);
    assert_eq!(fee_result.storage_fee, base.storage_fee);
    assert_eq!(fee_result.checked_total_fee().unwrap(), balance);
    let debt = base.checked_total_fee().unwrap();
    assert_eq!(f.balance(&tx), -(debt as i64));
    assert_eq!(f.budget(&tx), 2 * balance - debt);
}

#[test]
fn should_settle_payers_in_wire_order_when_one_refunds_another() {
    let mut f = Fixture::funded(5, None);
    let (second, _, _) = setup_identity(&mut f.platform, 987, 5);
    let v = version();
    for reverse in [false, true] {
        let tx = f.platform.drive.grove.start_transaction();
        let mut first_fee = FeeResult::new_from_processing_fee(20);
        for recipient in [second.id(), f.owner] {
            first_fee.fee_refunds.0.insert(
                recipient.to_buffer(),
                [(GENESIS_EPOCH_INDEX, 5)].into_iter().collect(),
            );
        }
        let mut sponsors = vec![
            (f.recipient, first_fee),
            (second.id(), FeeResult::new_from_processing_fee(10)),
        ];
        if reverse {
            sponsors.reverse();
        }
        let result = f
            .platform
            .execute_batch_settlement(
                BatchSettlement::Applied {
                    sponsors,
                    signer: f.owner,
                    fee: FeeResult::new_from_processing_fee(10),
                    principal_and_actions: 0,
                    key: None,
                },
                &BlockInfo::default(),
                &tx,
                &v,
            )
            .unwrap();
        // In reverse order five credits are paid to the processing pool as a
        // debt repayment instead of entering the batch's reported fee.
        assert_eq!(result.processing_fee, if reverse { 35 } else { 40 });
        assert_eq!(f.balance(&tx), 0);
        assert_eq!(
            f.platform
                .drive
                .fetch_identity_balance_include_debt(second.id().to_buffer(), Some(&tx), &v)
                .unwrap(),
            Some(0)
        );
    }
}

pub(crate) mod check_tx;
