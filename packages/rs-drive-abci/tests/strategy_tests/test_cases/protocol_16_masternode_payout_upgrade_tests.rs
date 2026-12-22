//! Reconcile the pre-activation list through proposal, a rejected round and a restart.
use super::protocol_16_upgrade_tests::tests::{config, continuation, BLOCKS_PER_EPOCH};
use crate::execution::{continue_chain_for_strategy, run_chain_for_strategy};
use crate::masternode_list_item_helpers::{script_address, UpdateMasternodeListItem};
use crate::masternodes::{script_payout_masternodes, MasternodeListItemWithUpdates};
use crate::strategy::{
    ChainExecutionOutcome, CoreHeightIncrease, FailureStrategy, NetworkStrategy,
    StrategyRandomness, UpgradingInfo,
};
use dash_platform_macros::stack_size;
use dpp::block::block_info::BlockInfo;
use dpp::bls::SecretKey as BlsPrivateKey;
use dpp::dashcore::hashes::Hash;
use dpp::dashcore::{BlockHash, ChainLock};
use dpp::document::DocumentV0Getters;
use dpp::identifier::{Identifier, MasternodeIdentifiers};
use dpp::identity::accessors::IdentityGettersV0;
use dpp::identity::core_script::CoreScript;
use dpp::identity::hash::IdentityPublicKeyHashMethodsV0;
use dpp::identity::identity_public_key::accessors::v0::{
    IdentityPublicKeyGettersV0, IdentityPublicKeySettersV0,
};
use dpp::identity::{Identity, IdentityPublicKey, KeyType, Purpose, SecurityLevel};
use dpp::platform_value::btreemap_extensions::BTreeValueMapHelper;
use dpp::state_transition::identity_credit_transfer_transition::{
    methods::IdentityCreditTransferTransitionMethodsV0, IdentityCreditTransferTransition,
};
use dpp::state_transition::identity_credit_withdrawal_transition::methods::{
    IdentityCreditWithdrawalTransitionMethodsV0, PreferredKeyPurposeForSigningWithdrawal,
};
use dpp::state_transition::identity_credit_withdrawal_transition::IdentityCreditWithdrawalTransition;
use dpp::state_transition::StateTransition;
use dpp::version::PlatformVersion;
use dpp::withdrawal::Pooling;
use dpp::{dash_to_credits, dash_to_duffs};
use drive::state_transition_action::identity::identity_credit_withdrawal::IdentityCreditWithdrawalTransitionAction;
use drive_abci::abci::app::FullAbciApplication;
use drive_abci::platform_types::masternode::payout_address::{
    owner_payout, typed_payout, MasternodePayout,
};
use drive_abci::platform_types::platform::Platform;
use drive_abci::platform_types::platform_state::PlatformStateV0Methods;
use drive_abci::rpc::core::MockCoreRPCLike;
use drive_abci::test::helpers::setup::{TempPlatform, TestPlatformBuilder};
use rand::{rngs::StdRng, SeedableRng};
use simple_signer::signer::SimpleSigner;
use std::sync::{
    atomic::{AtomicU32, Ordering},
    Arc,
};
use strategy_tests::{StartIdentities, Strategy};

const OWNER_SCRIPT: [u8; 20] = [0xa1; 20];

fn fleet(previous: &PlatformVersion) -> (Vec<MasternodeListItemWithUpdates>, SimpleSigner) {
    let mut rng = StdRng::seed_from_u64(605);
    let mut nodes = script_payout_masternodes(5, 1, &mut rng);
    let (owner, private) =
        IdentityPublicKey::random_masternode_owner_key_with_rng(1, &mut rng, previous).unwrap();
    nodes[0].masternode.state.owner_address = Some(owner.public_key_hash().unwrap());
    nodes[0].masternode.state.payout_address = Some(script_address(OWNER_SCRIPT));
    let mut signer = SimpleSigner::default();
    signer.add_identity_public_key(owner, private);

    // A switch away and back clears Core's payout but leaves A's original key in Drive.
    let mut away = nodes[1].masternode.clone();
    away.state.pub_key_operator = BlsPrivateKey::random(&mut rng)
        .public_key()
        .to_bytes()
        .to_vec();
    away.state.operator_payout_address = None;
    let mut back = nodes[1].masternode.clone();
    back.state.operator_payout_address = None;
    nodes[1].updates.insert(2, away);
    nodes[1].updates.insert(3, back);
    let shared = &mut nodes[2].masternode;
    shared.collateral_address = None;
    shared.state.owner_address = None;
    shared.state.payout_address = None;
    nodes[3]
        .masternode
        .set_owner_payout_list(&[[7; 20], [8; 20]]);
    for height in [4, 5] {
        let mut changed = nodes[4].masternode.clone();
        changed.set_script_payouts([height as u8; 20], [height as u8 + 10; 20]);
        nodes[4].updates.insert(height, changed);
    }
    (nodes, signer)
}

fn assert_payout(identity: &Identity, wanted: Option<MasternodePayout>) {
    let actual = identity
        .public_keys()
        .values()
        .filter(|k| k.purpose() == Purpose::TRANSFER && !k.is_disabled())
        .map(|k| (k.key_type(), k.data().to_vec()))
        .collect::<Vec<_>>();
    assert_eq!(
        actual,
        wanted
            .into_iter()
            .map(|p| (p.key_type(), p.hash().to_vec()))
            .collect::<Vec<_>>(),
        "identity {}",
        identity.id()
    );
}

fn check_list(
    platform: &Platform<MockCoreRPCLike>,
    fleet: &[MasternodeListItemWithUpdates],
    proposers: &[MasternodeListItemWithUpdates],
    height: u32,
) {
    let state = platform.state.load();
    let v = PlatformVersion::latest();
    assert_eq!(state.last_committed_core_height(), height);
    assert_eq!(
        state.current_protocol_version_in_consensus(),
        v.protocol_version
    );
    assert_eq!(
        state.full_masternode_list().len(),
        fleet.len() + proposers.len()
    );
    for entry in fleet.iter().chain(proposers) {
        let mn = entry.get_state_at_height(height);
        let stored = &state.full_masternode_list()[&mn.pro_tx_hash];
        assert_eq!(stored.state.pub_key_operator, mn.state.pub_key_operator);
        let id = mn.pro_tx_hash.to_byte_array();
        let owner = platform.drive.fetch_full_identity(id, None, v).unwrap();
        if let Some(address) = mn.state.owner_address {
            let owner = owner.unwrap();
            assert_payout(&owner, owner_payout(&mn.state));
            assert!(owner
                .public_keys()
                .values()
                .any(|key| key.purpose() == Purpose::OWNER
                    && key.data().as_slice() == address
                    && !key.is_disabled()));
        } else {
            assert!(owner.is_none());
        }
        let op = Identifier::create_operator_identifier(&id, &stored.state.pub_key_operator);
        let operator = platform
            .drive
            .fetch_full_identity(op.to_buffer(), None, v)
            .unwrap()
            .unwrap();
        let bls = &operator.public_keys()[&0];
        assert_eq!(bls.key_type(), KeyType::BLS12_381);
        assert_eq!(bls.data().as_slice(), mn.state.pub_key_operator);
        assert!(!bls.is_disabled());
        if entry.pro_tx_hash() == fleet[1].pro_tx_hash() {
            let original =
                typed_payout(entry.masternode.state.operator_payout_address.as_ref()).unwrap();
            assert_payout(&operator, Some(MasternodePayout::P2pkh(original.hash())));
        } else {
            assert_payout(
                &operator,
                typed_payout(mn.state.operator_payout_address.as_ref()),
            );
        }
    }
}

async fn advance(outcome: ChainExecutionOutcome<'_>, blocks: u64) -> ChainExecutionOutcome<'_> {
    let (parameters, strategy) = continuation(&outcome, blocks, vec![]);
    continue_chain_for_strategy(
        outcome.abci_app,
        parameters,
        strategy,
        config(),
        StrategyRandomness::SeedEntropy(blocks),
    )
    .await
}

async fn run(previous: u32) {
    let old = PlatformVersion::get(previous).unwrap();
    let v = PlatformVersion::latest();
    let (nodes, signer) = fleet(old);
    let owner = nodes[0].pro_tx_hash().to_byte_array();
    let mut platform = TestPlatformBuilder::new()
        .with_config(config())
        .with_initial_protocol_version(previous)
        .build_with_mock_rpc();
    let height = Arc::new(AtomicU32::new(1));
    let lock = Arc::clone(&height);
    platform
        .core_rpc
        .expect_get_best_chain_lock()
        .returning(move || {
            Ok(ChainLock {
                block_height: lock.load(Ordering::SeqCst),
                block_hash: BlockHash::from_byte_array([1; 32]),
                signature: [2; 96].into(),
            })
        });
    let strategy = NetworkStrategy {
        strategy: Strategy {
            start_identities: StartIdentities {
                number_of_identities: 1,
                keys_per_identity: 3,
                starting_balances: dash_to_duffs!(10),
                extra_keys: [(
                    Purpose::TRANSFER,
                    [(SecurityLevel::CRITICAL, vec![KeyType::ECDSA_SECP256K1])].into(),
                )]
                .into(),
                ..Default::default()
            },
            ..Default::default()
        },
        total_hpmns: 50,
        scheduled_masternodes: nodes.clone(),
        core_height_increase: CoreHeightIncrease::KnownCoreHeightIncreases(vec![6]),
        upgrading_info: Some(UpgradingInfo {
            current_protocol_version: previous,
            proposed_protocol_versions_with_weight: vec![(v.protocol_version, 1)],
            upgrade_three_quarters_life: 0.0,
        }),
        ..Default::default()
    };
    let (params, strategy, withdrawal) = {
        let outcome = run_chain_for_strategy(
            &mut platform,
            1,
            strategy,
            config(),
            15,
            &mut None,
            &mut None,
        )
        .await;
        height.store(2, Ordering::SeqCst);
        let transfer = IdentityCreditTransferTransition::try_from_identity(
            &outcome.identities[0],
            owner.into(),
            dash_to_credits!(1),
            0,
            outcome.signer.clone(),
            None,
            1,
            old,
            None,
        )
        .await
        .unwrap();
        let (params, mut strategy) = continuation(&outcome, 1, vec![]);
        strategy
            .scheduled_transitions
            .insert(params.block_start, vec![transfer]);
        let outcome = continue_chain_for_strategy(
            outcome.abci_app,
            params,
            strategy,
            config(),
            StrategyRandomness::SeedEntropy(2),
        )
        .await;
        assert_eq!(
            outcome
                .abci_app
                .platform
                .drive
                .fetch_identity_balance(owner, None, old)
                .unwrap(),
            Some(dash_to_credits!(1))
        );
        height.store(3, Ordering::SeqCst);
        let outcome = advance(outcome, BLOCKS_PER_EPOCH - 1).await;
        let state = outcome.abci_app.platform.state.load();
        assert_eq!(
            (
                state.last_committed_block_epoch().index,
                state.current_protocol_version_in_consensus(),
                state.next_epoch_protocol_version()
            ),
            (1, previous, v.protocol_version)
        );
        drop(state);
        let outcome = advance(outcome, BLOCKS_PER_EPOCH - 1).await;
        let drive = &outcome.abci_app.platform.drive;
        let returned = &nodes[1].masternode;
        let returned_id = Identifier::create_operator_identifier(
            &returned.pro_tx_hash.to_byte_array(),
            &returned.state.pub_key_operator,
        );
        let operator = drive
            .fetch_full_identity(returned_id.to_buffer(), None, old)
            .unwrap()
            .unwrap();
        assert!(operator.public_keys()[&0].is_disabled());
        let mut expected_keys = operator.public_keys().clone();
        expected_keys.get_mut(&0).unwrap().remove_disabled_at();
        let identity = drive
            .fetch_full_identity(owner, None, old)
            .unwrap()
            .unwrap();
        let withdrawal = IdentityCreditWithdrawalTransition::try_from_identity(
            &identity,
            None,
            dash_to_credits!(0.1),
            Pooling::Never,
            1,
            0,
            signer,
            None,
            PreferredKeyPurposeForSigningWithdrawal::OwnerOnly,
            1,
            old,
            None,
        )
        .await
        .unwrap();
        let StateTransition::IdentityCreditWithdrawal(ref st) = withdrawal else {
            panic!("expected an owner withdrawal")
        };
        // Inspect the old destination without executing the withdrawal.
        let action = IdentityCreditWithdrawalTransitionAction::try_from_identity_credit_withdrawal(
            drive,
            None,
            st,
            &BlockInfo::default(),
            &mut Default::default(),
            old,
        )
        .unwrap()
        .into_data()
        .unwrap();
        assert_eq!(
            action
                .prepared_withdrawal_document()
                .properties()
                .get_bytes("outputScript")
                .unwrap(),
            CoreScript::new_p2pkh(OWNER_SCRIPT).to_bytes()
        );

        let (params, mut strategy) = continuation(&outcome, 1, vec![]);
        strategy.failure_testing = Some(FailureStrategy {
            rounds_before_successful_block: Some(1),
            ..Default::default()
        });
        let outcome = continue_chain_for_strategy(
            outcome.abci_app,
            params,
            strategy,
            config(),
            StrategyRandomness::SeedEntropy(4),
        )
        .await;
        check_list(outcome.abci_app.platform, &nodes, &outcome.proposers, 3);
        let restored = outcome
            .abci_app
            .platform
            .drive
            .fetch_full_identity(returned_id.to_buffer(), None, v)
            .unwrap()
            .unwrap();
        assert_eq!(restored.public_keys(), &expected_keys);
        assert_eq!(
            outcome
                .abci_app
                .platform
                .state
                .load()
                .last_committed_block_epoch()
                .index,
            2
        );
        let (params, strategy) = continuation(&outcome, 1, vec![]);
        (params, strategy, withdrawal)
    };
    let TempPlatform {
        platform: mut stopped,
        tempdir,
    } = platform;
    let rpc = std::mem::take(&mut stopped.core_rpc);
    drop(stopped);
    let mut platform = TempPlatform::open_with_tempdir(tempdir, config());
    platform.platform.core_rpc = rpc;
    check_list(&platform, &nodes, &params.proposers, 3);
    height.store(4, Ordering::SeqCst);
    let outcome = continue_chain_for_strategy(
        FullAbciApplication::new(&platform),
        params,
        strategy,
        config(),
        StrategyRandomness::SeedEntropy(5),
    )
    .await;
    check_list(outcome.abci_app.platform, &nodes, &outcome.proposers, 4);
    height.store(5, Ordering::SeqCst);
    let outcome = advance(outcome, 1).await;
    check_list(outcome.abci_app.platform, &nodes, &outcome.proposers, 5);
    let (params, mut strategy) = continuation(&outcome, 1, vec![]);
    let block = params.block_start;
    strategy
        .scheduled_transitions
        .insert(block, vec![withdrawal]);
    let outcome = continue_chain_for_strategy(
        outcome.abci_app,
        params,
        strategy,
        config(),
        StrategyRandomness::SeedEntropy(6),
    )
    .await;
    let results = &outcome.state_transition_results_per_block[&block];
    assert_eq!(results.len(), 1);
    assert_eq!(results[0].1.code, 0, "{:?}", results[0].1);
    let docs = outcome
        .abci_app
        .platform
        .drive
        .fetch_oldest_withdrawal_documents(None, v)
        .unwrap();
    let scripts: Vec<_> = docs
        .values()
        .flatten()
        .map(|doc| doc.properties().get_bytes("outputScript").unwrap())
        .collect();
    assert_eq!(scripts, vec![CoreScript::new_p2sh(OWNER_SCRIPT).to_bytes()]);
}

#[stack_size(4 * 1024 * 1024)]
#[test]
async fn run_chain_v15_to_v16_gives_script_payouts_script_hash_keys() {
    run(15).await
}

#[stack_size(4 * 1024 * 1024)]
#[test]
async fn run_chain_v14_to_v16_gives_script_payouts_script_hash_keys() {
    run(14).await
}
