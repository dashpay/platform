//! The decision taken before the state transitions and the announcement at the end of the block
//! are held to `validator_set_update` 2, which did both at the end, over random states.

use crate::config::PlatformConfig;
use crate::execution::types::block_execution_context::v0::{
    BlockExecutionContextV0, BlockExecutionContextV0Getters,
};
use crate::execution::types::block_execution_context::BlockExecutionContext;
use crate::execution::types::block_state_info::v0::BlockStateInfoV0;
use crate::execution::types::validator_set_rotation::ValidatorSetRotation;
use crate::platform_types::epoch_info::v0::EpochInfoV0;
use crate::platform_types::platform_state::{PlatformState, PlatformStateV0Methods};
use crate::platform_types::withdrawal::unsigned_withdrawal_txs::v0::UnsignedWithdrawalTxs;
use crate::test::helpers::setup::TestPlatformBuilder;
use dpp::block::block_info::BlockInfo;
use dpp::block::extended_block_info::v0::ExtendedBlockInfoV0;
use dpp::bls::{PublicKey, SecretKey};
use dpp::core_types::validator::v0::ValidatorV0;
use dpp::core_types::validator_set::v0::ValidatorSetV0;
use dpp::core_types::validator_set::ValidatorSet;
use dpp::dashcore::hashes::Hash;
use dpp::dashcore::{Network, ProTxHash, PubkeyHash, QuorumHash};
use dpp::version::PlatformVersion;
use indexmap::IndexMap;
use rand::rngs::StdRng;
use rand::seq::SliceRandom;
use rand::{Rng, SeedableRng};
use std::collections::BTreeMap;

fn hash(marker: u8) -> [u8; 32] {
    let mut bytes = [0; 32];
    bytes[31] = marker;
    bytes
}

fn quorum_hash(marker: u8) -> QuorumHash {
    QuorumHash::from_byte_array(hash(marker))
}

/// The quorum `marker`, whose members are proposers `members`.
fn quorum(marker: u8, members: &[u8], key: &PublicKey) -> (QuorumHash, ValidatorSet) {
    let members = members
        .iter()
        .map(|member| {
            let pro_tx_hash = ProTxHash::from_byte_array(hash(*member));
            let validator = ValidatorV0 {
                pro_tx_hash,
                public_key: Some(key.clone()),
                node_ip: format!("10.0.0.{member}"),
                node_id: PubkeyHash::from_byte_array([*member; 20]),
                core_port: 9999,
                platform_http_port: 1443,
                platform_p2p_port: 26656,
                is_banned: false,
            };
            (pro_tx_hash, validator)
        })
        .collect();
    let set = ValidatorSet::V0(ValidatorSetV0 {
        quorum_hash: quorum_hash(marker),
        quorum_index: None,
        core_height: 100,
        members,
        threshold_public_key: key.clone(),
    });
    (quorum_hash(marker), set)
}

/// `committed` with `quorums`, under quorum `current`, whose last block quorum `last_quorum`
/// signed and `last_proposer` proposed.
fn committed_state(
    base: &PlatformState,
    quorums: IndexMap<QuorumHash, ValidatorSet>,
    current: u8,
    last_quorum: u8,
    last_proposer: u8,
) -> PlatformState {
    let mut state = base.clone();
    state.set_validator_sets(quorums);
    state.set_current_validator_set_quorum_hash(quorum_hash(current));
    state.set_next_validator_set_quorum_hash(None);
    state.set_last_committed_block_info(Some(
        ExtendedBlockInfoV0 {
            basic_info: BlockInfo {
                time_ms: 1_000_000,
                height: 5,
                core_height: 100,
                epoch: Default::default(),
            },
            app_hash: [0; 32],
            quorum_hash: hash(last_quorum),
            block_id_hash: [0; 32],
            proposer_pro_tx_hash: hash(last_proposer),
            signature: [0; 96],
            round: 0,
        }
        .into(),
    ));
    state
}

fn context(block_platform_state: PlatformState) -> BlockExecutionContext {
    BlockExecutionContextV0 {
        block_state_info: BlockStateInfoV0 {
            height: 6,
            round: 0,
            block_time_ms: 1_000_000,
            previous_block_time_ms: None,
            proposer_pro_tx_hash: [0; 32],
            core_chain_locked_height: 100,
            block_hash: None,
            app_hash: None,
        }
        .into(),
        epoch_info: EpochInfoV0 {
            current_epoch_index: 0,
            previous_epoch_index: None,
            is_epoch_change: false,
        }
        .into(),
        unsigned_withdrawal_transactions: UnsignedWithdrawalTxs::default(),
        block_address_balance_changes: BTreeMap::new(),
        block_platform_state,
        proposer_results: None,
        consensus_params_record: None,
    }
    .into()
}

/// What a random case came to, so that the run is known to have reached every outcome.
#[derive(Debug, Default)]
struct Reached {
    kept: u32,
    kept_with_changed_member: u32,
    single_quorum: u32,
    handed_over: u32,
    handed_back_to_itself: u32,
    refused: u32,
}

#[test]
fn should_decide_what_the_validator_set_update_of_the_last_generation_does() {
    let platform_version = PlatformVersion::get(17).expect("protocol version 17");
    let mut last_generation = platform_version.clone();
    last_generation
        .drive_abci
        .methods
        .block_end
        .validator_set_update = 2;
    let platform = TestPlatformBuilder::new()
        .with_latest_protocol_version()
        .build_with_mock_rpc()
        .set_genesis_state();
    let base = platform.state.load().as_ref().clone();
    let mut rng = StdRng::seed_from_u64(5_300);
    let key = SecretKey::random(&mut rng).public_key();
    let mut reached = Reached::default();

    for case in 0..4_000 {
        let known = *[1u8, 1, 2, 3, 9, 10, 11, 12, 24]
            .choose(&mut rng)
            .expect("there are choices");
        // Every quorum has up to four of a few proposers, and one in a while none
        let mut quorums: IndexMap<QuorumHash, ValidatorSet> = IndexMap::new();
        for marker in 1..=known {
            let count = rng
                .gen_range(0..=4usize)
                .max(usize::from(rng.gen_bool(0.9)));
            let members: Vec<u8> = (10..18).collect::<Vec<_>>();
            let members: Vec<u8> = members.choose_multiple(&mut rng, count).copied().collect();
            let (quorum_hash, set) = quorum(marker, &members, &key);
            quorums.insert(quorum_hash, set);
        }
        // One in a while a quorum the committed state does not know
        let current = if rng.gen_bool(0.02) {
            200
        } else {
            rng.gen_range(1..=known)
        };
        let committed = committed_state(
            &base,
            quorums.clone(),
            current,
            if rng.gen_bool(0.7) {
                current
            } else {
                rng.gen_range(1..=known)
            },
            rng.gen_range(10..18),
        );

        // The block's quorums: some cycled out, some new, a member's address or ban changed
        let mut block_quorums = quorums;
        if rng.gen_bool(0.6) {
            let lost = *[0.1, 0.5, 0.95]
                .choose(&mut rng)
                .expect("there are choices");
            block_quorums.retain(|_, _| !rng.gen_bool(lost));
            for marker in 100..100 + rng.gen_range(0..3) {
                let (quorum_hash, set) = quorum(marker, &[10, 14], &key);
                if rng.gen_bool(0.5) {
                    block_quorums.shift_insert(0, quorum_hash, set);
                } else {
                    block_quorums.insert(quorum_hash, set);
                }
            }
        }
        if rng.gen_bool(0.4) {
            for ValidatorSet::V0(set) in block_quorums.values_mut() {
                if let Some(member) = set.members.values_mut().next() {
                    if rng.gen_bool(0.5) {
                        member.is_banned = true;
                    } else {
                        member.node_ip = "10.1.1.1".to_string();
                    }
                }
            }
        }
        let mut block_state = committed.clone();
        block_state.set_validator_sets(block_quorums);
        let proposer = hash(rng.gen_range(10..18));

        let mut last_context = context(block_state.clone());
        let last_update = platform.validator_set_update(
            proposer,
            None,
            &committed,
            &mut last_context,
            &platform.drive.grove.start_transaction(),
            &last_generation,
        );

        let transaction = platform.drive.grove.start_transaction();
        let decided = platform.decide_validator_set_rotation(
            proposer,
            &committed,
            &mut block_state,
            &transaction,
            platform_version,
        );
        let update = decided.and_then(|rotation| {
            let mut context = context(block_state.clone());
            let update = platform.validator_set_update(
                proposer,
                rotation,
                &committed,
                &mut context,
                &transaction,
                platform_version,
            )?;
            // What the switch applies is what was decided before the state transitions
            assert_eq!(
                context
                    .block_platform_state()
                    .next_validator_set_quorum_hash(),
                block_state.next_validator_set_quorum_hash(),
            );
            Ok((rotation.expect("the decision is active"), update))
        });

        let Ok(last_update) = last_update else {
            assert!(
                update.is_err(),
                "case {case}: only the last generation fails"
            );
            reached.refused += 1;
            continue;
        };
        let (rotation, update) = update.expect("only the new generation fails");
        assert_eq!(update, last_update, "case {case}: {rotation:?}");
        let switched_to = last_context
            .block_platform_state()
            .next_validator_set_quorum_hash();
        assert_eq!(
            block_state.next_validator_set_quorum_hash(),
            switched_to,
            "case {case}: {rotation:?}"
        );
        let current_hash = quorum_hash(current);
        let announced = match rotation {
            ValidatorSetRotation::To(next) => next,
            ValidatorSetRotation::NotDue | ValidatorSetRotation::NoOtherQuorum => current_hash,
        };
        assert_eq!(announced, switched_to.unwrap_or(current_hash));

        match rotation {
            ValidatorSetRotation::NotDue if update.is_some() => {
                reached.kept_with_changed_member += 1
            }
            ValidatorSetRotation::NotDue => reached.kept += 1,
            ValidatorSetRotation::NoOtherQuorum => reached.single_quorum += 1,
            ValidatorSetRotation::To(next) if next == current_hash => {
                reached.handed_back_to_itself += 1
            }
            ValidatorSetRotation::To(_) => reached.handed_over += 1,
        }
    }

    assert!(
        reached.kept > 0
            && reached.kept_with_changed_member > 0
            && reached.single_quorum > 0
            && reached.handed_over > 0
            && reached.handed_back_to_itself > 0
            && reached.refused > 0,
        "{reached:?}"
    );
}

/// A block that hands the chain over takes no random request, so a network where every block did
/// would never take one. Where each member of a quorum proposes in turn, only the last one's
/// block does, in the smallest quorums a network is configured with too.
#[test]
fn should_hand_over_once_in_the_turn_of_every_configured_quorum() {
    let platform_version = PlatformVersion::get(17).expect("protocol version 17");
    let platform = TestPlatformBuilder::new()
        .with_latest_protocol_version()
        .build_with_mock_rpc()
        .set_genesis_state();
    let base = platform.state.load().as_ref().clone();
    let key = SecretKey::random(&mut StdRng::seed_from_u64(5_301)).public_key();
    for network in [
        Network::Mainnet,
        Network::Testnet,
        Network::Devnet,
        Network::Regtest,
    ] {
        let size = PlatformConfig::default_for_network(network)
            .validator_set
            .quorum_size;
        let members: Vec<u8> = (1..=u8::try_from(size).expect("a small quorum")).collect();
        let quorums: IndexMap<_, _> = [1, 2].map(|marker| quorum(marker, &members, &key)).into();
        let (mut current, mut last_quorum, mut last_proposer) = (1, 2, members[members.len() - 1]);
        let mut proposers = members.iter().cycle();
        let mut kept = 0;
        for _ in 0..4 * members.len() {
            let committed =
                committed_state(&base, quorums.clone(), current, last_quorum, last_proposer);
            let proposer = *proposers.next().expect("they take turns");
            let mut block_state = committed.clone();
            let rotation = platform
                .decide_validator_set_rotation(
                    hash(proposer),
                    &committed,
                    &mut block_state,
                    &platform.drive.grove.start_transaction(),
                    platform_version,
                )
                .expect("expected a decision");
            (last_quorum, last_proposer) = (current, proposer);
            match rotation.expect("the decision is active") {
                ValidatorSetRotation::NotDue => kept += 1,
                ValidatorSetRotation::To(_) => current = 3 - current,
                ValidatorSetRotation::NoOtherQuorum => panic!("there are two quorums"),
            }
        }
        assert_eq!(kept, 4 * (members.len() - 1), "{network}");
        assert!(kept > 0, "{network}");
    }
}

#[test]
fn should_not_decide_before_protocol_version_17() {
    let platform = TestPlatformBuilder::new()
        .with_latest_protocol_version()
        .build_with_mock_rpc()
        .set_genesis_state();
    let committed = platform.state.load();
    let mut block_state = committed.as_ref().clone();
    let decided = platform
        .decide_validator_set_rotation(
            [0; 32],
            &committed,
            &mut block_state,
            &platform.drive.grove.start_transaction(),
            PlatformVersion::get(16).expect("protocol version 16"),
        )
        .expect("an inactive decision is none");
    assert_eq!(decided, None);
    assert_eq!(block_state.next_validator_set_quorum_hash(), &None);
}
