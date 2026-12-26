//! Fetches testnet's first blocks from peers that are slow, forgetful or lying.

use std::path::Path;
use std::sync::Arc;

use platform_consensus::proto::blocksync::{
    BlockRequest, BlockResponse, NoBlockResponse, StatusResponse,
};
use platform_consensus::proto::p2p::envelope::Sum;
use platform_consensus::{Block, Commit, PartSet, Time, SECOND};
use platform_consensus_node::{BlockSync, MemoryDatabase, Store, SyncState, SyncWire};
use platform_consensus_sim::corpus;
use platform_consensus_sim::world::genesis_params;

const FIXTURES: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures");

fn stored(blocks: usize) -> Store {
    let files = corpus::files(Path::new(FIXTURES)).expect("fixtures");
    let store = Store::new(Arc::new(MemoryDatabase::default()));
    for record in corpus::read(&files[0])
        .expect("records")
        .iter()
        .take(blocks)
    {
        let block = Block::decode(&record.block).expect("a block");
        let commit = Commit::decode(&record.commit).expect("a commit");
        let parts = PartSet::from_bytes(&record.block);
        store
            .save_block(&block, &parts, &commit, None)
            .expect("it saves");
    }
    store
}

#[derive(Default)]
struct Sent {
    /// The peer, the request ID, whether it is an answer, and the message.
    messages: Vec<(u64, String, bool, Sum)>,
    condemned: Vec<u64>,
    is_full: bool,
}

impl SyncWire for Sent {
    fn ask(&mut self, peer: u64, request_id: &str, message: Sum) -> bool {
        self.messages
            .push((peer, request_id.to_string(), false, message));
        true
    }

    fn answer(&mut self, peer: u64, request_id: &str, message: Sum) {
        self.messages
            .push((peer, request_id.to_string(), true, message));
    }

    fn has_room(&self, _: u64) -> bool {
        !self.is_full
    }

    fn condemn(&mut self, peer: u64, _: &str) {
        self.condemned.push(peer);
    }
}

const OWN: u64 = 1;
/// Long after every block.
const LATER: Time = Time(i64::MAX as i128);

/// Lets a node fetch from others until it is done. Gives the blocks it applied, the peers it
/// condemned and how it ended.
fn fetch(
    peers: &mut [BlockSync],
    mut change: impl FnMut(u64, &mut Sum) -> bool,
    is_good: impl Fn(&[u8]) -> bool,
) -> (Vec<i64>, Vec<u64>, SyncState) {
    let mut sync = BlockSync::new(stored(0), Some(1), 0);
    let (mut applied, mut condemned) = (Vec::new(), Vec::new());
    let mut wire = Sent::default();
    for number in 0..peers.len() as u64 {
        sync.peer_up(number, &mut wire).expect("no damage");
    }
    let mut now = 0;
    while sync.state(now, LATER) == SyncState::Behind {
        now += 100;
        sync.tick(now, &mut wire).expect("no damage");
        for (peer, id, is_answer, message) in std::mem::take(&mut wire.messages) {
            if is_answer || condemned.contains(&peer) {
                continue;
            }
            let mut answers = Sent::default();
            peers[peer as usize]
                .receive(OWN, Some(&id), None, message, &mut answers)
                .expect("no damage");
            for (_, id, _, mut answer) in answers.messages {
                if change(peer, &mut answer) {
                    sync.receive(peer, None, Some(&id), answer, &mut wire)
                        .expect("no damage");
                }
            }
        }
        while let Some(block) = sync.next_block() {
            if is_good(&block.block) {
                applied.push(block.height);
                sync.applied(&genesis_params(1), Time(0), now);
            } else {
                sync.refused("a bad block");
            }
        }
        for peer in std::mem::take(&mut wire.condemned) {
            sync.peer_down(peer);
            condemned.push(peer);
        }
    }
    (applied, condemned, sync.state(now, LATER))
}

fn serving(blocks: usize) -> BlockSync {
    let mut sync = BlockSync::new(stored(blocks), None, 0);
    sync.peer_up(OWN, &mut Sent::default()).expect("no damage");
    sync
}

#[test]
fn should_fetch_all_blocks_in_order() {
    let mut peers = [serving(12), serving(5)];
    let (applied, condemned, state) = fetch(&mut peers, |_, _| true, |_| true);
    assert_eq!(applied, (1..=12).collect::<Vec<_>>());
    assert_eq!((condemned, state), (Vec::new(), SyncState::CaughtUp));
}

#[test]
fn should_ask_others_when_a_peer_is_silent_or_lies() {
    let mut peers = [serving(12), serving(12), serving(12), serving(0)];
    let change = |peer, answer: &mut Sum| match (peer, answer) {
        // It has all blocks and gives none.
        (0, Sum::BlockResponse(_)) => false,
        (1, Sum::BlockResponse(BlockResponse { block, .. })) => {
            *block = b"nonsense".to_vec();
            true
        }
        // It claims blocks that it says it lacks when asked.
        (3, Sum::StatusResponse(StatusResponse { height, base, .. })) => {
            (*base, *height) = (1, 12);
            true
        }
        _ => true,
    };
    let (applied, condemned, state) =
        fetch(&mut peers, change, |block| Block::decode(block).is_ok());
    assert_eq!(applied, (1..=12).collect::<Vec<_>>());
    // The silent one is asked no more once others do better.
    assert!(condemned.iter().all(|peer| *peer == 1), "{condemned:?}");
    assert!(!condemned.is_empty());
    assert_eq!(state, SyncState::CaughtUp);
}

/// Three days behind the chain, with these many peers that claim many blocks.
fn far_behind(peers: u64) -> (BlockSync, Sent) {
    let mut sync = BlockSync::new(stored(0), None, 0);
    sync.begin(10, &genesis_params(1), Time(0), 0);
    let mut wire = Sent::default();
    for peer in 0..peers {
        sync.peer_up(peer, &mut wire).expect("no damage");
        claim(&mut sync, peer, 100_000);
    }
    wire.messages.clear();
    (sync, wire)
}

fn claim(sync: &mut BlockSync, peer: u64, height: i64) {
    let status = Sum::StatusResponse(StatusResponse {
        base: 1,
        height,
        witness_base: 0,
    });
    sync.receive(peer, None, None, status, &mut Sent::default())
        .expect("no damage");
}

#[test]
fn should_not_wait_for_a_peer_that_lacks_what_it_claims_again_and_again() {
    let (mut sync, mut wire) = far_behind(3);
    let mut applied = 0;
    for now in (20..=2_000).step_by(20) {
        sync.tick(now, &mut wire).expect("no damage");
        for (peer, id, _, message) in std::mem::take(&mut wire.messages) {
            let Sum::BlockRequest(BlockRequest { height }) = message else {
                continue;
            };
            let answer = match peer {
                0 => Sum::NoBlockResponse(NoBlockResponse { height }),
                _ => Sum::BlockResponse(BlockResponse {
                    block: vec![1; 100],
                    commit: Some(Default::default()),
                }),
            };
            sync.receive(peer, None, Some(&id), answer, &mut wire)
                .expect("no damage");
            if peer == 0 {
                claim(&mut sync, 0, 100_000);
            }
        }
        while sync.next_block().is_some() {
            sync.applied(&genesis_params(1), Time(0), now);
            applied += 1;
        }
    }
    // As many as the two others can have in work at a time.
    assert!(applied > 3_700, "{applied}");
}

#[test]
fn should_ask_another_peer_for_the_next_block_when_it_is_late() {
    let (mut sync, mut wire) = far_behind(3);
    let mut asked = Vec::new();
    for now in (0..6_000).step_by(100) {
        sync.tick(now, &mut wire).expect("no damage");
        for (peer, _, _, message) in std::mem::take(&mut wire.messages) {
            if matches!(message, Sum::BlockRequest(BlockRequest { height: 10 })) {
                asked.push((now, peer));
            }
        }
    }
    assert_eq!(asked, [(0, 0), (2_000, 1), (4_000, 2)]);
}

#[test]
fn should_not_believe_the_first_peer_that_there_are_no_more_blocks() {
    let (mut sync, _) = far_behind(0);
    let mut wire = Sent::default();
    sync.peer_up(0, &mut wire).expect("no damage");
    claim(&mut sync, 0, 1);
    assert_eq!(sync.state(100, LATER), SyncState::Behind);
    assert_eq!(sync.state(10_000, LATER), SyncState::CaughtUp);
    sync.peer_up(1, &mut wire).expect("no damage");
    claim(&mut sync, 1, 1_000);
    assert_eq!(sync.state(10_000, LATER), SyncState::Behind);
    // Nor later on, when all others are gone.
    let request = requests(&mut sync, &mut wire, 20_000).remove(0);
    give(&mut sync, &request);
    sync.next_block().expect("a block");
    sync.applied(&genesis_params(1), Time(0), 20_000);
    sync.peer_down(1);
    assert_eq!(sync.state(20_001, LATER), SyncState::Behind);
}

/// A node that looks for the order of the last completed block wants another one with each block.
#[test]
fn should_ask_a_peer_again_however_often_it_wants_a_later_block() {
    for stops in [false, true] {
        let (mut sync, mut wire) = far_behind(2);
        for number in 0..100 {
            let now = 450 * (number + 1);
            if stops {
                sync.stop();
            }
            let next = 10 + 100 * number;
            sync.begin(next, &genesis_params(1), Time(0), now);
            // Nobody answers before that.
            let asked = requests(&mut sync, &mut wire, now);
            assert!(asked.iter().any(|(_, _, height)| *height == next));
        }
    }
}

/// One that tells first what it has, and then says nothing, must not cost a validator its turn.
#[test]
fn should_ask_another_peer_soon_when_it_is_in_a_hurry() {
    for (is_hurried, expected) in [(false, vec![]), (true, vec![10, 11, 12])] {
        let mut sync = BlockSync::new(stored(0), None, 0);
        if is_hurried {
            sync = sync.in_a_hurry();
        }
        sync.begin(10, &genesis_params(1), Time(0), 0);
        let mut wire = Sent::default();
        for peer in 0..2 {
            sync.peer_up(peer, &mut wire).expect("no damage");
        }
        claim(&mut sync, 0, 12);
        assert_eq!(requests(&mut sync, &mut wire, 1).len(), 3);
        claim(&mut sync, 1, 12);
        assert!(requests(&mut sync, &mut wire, 200).is_empty());
        let asked = requests(&mut sync, &mut wire, 400);
        assert!(asked.iter().all(|(peer, _, _)| *peer == 1));
        let heights: Vec<i64> = asked.iter().map(|(_, _, height)| *height).collect();
        assert_eq!(heights, expected);
    }
}

#[test]
fn should_go_on_with_what_is_on_its_way_when_it_wants_a_later_block() {
    let (mut sync, mut wire) = far_behind(1);
    let asked = requests(&mut sync, &mut wire, 1);
    give(&mut sync, &asked[2]);
    sync.begin(12, &genesis_params(1), Time(0), 2);
    let again = requests(&mut sync, &mut wire, 3);
    assert!(again
        .iter()
        .all(|(_, _, height)| asked.iter().all(|(_, _, first)| first != height)));
    // This one is of no use any more.
    give(&mut sync, &asked[0]);
    assert_eq!(sync.next_block().expect("a block").height, 12);
    sync.begin(13, &genesis_params(1), Time(0), 4);
    assert_eq!(sync.next_block(), None);
    give(&mut sync, &asked[3]);
    assert_eq!(sync.next_block().expect("a block").height, 13);
}

/// Has a node ask, and gives what it asked for: the peer, the request and the height.
fn requests(sync: &mut BlockSync, wire: &mut Sent, now: i64) -> Vec<(u64, String, i64)> {
    sync.tick(now, wire).expect("no damage");
    let asked = std::mem::take(&mut wire.messages).into_iter();
    let asked = asked.filter_map(|(peer, id, _, message)| match message {
        Sum::BlockRequest(BlockRequest { height }) => Some((peer, id, height)),
        _ => None,
    });
    asked.collect()
}

fn give(sync: &mut BlockSync, (peer, id, _): &(u64, String, i64)) {
    let answer = Sum::BlockResponse(BlockResponse {
        block: vec![1; 100],
        commit: Some(Default::default()),
    });
    sync.receive(*peer, None, Some(id), answer, &mut Sent::default())
        .expect("no damage");
}

#[test]
fn should_drop_everything_from_a_peer_that_gave_a_bad_block() {
    let (mut sync, mut wire) = far_behind(1);
    for request in requests(&mut sync, &mut wire, 1) {
        give(&mut sync, &request);
    }
    assert!(sync.commits_after(0).1.len() > 10);
    sync.next_block().expect("a block");
    sync.refused("a bad block");
    assert_eq!(sync.commits_after(0).1.len(), 0);
}

#[test]
fn should_ask_peers_that_gave_good_blocks_first() {
    let (mut sync, mut wire) = far_behind(1);
    let first = requests(&mut sync, &mut wire, 1);
    give(&mut sync, &first[0]);
    sync.next_block().expect("a block");
    sync.applied(&genesis_params(1), Time(0), 2);
    // One that nobody knows has nothing to do, and is asked only for what is left.
    sync.peer_up(7, &mut wire).expect("no damage");
    claim(&mut sync, 7, 100_000);
    for request in &first[1..] {
        give(&mut sync, request);
    }
    while sync.next_block().is_some() {
        sync.applied(&genesis_params(1), Time(0), 3);
    }
    let next = requests(&mut sync, &mut wire, 4);
    assert_eq!(next[0].0, 0, "{next:?}");
}

#[test]
fn should_not_keep_a_block_that_comes_twice() {
    let (mut sync, mut wire) = far_behind(2);
    let first = requests(&mut sync, &mut wire, 1).remove(0);
    let again = requests(&mut sync, &mut wire, 2_001).remove(0);
    assert_eq!((first.2, again.2), (10, 10));
    give(&mut sync, &first);
    sync.next_block().expect("a block");
    give(&mut sync, &again);
    sync.applied(&genesis_params(1), Time(0), 2_002);
    assert_eq!(sync.commits_after(0).1.len(), 0);
}

#[test]
fn should_not_believe_that_far_more_is_decided_when_the_last_block_is_young() {
    let claims = |time, height| at_ten(time, (1, height)).0.decided(LATER);
    assert_eq!(claims(LATER, 1 << 50), None);
    assert_eq!(claims(LATER, 12), Some(12));
    assert_eq!(claims(Time(0), 1000), Some(1000));
}

#[test]
fn should_refuse_a_commit_that_is_far_too_large() {
    let (mut sync, mut wire) = far_behind(1);
    sync.tick(1, &mut wire).expect("no damage");
    let (peer, id, ..) = wire.messages.pop().expect("a request");
    let answer = Sum::BlockResponse(BlockResponse {
        block: vec![1],
        commit: Some(platform_consensus::proto::types::Commit {
            quorum_hash: vec![0; 2 << 20],
            ..Default::default()
        }),
    });
    sync.receive(peer, None, Some(&id), answer, &mut wire)
        .expect("no damage");
    assert_eq!(wire.condemned, [peer]);
    assert_eq!(sync.commits_after(0).1.len(), 0);
}

#[test]
fn should_give_up_when_nobody_has_the_next_block() {
    let mut peers = [serving(12)];
    let change = |_, answer: &mut Sum| {
        if let Sum::StatusResponse(status) = answer {
            // The first blocks are pruned.
            status.base = 4;
        }
        true
    };
    let (applied, _, state) = fetch(&mut peers, change, |_| true);
    assert_eq!((applied, state), (Vec::new(), SyncState::Stalled));
}

/// A node that fetches the tenth block, whose last one has this time, from a peer with these
/// blocks.
fn at_ten(time: Time, (base, height): (i64, i64)) -> (BlockSync, Sent) {
    let mut sync = BlockSync::new(stored(0), None, 0);
    sync.begin(10, &genesis_params(3), time, 0);
    let mut wire = Sent::default();
    sync.peer_up(OWN, &mut wire).expect("no damage");
    let status = Sum::StatusResponse(StatusResponse {
        base,
        height,
        witness_base: 0,
    });
    sync.receive(OWN, None, None, status, &mut wire)
        .expect("no damage");
    (sync, wire)
}

#[test]
fn should_take_part_at_the_tip_without_a_block_that_peers_only_claim() {
    let after = |seconds: i64| Time(LATER.0 + i128::from(seconds * SECOND));
    // The chain goes on without this node, and the next block does not come.
    let (mut sync, _) = at_ten(LATER, (1, 1000));
    assert_eq!(sync.state(119_000, after(119)), SyncState::Behind);
    assert_eq!(sync.state(121_000, after(121)), SyncState::AtTip);

    // Far back a node keeps asking for a block that somebody has.
    let (mut sync, _) = at_ten(Time(0), (1, 1000));
    assert_eq!(sync.state(3_600_000, after(3600)), SyncState::Behind);
    let (mut sync, _) = at_ten(Time(0), (1, 15));
    assert_eq!(sync.state(599_000, after(599)), SyncState::Behind);
    assert_eq!(sync.state(601_000, after(601)), SyncState::Stalled);
}

#[test]
fn should_leave_missing_witnesses_to_peers_that_take_part_only_at_the_tip() {
    for (time, expected) in [(LATER, SyncState::CaughtUp), (Time(0), SyncState::Behind)] {
        let (mut sync, mut wire) = at_ten(time, (1, 10));
        sync.tick(1, &mut wire).expect("no damage");
        let asked = wire.messages.drain(..).find_map(|(_, id, _, message)| {
            matches!(message, Sum::BlockRequest(BlockRequest { height: 10 })).then_some(id)
        });
        let answer = Sum::BlockResponse(BlockResponse {
            block: b"a block".to_vec(),
            commit: Some(Default::default()),
        });
        let id = asked.expect("a request");
        sync.receive(OWN, None, Some(&id), answer, &mut wire)
            .expect("no damage");
        assert_eq!(sync.next_block().expect("the block").height, 10);
        sync.needs_witnesses(false);
        assert_eq!(sync.state(2, LATER), expected);
    }
}

#[test]
fn should_hold_no_more_blocks_than_fit() {
    const LARGE: usize = 100 << 20;
    let mut sync = BlockSync::new(stored(0), Some(1), 0);
    let mut wire = Sent::default();
    sync.peer_up(OWN, &mut wire).expect("no damage");
    let status = StatusResponse {
        base: 1,
        height: 1000,
        witness_base: 0,
    };
    sync.receive(OWN, None, None, Sum::StatusResponse(status), &mut wire)
        .expect("no damage");
    let mut given = Vec::new();
    for now in 1..20 {
        wire.messages.clear();
        sync.tick(now, &mut wire).expect("no damage");
        for (peer, id, _, message) in std::mem::take(&mut wire.messages) {
            let Sum::BlockRequest(BlockRequest { height }) = message else {
                continue;
            };
            // The next block never comes.
            if height == 1 {
                continue;
            }
            given.push(height);
            let answer = Sum::BlockResponse(BlockResponse {
                block: vec![0; LARGE],
                commit: Some(Default::default()),
            });
            sync.receive(peer, None, Some(&id), answer, &mut wire)
                .expect("no damage");
        }
    }
    // The first requests go out before any size is known. Only two of the answers fit, and then
    // there are no more requests.
    let first = given.len();
    assert!(first <= 20, "{first} blocks were asked for");
}

#[test]
fn should_serve_requests_as_there_is_room() {
    let mut sync = serving(12);
    let mut wire = Sent {
        is_full: true,
        ..Sent::default()
    };
    for height in 1..=12 {
        let request = Sum::BlockRequest(BlockRequest { height });
        sync.receive(OWN, Some(&height.to_string()), None, request, &mut wire)
            .expect("no damage");
    }
    assert!(wire.messages.is_empty());
    wire.is_full = false;
    sync.tick(0, &mut wire).expect("no damage");
    let answers = wire
        .messages
        .iter()
        .filter(|(_, _, is_answer, _)| *is_answer);
    let ids: Vec<_> = answers.map(|(_, id, _, _)| id.as_str()).collect();
    let expected: Vec<_> = (1..=12).map(|height| height.to_string()).collect();
    assert_eq!(ids, expected);
}
