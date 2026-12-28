use super::fixtures::*;
use super::*;
use crate::changeset::{IncomingCreditEntry, IncomingCreditGap};
use dash_sdk::dpp::state_transition::identity_top_up_from_shielded_pool_transition::v0::IdentityTopUpFromShieldedPoolTransitionV0;
use dash_sdk::dpp::state_transition::identity_top_up_from_shielded_pool_transition::IdentityTopUpFromShieldedPoolTransition;
use dash_sdk::dpp::state_transition::identity_topup_from_addresses_transition::v0::IdentityTopUpFromAddressesTransitionV0;
use dash_sdk::dpp::state_transition::identity_topup_from_addresses_transition::IdentityTopUpFromAddressesTransition;
use dash_sdk::dpp::state_transition::identity_topup_transition::v0::IdentityTopUpTransitionV0;
use dash_sdk::dpp::state_transition::identity_topup_transition::IdentityTopUpTransition;
use dash_sdk::dpp::state_transition::StateTransition;
use std::time::Duration;

// ---- rows and errors ----

#[test]
fn should_record_a_credit_transfer_with_its_sender_and_exact_amount() {
    let watched = watched(&[(7, &[G1])]);
    let rows = on_match(&watched, &event(credit_transfer(id(1), id(7))));
    assert_eq!(
        rows.get(&G1),
        Some(&IncomingCreditEntry {
            identity_id: id(7),
            state_transition_hash: [4; 32],
            block_height: 150_000,
            block_time_ms: 1_700_000_000_000,
            sender: id(1),
            amount: Some(25_000),
        })
    );
    assert!(
        on_match(&watched, &event(credit_transfer(id(7), id(8)))).is_empty(),
        "a transfer the watched identity makes"
    );
}

/// No kind of top-up has a row, whatever it credits a watched identity.
#[test]
fn should_record_nothing_for_any_top_up() {
    let watched = watched(&[(7, &[G1])]);
    for state_transition in [
        StateTransition::IdentityTopUp(IdentityTopUpTransition::V0(IdentityTopUpTransitionV0 {
            identity_id: id(7),
            ..Default::default()
        })),
        StateTransition::IdentityTopUpFromAddresses(IdentityTopUpFromAddressesTransition::V0(
            IdentityTopUpFromAddressesTransitionV0 {
                identity_id: id(7),
                ..Default::default()
            },
        )),
        StateTransition::IdentityTopUpFromShieldedPool(
            IdentityTopUpFromShieldedPoolTransition::V0(
                IdentityTopUpFromShieldedPoolTransitionV0 {
                    identity_id: id(7),
                    actions: vec![],
                    top_up_amount: 1_000,
                    anchor: [0; 32],
                    proof: vec![],
                    binding_signature: [0; 64],
                },
            ),
        ),
    ] {
        let name = state_transition.name();
        assert!(
            on_match(&watched, &event(state_transition)).is_empty(),
            "{name}"
        );
    }
}

/// A block whose protocol version this build does not know may credit another way: the row has
/// no amount.
#[test]
fn should_record_no_amount_under_a_protocol_version_it_does_not_know() {
    let watched = watched(&[(7, &[G1])]);
    let mut unknown = event(credit_transfer(id(1), id(7)));
    unknown.protocol_version = PlatformVersion::latest().protocol_version + 1;
    let rows = on_match(&watched, &unknown);
    assert_eq!(rows.get(&G1).map(|row| row.amount), Some(None));
}

// ---- the machine ----

/// A transfer to 7, hash `hash`, in the block at `height`.
fn transfer_at(hash: u8, height: u64) -> Event<Gen> {
    Event::Match(Box::new(StateTransitionEvent {
        state_transition_hash: [hash; 32],
        block_height: height,
        ..event(credit_transfer(id(1), id(7)))
    }))
}

/// A node that sends a proved transfer again makes no write, before it is stored, after, and
/// once the resume height has passed it; so it cannot make raises come faster than their
/// interval.
#[test]
fn should_write_a_repeated_transfer_once() {
    let now = Instant::now();
    let mut machine = streaming(10, now);
    machine.on(transfer_at(4, 40), now);
    machine.on(transfer_at(4, 40), now);
    assert_eq!(machine.queued(&G1).len(), 1);
    answer(&mut machine, G1, true, now);
    assert!(stores(&machine.on(transfer_at(4, 40), now)).is_empty());

    let raise = stores(&machine.on(Event::Checkpoint(50), now));
    assert_eq!(raise.len(), 1);
    answer(&mut machine, G1, true, now);
    for height in [51, 52] {
        assert!(stores(&machine.on(transfer_at(4, 40), now)).is_empty());
        assert!(
            stores(&machine.on(Event::Checkpoint(height), now)).is_empty(),
            "the raise waits its interval"
        );
    }
    // Another transfer is written.
    assert_eq!(stores(&machine.on(transfer_at(5, 60), now)).len(), 1);
}

/// A transfer first sent below the resume height is written: the node that scanned its block
/// left it out, or it lies in a gap.
#[test]
fn should_write_a_transfer_first_sent_below_the_resume_height() {
    let now = Instant::now();
    let mut machine = streaming(100, now);
    assert_eq!(stores(&machine.on(transfer_at(4, 40), now)).len(), 1);
}

/// Another identity's lower start replays blocks inside this one's gap: what is served there
/// is written, once.
#[test]
fn should_write_a_transfer_served_inside_a_gap() {
    let now = Instant::now();
    let mut machine = Machine::new(host(&[(1, 8, 10)]));
    machine.on(start(&[(7, &[G1]), (8, &[G1])]), now);
    let placed = stores(&machine.on(Event::Tip(Some(100_001)), now));
    assert_eq!(placed[0].1.gaps[0].to_height, 100_001 - REPLAY_BLOCKS);
    answer(&mut machine, G1, true, now);
    machine.on(Event::Restart, now);
    machine.on(
        Event::Opened {
            from: Some(10),
            result: Ok(()),
        },
        now,
    );
    assert_eq!(stores(&machine.on(transfer_at(4, 40), now)).len(), 1);
    answer(&mut machine, G1, true, now);
    assert!(stores(&machine.on(transfer_at(4, 40), now)).is_empty());
}

/// A row the store left out as the wallets' own was not written: sent again it is asked about
/// again, and it does not count as a row for the raise interval.
#[test]
fn should_not_remember_a_row_left_out_as_the_wallets_own() {
    let now = Instant::now();
    let mut machine = streaming(10, now);
    machine.on(Event::Checkpoint(20), now);
    answer(&mut machine, G1, true, now);
    for height in [21, 22] {
        let row = stores(&machine.on(transfer_at(4, 40), now));
        assert_eq!(row.len(), 1);
        let seq = machine.head_seq(&G1).expect("the row");
        machine.on(
            Event::Stored {
                generation: G1,
                seq,
                durable: true,
                absent: Vec::new(),
                own: vec![row[0].1.entries[0].key()],
            },
            now,
        );
        assert!(stores(&machine.on(Event::Checkpoint(height), now)).is_empty());
    }
}
/// A row delivered again while it still waits to be stored is queued once; another row is
/// queued behind it.
#[test]
fn should_queue_a_row_delivered_again_once() {
    let now = Instant::now();
    let mut machine = streaming(10, now);
    let first = || Event::Match(Box::new(event(credit_transfer(id(1), id(7)))));
    machine.on(first(), now);
    machine.on(first(), now);
    assert_eq!(machine.queued(&G1).len(), 1);
    machine.on(
        Event::Match(Box::new(StateTransitionEvent {
            state_transition_hash: [5; 32],
            ..event(credit_transfer(id(2), id(7)))
        })),
        now,
    );
    assert_eq!(machine.queued(&G1).len(), 2);
}

/// The opening checkpoint, below the start, does not reset the wait.
#[test]
fn should_not_take_the_opening_checkpoint_for_progress() {
    let now = Instant::now();
    let mut machine = streaming(100, now);
    let first = machine.on(ended(100, Failure::Other), now);
    assert_eq!(waits(&first), [FIRST_BACKOFF]);

    machine.on(Event::Restart, now);
    machine.on(
        Event::Opened {
            from: Some(100),
            result: Ok(()),
        },
        now,
    );
    assert!(machine.on(Event::Checkpoint(99), now).is_empty());
    let second = machine.on(ended(100, Failure::Other), now);
    assert_eq!(waits(&second), [FIRST_BACKOFF * 2], "the wait still grows");

    machine.on(Event::Restart, now);
    machine.on(
        Event::Opened {
            from: Some(100),
            result: Ok(()),
        },
        now,
    );
    machine.on(Event::Checkpoint(100), now);
    let third = machine.on(ended(100, Failure::Other), now);
    assert_eq!(
        waits(&third),
        [FIRST_BACKOFF],
        "progress starts the wait over"
    );
}

/// An end or an open answer for another start than the open one is not counted.
#[test]
fn should_ignore_answers_for_a_start_that_is_not_open() {
    let now = Instant::now();
    let mut machine = streaming(100, now);
    assert!(machine.on(ended(50, Failure::BehindWindow), now).is_empty());
    assert!(machine
        .on(
            Event::Opened {
                from: Some(50),
                result: Err(Failure::BehindWindow),
            },
            now,
        )
        .is_empty());
}

/// A row whose store is not durable waits in its generation's queue; the stream stays open,
/// nothing is a strike, and only that generation's raises wait.
#[test]
fn should_keep_streaming_while_a_generation_retries_its_rows() {
    let now = Instant::now();
    let mut machine = Machine::new(host(&[(1, 7, 10), (2, 8, 10)]));
    machine.on(start(&[(7, &[G1]), (8, &[G2])]), now);
    machine.on(
        Event::Opened {
            from: Some(10),
            result: Ok(()),
        },
        now,
    );
    let rows = machine.on(
        Event::Match(Box::new(event(credit_transfer(id(1), id(7))))),
        now,
    );
    assert_eq!(stores(&rows).len(), 1);
    let failed = answer(&mut machine, G1, false, now);
    assert!(failed.is_empty(), "no close, no strike: {failed:?}");
    assert_eq!(machine.next_due(), Some(now + FIRST_BACKOFF));

    let checkpoint = machine.on(Event::Checkpoint(50), now);
    let raised: Vec<Gen> = stores(&checkpoint).into_iter().map(|(g, _)| g).collect();
    assert_eq!(raised, [G2], "G1 has a row waiting");

    let retry = stores(&machine.on(Event::Due, now + FIRST_BACKOFF));
    assert_eq!(retry.len(), 1);
    assert_eq!((retry[0].0, retry[0].1.entries.len()), (G1, 1));
}

/// A generation's writes are stored in the order they were made, the first retried until it
/// is durable; a waiting placement leaves only that generation out, and its retry is the
/// placement as it was made.
#[test]
fn should_store_a_generations_writes_in_order() {
    let now = Instant::now();
    let mut machine = Machine::new(host(&[]));
    let started = machine.on(start(&[(7, &[G1]), (8, &[G2])]), now);
    assert_eq!(started.last(), Some(&Action::ReadTip));
    let tip = machine.on(Event::Tip(Some(100_001)), now);
    let placements = stores(&tip);
    assert_eq!(placements.len(), 2);
    assert_eq!(restarts(&tip), 0, "the round restarts once it is answered");
    let window = 100_001 - REPLAY_BLOCKS;

    assert_eq!(restarts(&answer(&mut machine, G1, true, now)), 0);
    assert_eq!(restarts(&answer(&mut machine, G2, false, now)), 1);
    let opened = machine.on(Event::Restart, now);
    assert_eq!(
        opened.last(),
        Some(&Action::Open {
            from: Some(window),
            identities: vec![id(7)],
        })
    );
    assert_eq!(
        machine.queued(&G2),
        vec![Write::Placement(placements[1].1.clone())]
    );
    let retry = stores(&machine.on(Event::Due, now + FIRST_BACKOFF));
    assert_eq!(retry, vec![(G2, placements[1].1.clone())], "as it was made");
    assert_eq!(machine.held(&G2, &id(8)), None);
    let rejoin = answer(&mut machine, G2, true, now + FIRST_BACKOFF);
    assert_eq!(restarts(&rejoin), 1);
    assert_eq!(machine.held(&G2, &id(8)), Some(window));
}

/// Several generations that can stream again restart the subscription once.
#[test]
fn should_restart_once_when_several_generations_can_stream_again() {
    let now = Instant::now();
    let mut machine = Machine::new(host(&[]));
    machine.on(start(&[(7, &[G1]), (8, &[G2])]), now);
    machine.on(Event::Tip(Some(100_001)), now);
    let mut round = answer(&mut machine, G1, false, now);
    round.extend(answer(&mut machine, G2, false, now));
    assert_eq!(restarts(&round), 1, "one restart for the round");
    machine.on(Event::Restart, now);
    let later = now + FIRST_BACKOFF;
    let mut actions = machine.on(Event::Due, later);
    assert_eq!(stores(&actions).len(), 2);
    actions.extend(answer(&mut machine, G1, true, later));
    actions.extend(answer(&mut machine, G2, true, later));
    assert_eq!(restarts(&actions), 1);
}

/// Turning the watch off drops every queue, the strikes and the last placement.
#[test]
fn should_drop_every_queue_when_turned_off() {
    let now = Instant::now();
    let mut machine = Machine::new(host(&[]));
    machine.on(start(&[(7, &[G1])]), now);
    machine.on(Event::Tip(Some(100_001)), now);
    assert_eq!(machine.queued(&G1).len(), 1);
    machine.on(Event::Disabled, now);
    assert!(machine.queued(&G1).is_empty());
    assert_eq!(machine.next_due(), None);
    // On again: the placement is made afresh.
    let again = machine.on(start(&[(7, &[G1])]), now);
    assert_eq!(again.last(), Some(&Action::ReadTip));
}

/// A generation removed and a new one registered under the same wallet id starts fresh, from
/// the host's heights for the id.
#[test]
fn should_start_a_new_generation_fresh_from_the_hosts_heights() {
    let now = Instant::now();
    let host_heights = host(&[(1, 7, 100)]);
    let mut machine = Machine::new(Arc::clone(&host_heights));
    machine.on(start(&[(7, &[G1])]), now);
    machine.on(
        Event::Opened {
            from: Some(100),
            result: Ok(()),
        },
        now,
    );
    machine.on(Event::Checkpoint(200), now);
    assert!(machine.held(&G1, &id(7)).is_some());

    // Removed, then registered again with the host keeping 120 for it.
    machine.on(start(&[]), now);
    assert_eq!(machine.held(&G1, &id(7)), None);
    let renewed = Gen(1, 1);
    host_heights
        .lock()
        .unwrap()
        .insert(renewed, BTreeMap::from([(id(7), 120)]));
    let opened = machine.on(start(&[(7, &[renewed])]), now);
    assert_eq!(opens(&opened), [Some(120)]);
    // Nothing of the old generation's scanned checkpoint: a gap starts at its own height.
    machine.on(
        Event::Opened {
            from: Some(120),
            result: Err(Failure::BehindWindow),
        },
        now,
    );
    let placed = stores(&machine.on(Event::Tip(Some(100_001)), now));
    assert_eq!(placed[0].1.gaps[0].from_height, Some(120));
}

/// A raise is stamped when it is tried, and nothing is stored when there is nothing to raise.
#[test]
fn should_stamp_raises_and_skip_empty_ones() {
    let now = Instant::now();
    let mut machine = streaming(10, now);
    assert_eq!(stores(&machine.on(Event::Checkpoint(20), now)).len(), 1);
    answer(&mut machine, G1, false, now);
    machine.on(Event::Due, now + FIRST_BACKOFF);
    answer(&mut machine, G1, true, now + FIRST_BACKOFF);
    assert_eq!(machine.held(&G1, &id(7)), Some(21));
    let soon = now + Duration::from_secs(10);
    assert!(stores(&machine.on(Event::Checkpoint(30), soon)).is_empty());
    let later = now + RAISE_INTERVAL;
    assert_eq!(stores(&machine.on(Event::Checkpoint(30), later)).len(), 1);
    answer(&mut machine, G1, true, later);
    let much_later = later + RAISE_INTERVAL;
    assert!(
        stores(&machine.on(Event::Checkpoint(30), much_later)).is_empty(),
        "nothing to raise"
    );
}

/// A gap starts past the rows already durable, not at the durable height a raise lags.
#[test]
fn should_start_a_gap_past_the_scanned_checkpoint() {
    let now = Instant::now();
    let mut machine = streaming(100, now);
    machine.on(Event::Checkpoint(200), now);
    answer(&mut machine, G1, false, now);
    machine.on(ended(100, Failure::BehindWindow), now);
    machine.on(Event::Tip(Some(100_001)), now);
    let queued = machine.queued(&G1);
    let Some(Write::Placement(placement)) = queued.last() else {
        panic!("a placement behind the raise: {queued:?}");
    };
    assert_eq!(
        placement.gaps,
        vec![IncomingCreditGap {
            identity_id: id(7),
            from_height: Some(201),
            to_height: 100_001 - REPLAY_BLOCKS,
        }]
    );
}

#[test]
fn should_start_new_identities_at_the_window_without_a_gap_on_a_young_chain() {
    let now = Instant::now();
    let mut machine = Machine::new(host(&[]));
    machine.on(start(&[(7, &[G1])]), now);
    let placed = stores(&machine.on(Event::Tip(Some(100_001)), now));
    assert_eq!(
        placed[0].1.gaps,
        vec![IncomingCreditGap {
            identity_id: id(7),
            from_height: None,
            to_height: 100_001 - REPLAY_BLOCKS,
        }]
    );
    let mut machine = Machine::new(host(&[]));
    machine.on(start(&[(7, &[G1])]), now);
    let young = stores(&machine.on(Event::Tip(Some(10)), now));
    assert!(young[0].1.gaps.is_empty());
}

/// A generation with too many writes waiting is left out of the subscription.
#[test]
fn should_leave_out_a_generation_whose_queue_is_full() {
    let now = Instant::now();
    let mut machine = streaming(10, now);
    let mut restart = 0;
    for n in 0..=MAX_QUEUED_WRITES {
        let mut row = event(credit_transfer(id(1), id(7)));
        row.state_transition_hash[..8].copy_from_slice(&(n as u64).to_be_bytes());
        restart += restarts(&machine.on(Event::Match(Box::new(row)), now));
    }
    assert_eq!(restart, 1);
    let actions = machine.on(Event::Restart, now);
    assert_eq!(waits(&actions).len(), 1, "nothing left to stream");
}

/// A generation left out for a full queue comes back only once the queue is down to
/// [`RESUME_QUEUED_WRITES`], not at the first store under the cap.
#[test]
fn should_stream_again_a_full_generation_only_after_its_queue_drained() {
    let now = Instant::now();
    let mut machine = streaming(10, now);
    for n in 0..=MAX_QUEUED_WRITES {
        let mut row = event(credit_transfer(id(1), id(7)));
        row.state_transition_hash[..8].copy_from_slice(&(n as u64).to_be_bytes());
        machine.on(Event::Match(Box::new(row)), now);
    }
    machine.on(Event::Restart, now);
    let mut restarted_at = Vec::new();
    while !machine.queued(&G1).is_empty() {
        let actions = answer(&mut machine, G1, true, now);
        if restarts(&actions) > 0 {
            restarted_at.push(machine.queued(&G1).len());
        }
    }
    assert_eq!(restarted_at, vec![RESUME_QUEUED_WRITES]);
}

/// A store the driver dropped (a wait that ended, a start over) is armed again: the first
/// write of a queue always has a store on its way or a retry time.
#[test]
fn should_arm_again_a_store_the_driver_dropped() {
    let now = Instant::now();
    let mut machine = streaming(10, now);
    let row = machine.on(
        Event::Match(Box::new(event(credit_transfer(id(1), id(7))))),
        now,
    );
    assert_eq!(stores(&row).len(), 1);
    // Dropped unanswered; the next read of the wallets arms it again.
    let again = machine.on(start(&[(7, &[G1])]), now);
    assert_eq!(stores(&again).len(), 1);
    assert_eq!(stores(&again)[0].1.entries, stores(&row)[0].1.entries);
    answer(&mut machine, G1, true, now);
    assert!(machine.queued(&G1).is_empty());
}

/// An identity its generation no longer holds is forgotten with its heights, scanned
/// checkpoint and queued writes; held again, it is new.
#[test]
fn should_forget_an_identity_its_generation_no_longer_holds() {
    let now = Instant::now();
    let mut machine = Machine::new(host(&[(1, 7, 100), (1, 8, 100)]));
    machine.on(start(&[(7, &[G1]), (8, &[G1])]), now);
    machine.on(
        Event::Opened {
            from: Some(100),
            result: Ok(()),
        },
        now,
    );
    let row = machine.on(
        Event::Match(Box::new(event(credit_transfer(id(1), id(8))))),
        now,
    );
    assert_eq!(stores(&row).len(), 1);
    answer(&mut machine, G1, false, now);

    machine.on(start(&[(7, &[G1])]), now);
    assert_eq!(machine.held(&G1, &id(8)), None);
    assert_eq!(machine.held(&G1, &id(7)), Some(100));
    let queued = machine.queued(&G1);
    let rows_left: usize = queued
        .iter()
        .map(|write| match write {
            Write::Rows(changeset) | Write::Raise(changeset) | Write::Placement(changeset) => {
                changeset.entries.len()
            }
        })
        .sum();
    assert_eq!(rows_left, 0, "{queued:?}");

    let again = machine.on(start(&[(7, &[G1]), (8, &[G1])]), now);
    assert!(
        again.contains(&Action::ReadTip),
        "identity 8 needs a start again"
    );
}

/// Turning the watch off starts the wait over.
#[test]
fn should_start_the_wait_over_when_turned_off() {
    let now = Instant::now();
    let mut machine = streaming(100, now);
    machine.on(ended(100, Failure::Other), now);
    reopen_and_end(&mut machine, 100, Failure::Other, now);
    machine.on(Event::Disabled, now);
    machine.on(start(&[(7, &[G1])]), now);
    machine.on(
        Event::Opened {
            from: Some(100),
            result: Ok(()),
        },
        now,
    );
    let waited = machine.on(ended(100, Failure::Other), now);
    assert_eq!(waits(&waited), [FIRST_BACKOFF]);
}

/// A store's answer naming `identity` absent from `generation`, to a write that is not the
/// first any more: only the identity's state goes.
fn found_absent(generation: Gen, identity: u8) -> Event<Gen> {
    Event::Stored {
        generation,
        seq: u64::MAX,
        durable: false,
        absent: vec![id(identity)],
        own: Vec::new(),
    }
}

fn forget(identity: u8) -> Event<Gen> {
    found_absent(G1, identity)
}

/// An identity a store found absent is forgotten at once, while streaming or waiting: its
/// heights go, its emptied first write goes with its store, and a late answer to that store
/// restores nothing.
#[test]
fn should_forget_an_identity_a_store_found_absent_whatever_the_watch_is_doing() {
    let now = Instant::now();
    // Streaming, with a row for 7 on its way.
    let mut machine = streaming(100, now);
    let row = machine.on(
        Event::Match(Box::new(event(credit_transfer(id(1), id(7))))),
        now,
    );
    let seq = machine.head_seq(&G1).expect("the row");
    assert_eq!(stores(&row).len(), 1);
    let forgot = machine.on(forget(7), now);
    assert_eq!(restarts(&forgot), 1, "7 leaves the subscription");
    assert!(
        machine.queued(&G1).is_empty(),
        "the emptied first write went"
    );
    assert_eq!(machine.held(&G1, &id(7)), None);
    machine.on(
        Event::Stored {
            generation: G1,
            seq,
            durable: true,
            absent: Vec::new(),
            own: Vec::new(),
        },
        now,
    );
    assert_eq!(
        machine.held(&G1, &id(7)),
        None,
        "a late answer restores nothing"
    );

    // Waiting.
    let mut machine = streaming(100, now);
    machine.on(ended(100, Failure::Other), now);
    machine.on(forget(7), now);
    assert_eq!(machine.held(&G1, &id(7)), None);
}

/// A read of the wallets that finds an identity under another incarnation (removed and added
/// again, by any path, while streaming, waiting or turned off) drops its heights, scanned
/// checkpoint and queued parts: it starts at the window with a gap, as a new one does.
#[test]
fn should_take_an_identity_held_under_another_incarnation_as_new() {
    let now = Instant::now();
    for turned_off in [false, true] {
        let mut machine = streaming(100, now);
        machine.on(
            Event::Match(Box::new(event(credit_transfer(id(1), id(7))))),
            now,
        );
        assert!(!machine.queued(&G1).is_empty());
        if turned_off {
            machine.on(Event::Disabled, now);
        } else {
            machine.on(ended(100, Failure::Other), now);
        }
        let again = machine.on(start_incarnated(&[(7, &[G1])], &[(7, 1)]), now);
        assert_eq!(machine.held(&G1, &id(7)), None, "turned off: {turned_off}");
        assert!(machine.queued(&G1).is_empty(), "turned off: {turned_off}");
        assert!(again.contains(&Action::ReadTip), "7 needs a start");
        assert_eq!(machine.incarnations(&G1).get(&id(7)), Some(&1));
        let placed = machine.on(Event::Tip(Some(100_001)), now);
        let Some(Action::Store { changeset, .. }) = placed
            .iter()
            .find(|action| matches!(action, Action::Store { .. }))
        else {
            panic!("a placement for 7");
        };
        assert_eq!(changeset.gaps.len(), 1, "a gap before the window");
    }
}

/// The host's heights are the first incarnation's: an identity removed before the generation's
/// first read, and held again, starts at the window with a gap, not from them.
#[test]
fn should_take_the_hosts_heights_only_for_identities_at_their_first_incarnation() {
    let now = Instant::now();
    let mut machine = Machine::new(host(&[(1, 7, 100), (1, 8, 100)]));
    let started = machine.on(start_incarnated(&[(7, &[G1]), (8, &[G1])], &[(8, 1)]), now);
    assert_eq!(machine.held(&G1, &id(7)), Some(100));
    assert_eq!(machine.held(&G1, &id(8)), None);
    assert!(started.contains(&Action::ReadTip), "8 needs a start");
}

/// A raise that a forgotten identity empties is dropped like any other write.
#[test]
fn should_drop_a_write_a_forgotten_identity_empties() {
    let now = Instant::now();
    let mut machine = Machine::new(host(&[(1, 7, 10), (1, 8, 10)]));
    machine.on(start(&[(7, &[G1]), (8, &[G1])]), now);
    machine.on(
        Event::Opened {
            from: Some(10),
            result: Ok(()),
        },
        now,
    );
    machine.on(
        Event::Match(Box::new(event(credit_transfer(id(1), id(8))))),
        now,
    );
    answer(&mut machine, G1, false, now);
    machine.on(forget(8), now);
    assert!(machine.queued(&G1).is_empty());
    assert_eq!(machine.next_due(), None, "its retry went with it");
}

/// A placement a forgotten identity empties goes like an answered one: the round of
/// placements restarts once without waiting for it.
#[test]
fn should_restart_a_placement_round_whose_placement_a_forgotten_identity_emptied() {
    let now = Instant::now();
    let mut machine = Machine::new(host(&[]));
    machine.on(start(&[(7, &[G1]), (8, &[G2])]), now);
    let placed = machine.on(Event::Tip(Some(100_001)), now);
    assert_eq!(stores(&placed).len(), 2, "one placement per generation");
    assert_eq!(restarts(&answer(&mut machine, G1, true, now)), 0);

    let forgot = machine.on(found_absent(G2, 8), now);
    assert!(machine.queued(&G2).is_empty());
    assert_eq!(restarts(&forgot), 1, "the round does not wait for it");
}

/// A generation whose waiting placement a forgotten identity empties streams again: one
/// restart, as after a store.
#[test]
fn should_restart_once_a_forgotten_identity_lets_its_generation_stream_again() {
    let now = Instant::now();
    let mut machine = Machine::new(host(&[(1, 7, 100)]));
    machine.on(start(&[(7, &[G1]), (8, &[G1])]), now);
    let placed = machine.on(Event::Tip(Some(100_001)), now);
    assert_eq!(stores(&placed).len(), 1, "a placement for 8");
    // Not durable: the round restarts without it, and the generation waits.
    let restarted = answer(&mut machine, G1, false, now);
    assert_eq!(restarts(&restarted), 1);
    let waited = machine.on(Event::Restart, now);
    assert_eq!(waits(&waited).len(), 1, "nothing streamable");

    let forgot = machine.on(forget(8), now);
    assert!(machine.queued(&G1).is_empty());
    assert_eq!(restarts(&forgot), 1, "7 streams again");
}

/// Identities a store found absent are forgotten with their parts of the write; the rest of
/// the write is taken as stored.
#[test]
fn should_forget_what_a_store_found_absent_and_keep_the_rest() {
    let now = Instant::now();
    let mut machine = streaming(100, now);
    let row = machine.on(
        Event::Match(Box::new(event(credit_transfer(id(1), id(7))))),
        now,
    );
    assert_eq!(stores(&row).len(), 1);
    let seq = machine.head_seq(&G1).expect("the row");
    assert!(machine.head_write(&G1, seq).is_some());
    let answered = machine.on(
        Event::Stored {
            generation: G1,
            seq,
            durable: true,
            absent: vec![id(7)],
            own: Vec::new(),
        },
        now,
    );
    assert_eq!(machine.held(&G1, &id(7)), None);
    assert!(machine.queued(&G1).is_empty());
    assert_eq!(machine.head_write(&G1, seq), None, "the write went");
    assert_eq!(restarts(&answered), 1, "7 leaves the subscription");
}

/// A wallet registered again holds none of its identities at first: the host's heights wait,
/// and each identity takes its own once, when the generation first holds it at its first
/// incarnation; held under another, it does not.
#[test]
fn should_keep_the_hosts_height_until_the_generation_first_holds_the_identity() {
    let now = Instant::now();
    let mut machine = Machine::new(host(&[(1, 7, 100), (1, 8, 100)]));
    let empty = machine.on(
        Event::Start {
            watched: Watched::new(),
            held: BTreeMap::from([(G1, BTreeMap::new())]),
        },
        now,
    );
    assert_eq!(waits(&empty).len(), 1, "nothing to stream yet");
    let found = machine.on(start(&[(7, &[G1])]), now);
    assert_eq!(machine.held(&G1, &id(7)), Some(100));
    assert!(!found.contains(&Action::ReadTip), "7 resumes, no placement");
    let again = machine.on(start_incarnated(&[(7, &[G1]), (8, &[G1])], &[(8, 1)]), now);
    assert_eq!(
        machine.held(&G1, &id(8)),
        None,
        "8 was removed meanwhile: new"
    );
    assert!(again.contains(&Action::ReadTip));
}

const TIP_NEXT: u64 = 100_001;

/// Open at `from`, be refused with `failure`, and read the tip as `tip_next`.
fn refused(
    machine: &mut Machine<Gen>,
    from: u64,
    failure: Failure,
    tip_next: u64,
    at: Instant,
) -> Vec<Action<Gen>> {
    let ended = reopen_and_end(machine, from, failure, at);
    assert!(
        ended.contains(&Action::ReadTip),
        "the tip decides: {ended:?}"
    );
    machine.on(Event::Tip(Some(tip_next)), at)
}

/// One node's word moves nothing: a start inside the proved window refused as behind it is
/// waited out, however often and however long.
#[test]
fn should_move_nothing_when_a_start_inside_the_window_is_refused_as_behind_it() {
    let mut at = Instant::now();
    let inside = TIP_NEXT - 1 - NODE_REPLAY_BLOCKS;
    for from in [inside, 90_000, TIP_NEXT] {
        let mut machine = streaming(from, at);
        for _ in 0..8 {
            at += MIN_STRIKE_SPAN;
            let actions = refused(&mut machine, from, Failure::BehindWindow, TIP_NEXT, at);
            assert!(stores(&actions).is_empty(), "{from}: {actions:?}");
            assert_eq!(waits(&actions).len(), 1);
        }
        assert_eq!(machine.held(&G1, &id(7)), Some(from));
    }
}

/// Further behind the proved tip than a node replays, either refusal moves to the window, with
/// a gap, at once; only the identities that far behind move.
#[test]
fn should_move_only_the_identities_behind_every_window_to_the_window() {
    let now = Instant::now();
    let window = TIP_NEXT - REPLAY_BLOCKS;
    let behind = TIP_NEXT - 2 - NODE_REPLAY_BLOCKS;
    for failure in [Failure::BehindWindow, Failure::HeightsUnavailable] {
        let mut machine = Machine::new(host(&[(1, 7, behind), (1, 8, 90_000)]));
        machine.on(start(&[(7, &[G1]), (8, &[G1])]), now);
        let ended = machine.on(
            Event::Opened {
                from: Some(behind),
                result: Err(failure),
            },
            now,
        );
        assert!(ended.contains(&Action::ReadTip));
        let placed = stores(&machine.on(Event::Tip(Some(TIP_NEXT)), now));
        assert_eq!(
            placed[0].1.resume_heights,
            BTreeMap::from([(id(7), window)]),
            "{failure:?}"
        );
        assert_eq!(
            placed[0].1.gaps,
            vec![IncomingCreditGap {
                identity_id: id(7),
                from_height: Some(behind),
                to_height: window,
            }]
        );
    }
}

/// Heights no node has, inside the window: three refusals over fifteen minutes move the
/// identities at that start to the tip, with a gap, and no other identity.
#[test]
fn should_move_to_the_tip_after_three_refusals_for_want_of_heights_over_the_span() {
    let start_at = Instant::now();
    let mut machine = Machine::new(host(&[(1, 7, 90_000), (1, 8, 95_000)]));
    machine.on(start(&[(7, &[G1]), (8, &[G1])]), start_at);
    for after in [0, 1, 2, 3] {
        let at = start_at + Duration::from_secs(after);
        let actions = refused(
            &mut machine,
            90_000,
            Failure::HeightsUnavailable,
            TIP_NEXT,
            at,
        );
        assert!(stores(&actions).is_empty(), "within the span: {actions:?}");
    }
    let later = start_at + MIN_STRIKE_SPAN;
    // A tip that cannot be read is no strike and moves nothing.
    assert!(
        reopen_and_end(&mut machine, 90_000, Failure::HeightsUnavailable, later)
            .contains(&Action::ReadTip)
    );
    assert_eq!(waits(&machine.on(Event::Tip(None), later)).len(), 1);
    let placed = stores(&refused(
        &mut machine,
        90_000,
        Failure::HeightsUnavailable,
        TIP_NEXT,
        later,
    ));
    assert_eq!(
        placed[0].1.resume_heights,
        BTreeMap::from([(id(7), TIP_NEXT)])
    );
    assert_eq!(placed[0].1.gaps[0].from_height, Some(90_000));
}

/// Strikes count per start, another failure neither counts nor resets them, and progress
/// forgets them.
#[test]
fn should_count_strikes_per_start_until_progress() {
    let now = Instant::now();
    let later = now + MIN_STRIKE_SPAN;
    let mut machine = streaming(90_000, now);
    let want = Failure::HeightsUnavailable;
    refused(&mut machine, 90_000, want, TIP_NEXT, now);
    reopen_and_end(&mut machine, 90_000, Failure::Other, now);
    refused(&mut machine, 90_000, want, TIP_NEXT, now);
    assert!(!stores(&refused(&mut machine, 90_000, want, TIP_NEXT, later)).is_empty());

    let mut machine = streaming(90_000, now);
    refused(&mut machine, 90_000, want, TIP_NEXT, now);
    refused(&mut machine, 90_000, want, TIP_NEXT, now);
    machine.on(Event::Restart, now);
    machine.on(
        Event::Opened {
            from: Some(90_000),
            result: Ok(()),
        },
        now,
    );
    machine.on(Event::Checkpoint(90_000), now);
    answer(&mut machine, G1, true, now);
    let third = refused(&mut machine, 90_001, want, TIP_NEXT, later);
    assert!(stores(&third).is_empty(), "progress forgot them: {third:?}");
}

/// A resume height above the proved tip, as after a chain reset or with an old tip: however
/// often it is refused and however long, nothing is written, no gap either, and the same
/// start is tried again with a growing wait. It is logged once, until progress or off.
#[test]
fn should_change_nothing_while_the_resume_height_is_above_the_tip() {
    let mut at = Instant::now();
    let mut machine = streaming(200_000, at);
    let mut waited = Duration::ZERO;
    for failure in [
        Failure::HeightsUnavailable,
        Failure::BehindWindow,
        Failure::HeightsUnavailable,
        Failure::HeightsUnavailable,
    ] {
        at += MIN_STRIKE_SPAN;
        let actions = refused(&mut machine, 200_000, failure, TIP_NEXT, at);
        assert!(stores(&actions).is_empty(), "{actions:?}");
        assert!(waits(&actions)[0] > waited, "{actions:?}");
        waited = waits(&actions)[0];
        assert!(machine.above_tip_logged);
        assert_eq!(opens(&machine.on(Event::Restart, at)), [Some(200_000)]);
    }
    assert_eq!(machine.held(&G1, &id(7)), Some(200_000));
    machine.on(Event::Disabled, at);
    assert!(!machine.above_tip_logged);
}

/// An old tip below heights already scanned writes nothing either, and progress allows the
/// next warning.
#[test]
fn should_write_no_gap_over_scanned_heights_on_an_old_tip() {
    let now = Instant::now();
    let later = now + MIN_STRIKE_SPAN;
    let mut machine = streaming(90_000, now);
    machine.on(Event::Checkpoint(90_010), now);
    answer(&mut machine, G1, true, now);
    for at in [now, now, later, later] {
        let actions = refused(
            &mut machine,
            90_011,
            Failure::HeightsUnavailable,
            50_000,
            at,
        );
        assert!(stores(&actions).is_empty(), "{actions:?}");
    }
    machine.on(Event::Restart, later);
    machine.on(
        Event::Opened {
            from: Some(90_011),
            result: Ok(()),
        },
        later,
    );
    machine.on(Event::Checkpoint(90_011), later);
    assert!(!machine.above_tip_logged);
}

/// The refusal of the open subscription, and the read of the tip as `tip_next`.
fn end_and_read(
    machine: &mut Machine<Gen>,
    from: u64,
    tip_next: u64,
    at: Instant,
) -> Vec<Action<Gen>> {
    machine.on(ended(from, Failure::HeightsUnavailable), at);
    machine.on(Event::Tip(Some(tip_next)), at)
}

/// The refusal of an older start than the lowest durable height now is no strike at it.
#[test]
fn should_strike_only_the_start_that_was_refused() {
    let now = Instant::now();
    let later = now + MIN_STRIKE_SPAN;
    let mut machine = streaming(90_000, now);
    machine.on(Event::Checkpoint(90_010), now);
    answer(&mut machine, G1, true, now);
    let older = end_and_read(&mut machine, 90_000, TIP_NEXT, now);
    assert!(stores(&older).is_empty());
    let want = Failure::HeightsUnavailable;
    refused(&mut machine, 90_011, want, TIP_NEXT, now);
    let second = refused(&mut machine, 90_011, want, TIP_NEXT, later);
    assert!(stores(&second).is_empty(), "two strikes: {second:?}");
    assert!(!stores(&refused(&mut machine, 90_011, want, TIP_NEXT, later)).is_empty());
}
