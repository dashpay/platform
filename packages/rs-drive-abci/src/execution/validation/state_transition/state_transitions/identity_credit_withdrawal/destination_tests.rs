use super::transform_into_action::v1::IdentityCreditWithdrawalStateTransitionStateValidationV1;
use super::transform_into_action::v2::IdentityCreditWithdrawalStateTransitionStateValidationV2;
use super::{
    PlatformRef, StateTransitionActionTransformer, StateTransitionExecutionContext, ValidationMode,
};
use crate::execution::check_tx::CheckTxLevel::{self, FirstTimeCheck, Recheck};
use crate::execution::types::contract_work::ContractWork;
use crate::execution::types::execution_operation::ValidationOperation;
use crate::execution::types::state_transition_execution_context::StateTransitionExecutionContextMethodsV0;
use crate::execution::validation::state_transition::processor::process_state_transition;
use crate::execution::validation::state_transition::tests::setup_masternode_owner_identity_with_keys;
use crate::platform_types::block_proposal::BlockTransactions;
use crate::platform_types::state_transitions_processing_result::StateTransitionExecutionResult::{
    self, PaidConsensusError, SuccessfulExecution, UnpaidConsensusError,
};
use crate::rpc::core::MockCoreRPCLike;
use crate::test::helpers::fast_forward_to_block::fast_forward_to_block;
use crate::test::helpers::setup::{TempPlatform, TestPlatformBuilder};
use assert_matches::assert_matches;
use dpp::block::block_info::BlockInfo;
use dpp::consensus::{state::state_error::StateError, ConsensusError};
use dpp::dash_to_credits;
use dpp::dashcore::Network;
use dpp::document::DocumentV0Getters;
use dpp::fee::archive_fee::ArchiveBytes;
use dpp::fee::fee_result::FeeResult;
use dpp::identity::accessors::IdentityGettersV0;
use dpp::identity::core_script::CoreScript;
use dpp::identity::hash::IdentityPublicKeyHashMethodsV0;
use dpp::identity::identity_public_key::accessors::v0::IdentityPublicKeyGettersV0;
use dpp::identity::identity_public_key::v0::IdentityPublicKeyV0;
use dpp::identity::signer::Signer;
use dpp::identity::{IdentityPublicKey, KeyID, KeyType, Purpose, SecurityLevel};
use dpp::platform_value::btreemap_extensions::BTreeValueMapHelper;
use dpp::serialization::PlatformSerializable;
use dpp::state_transition::identity_credit_withdrawal_transition::v1::IdentityCreditWithdrawalTransitionV1;
use dpp::state_transition::split_form::{slot_message, split_signed_part, RawStateTransition};
use dpp::state_transition::{GetDataContractSecurityLevelRequirementFn, StateTransition};
use dpp::version::{DefaultForPlatformVersion, PlatformVersion};
use dpp::withdrawal::{min_withdrawal_amount_with_core_fee, Pooling};
use drive::grovedb::{Transaction, TransactionArg};
use drive::state_transition_action::StateTransitionAction;
use rand::{rngs::StdRng, Rng, SeedableRng};
use std::slice;
use std::time::Instant;
use tenderdash_abci::proto::types::PartSetHeader;

#[derive(Clone, Copy, Debug)]
enum Keys {
    Enabled(u32),
    OldPayout,
    Disabled(u32),
    Missing,
    Signing,
    Largest(u32),
    Explicit(u32),
}

fn limit() -> u32 {
    PlatformVersion::latest()
        .system_limits
        .max_transfer_keys_read_for_withdrawal
        .expect("withdrawal limit")
        .into()
}

fn platform_at(version: &PlatformVersion) -> TempPlatform<MockCoreRPCLike> {
    let mut platform = TestPlatformBuilder::new()
        .with_initial_protocol_version(version.protocol_version)
        .build_with_mock_rpc()
        .set_genesis_state();
    fast_forward_to_block(&platform, 1_200_000_000, 900, 42, 1, false);
    let mut rpc = MockCoreRPCLike::new();
    rpc.expect_get_credit_pool_balance()
        .returning(|_| Ok(5_000_000_000_000));
    rpc.expect_get_coinbase_payload_version()
        .returning(|_| Ok(Some(3)));
    platform.core_rpc = rpc;
    platform
}

fn block() -> BlockInfo {
    BlockInfo {
        height: 901,
        core_height: 10_000,
        ..BlockInfo::default_with_time(1_200_001_000)
    }
}

struct Withdrawal {
    platform: TempPlatform<MockCoreRPCLike>,
    id: [u8; 32],
    bytes: Vec<u8>,
    transition: StateTransition,
    payout: Vec<u8>,
    version: &'static PlatformVersion,
    block: BlockInfo,
}

impl Withdrawal {
    async fn new(keys: Keys, version: &'static PlatformVersion) -> Self {
        Self::funded(keys, dash_to_credits!(1), 0, version).await
    }

    async fn funded(
        keys: Keys,
        balance: u64,
        user_fee_increase: u16,
        version: &'static PlatformVersion,
    ) -> Self {
        let mut platform = platform_at(version);
        let mut rng = StdRng::seed_from_u64(55);
        // Use two-byte TRANSFER ids in both fee fixtures so the GroveDB root key
        // has the same encoded length with one key and with the full set.
        // Id 511 also sorts last by encoded bytes in the over-limit fixture.
        let transfer_id = match keys {
            Keys::Enabled(_) | Keys::Disabled(_) | Keys::Explicit(_) => 511,
            _ => 0,
        };
        let (identity, signer, owner, transfer) = setup_masternode_owner_identity_with_keys(
            &mut platform,
            529,
            balance,
            transfer_id,
            None,
            |map| {
                // Keep owner 1 available to sign even when every TRANSFER key is disabled.
                let transfer = map.remove(&transfer_id).unwrap();
                let (count, kind) = match keys {
                    Keys::Missing => return,
                    Keys::Enabled(n) | Keys::Disabled(n) | Keys::Explicit(n) => {
                        (n, KeyType::ECDSA_HASH160)
                    }
                    Keys::OldPayout => (8, KeyType::ECDSA_HASH160),
                    Keys::Signing => (1, KeyType::ECDSA_SECP256K1),
                    Keys::Largest(n) => (n, KeyType::ML_DSA_65_ECDSA_P384),
                };
                for index in 0..count {
                    let id = match (keys, index) {
                        (_, 0) => transfer_id,
                        (Keys::Enabled(_) | Keys::Disabled(_) | Keys::Explicit(_), i) => 128 + i,
                        _ => index + 1,
                    };
                    if index == 0 && matches!(keys, Keys::OldPayout | Keys::Explicit(_)) {
                        map.insert(id, transfer.clone());
                        continue;
                    }
                    let enabled = matches!(keys, Keys::Signing)
                        || (matches!(keys, Keys::Enabled(_)) && index == 0);
                    let data = kind.random_public_key_data(&mut rng, version).unwrap();
                    if matches!(keys, Keys::Largest(_)) {
                        assert_eq!(data.len(), 2001);
                    }
                    map.insert(
                        id,
                        IdentityPublicKeyV0 {
                            id,
                            purpose: Purpose::TRANSFER,
                            key_type: kind,
                            security_level: SecurityLevel::CRITICAL,
                            contract_bounds: None,
                            read_only: false,
                            data: data.into(),
                            disabled_at: (!enabled).then_some(1_200_000_000),
                        }
                        .into(),
                    );
                }
            },
            version,
        );
        let explicit = matches!(keys, Keys::Explicit(_));
        let mut transition = StateTransition::from(IdentityCreditWithdrawalTransitionV1 {
            identity_id: identity.id(),
            nonce: 1,
            amount: min_withdrawal_amount_with_core_fee(1, version),
            core_fee_per_byte: 1,
            pooling: Pooling::Never,
            user_fee_increase,
            output_script: explicit.then(|| CoreScript::new_p2sh([9; 20])),
            ..Default::default()
        });
        transition
            .sign_external(
                if explicit { &transfer } else { &owner },
                &signer,
                None::<GetDataContractSecurityLevelRequirementFn>,
            )
            .await
            .unwrap();
        let bytes = transition.serialize_to_bytes().unwrap();
        Self {
            platform,
            id: identity.id().to_buffer(),
            bytes,
            transition,
            version,
            payout: CoreScript::new_p2pkh(transfer.public_key_hash().unwrap()).to_bytes(),
            block: block(),
        }
    }

    fn balance_nonce(&self, tx: TransactionArg) -> (u64, Option<u64>) {
        let drive = &self.platform.drive;
        (
            drive
                .fetch_identity_balance(self.id, tx, self.version)
                .unwrap()
                .unwrap(),
            drive
                .fetch_identity_nonce(self.id, true, tx, self.version)
                .unwrap(),
        )
    }

    fn execute(&self, tx: &Transaction) -> StateTransitionExecutionResult {
        self.platform
            .platform
            .process_raw_state_transitions(
                slice::from_ref(&self.bytes),
                &self.platform.state.load(),
                &self.block,
                tx,
                self.version,
                false,
                None,
            )
            .unwrap()
            .execution_results()
            .first()
            .unwrap()
            .clone()
    }

    fn check(&self, level: CheckTxLevel) -> Vec<ConsensusError> {
        let p = &self.platform;
        p.check_tx(
            &self.bytes,
            level,
            &PlatformRef {
                drive: &p.drive,
                state: &p.state.load(),
                config: &p.config,
                core_rpc: &p.core_rpc,
            },
            self.version,
        )
        .unwrap()
        .errors
    }

    fn scripts(&self, tx: &Transaction) -> Vec<Vec<u8>> {
        self.platform
            .drive
            .fetch_oldest_withdrawal_documents(Some(tx), self.version)
            .unwrap()
            .values()
            .flatten()
            .map(|doc| doc.properties().get_bytes("outputScript").unwrap())
            .collect()
    }

    fn assert_paid(&self, keys: Keys) -> FeeResult {
        let tx = self.platform.drive.grove.start_transaction();
        let before = self.balance_nonce(Some(&tx));
        let result = self.execute(&tx);
        let PaidConsensusError {
            error, actual_fees, ..
        } = result
        else {
            panic!("expected paid refusal for {keys:?}, got {result:?}")
        };
        assert_refusal(keys, &error);
        let fee = actual_fees.checked_total_fee().unwrap();
        assert!(actual_fees.archive_fee > 0);
        assert!(
            fee < self
                .version
                .fee_version
                .processing
                .perform_network_threshold_signing
        );
        assert_eq!(self.balance_nonce(Some(&tx)), (before.0 - fee, Some(1)));
        assert!(self.scripts(&tx).is_empty());
        assert_matches!(
            self.execute(&tx),
            UnpaidConsensusError(ConsensusError::StateError(
                StateError::InvalidIdentityNonceError(_)
            ))
        );
        assert_eq!(self.balance_nonce(Some(&tx)), (before.0 - fee, Some(1)));
        actual_fees
    }
}

fn assert_refusal(keys: Keys, error: &ConsensusError) {
    let ConsensusError::StateError(error) = error else {
        panic!("unexpected refusal {error:?}")
    };
    match keys {
        Keys::Missing => assert_matches!(error, StateError::MissingTransferKeyError(_)),
        Keys::OldPayout | Keys::Disabled(_) | Keys::Largest(_) => {
            assert_matches!(error, StateError::IdentityPublicKeyIsDisabledError(_))
        }
        Keys::Signing | Keys::Enabled(_) => assert_matches!(
            error,
            StateError::NoTransferKeyForCoreWithdrawalAvailableError(_)
        ),
        Keys::Explicit(_) => panic!("explicit script needs no destination"),
    }
}

#[tokio::test]
async fn should_pay_an_owner_key_withdrawal_to_a_payout_key_seven_changes_old() {
    let w = Withdrawal::new(Keys::OldPayout, PlatformVersion::latest()).await;
    let tx = w.platform.drive.grove.start_transaction();
    assert_matches!(w.execute(&tx), SuccessfulExecution { .. });
    assert_eq!(w.scripts(&tx), vec![w.payout.clone()]);
}

#[tokio::test]
async fn should_refuse_without_a_fee_at_protocol_version_15() {
    for keys in [
        Keys::Missing,
        Keys::Disabled(3),
        Keys::Signing,
        Keys::OldPayout,
    ] {
        let w = Withdrawal::new(keys, PlatformVersion::get(15).unwrap()).await;
        let tx = w.platform.drive.grove.start_transaction();
        let before = w.balance_nonce(Some(&tx));
        let result = w.execute(&tx);
        let UnpaidConsensusError(error) = result else {
            panic!("{result:?}")
        };
        assert_refusal(keys, &error);
        assert_eq!(w.balance_nonce(Some(&tx)), before);
        assert!(w.scripts(&tx).is_empty());
    }
}

#[tokio::test]
async fn should_charge_a_fee_for_missing_disabled_and_non_address_transfer_keys() {
    for keys in [Keys::Missing, Keys::Disabled(3), Keys::Signing] {
        Withdrawal::new(keys, PlatformVersion::latest())
            .await
            .assert_paid(keys);
    }
}

#[tokio::test]
async fn should_refuse_with_a_fee_above_the_limit_even_when_the_legacy_window_pays() {
    let keys = Keys::Enabled(limit() + 1);
    let old = Withdrawal::new(keys, PlatformVersion::get(15).unwrap()).await;
    let tx = old.platform.drive.grove.start_transaction();
    assert_matches!(old.execute(&tx), SuccessfulExecution { .. });
    Withdrawal::new(keys, PlatformVersion::latest())
        .await
        .assert_paid(keys);
}

#[tokio::test]
async fn should_admit_a_valid_owner_key_withdrawal_in_check_tx_without_charging() {
    let w = Withdrawal::new(Keys::OldPayout, PlatformVersion::latest()).await;
    let before = w.balance_nonce(None);
    assert_eq!(w.check(FirstTimeCheck), vec![]);
    assert_eq!(w.balance_nonce(None), before);
}

#[tokio::test]
async fn should_reject_in_check_tx_without_charging_a_withdrawal_its_transfer_keys_refuse() {
    for keys in [
        Keys::Missing,
        Keys::Disabled(3),
        Keys::Signing,
        Keys::Enabled(limit() + 1),
    ] {
        let w = Withdrawal::new(keys, PlatformVersion::latest()).await;
        let before = w.balance_nonce(None);
        let errors = w.check(FirstTimeCheck);
        assert_eq!(errors.len(), 1, "{keys:?}");
        assert_refusal(keys, &errors[0]);
        assert_eq!(w.balance_nonce(None), before);
    }
}

#[tokio::test]
async fn should_drop_on_recheck_and_charge_in_a_block_after_the_payout_is_disabled() {
    let w = Withdrawal::new(Keys::OldPayout, PlatformVersion::latest()).await;
    let before = w.balance_nonce(None);
    assert_eq!(w.check(FirstTimeCheck), vec![]);
    w.platform
        .drive
        .disable_identity_keys(
            w.id,
            vec![0],
            w.block.time_ms,
            &w.block,
            true,
            None,
            w.version,
        )
        .unwrap();
    assert_matches!(
        w.check(Recheck).as_slice(),
        [ConsensusError::StateError(
            StateError::IdentityPublicKeyIsDisabledError(_)
        )]
    );
    assert_eq!(w.balance_nonce(None), before);
    w.assert_paid(Keys::Disabled(8));
}

#[tokio::test]
async fn should_refuse_before_reading_keys_an_identity_that_cannot_cover_the_minimum() {
    for version in [PlatformVersion::get(15).unwrap(), PlatformVersion::latest()] {
        let minimum = version
            .fee_version
            .state_transition_min_fees
            .credit_withdrawal
            + min_withdrawal_amount_with_core_fee(1, version);
        let w = Withdrawal::funded(Keys::Disabled(3), minimum - 1, 0, version).await;
        let before = w.balance_nonce(None);
        assert_matches!(
            w.check(FirstTimeCheck).as_slice(),
            [ConsensusError::StateError(
                StateError::IdentityInsufficientBalanceError(_)
            )]
        );
        // Recheck does not repeat the minimum balance precheck before reading.
        assert_matches!(
            w.check(Recheck).as_slice(),
            [ConsensusError::StateError(
                StateError::IdentityPublicKeyIsDisabledError(_)
            )]
        );
        assert_eq!(w.balance_nonce(None), before);
        let tx = w.platform.drive.grove.start_transaction();
        assert_matches!(
            w.execute(&tx),
            UnpaidConsensusError(ConsensusError::StateError(
                StateError::IdentityInsufficientBalanceError(_)
            ))
        );
        assert_eq!(w.balance_nonce(Some(&tx)), before);
    }
}

/// Where a withdrawal signed by a TRANSFER key takes its address from.
#[derive(Clone, Copy, Debug)]
enum Destination {
    /// The payout key, on an identity whose only other TRANSFER key is the signing key.
    PayoutKey,
    /// The payout key, on an identity with as many TRANSFER keys as a withdrawal may read. All
    /// but the payout key and the signing key are of the largest type a TRANSFER key can have.
    PayoutKeyAmongTheMost,
    /// The output script the withdrawal names, so no TRANSFER key is read for it.
    Script,
}

/// The key types that can sign a withdrawal as a TRANSFER key. The classical ones but
/// ECDSA_SECP256K1 are keys an identity holds from before protocol version 16. An ECDSA_P384 key
/// can only authenticate.
fn transfer_signing_types() -> impl Iterator<Item = KeyType> {
    KeyType::all_key_types()
        .into_iter()
        .filter(|kind| kind.signs_state_transitions() && *kind != KeyType::ECDSA_P384)
}

/// Withdraws the smallest amount from an identity that holds it and `minimum`, in the legacy form
/// and in the split form, and fails unless both are executed. Returns what the legacy form, the
/// dearer one, needs beside its amount (the fee estimated before execution) and what it is charged.
///
/// Every id is 5 bytes long, the longest a key id is stored and signed in.
async fn withdraw_all_but(
    minimum: u64,
    signing_type: KeyType,
    destination: Destination,
    version: &PlatformVersion,
) -> (u64, u64) {
    let mut platform = platform_at(version);
    let mut rng = StdRng::seed_from_u64(56);
    let others = match destination {
        Destination::PayoutKeyAmongTheMost => limit() - 2,
        Destination::PayoutKey | Destination::Script => 0,
    };
    let largest_type = transfer_signing_types()
        .max_by_key(KeyType::default_size)
        .unwrap();
    let transfer_key = |id, key_type, data: Vec<u8>, enabled: bool| -> IdentityPublicKey {
        IdentityPublicKeyV0 {
            id,
            purpose: Purpose::TRANSFER,
            key_type,
            security_level: SecurityLevel::CRITICAL,
            contract_bounds: None,
            read_only: false,
            data: data.into(),
            disabled_at: (!enabled).then_some(1_200_000_000),
        }
        .into()
    };
    // Nearly every string of the right size is a private key: the loop runs once or twice.
    let (private_key, data) = loop {
        let mut private_key = vec![0; signing_type.private_key_size()];
        rng.fill(&mut private_key[..]);
        if let Ok(data) =
            signing_type.public_key_data_from_private_key_slice(&private_key, Network::Testnet)
        {
            break (private_key, data);
        }
    };
    // The payout key has the highest id, so it is the one enabled key the withdrawal pays.
    let payout_id = KeyID::MAX;
    let signing_key = transfer_key(payout_id - others - 1, signing_type, data, true);
    let amount = min_withdrawal_amount_with_core_fee(1, version);
    let (identity, mut signer, _, payout) = setup_masternode_owner_identity_with_keys(
        &mut platform,
        529,
        minimum + amount,
        payout_id,
        None,
        |keys| {
            keys.insert(signing_key.id(), signing_key.clone());
            for index in 1..=others {
                let data = largest_type
                    .random_public_key_data(&mut rng, version)
                    .unwrap();
                let id = payout_id - index;
                keys.insert(id, transfer_key(id, largest_type, data, false));
            }
        },
        version,
    );
    signer.add_identity_public_key(signing_key.clone(), private_key);
    let payout = CoreScript::new_p2pkh(payout.public_key_hash().unwrap());
    let mut legacy = StateTransition::from(IdentityCreditWithdrawalTransitionV1 {
        identity_id: identity.id(),
        nonce: 1,
        amount,
        core_fee_per_byte: 1,
        pooling: Pooling::Never,
        output_script: matches!(destination, Destination::Script).then(|| payout.clone()),
        ..Default::default()
    });
    legacy
        .sign_external(
            &signing_key,
            &signer,
            None::<GetDataContractSecurityLevelRequirementFn>,
        )
        .await
        .unwrap();
    let state = platform.state.load();
    let platform_ref = PlatformRef {
        drive: &platform.drive,
        state: &state,
        config: &platform.config,
        core_rpc: &platform.core_rpc,
    };
    let archive_bytes = ArchiveBytes::legacy(legacy.serialize_to_bytes().unwrap().len() as u64);
    // Read through a transaction, as a block does: the reads cost a little more without one.
    let tx = platform.drive.grove.start_transaction();
    let event = process_state_transition(
        &platform_ref,
        &block(),
        legacy.clone(),
        archive_bytes,
        &ContractWork::default(),
        Some(&tx),
    )
    .unwrap()
    .into_data()
    .unwrap();
    let needed = platform
        .platform
        .validate_fees_of_event(&event, &block(), Some(&tx), version)
        .unwrap()
        .into_data()
        .unwrap()
        .total_base_fee();
    let mut split = legacy.clone();
    let message = slot_message(&split_signed_part(&split, version).unwrap(), 0).unwrap();
    split.set_signature(signer.sign(&signing_key, &message).await.unwrap());
    let split = RawStateTransition::split(&split, Some(signing_type), version).unwrap();
    let legacy = RawStateTransition {
        transaction: legacy.serialize_to_bytes().unwrap(),
        witness: None,
    };
    let [charged, _] = [legacy, split].map(|raw| {
        let case = format!("{signing_type}, {destination:?}, {:?}", raw.form());
        let witnesses: Vec<_> = raw.witness.into_iter().collect();
        let header = (!witnesses.is_empty()).then(|| PartSetHeader {
            total: 1,
            hash: vec![0; 32],
        });
        let tx = platform.drive.grove.start_transaction();
        let result = platform
            .platform
            .process_raw_state_transitions(
                BlockTransactions {
                    txs: slice::from_ref(&raw.transaction),
                    witnesses: Some(&witnesses),
                    header: header.as_ref(),
                    budget: 0,
                },
                &platform.state.load(),
                &block(),
                &tx,
                version,
                false,
                None,
            )
            .unwrap();
        let [SuccessfulExecution { fee_result, .. }] = result.execution_results().as_slice() else {
            panic!("{case}: {:?}", result.execution_results())
        };
        let total = fee_result.checked_total_fee().unwrap();
        let left = platform
            .drive
            .fetch_identity_balance(identity.id().to_buffer(), Some(&tx), version)
            .unwrap();
        assert_eq!(left, Some(minimum - total), "{case}");
        let documents = platform
            .drive
            .fetch_oldest_withdrawal_documents(Some(&tx), version)
            .unwrap();
        let scripts: Vec<_> = documents
            .values()
            .flatten()
            .map(|document| document.properties().get_bytes("outputScript").unwrap())
            .collect();
        assert_eq!(scripts, [payout.to_bytes()], "{case}");
        total
    });
    (needed, charged)
}

/// Wallets offer to withdraw everything but this reserve, so it has to cover what the dearest
/// withdrawal an identity can make needs, which is more than the fee it is charged: signed by any
/// key type that can sign as a TRANSFER key, with any destination, in either form.
#[tokio::test]
async fn should_withdraw_all_but_the_minimum_fee() {
    let version = PlatformVersion::latest();
    let minimum = version
        .fee_version
        .state_transition_min_fees
        .credit_withdrawal;
    let mut dearest = (0, 0);
    for signing_type in transfer_signing_types() {
        for destination in [
            Destination::PayoutKey,
            Destination::PayoutKeyAmongTheMost,
            Destination::Script,
        ] {
            let fees = withdraw_all_but(minimum, signing_type, destination, version).await;
            let case = format!("{signing_type}, {destination:?}: {fees:?}");
            assert!(fees.0 <= minimum, "{case}");
            dearest = dearest.max(fees);
            // The book states these figures (`book/src/fees/overview.md`, Minimum Fees).
            match (signing_type, destination) {
                (KeyType::ECDSA_SECP256K1, Destination::Script) => {
                    assert_eq!(fees, (251_078_330, 212_419_450), "{case}")
                }
                (KeyType::SLH_DSA_SHA2_128S, Destination::Script) => {
                    assert_eq!(fees, (303_741_080, 265_082_200), "{case}")
                }
                _ => {}
            }
        }
    }
    assert_eq!(dearest, (330_036_260, 291_377_380));
    // The same section states these charges too, and `book/src/fees/moving-credits-cost.md` the one
    // that names its script: an identity with short key ids whose TRANSFER keys are all address
    // keys.
    let balance = minimum + min_withdrawal_amount_with_core_fee(1, version);
    for (keys, charged) in [
        (Keys::Enabled(1), 212_237_830),
        (Keys::Enabled(limit()), 218_307_050),
        (Keys::Explicit(1), 212_338_030),
    ] {
        let w = Withdrawal::funded(keys, balance, 0, version).await;
        let tx = w.platform.drive.grove.start_transaction();
        let result = w.execute(&tx);
        let SuccessfulExecution { fee_result, .. } = result else {
            panic!("{keys:?}: {result:?}")
        };
        assert_eq!(fee_result.checked_total_fee().unwrap(), charged, "{keys:?}");
    }
}

/// A refused withdrawal pays for its reads with the fee increase its sender chose. The minimum
/// is raised by the same increase, so an identity that could not pay for the refusal is
/// refused before the reads, without a fee.
#[tokio::test]
async fn should_refuse_before_reading_keys_an_increase_whose_refusal_fee_is_unaffordable() {
    let version = PlatformVersion::latest();
    let amount = min_withdrawal_amount_with_core_fee(1, version);
    let fee = version
        .fee_version
        .state_transition_min_fees
        .credit_withdrawal;
    let keys = Keys::Largest(limit());
    let mut refusal_fee = Withdrawal::funded(keys, fee + amount, 0, version)
        .await
        .assert_paid(keys);
    refusal_fee.apply_user_fee_increase(u16::MAX);
    assert!(refusal_fee.checked_total_fee().unwrap() > fee + amount);

    let raised = fee + fee * u64::from(u16::MAX) / 100;
    for balance in [fee + amount, raised + amount - 1] {
        let w = Withdrawal::funded(keys, balance, u16::MAX, version).await;
        let before = w.balance_nonce(None);
        let required = |error: &ConsensusError| match error {
            ConsensusError::StateError(StateError::IdentityInsufficientBalanceError(e)) => {
                e.required_balance()
            }
            error => panic!("unexpected refusal {error:?}"),
        };
        let errors = w.check(FirstTimeCheck);
        assert_eq!(errors.len(), 1, "{errors:?}");
        assert_eq!(required(&errors[0]), raised + amount);
        let tx = w.platform.drive.grove.start_transaction();
        let result = w.execute(&tx);
        let UnpaidConsensusError(error) = &result else {
            panic!("expected an unpaid refusal, got {result:?}")
        };
        assert_eq!(required(error), raised + amount);
        assert_eq!(w.balance_nonce(Some(&tx)), before);
        assert!(w.scripts(&tx).is_empty());
    }

    let w = Withdrawal::funded(keys, raised + amount, u16::MAX, version).await;
    let tx = w.platform.drive.grove.start_transaction();
    assert_matches!(
        w.execute(&tx),
        PaidConsensusError { actual_fees, .. }
            if actual_fees.processing_fee == refusal_fee.processing_fee
    );
}

async fn fees(keys: Keys) -> (FeeResult, FeeResult) {
    let w = Withdrawal::new(keys, PlatformVersion::latest()).await;
    let tx = w.platform.drive.grove.start_transaction();
    let (_, read) = w
        .platform
        .drive
        .fetch_withdrawal_destination_key(w.id, &w.block.epoch, Some(&tx), w.version)
        .unwrap();
    let actual = if matches!(keys, Keys::Disabled(_)) {
        w.assert_paid(keys)
    } else {
        let result = w.execute(&tx);
        let SuccessfulExecution { fee_result, .. } = result else {
            panic!("{result:?}")
        };
        fee_result
    };
    (actual, read)
}

#[tokio::test]
async fn should_charge_exactly_the_transfer_key_read_on_success_and_refusal() {
    for make in [Keys::Enabled, Keys::Disabled] {
        let (one, small) = fees(make(1)).await;
        let (many, large) = fees(make(limit())).await;
        assert!(large.processing_fee > small.processing_fee);
        assert_eq!(
            many.processing_fee - one.processing_fee,
            large.processing_fee - small.processing_fee
        );
        assert_eq!(one.storage_fee, many.storage_fee);
        assert_eq!(one.archive_fee, many.archive_fee);
    }
    assert_eq!(
        fees(Keys::Explicit(1)).await.0,
        fees(Keys::Explicit(limit())).await.0
    );
}

#[tokio::test]
async fn should_never_charge_threshold_signing_on_a_refusal() {
    let version = PlatformVersion::latest();
    for keys in [
        Keys::Enabled(1),
        Keys::Missing,
        Keys::Disabled(3),
        Keys::Signing,
        Keys::Enabled(limit() + 1),
    ] {
        let w = Withdrawal::new(keys, version).await;
        let p = &w.platform;
        let mut context =
            StateTransitionExecutionContext::default_for_platform_version(version).unwrap();
        let StateTransition::IdentityCreditWithdrawal(st) = &w.transition else {
            panic!("expected withdrawal")
        };
        let result = st
            .transform_into_action(
                &PlatformRef {
                    drive: &p.drive,
                    state: &p.state.load(),
                    config: &p.config,
                    core_rpc: &p.core_rpc,
                },
                &w.block,
                &None,
                ValidationMode::Validator,
                &mut context,
                None,
            )
            .unwrap();
        let valid = matches!(keys, Keys::Enabled(1));
        assert_eq!(result.is_valid(), valid);
        let count = context
            .operations_slice()
            .iter()
            .filter(|op| matches!(op, ValidationOperation::PerformNetworkThresholdSigning))
            .count();
        assert_eq!(count, usize::from(valid));
    }
}

#[tokio::test]
#[ignore = "release timing of first admission and recheck"]
async fn measure_check_tx_of_the_worst_case_withdrawal() {
    let max = limit();
    for n in [1, max, max + 1] {
        let w = Withdrawal::new(Keys::Largest(n), PlatformVersion::latest()).await;
        let before = w.balance_nonce(None);
        for level in [FirstTimeCheck, Recheck] {
            let expected = w.check(level);
            assert_eq!(expected.len(), 1);
            assert_refusal(
                if n > max {
                    Keys::Enabled(n)
                } else {
                    Keys::Largest(n)
                },
                &expected[0],
            );
            let mut times = Vec::new();
            for _ in 0..100 {
                let start = Instant::now();
                let errors = w.check(level);
                times.push(start.elapsed());
                assert_eq!(errors, expected);
            }
            times.sort_unstable();
            println!(
                "{level:?} n={n} median={:?} max={:?}",
                (times[49] + times[50]) / 2,
                times[99]
            );
        }
        assert_eq!(w.balance_nonce(None), before);
    }
}

#[tokio::test]
async fn should_preserve_the_action_and_fee_for_an_explicit_output_script() {
    let version = PlatformVersion::latest();
    let w = Withdrawal::new(Keys::Explicit(limit() + 1), version).await;
    let StateTransition::IdentityCreditWithdrawal(st) = &w.transition else {
        panic!("expected withdrawal")
    };
    let p = &w.platform;
    let platform = PlatformRef {
        drive: &p.drive,
        state: &p.state.load(),
        config: &p.config,
        core_rpc: &p.core_rpc,
    };
    let [old, new] = [false, true].map(|current| {
        let mut context =
            StateTransitionExecutionContext::default_for_platform_version(version).unwrap();
        let result = if current {
            st.transform_into_action_v2(&platform, &w.block, &mut context, None, version)
        } else {
            st.transform_into_action_v1(&platform, &w.block, &mut context, None, version)
        }
        .unwrap();
        assert!(result.is_valid());
        let Some(StateTransitionAction::IdentityCreditWithdrawalAction(action)) = result.data
        else {
            panic!("expected withdrawal action")
        };
        (
            action.identity_id(),
            action.amount(),
            action.nonce(),
            action.user_fee_increase(),
            action.prepared_withdrawal_document_owned(),
            context.operations_consume(),
        )
    });
    assert_eq!(old, new);
}
