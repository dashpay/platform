//! What the machine's and the driver's tests share.

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use dash_sdk::dpp::prelude::Identifier;
use dash_sdk::dpp::serialization::PlatformSerializable;
use dash_sdk::dpp::state_transition::identity_credit_transfer_transition::v0::IdentityCreditTransferTransitionV0;
use dash_sdk::dpp::state_transition::identity_credit_transfer_transition::IdentityCreditTransferTransition;
use dash_sdk::dpp::state_transition::StateTransition;
use dash_sdk::dpp::version::PlatformVersion;
use dash_sdk::platform::subscriptions::StateTransitionEvent;
use tokio::time::Instant;

use super::{Action, Event, Failure, Generation, Held, HostHeights, Machine, Watched};
use crate::changeset::IncomingCreditChangeSet;

/// A wallet generation in these tests: the wallet's byte and the generation's number.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) struct Gen(pub(crate) u8, pub(crate) u32);

impl Generation for Gen {}

pub(crate) fn id(byte: u8) -> Identifier {
    Identifier::from([byte; 32])
}

/// Each `(identity, generations)` pair.
pub(crate) fn watched(entries: &[(u8, &[Gen])]) -> Watched<Gen> {
    entries
        .iter()
        .map(|(identity, generations)| (id(*identity), generations.iter().copied().collect()))
        .collect()
}

pub(crate) fn start(entries: &[(u8, &[Gen])]) -> Event<Gen> {
    start_incarnated(entries, &[])
}

/// [`start`], with each `(identity, incarnation)` of `incarnations` held under that
/// incarnation in every generation that holds it, the rest under the first (0).
pub(crate) fn start_incarnated(entries: &[(u8, &[Gen])], incarnations: &[(u8, u64)]) -> Event<Gen> {
    let watched = watched(entries);
    let mut held: Held<Gen> = BTreeMap::new();
    for (identity, generations) in &watched {
        let incarnation = incarnations
            .iter()
            .find(|(byte, _)| id(*byte) == *identity)
            .map_or(0, |(_, incarnation)| *incarnation);
        for generation in generations {
            held.entry(*generation)
                .or_default()
                .insert(*identity, incarnation);
        }
    }
    Event::Start { watched, held }
}

/// The host's heights for generation 0 of each wallet.
pub(crate) fn host(heights: &[(u8, u8, u64)]) -> HostHeights<Gen> {
    let mut host: BTreeMap<Gen, BTreeMap<Identifier, u64>> = BTreeMap::new();
    for (wallet, identity, height) in heights {
        host.entry(Gen(*wallet, 0))
            .or_default()
            .insert(id(*identity), *height);
    }
    Arc::new(Mutex::new(host))
}

pub(crate) fn event(state_transition: StateTransition) -> StateTransitionEvent {
    StateTransitionEvent {
        // Above every resume height the tests start from: a row not yet covered.
        block_height: 150_000,
        block_time_ms: 1_700_000_000_000,
        protocol_version: PlatformVersion::latest().protocol_version,
        state_transition_hash: [4; 32],
        state_transition_bytes: state_transition.serialize_to_bytes().expect("serializable"),
        state_transition,
        matched_filters: vec![0],
        matched_batch_positions: vec![],
    }
}

pub(crate) fn credit_transfer(sender: Identifier, recipient: Identifier) -> StateTransition {
    StateTransition::IdentityCreditTransfer(IdentityCreditTransferTransition::V0(
        IdentityCreditTransferTransitionV0 {
            identity_id: sender,
            recipient_id: recipient,
            amount: 25_000,
            ..Default::default()
        },
    ))
}

pub(crate) fn waits(actions: &[Action<Gen>]) -> Vec<Duration> {
    actions
        .iter()
        .filter_map(|action| match action {
            Action::Wait(delay) => Some(*delay),
            Action::ReadTip
            | Action::Open { .. }
            | Action::Store { .. }
            | Action::Close
            | Action::Restart => None,
        })
        .collect()
}

pub(crate) fn opens(actions: &[Action<Gen>]) -> Vec<Option<u64>> {
    actions
        .iter()
        .filter_map(|action| match action {
            Action::Open { from, .. } => Some(*from),
            Action::ReadTip
            | Action::Store { .. }
            | Action::Wait(_)
            | Action::Close
            | Action::Restart => None,
        })
        .collect()
}

pub(crate) fn stores(actions: &[Action<Gen>]) -> Vec<(Gen, IncomingCreditChangeSet)> {
    actions
        .iter()
        .filter_map(|action| match action {
            Action::Store {
                generation,
                changeset,
                ..
            } => Some((*generation, changeset.clone())),
            Action::ReadTip
            | Action::Open { .. }
            | Action::Wait(_)
            | Action::Close
            | Action::Restart => None,
        })
        .collect()
}

pub(crate) fn restarts(actions: &[Action<Gen>]) -> usize {
    actions
        .iter()
        .filter(|action| match action {
            Action::Restart => true,
            Action::ReadTip
            | Action::Open { .. }
            | Action::Store { .. }
            | Action::Wait(_)
            | Action::Close => false,
        })
        .count()
}

/// Answer the store of `generation`'s first write.
pub(crate) fn answer(
    machine: &mut Machine<Gen>,
    generation: Gen,
    durable: bool,
    now: Instant,
) -> Vec<Action<Gen>> {
    let seq = machine.head_seq(&generation).expect("a write to answer");
    machine.on(
        Event::Stored {
            generation,
            seq,
            durable,
            absent: Vec::new(),
            own: Vec::new(),
        },
        now,
    )
}

pub(crate) const G1: Gen = Gen(1, 0);
pub(crate) const G2: Gen = Gen(2, 0);

/// A machine streaming identity 7 of `G1` from the host's height for it.
pub(crate) fn streaming(height: u64, now: Instant) -> Machine<Gen> {
    let mut machine = Machine::new(host(&[(1, 7, height)]));
    machine.on(start(&[(7, &[G1])]), now);
    machine.on(
        Event::Opened {
            from: Some(height),
            result: Ok(()),
        },
        now,
    );
    machine
}

/// Open again at `from` after a wait and end with `failure`.
pub(crate) fn reopen_and_end(
    machine: &mut Machine<Gen>,
    from: u64,
    failure: Failure,
    at: Instant,
) -> Vec<Action<Gen>> {
    machine.on(Event::Restart, at);
    machine.on(
        Event::Opened {
            from: Some(from),
            result: Ok(()),
        },
        at,
    );
    machine.on(
        Event::Ended {
            from: Some(from),
            failure,
        },
        at,
    )
}

pub(crate) fn ended(from: u64, failure: Failure) -> Event<Gen> {
    Event::Ended {
        from: Some(from),
        failure,
    }
}
