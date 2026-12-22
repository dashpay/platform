//! A connection that carries messages on several channels. A message goes in packets, and the
//! packets of busy channels take turns by the channels' priorities.

use std::collections::{BTreeMap, VecDeque};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use platform_consensus::proto::p2p::{packet, Packet, PacketMsg, PacketPing, PacketPong};
use prost::Message;
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::sync::Notify;
use tokio::time::{interval_at, sleep, Instant, MissedTickBehavior};

use crate::secret::{broken, ConnectionError, SecretReader, SecretWriter};

/// A kind of message, with the limits both ends keep to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Channel {
    /// Its number on the wire.
    pub id: u8,
    /// Its share of the connection, against that of the other channels.
    pub priority: u32,
    /// The messages that wait to be sent to a peer.
    pub send_capacity: usize,
    /// The largest message to receive.
    pub max_message: usize,
}

/// How a connection behaves.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConnectionSettings {
    /// The bytes of a message to send in one packet. A peer drops the connection when it gets
    /// more than it is set to, which is no less than Tenderdash's default.
    pub max_packet: usize,
    /// The bytes of a message to accept in one packet.
    pub max_received_packet: usize,
    /// The bytes to send in a second.
    pub send_rate: u64,
    /// The bytes to receive in a second.
    pub receive_rate: u64,
    /// How often to ask whether the peer is there.
    pub ping_interval: Duration,
    /// How long the peer can send nothing.
    pub silence: Duration,
}

impl Default for ConnectionSettings {
    fn default() -> Self {
        Self {
            max_packet: 1400,
            // What Dashmate has nodes send.
            max_received_packet: 10_240,
            send_rate: 5_120_000,
            receive_rate: 5_120_000,
            ping_interval: Duration::from_secs(60),
            silence: Duration::from_secs(90),
        }
    }
}

impl ConnectionSettings {
    /// The size of the largest packet to accept.
    fn packet_limit(&self) -> usize {
        packet(packet::Sum::PacketMsg(PacketMsg {
            channel_id: 1,
            eof: true,
            data: vec![0; self.max_received_packet],
        }))
        .encoded_len()
    }
}

fn packet(sum: packet::Sum) -> Packet {
    Packet { sum: Some(sum) }
}

/// What came of sending a message.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Sent {
    /// It waits to be sent.
    Queued,
    /// Too many messages wait on this channel.
    Full,
    /// The peer is gone, or does not speak on this channel.
    Nowhere,
}

/// A queue takes no more messages once it holds this many bytes.
const MAX_WAITING: usize = 8 << 20;

struct Queue {
    priority: u32,
    capacity: usize,
    messages: VecDeque<Vec<u8>>,
    /// The bytes of the messages.
    waiting: usize,
    /// How much of the first message was sent.
    sent: usize,
    /// The bytes sent lately, which count less as time goes by.
    recent: f64,
}

impl Queue {
    fn has_room(&self) -> bool {
        self.messages.len() < self.capacity && self.waiting < MAX_WAITING
    }
}

#[derive(Default)]
struct Queues {
    channels: BTreeMap<u8, Queue>,
    must_answer_ping: bool,
    is_closed: bool,
}

/// The messages that wait to be sent to a peer.
pub(crate) struct Outbox {
    queues: Mutex<Queues>,
    /// Something is to be sent, or the connection was closed.
    work: Notify,
    /// A queue has room again, or the connection was closed.
    room: Notify,
}

impl Outbox {
    /// An outbox for the channels both ends speak on.
    pub(crate) fn new<'a>(channels: impl Iterator<Item = &'a Channel>) -> Self {
        let channels = channels
            .map(|channel| {
                let queue = Queue {
                    priority: channel.priority.max(1),
                    capacity: channel.send_capacity.max(1),
                    messages: VecDeque::new(),
                    waiting: 0,
                    sent: 0,
                    recent: 0.0,
                };
                (channel.id, queue)
            })
            .collect();
        Self {
            queues: Mutex::new(Queues {
                channels,
                ..Queues::default()
            }),
            work: Notify::new(),
            room: Notify::new(),
        }
    }

    fn queues(&self) -> MutexGuard<'_, Queues> {
        self.queues.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Queues a message, unless the queue is full. Gives the message back when it is.
    fn push(&self, channel: u8, message: Vec<u8>) -> (Sent, Vec<u8>) {
        let mut queues = self.queues();
        if queues.is_closed {
            return (Sent::Nowhere, message);
        }
        let Some(queue) = queues.channels.get_mut(&channel) else {
            return (Sent::Nowhere, message);
        };
        if !queue.has_room() {
            return (Sent::Full, message);
        }
        queue.waiting += message.len();
        queue.messages.push_back(message);
        drop(queues);
        self.work.notify_one();
        (Sent::Queued, Vec::new())
    }

    pub(crate) fn try_send(&self, channel: u8, message: Vec<u8>) -> Sent {
        self.push(channel, message).0
    }

    /// Queues a message when there is room for it.
    pub(crate) async fn send(&self, channel: u8, mut message: Vec<u8>) -> Sent {
        loop {
            let room = self.room.notified();
            tokio::pin!(room);
            // From here on a wake-up is not missed.
            room.as_mut().enable();
            let (sent, back) = self.push(channel, message);
            if sent != Sent::Full {
                return sent;
            }
            message = back;
            room.await;
        }
    }

    /// Whether a message on this channel would be queued.
    pub(crate) fn has_room(&self, channel: u8) -> bool {
        let queues = self.queues();
        !queues.is_closed && queues.channels.get(&channel).is_some_and(Queue::has_room)
    }

    pub(crate) fn close(&self) {
        self.queues().is_closed = true;
        self.work.notify_one();
        self.room.notify_waiters();
    }

    fn answer_ping(&self) {
        self.queues().must_answer_ping = true;
        self.work.notify_one();
    }

    /// The next packet to send: from the channel that sent the least for its priority.
    fn next_packet(&self, max_packet: usize) -> Next {
        let mut queues = self.queues();
        if queues.is_closed {
            return Next::Closed;
        }
        if std::mem::take(&mut queues.must_answer_ping) {
            return Next::Packet(packet(packet::Sum::PacketPong(PacketPong {})));
        }
        let share = |queue: &Queue| queue.recent / f64::from(queue.priority);
        let next = queues
            .channels
            .iter_mut()
            .filter(|(_, queue)| !queue.messages.is_empty())
            .min_by(|(_, one), (_, other)| share(one).total_cmp(&share(other)));
        let Some((id, queue)) = next else {
            return Next::Nothing;
        };
        let message = &queue.messages[0];
        let end = message.len().min(queue.sent + max_packet);
        let is_last = end == message.len();
        let packet = packet(packet::Sum::PacketMsg(PacketMsg {
            channel_id: i32::from(*id),
            eof: is_last,
            data: message[queue.sent..end].to_vec(),
        }));
        queue.recent += packet.encoded_len() as f64;
        if is_last {
            queue.waiting -= end;
            queue.messages.pop_front();
            queue.sent = 0;
            drop(queues);
            self.room.notify_waiters();
        } else {
            queue.sent = end;
        }
        Next::Packet(packet)
    }

    /// Lets the bytes that were sent count less.
    fn age(&self) {
        for queue in self.queues().channels.values_mut() {
            queue.recent *= 0.8;
        }
    }
}

enum Next {
    Packet(Packet),
    Nothing,
    Closed,
}

/// Keeps to a number of bytes in a second, over a second at most.
struct Pacer {
    rate: f64,
    credit: f64,
    since: Instant,
}

impl Pacer {
    fn new(rate: u64) -> Self {
        let rate = rate.max(1) as f64;
        Self {
            rate,
            credit: rate,
            since: Instant::now(),
        }
    }

    /// Counts bytes, and waits when there were too many.
    async fn spend(&mut self, bytes: usize) {
        let now = Instant::now();
        let earned = (now - self.since).as_secs_f64() * self.rate;
        self.since = now;
        self.credit = (self.credit + earned).min(self.rate) - bytes as f64;
        if self.credit < 0.0 {
            sleep(Duration::from_secs_f64(-self.credit / self.rate)).await;
        }
    }
}

/// Tells when something last came from the peer.
#[derive(Clone)]
pub(crate) struct Pulse(Arc<Mutex<Instant>>);

impl Pulse {
    pub(crate) fn new() -> Self {
        Self(Arc::new(Mutex::new(Instant::now())))
    }

    fn beat(&self) {
        *self.0.lock().unwrap_or_else(PoisonError::into_inner) = Instant::now();
    }

    fn age(&self) -> Duration {
        self.0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .elapsed()
    }
}

/// The packets that go out in one write.
const BATCH: usize = 32 * 1024;

/// Sends what is in the outbox until the connection ends.
pub(crate) async fn send_all<W: AsyncWrite + Unpin>(
    mut writer: SecretWriter<W>,
    outbox: &Outbox,
    settings: &ConnectionSettings,
    pulse: &Pulse,
) -> ConnectionError {
    let start = Instant::now();
    let mut ping = interval_at(start + settings.ping_interval, settings.ping_interval);
    ping.set_missed_tick_behavior(MissedTickBehavior::Delay);
    let mut age = interval_at(start + Duration::from_secs(2), Duration::from_secs(2));
    age.set_missed_tick_behavior(MissedTickBehavior::Skip);
    let mut pacer = Pacer::new(settings.send_rate);
    let mut batch = Vec::with_capacity(BATCH);
    loop {
        let mut must_ping = false;
        tokio::select! {
            () = outbox.work.notified() => {}
            _ = ping.tick() => must_ping = true,
            _ = age.tick() => {
                outbox.age();
                if pulse.age() > settings.silence {
                    return ConnectionError::Silent;
                }
                continue;
            }
        }
        loop {
            batch.clear();
            if std::mem::take(&mut must_ping) {
                let ping = packet(packet::Sum::PacketPing(PacketPing {}));
                batch.extend(ping.encode_length_delimited_to_vec());
            }
            while batch.len() < BATCH {
                match outbox.next_packet(settings.max_packet) {
                    Next::Packet(packet) => batch.extend(packet.encode_length_delimited_to_vec()),
                    Next::Nothing => break,
                    Next::Closed => {
                        writer.close().await;
                        return ConnectionError::Closed;
                    }
                }
            }
            if batch.is_empty() {
                break;
            }
            pacer.spend(batch.len()).await;
            let written = match writer.seal(&batch) {
                Ok(()) => writer.flush().await,
                Err(error) => Err(error),
            };
            if let Err(error) = written {
                return error;
            }
        }
    }
}

/// Puts packets together to messages.
pub(crate) struct Inbox<R> {
    reader: SecretReader<R>,
    /// The channels this node speaks on, with their largest messages and what came so far.
    channels: BTreeMap<u8, (usize, Vec<u8>)>,
    outbox: Arc<Outbox>,
    pulse: Pulse,
    pacer: Pacer,
    packet_limit: usize,
}

impl<R: AsyncRead + Unpin> Inbox<R> {
    pub(crate) fn new<'a>(
        reader: SecretReader<R>,
        channels: impl Iterator<Item = &'a Channel>,
        outbox: Arc<Outbox>,
        settings: &ConnectionSettings,
        pulse: Pulse,
    ) -> Self {
        Self {
            reader,
            channels: channels
                .map(|channel| (channel.id, (channel.max_message, Vec::new())))
                .collect(),
            outbox,
            pulse,
            pacer: Pacer::new(settings.receive_rate),
            packet_limit: settings.packet_limit(),
        }
    }

    /// The next message and its channel.
    pub(crate) async fn next(&mut self) -> Result<(u8, Vec<u8>), ConnectionError> {
        loop {
            let packet: Packet = self.reader.read_message(self.packet_limit).await?;
            self.pulse.beat();
            self.pacer.spend(packet.encoded_len()).await;
            let part = match packet.sum {
                Some(packet::Sum::PacketMsg(part)) => part,
                Some(packet::Sum::PacketPing(_)) => {
                    self.outbox.answer_ping();
                    continue;
                }
                Some(packet::Sum::PacketPong(_)) => continue,
                None => return Err(broken("an unknown packet")),
            };
            let channel = u8::try_from(part.channel_id)
                .ok()
                .and_then(|id| Some((id, self.channels.get_mut(&id)?)));
            let Some((id, (limit, received))) = channel else {
                return Err(broken(format!("an unknown channel, {}", part.channel_id)));
            };
            if received.len() + part.data.len() > *limit {
                return Err(broken("a message is longer than its channel allows"));
            }
            received.extend_from_slice(&part.data);
            if part.eof {
                return Ok((id, std::mem::take(received)));
            }
        }
    }
}
