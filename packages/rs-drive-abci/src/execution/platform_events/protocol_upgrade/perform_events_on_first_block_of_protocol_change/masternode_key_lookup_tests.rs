//! The lookup by key hash of masternode identities immediately after the upgrade ladder to
//! protocol version 16.
use super::operator_payout_reconciliation_tests::{platform_with_config_after_history, UPGRADE_AT};
use crate::config::PlatformConfig;
use crate::platform_types::masternode::payout_address::stored_payout_address;
use crate::platform_types::platform_state::{PlatformState, PlatformStateV0Methods};
use crate::rpc::core::MockCoreRPCLike;
use crate::test::helpers::masternode_history::{masternode, operator_key_changes};
use crate::test::helpers::setup::TempPlatform;
use dpp::block::block_info::BlockInfo;
use dpp::dashcore_rpc::json::{DMNStateDiff, MasternodeListItem};
use dpp::identifier::{Identifier, MasternodeIdentifiers};
use dpp::identity::accessors::IdentityGettersV0;
use dpp::identity::identity_public_key::accessors::v0::IdentityPublicKeyGettersV0;
use dpp::identity::identity_public_key::methods::hash::IdentityPublicKeyHashMethodsV0;
use dpp::identity::Identity;
use dpp::version::PlatformVersion;
use drive::grovedb::Transaction;

type Node = TempPlatform<MockCoreRPCLike>;

const SHARED_PAYOUT: u8 = 0xa1;
const OLD_PAYOUT: u8 = 0xa3;
const OPERATOR_PAYOUT: u8 = 0xa2;

/// Masternode `id`, whose payout is shared with every other one and whose operator is paid.
fn node(id: u8) -> MasternodeListItem {
    let mut mn = masternode(id, id, Some(OPERATOR_PAYOUT));
    mn.state.payout_address = Some(stored_payout_address([SHARED_PAYOUT; 20]));
    mn
}

fn owner_hash(mn: &MasternodeListItem) -> [u8; 20] {
    mn.state.owner_address.unwrap()
}

fn owner_id(mn: &MasternodeListItem) -> [u8; 32] {
    mn.pro_tx_hash.to_byte_array()
}

fn operator_id(mn: &MasternodeListItem) -> [u8; 32] {
    Identifier::create_operator_identifier(&mn.pro_tx_hash.into(), &mn.state.pub_key_operator)
        .to_buffer()
}

fn sorted(mut ids: Vec<[u8; 32]>) -> Vec<[u8; 32]> {
    ids.sort();
    ids
}

fn listed(platform: &Node, hash: [u8; 20], tx: &Transaction) -> Vec<[u8; 32]> {
    platform
        .drive
        .fetch_identity_ids_by_non_unique_public_key_hash(
            hash,
            None,
            None,
            Some(tx),
            PlatformVersion::latest(),
        )
        .unwrap()
}

/// Masternodes 1 to 3 at `previous`. The payout of masternode 2 changed to the shared one, so its
/// identity holds a disabled payout key it was created with.
fn history(previous: u32) -> (Node, PlatformState) {
    let mut before = node(2);
    before.state.payout_address = Some(stored_payout_address([OLD_PAYOUT; 20]));
    let mut change = serde_json::from_str::<DMNStateDiff>("{}").unwrap();
    change.payout_address = Some(stored_payout_address([SHARED_PAYOUT; 20]));
    let mut diff = operator_key_changes(&[]);
    diff.updated_mns.push((before.pro_tx_hash, change));
    let (platform, state, _) = platform_with_config_after_history(
        PlatformConfig::default(),
        previous,
        vec![node(1), before, node(3)],
        vec![diff],
        vec![node(1), node(2), node(3)],
        operator_key_changes(&[]),
    );
    (platform, state)
}

fn upgrade(platform: &Node, state: &PlatformState, tx: &Transaction) {
    let target = PlatformVersion::latest();
    let mut next = state.clone();
    next.set_current_protocol_version_in_consensus(target.protocol_version);
    platform
        .perform_events_on_first_block_of_protocol_change(
            state,
            &mut next,
            &BlockInfo {
                height: state.last_committed_block_height() + 1,
                core_height: UPGRADE_AT,
                time_ms: 1000 * state.last_committed_block_height(),
                ..Default::default()
            },
            tx,
            state.current_protocol_version_in_consensus(),
            target,
        )
        .unwrap();
}

fn root(platform: &Node, tx: &Transaction) -> [u8; 32] {
    platform
        .drive
        .grove
        .root_hash(Some(tx), &PlatformVersion::latest().drive.grove_version)
        .unwrap()
        .unwrap()
}

#[test]
fn should_list_the_existing_masternode_identities_by_their_owner_and_payout_keys() {
    for previous in [14, 15] {
        let (platform, state) = history(previous);
        let nodes = [node(1), node(2), node(3)];
        let tx = platform.drive.grove.start_transaction();
        for mn in &nodes {
            assert!(listed(&platform, owner_hash(mn), &tx).is_empty());
        }
        // Only the payout masternode 2 changed to is listed before the upgrade.
        assert_eq!(
            listed(&platform, [SHARED_PAYOUT; 20], &tx),
            [owner_id(&nodes[1])]
        );
        assert!(listed(&platform, [OPERATOR_PAYOUT; 20], &tx).is_empty());

        upgrade(&platform, &state, &tx);

        for mn in &nodes {
            assert_eq!(listed(&platform, owner_hash(mn), &tx), [owner_id(mn)]);
            assert!(listed(&platform, mn.state.voting_address, &tx).is_empty());
        }
        assert_eq!(
            listed(&platform, [SHARED_PAYOUT; 20], &tx),
            sorted(nodes.iter().map(owner_id).collect())
        );
        assert_eq!(
            listed(&platform, [OPERATOR_PAYOUT; 20], &tx),
            sorted(nodes.iter().map(operator_id).collect())
        );
        // A key stays listed when it is disabled, and so is a disabled one here.
        assert_eq!(
            listed(&platform, [OLD_PAYOUT; 20], &tx),
            [owner_id(&nodes[1])]
        );
    }
}

#[test]
fn should_list_what_a_chain_born_at_protocol_version_16_lists() {
    let (born, _) = history(PlatformVersion::latest().protocol_version);
    let born_tx = born.drive.grove.start_transaction();
    let (platform, state) = history(15);
    let tx = platform.drive.grove.start_transaction();
    upgrade(&platform, &state, &tx);
    let mut hashes = vec![[SHARED_PAYOUT; 20], [OLD_PAYOUT; 20], [OPERATOR_PAYOUT; 20]];
    for mn in [node(1), node(2), node(3)] {
        hashes.push(owner_hash(&mn));
        hashes.push(mn.state.voting_address);
    }
    for hash in hashes {
        assert_eq!(
            listed(&platform, hash, &tx),
            listed(&born, hash, &born_tx),
            "{hash:?}"
        );
    }
}

#[test]
fn should_change_nothing_when_the_identities_are_listed_already() {
    let (platform, state) = history(15);
    let tx = platform.drive.grove.start_transaction();
    upgrade(&platform, &state, &tx);
    let after = root(&platform, &tx);
    let outcome = platform
        .list_masternode_identities_by_key_hash(&state, &tx, PlatformVersion::latest())
        .unwrap();
    // Three owner keys, three operator payouts, and four owner payouts: masternode 2 has two.
    assert_eq!((outcome.added, outcome.already_listed), (0, 10));
    assert_eq!(root(&platform, &tx), after);
}

#[test]
fn should_leave_out_an_owner_key_an_identity_holds_as_unique_and_go_on() {
    let v15 = PlatformVersion::get(15).unwrap();
    let holder = Identity::random_identity(5, Some(12345), v15).unwrap();
    let unique = holder
        .public_keys()
        .values()
        .find(|key| key.key_type().is_unique_key_type())
        .unwrap()
        .public_key_hash()
        .unwrap();
    let mut mn = node(1);
    mn.state.owner_address = Some(unique);
    let (platform, state, _) = platform_with_config_after_history(
        PlatformConfig::default(),
        15,
        vec![mn.clone(), node(2)],
        vec![],
        vec![mn.clone(), node(2)],
        operator_key_changes(&[]),
    );
    let tx = platform.drive.grove.start_transaction();
    platform
        .drive
        .add_new_identity(
            holder.clone(),
            false,
            &BlockInfo::default(),
            true,
            Some(&tx),
            v15,
        )
        .unwrap();

    upgrade(&platform, &state, &tx);

    assert!(listed(&platform, unique, &tx).is_empty());
    assert_eq!(
        platform
            .drive
            .fetch_identity_id_by_unique_public_key_hash(
                unique,
                Some(&tx),
                PlatformVersion::latest()
            )
            .unwrap(),
        Some(holder.id().to_buffer())
    );
    assert_eq!(
        listed(&platform, owner_hash(&node(2)), &tx),
        [owner_id(&node(2))]
    );
    assert_eq!(
        listed(&platform, [SHARED_PAYOUT; 20], &tx),
        sorted(vec![owner_id(&mn), owner_id(&node(2))])
    );
}

#[test]
fn should_list_a_payout_set_after_the_upgrade_beside_the_one_before() {
    let (platform, state) = history(15);
    let tx = platform.drive.grove.start_transaction();
    upgrade(&platform, &state, &tx);
    let v = PlatformVersion::latest();
    let mut change = serde_json::from_str::<DMNStateDiff>("{}").unwrap();
    change.payout_address = Some(stored_payout_address([0xb7; 20]));
    let mut diff = operator_key_changes(&[]);
    diff.updated_mns.push((node(1).pro_tx_hash, change));
    platform
        .update_masternode_identities(
            diff,
            &Default::default(),
            &BlockInfo::default(),
            Some(&state),
            &tx,
            v,
        )
        .unwrap();
    assert_eq!(listed(&platform, [0xb7; 20], &tx), [owner_id(&node(1))]);
    assert!(listed(&platform, [SHARED_PAYOUT; 20], &tx).contains(&owner_id(&node(1))));
    assert_eq!(
        listed(&platform, owner_hash(&node(1)), &tx),
        [owner_id(&node(1))]
    );
}
