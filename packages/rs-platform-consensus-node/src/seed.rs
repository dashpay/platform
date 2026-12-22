//! A node that knows many addresses and nothing else, for others to begin with.

use std::collections::VecDeque;
use std::future::pending;
use std::io;
use std::time::Duration;

use platform_consensus_p2p::{
    Direction, Event, NodeInfo, NodeKey, Peer, RouterBuilder, RouterSettings,
};
use tokio::net::TcpListener;
use tokio::sync::mpsc;
use tokio::time::{sleep_until, Instant};

use crate::services::{address_channel, run_addresses};

/// Runs a seed. A peer that called has to go after its `longest_visit`, so that all get their
/// turn.
pub async fn run_seed(
    key: NodeKey,
    info: NodeInfo,
    settings: RouterSettings,
    longest_visit: Option<Duration>,
    listener: TcpListener,
) -> io::Result<()> {
    let mut builder = RouterBuilder::new(key, info, settings);
    let mut events = builder.open(vec![address_channel()], 128);
    let router = builder.build();
    let (sender, passed_on) = mpsc::channel(128);
    let watch = async {
        // The peers that called, by the time they have to go. They all have the same time.
        let mut visits: VecDeque<(Instant, Peer)> = VecDeque::new();
        loop {
            let first = visits.front().map(|(end, _)| *end);
            let end = async {
                match first {
                    Some(end) => sleep_until(end).await,
                    None => pending().await,
                }
            };
            let event = tokio::select! {
                () = end => {
                    if let Some((_, peer)) = visits.pop_front() {
                        peer.part();
                    }
                    continue;
                }
                event = events.recv() => event,
            };
            let Some(event) = event else { return Ok(()) };
            match (&event, longest_visit) {
                (Event::Up(peer), Some(visit)) if peer.direction() == Direction::Incoming => {
                    visits.push_back((Instant::now() + visit, peer.clone()));
                }
                (Event::Down(peer), _) => visits.retain(|(_, visitor)| visitor != peer),
                _ => {}
            }
            if sender.send(event).await.is_err() {
                return Ok(());
            }
        }
    };
    tokio::select! {
        () = router.clone().run(Some(listener)) => Ok(()),
        result = run_addresses(router.clone(), passed_on) => result,
        result = watch => result,
    }
}
