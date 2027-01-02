//! Keeps connections to peers, and hands their messages to whoever speaks on the channel.

use std::collections::{BTreeMap, HashMap};
use std::fmt;
use std::net::IpAddr;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use platform_consensus::decode_from_peer;
use platform_consensus::proto::p2p::{envelope, Envelope, NodeInfo as NodeInfoMessage, PeerInfo};
use prost::Message;
use tokio::io::BufReader;
use tokio::net::tcp::{OwnedReadHalf, OwnedWriteHalf};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{mpsc, Notify, OwnedSemaphorePermit, Semaphore};
use tokio::task::JoinSet;
use tokio::time::{sleep, timeout, Instant};
use tracing::{debug, info, warn};

use crate::address::NodeAddress;
use crate::assembly::{Loan, SharedMemory};
use crate::connection::{send_all, Channel, ConnectionSettings, Inbox, Outbox, Pulse, Sent};
use crate::identity::{NodeId, NodeKey};
use crate::info::NodeInfo;
use crate::peers::{Dial, Direction, PeerSettings, Peers};
use crate::secret::{broken, shake_hands, ConnectionError, SecretReader, SecretWriter};

const MAX_NODE_INFO: usize = 10_240;
const MAX_ATTRIBUTES: usize = 8;
const MAX_ATTRIBUTE_BYTES: usize = 512;
/// The connections from one address, and the time between two of them.
const MAX_FROM_ADDRESS: usize = 100;
/// The callers that can be in the handshake at a time, from everywhere.
const MAX_GREETINGS: usize = 256;
const BETWEEN_CALLS: Duration = Duration::from_millis(10);

/// The bytes of a peer's messages to hold until they are dealt with, and what each counts for at
/// least. A larger message has to be the only one.
const PEER_BUDGET: u32 = 2 << 20;
const MIN_WEIGHT: u32 = 1 << 10;

/// How a node connects.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RouterSettings {
    /// Which peers it wants.
    pub peers: PeerSettings,
    /// How a connection behaves.
    pub connection: ConnectionSettings,
    /// The bytes that the large messages of all peers can take while they arrive and until they
    /// are dealt with, or 0 for no limit.
    pub receive_memory: usize,
}

impl Default for RouterSettings {
    fn default() -> Self {
        Self {
            peers: PeerSettings::default(),
            connection: ConnectionSettings::default(),
            receive_memory: 512 << 20,
        }
    }
}

/// A frame is small, and one call for each costs more than what is in it.
const READ_AT_ONCE: usize = 32 << 10;

const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(20);
const DIAL_TIMEOUT: Duration = Duration::from_secs(3);

struct Connection {
    info: NodeInfo,
    direction: Direction,
    outbox: Arc<Outbox>,
    router: Arc<Shared>,
}

/// A connected peer. It stands for one connection: after another one, there is another `Peer`.
#[derive(Clone)]
pub struct Peer {
    connection: Arc<Connection>,
    number: u64,
}

impl fmt::Debug for Peer {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "{}#{}", self.id(), self.number)
    }
}

impl PartialEq for Peer {
    fn eq(&self, other: &Self) -> bool {
        self.number == other.number
    }
}

impl Eq for Peer {}

impl Peer {
    /// The peer's node ID.
    pub fn id(&self) -> NodeId {
        self.connection.info.id
    }

    /// The number of the connection, which no other one gets.
    pub fn number(&self) -> u64 {
        self.number
    }

    /// What the peer says about itself.
    pub fn info(&self) -> &NodeInfo {
        &self.connection.info
    }

    /// Sends a message, unless too many wait.
    pub fn try_send(&self, channel: u8, message: impl Into<Letter>) -> Sent {
        self.connection
            .outbox
            .try_send(channel, message.into().encode())
    }

    /// Sends a message that is encoded already.
    pub fn try_send_encoded(&self, channel: u8, message: Vec<u8>) -> Sent {
        self.connection.outbox.try_send(channel, message)
    }

    /// Sends a message as soon as there is room for it.
    pub async fn send(&self, channel: u8, message: impl Into<Letter>) -> Sent {
        let message = message.into().encode();
        self.connection.outbox.send(channel, message).await
    }

    /// Whether a message on this channel would be taken.
    pub fn has_room(&self, channel: u8) -> bool {
        self.connection.outbox.has_room(channel)
    }

    /// Ends the connection to a peer that did what no honest one does.
    pub fn condemn(&self, reason: &dyn fmt::Display) {
        info!(peer = %self.id(), %reason, "ending the connection to a peer");
        self.connection.router.peers().rate(self.id(), -1);
        self.connection.outbox.close();
    }

    /// How the connection came about.
    pub fn direction(&self) -> Direction {
        self.connection.direction
    }

    /// Ends the connection to make room for others.
    pub fn part(&self) {
        self.connection.outbox.close();
    }

    /// Thinks worse of a peer that did something odd. It has to go when others need its place.
    pub fn blame(&self, reason: &dyn fmt::Display) {
        debug!(peer = %self.id(), %reason, "a peer erred");
        let is_dispensable = {
            let mut peers = self.connection.router.peers();
            peers.rate(self.id(), -1);
            peers.is_full() && !peers.is_reserved(self.id())
        };
        if is_dispensable {
            self.connection.outbox.close();
        }
    }

    /// Thinks better of a peer.
    pub fn praise(&self) {
        self.connection.router.peers().rate(self.id(), 1);
    }
}

/// A message with the IDs that match requests and responses. Tenderdash wants them on everything
/// but the channels of the consensus and of the address book.
#[derive(Debug, Clone, PartialEq)]
pub struct Letter {
    /// The message.
    pub body: envelope::Sum,
    /// What a response has to name.
    pub request_id: Option<String>,
    /// The request this responds to.
    pub response_id: Option<String>,
}

impl From<envelope::Sum> for Letter {
    fn from(body: envelope::Sum) -> Self {
        Self {
            body,
            request_id: None,
            response_id: None,
        }
    }
}

const REQUEST_ID: &str = "RequestID";
const RESPONSE_ID: &str = "ResponseID";

impl Letter {
    /// A message with a new request ID.
    pub fn request(body: envelope::Sum) -> Self {
        Self {
            body,
            request_id: Some(format!("{:032x}", rand::random::<u128>())),
            response_id: None,
        }
    }

    /// A response to a request.
    pub fn response(request_id: &str, body: envelope::Sum) -> Self {
        Self {
            response_id: Some(request_id.to_string()),
            ..Self::request(body)
        }
    }

    /// Encodes the message, for [`Peer::try_send_encoded`].
    pub fn encode(self) -> Vec<u8> {
        let attributes = [
            (REQUEST_ID, self.request_id),
            (RESPONSE_ID, self.response_id),
        ]
        .into_iter()
        .filter_map(|(name, value)| Some((name.to_string(), value?)))
        .collect();
        Envelope {
            attributes,
            sum: Some(self.body),
        }
        .encode_to_vec()
    }
}

/// A message's share of what a peer may have waiting. Whoever queues the message keeps this with
/// it: the peer is held up until the queue moves on.
#[derive(Debug)]
pub struct Place {
    _permit: OwnedSemaphorePermit,
    _loan: Loan,
}

/// What happens to the peers. For each peer, [`Event::Up`] comes first and [`Event::Down`] last.
#[derive(Debug)]
pub enum Event {
    /// A peer connected.
    Up(Peer),
    /// A connection ended.
    Down(Peer),
    /// A message came.
    Message {
        /// The peer it is from.
        from: Peer,
        /// The channel it came on.
        channel: u8,
        /// The message.
        message: Box<Letter>,
        /// What holds the peer up until it is dropped.
        place: Place,
    },
}

struct Shared {
    key: NodeKey,
    info: Mutex<NodeInfo>,
    settings: RouterSettings,
    memory: SharedMemory,
    channels: Vec<Channel>,
    /// Who gets the messages of each channel.
    routes: BTreeMap<u8, usize>,
    subscribers: Vec<mpsc::Sender<Event>>,
    peers: Mutex<Peers>,
    /// The connections, by the peers' IDs.
    connections: Mutex<BTreeMap<NodeId, Peer>>,
    /// The connections that others made, by address.
    callers: Mutex<HashMap<IpAddr, (usize, Instant)>>,
    greetings: Arc<Semaphore>,
    next_number: AtomicU64,
    /// There may be another peer to call.
    dialer: Notify,
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

fn now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |time| {
            i64::try_from(time.as_millis()).unwrap_or(i64::MAX)
        })
}

impl Shared {
    fn peers(&self) -> MutexGuard<'_, Peers> {
        lock(&self.peers)
    }

    async fn tell_all(&self, event: impl Fn() -> Event) {
        for subscriber in &self.subscribers {
            // One that is gone does not want to know.
            let _ = subscriber.send(event()).await;
        }
    }
}

/// Builds a [`Router`].
pub struct RouterBuilder {
    key: NodeKey,
    info: NodeInfo,
    settings: RouterSettings,
    channels: Vec<Channel>,
    routes: BTreeMap<u8, usize>,
    subscribers: Vec<mpsc::Sender<Event>>,
}

impl RouterBuilder {
    /// A router for the node with this key. The ID and the channels of `info` are filled in.
    pub fn new(key: NodeKey, info: NodeInfo, settings: RouterSettings) -> Self {
        Self {
            info: NodeInfo {
                id: key.id(),
                channels: Vec::new(),
                ..info
            },
            key,
            settings,
            channels: Vec::new(),
            routes: BTreeMap::new(),
            subscribers: Vec::new(),
        }
    }

    /// Speaks on channels, and gives what comes on them, with `capacity` events to wait. A full
    /// queue holds the peers up.
    pub fn open(&mut self, channels: Vec<Channel>, capacity: usize) -> mpsc::Receiver<Event> {
        let (sender, receiver) = mpsc::channel(capacity);
        let index = self.subscribers.len();
        self.subscribers.push(sender);
        for channel in channels {
            self.info.channels.push(channel.id);
            self.routes.insert(channel.id, index);
            self.channels.push(channel);
        }
        receiver
    }

    /// The router. It connects to nobody until [`Router::run`].
    pub fn build(self) -> Router {
        let peers = Peers::new(self.key.id(), self.settings.peers.clone());
        let mut info = self.info;
        info.channels.sort_unstable();
        Router(Arc::new(Shared {
            key: self.key,
            info: Mutex::new(info),
            memory: SharedMemory::new(self.settings.receive_memory),
            settings: self.settings,
            channels: self.channels,
            routes: self.routes,
            subscribers: self.subscribers,
            peers: Mutex::new(peers),
            connections: Mutex::new(BTreeMap::new()),
            callers: Mutex::new(HashMap::new()),
            greetings: Arc::new(Semaphore::new(MAX_GREETINGS)),
            next_number: AtomicU64::new(1),
            dialer: Notify::new(),
        }))
    }
}

/// The node's connections.
#[derive(Clone)]
pub struct Router(Arc<Shared>);

impl Router {
    /// Accepts and makes connections, for as long as this future lives. Dropping it ends them all.
    pub async fn run(self, listener: Option<TcpListener>) {
        let mut tasks = JoinSet::new();
        loop {
            while tasks.try_join_next().is_some() {}
            let dial = self.0.peers().next_dial(now());
            let wait = match dial {
                Dial::Now(address) => {
                    tasks.spawn(call(self.0.clone(), address));
                    continue;
                }
                Dial::Later(wait) => wait.unwrap_or(Duration::from_secs(60)),
            };
            tokio::select! {
                () = self.0.dialer.notified() => {}
                () = sleep(wait) => {}
                accepted = accept(listener.as_ref()) => match accepted {
                    Ok((stream, address)) => {
                        let place = self.0.greetings.clone().try_acquire_owned();
                        let Ok(place) = place else {
                            debug!(%address, "too many callers at a time");
                            continue;
                        };
                        if let Some(caller) = Caller::admit(&self.0, address) {
                            tasks.spawn(answer(self.0.clone(), stream, caller, place));
                        }
                    }
                    Err(error) => {
                        warn!(%error, "cannot accept a connection");
                        sleep(Duration::from_millis(100)).await;
                    }
                },
                _ = tasks.join_next(), if !tasks.is_empty() => {}
            }
        }
    }

    /// This node's ID.
    pub fn id(&self) -> NodeId {
        self.0.key.id()
    }

    /// The peers there are connections to.
    pub fn connected(&self) -> Vec<Peer> {
        lock(&self.0.connections).values().cloned().collect()
    }

    /// Learns an address. Gives whether it is new.
    pub fn add(&self, address: NodeAddress) -> bool {
        let is_new = self.0.peers().add(address);
        if is_new {
            self.0.dialer.notify_one();
        }
        is_new
    }

    /// Keeps a place for these peers, and for no others but the persistent ones.
    pub fn protect(&self, addresses: &[NodeAddress]) {
        self.0.peers().protect(addresses);
        self.0.dialer.notify_one();
    }

    /// Keeps a place for one more peer, until another one or none is asked for.
    pub fn call_on_demand(&self, address: Option<&NodeAddress>) {
        let left = self.0.peers().call_on_demand(address);
        let left = left.and_then(|id| lock(&self.0.connections).get(&id).cloned());
        if let Some(peer) = left {
            peer.part();
        }
        self.0.dialer.notify_one();
    }

    /// Up to `limit` addresses to tell a peer about.
    pub fn advertise(&self, to: NodeId, limit: usize) -> Vec<NodeAddress> {
        self.0.peers().advertise(to, limit)
    }

    /// The addresses this node knows.
    pub fn addresses(&self) -> Vec<NodeAddress> {
        self.0.peers().addresses().cloned().collect()
    }

    /// How much of the address book is used, from 0 to 1.
    pub fn fullness(&self) -> f64 {
        self.0.peers().fullness()
    }

    /// The address book, to keep for the next start.
    pub fn export(&self) -> Vec<PeerInfo> {
        self.0.peers().export()
    }

    /// Learns the addresses of an address book.
    pub fn import(&self, book: &[PeerInfo]) {
        self.0.peers().import(book);
        self.0.dialer.notify_one();
    }

    /// What this node tells about itself.
    pub fn info(&self) -> NodeInfo {
        lock(&self.0.info).clone()
    }

    /// Changes the version of the application that new peers are told.
    pub fn set_app_version(&self, version: u64) {
        lock(&self.0.info).app_version = version;
    }
}

async fn accept(listener: Option<&TcpListener>) -> std::io::Result<(TcpStream, IpAddr)> {
    match listener {
        Some(listener) => {
            let (stream, address) = listener.accept().await?;
            Ok((stream, address.ip()))
        }
        None => std::future::pending().await,
    }
}

/// A place among the connections from one address, for as long as it lives.
struct Caller {
    router: Arc<Shared>,
    address: IpAddr,
}

impl Caller {
    fn admit(router: &Arc<Shared>, address: IpAddr) -> Option<Self> {
        // Someone with one IPv6 address has a whole network of them.
        let address = match address.to_canonical() {
            IpAddr::V6(address) => IpAddr::V6((u128::from(address) >> 64 << 64).into()),
            address => address,
        };
        let mut callers = lock(&router.callers);
        let now = Instant::now();
        callers.retain(|_, (count, last)| *count > 0 || now - *last < BETWEEN_CALLS);
        if let Some((count, last)) = callers.get_mut(&address) {
            if *count >= MAX_FROM_ADDRESS || now - *last < BETWEEN_CALLS {
                debug!(%address, "too many connections from one address");
                return None;
            }
            *count += 1;
            *last = now;
        } else {
            callers.insert(address, (1, now));
        }
        Some(Self {
            router: router.clone(),
            address,
        })
    }
}

impl Drop for Caller {
    fn drop(&mut self) {
        if let Some((count, _)) = lock(&self.router.callers).get_mut(&self.address) {
            *count = count.saturating_sub(1);
        }
    }
}

async fn answer(
    router: Arc<Shared>,
    stream: TcpStream,
    _caller: Caller,
    place: OwnedSemaphorePermit,
) {
    let greeted = timeout(HANDSHAKE_TIMEOUT, greet(&router, stream, None)).await;
    drop(place);
    match greeted {
        Ok(Ok(greeted)) => talk(router, greeted, None).await,
        Ok(Err(error)) => debug!(%error, "a caller failed the handshake"),
        Err(_) => debug!("a caller took too long for the handshake"),
    }
}

async fn call(router: Arc<Shared>, address: NodeAddress) {
    let connect = async {
        let place = (address.host.as_str(), address.port);
        match timeout(DIAL_TIMEOUT, TcpStream::connect(place)).await {
            Ok(stream) => greet(&router, stream?, Some(address.id)).await,
            Err(_) => Err(ConnectionError::Silent),
        }
    };
    let greeted = timeout(DIAL_TIMEOUT + HANDSHAKE_TIMEOUT, connect)
        .await
        .unwrap_or(Err(ConnectionError::Silent));
    match greeted {
        Ok(greeted) => talk(router, greeted, Some(&address)).await,
        Err(error) => {
            debug!(peer = %address, %error, "cannot connect to a peer");
            let mut peers = router.peers();
            peers.dial_failed(&address, now());
            if matches!(error, ConnectionError::Unfit(_)) {
                peers.give_up(address.id);
            }
            drop(peers);
            router.dialer.notify_one();
        }
    }
}

struct Greeted {
    info: NodeInfo,
    reader: SecretReader<BufReader<OwnedReadHalf>>,
    writer: SecretWriter<OwnedWriteHalf>,
}

async fn greet(
    router: &Shared,
    stream: TcpStream,
    expected: Option<NodeId>,
) -> Result<Greeted, ConnectionError> {
    stream.set_nodelay(true)?;
    let (reader, writer) = stream.into_split();
    let reader = BufReader::with_capacity(READ_AT_ONCE, reader);
    let (mut reader, mut writer, key) = shake_hands(reader, writer, &router.key).await?;
    let own = lock(&router.info).clone();
    writer.write_message(&own.to_proto()).await?;
    let message: NodeInfoMessage = reader.read_message(MAX_NODE_INFO).await?;
    let info = NodeInfo::from_proto(message)?;
    if info.id != NodeId::of(&key) {
        return Err(broken("the peer's ID is not that of its key"));
    }
    if expected.is_some_and(|expected| expected != info.id) {
        return Err(broken("another node is at this address"));
    }
    own.check_fits(&info)?;
    Ok(Greeted {
        info,
        reader,
        writer,
    })
}

/// Speaks with a peer until the connection ends.
async fn talk(router: Arc<Shared>, greeted: Greeted, address: Option<&NodeAddress>) {
    let Greeted {
        info,
        reader,
        writer,
    } = greeted;
    let id = info.id;
    let place = router
        .peers()
        .connected(id, address, &info.pro_tx_hash, now());
    match place {
        Ok(None) => {}
        Ok(Some(leaves)) => {
            if let Some(peer) = lock(&router.connections).get(&leaves) {
                debug!(peer = %leaves, "a peer makes room for a better one");
                peer.connection.outbox.close();
            }
        }
        Err(reason) => {
            debug!(peer = %id, %reason, "a peer cannot be kept");
            router.dialer.notify_one();
            return;
        }
    }
    let common = || {
        let speaks = |channel: &&Channel| info.channels.contains(&channel.id);
        router.channels.iter().filter(speaks)
    };
    let outbox = Arc::new(Outbox::new(common()));
    let pulse = Pulse::new();
    let settings = &router.settings.connection;
    let mut inbox = Inbox::new(
        reader,
        router.channels.iter(),
        outbox.clone(),
        settings,
        pulse.clone(),
        router.memory.clone(),
    );
    let peer = Peer {
        number: router.next_number.fetch_add(1, Ordering::Relaxed),
        connection: Arc::new(Connection {
            info: info.clone(),
            direction: match &address {
                Some(_) => Direction::Outgoing,
                None => Direction::Incoming,
            },
            outbox: outbox.clone(),
            router: router.clone(),
        }),
    };
    lock(&router.connections).insert(id, peer.clone());
    info!(peer = %id, outgoing = address.is_some(), "a peer connected");
    router.tell_all(|| Event::Up(peer.clone())).await;

    let budget = Arc::new(Semaphore::new(PEER_BUDGET as usize));
    let receive = async {
        loop {
            let error = match inbox.next().await {
                Ok(arrived) => match route(&router, &peer, &budget, arrived).await {
                    Ok(()) => continue,
                    Err(error) => error,
                },
                Err(error) => error,
            };
            break error;
        }
    };
    let error = tokio::select! {
        error = receive => error,
        error = send_all(writer, &outbox, settings, &pulse) => error,
    };
    outbox.close();
    info!(peer = %id, reason = %error, "a peer disconnected");
    if matches!(error, ConnectionError::Broken(_)) {
        router.peers().rate(id, -1);
    }
    lock(&router.connections).remove(&id);
    router.tell_all(|| Event::Down(peer.clone())).await;
    router.peers().disconnected(id, now());
    router.dialer.notify_one();
}

async fn route(
    router: &Shared,
    from: &Peer,
    budget: &Arc<Semaphore>,
    (channel, bytes, loan): (u8, Vec<u8>, Loan),
) -> Result<(), ConnectionError> {
    let weight = u32::try_from(bytes.len()).unwrap_or(u32::MAX);
    let permit = budget
        .clone()
        .acquire_many_owned(weight.clamp(MIN_WEIGHT, PEER_BUDGET))
        .await
        .map_err(broken)?;
    let mut envelope: Envelope = decode_from_peer(&bytes).map_err(broken)?;
    drop(bytes);
    let attributes = &envelope.attributes;
    let size: usize = attributes
        .iter()
        .map(|(name, value)| name.len() + value.len())
        .sum();
    if attributes.len() > MAX_ATTRIBUTES || size > MAX_ATTRIBUTE_BYTES {
        return Err(broken("a message has too many attributes"));
    }
    let request_id = envelope.attributes.remove(REQUEST_ID);
    let response_id = envelope.attributes.remove(RESPONSE_ID);
    let Some(body) = envelope.sum else {
        from.blame(&"a message of an unknown kind");
        return Ok(());
    };
    let subscriber = router
        .routes
        .get(&channel)
        .and_then(|index| router.subscribers.get(*index));
    if let Some(subscriber) = subscriber {
        let _ = subscriber
            .send(Event::Message {
                from: from.clone(),
                channel,
                message: Box::new(Letter {
                    body,
                    request_id,
                    response_id,
                }),
                place: Place {
                    _permit: permit,
                    _loan: loan,
                },
            })
            .await;
    }
    Ok(())
}
