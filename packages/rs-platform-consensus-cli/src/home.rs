//! Reads the settings of a Tenderdash node.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::str::FromStr;
use std::time::Duration;

use platform_consensus::machine::Config;
use platform_consensus_move::Places;
use platform_consensus_node::{MempoolSettings, TrustAnchor};
use platform_consensus_p2p::{ConnectionSettings, NodeAddress, PeerSettings};
use platform_consensus_rpc::{EventLogSettings, RpcSettings};
use toml::{Table, Value};
use tracing::warn;

/// What a node is for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    /// It votes when it is in the quorum.
    Validator,
    /// It follows.
    Full,
    /// It tells others where to find each other.
    Seed,
}

/// Who signs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SignerSettings {
    /// Dash Core.
    Core {
        /// Its `host:port`.
        host: String,
        /// The user.
        user: String,
        /// The password.
        password: String,
    },
    /// The key shares in a file, which only test networks have.
    File(PathBuf),
}

/// The settings of a Tenderdash node, from its `config.toml`.
#[derive(Debug, Clone, PartialEq)]
pub struct Home {
    /// What it is for.
    pub mode: Mode,
    /// Why its masternode is out of service, when it is.
    pub outage: Option<String>,
    /// Its name for people to read.
    pub moniker: String,
    /// The genesis file.
    pub genesis: PathBuf,
    /// The node key.
    pub node_key: PathBuf,
    /// The directory for what this engine stores.
    pub data: PathBuf,
    /// Where Tenderdash and this engine store things.
    pub places: Places,
    /// Where the application listens.
    pub app: String,
    /// Who signs.
    pub signer: SignerSettings,
    /// Where to listen for peers, as `host:port`.
    pub listen: String,
    /// Where peers reach the node, as `host:port`, when that is another place.
    pub external: Option<String>,
    /// Which peers to connect to. The own address is missing here, as it needs the node key.
    pub peers: PeerSettings,
    /// The memory for large messages that arrive, or 0 for no limit.
    pub receive_memory: usize,
    /// The bytes of a message in one packet, for this node and its peers.
    pub packet: usize,
    /// How long a seed keeps a peer that called.
    pub longest_visit: Option<Duration>,
    /// Where to answer RPC calls, as `host:port`, and the limits there.
    pub rpc: Option<(String, RpcSettings)>,
    /// Where to answer Prometheus, as `host:port`, and what the names begin with.
    pub metrics: Option<(String, String)>,
    /// How many transactions wait at most.
    pub mempool: MempoolSettings,
    /// Whether to start from a snapshot, and how long to look for one.
    pub state_sync: Option<Duration>,
    /// Whether to make blocks without transactions.
    pub create_empty_blocks: bool,
    /// How long to wait for transactions before that.
    pub empty_block_interval: Duration,
    /// How many of the latest blocks to keep the witnesses of, for a node that deletes them.
    pub witness_retention: Option<i64>,
    /// The block up to which this node goes without the witnesses.
    pub trusted: Option<TrustAnchor>,
    /// The peers to call only for witnesses that no other peer has.
    pub witness_archives: Vec<NodeAddress>,
}

fn odd(what: impl ToString) -> io::Error {
    let what = what.to_string();
    io::Error::new(io::ErrorKind::InvalidData, format!("config.toml: {what}"))
}

/// Reads a duration such as `1m30.5s`, as Go writes it.
fn duration(text: &str) -> Option<Duration> {
    let mut rest = text;
    let mut nanos = 0.0;
    while !rest.is_empty() && rest != "0" {
        let end = rest.find(|letter: char| letter.is_ascii_alphabetic() || letter == 'µ')?;
        let (number, unit) = rest.split_at(end);
        let end = unit.find(|letter: char| letter.is_ascii_digit());
        let (unit, after) = unit.split_at(end.unwrap_or(unit.len()));
        let unit = match unit {
            "ns" => 1.0,
            "us" | "µs" => 1e3,
            "ms" => 1e6,
            "s" => 1e9,
            "m" => 60e9,
            "h" => 3600e9,
            _ => return None,
        };
        let number: f64 = number.parse().ok()?;
        nanos += number * unit;
        rest = after;
    }
    (0.0..1e18)
        .contains(&nanos)
        .then(|| Duration::from_nanos(nanos as u64))
}

/// A section of the file. A setting that is missing has Tenderdash's default.
struct Section<'a> {
    name: &'static str,
    fields: Option<&'a Table>,
}

impl Section<'_> {
    fn read<T>(
        &self,
        name: &str,
        default: T,
        read: impl FnOnce(&Value) -> Option<T>,
    ) -> io::Result<T> {
        match self.fields.and_then(|fields| fields.get(name)) {
            None => Ok(default),
            Some(value) => read(value).ok_or_else(|| odd(format!("{}.{name}: {value}", self.name))),
        }
    }

    fn text(&self, name: &str, default: &str) -> io::Result<String> {
        self.read(name, default.to_string(), |value| {
            value.as_str().map(str::to_string)
        })
    }

    fn flag(&self, name: &str, default: bool) -> io::Result<bool> {
        self.read(name, default, |value| match value {
            Value::String(text) => text.parse().ok(),
            value => value.as_bool(),
        })
    }

    fn number<N: TryFrom<i64>>(&self, name: &str, default: N) -> io::Result<N> {
        self.read(name, default, |value| {
            let number = match value {
                Value::String(text) => text.parse().ok()?,
                value => value.as_integer()?,
            };
            number.try_into().ok()
        })
    }

    /// How many a second, or 0 for no limit.
    fn rate(&self, name: &str, default: f64) -> io::Result<f64> {
        self.read(name, default, |value| {
            let whole = value.as_integer().map(|rate| rate as f64);
            let rate = whole.or_else(|| value.as_float())?;
            (rate >= 0.0 && rate.is_finite()).then_some(rate)
        })
    }

    fn duration(&self, name: &str, default: Duration) -> io::Result<Duration> {
        self.read(name, default, |value| duration(value.as_str()?))
    }

    /// Where to listen, as `host:port`.
    fn address(&self, name: &str, default: &str) -> io::Result<Option<String>> {
        let text = self.text(name, default)?;
        let place = text
            .split_once("://")
            .map_or(text.as_str(), |(_, place)| place);
        Ok(match place {
            "" => None,
            place if place.starts_with(':') => Some(format!("0.0.0.0{place}")),
            place => Some(place.to_string()),
        })
    }

    /// What is between commas.
    fn list<T, C>(&self, name: &str) -> io::Result<C>
    where
        T: FromStr<Err: ToString>,
        C: FromIterator<T>,
    {
        let text = self.text(name, "")?;
        let items = text
            .split(',')
            .map(str::trim)
            .filter(|item| !item.is_empty());
        items.map(|item| item.parse().map_err(odd)).collect()
    }

    /// A number for which Tenderdash takes its default, or no limit, when it is 0.
    fn number_or_zero(&self, name: &str, default: usize) -> io::Result<usize> {
        Ok(match self.number(name, default)? {
            0 => default,
            number => number,
        })
    }

    fn refuse_text(&self, name: &str) -> io::Result<()> {
        match self.text(name, "")?.is_empty() {
            true => Ok(()),
            false => Err(odd(format!("this engine has no {}.{name}", self.name))),
        }
    }

    fn refuse(&self, name: &str) -> io::Result<()> {
        match self.flag(name, false)? {
            true => Err(odd(format!("this engine has no {}.{name}", self.name))),
            false => Ok(()),
        }
    }
}

fn read_signer(keys: &Section<'_>, root: &Path, mode: Mode) -> io::Result<SignerSettings> {
    let core = keys.text("core-rpc-host", "")?;
    if mode == Mode::Validator && core.is_empty() {
        // The key file is there also when another program is to sign.
        keys.refuse_text("laddr")?;
    }
    Ok(match core.is_empty() {
        true => SignerSettings::File(
            root.join(keys.text("key-file", "config/priv_validator_key.json")?),
        ),
        false => SignerSettings::Core {
            host: core,
            user: keys.text("core-rpc-username", "")?,
            password: keys.text("core-rpc-password", "")?,
        },
    })
}

/// Where Tenderdash keeps what can be moved.
fn read_places(
    main: &Section<'_>,
    keys: &Section<'_>,
    blocks: &Section<'_>,
    root: &Path,
    signer: &SignerSettings,
) -> io::Result<Places> {
    let data = root.join(main.text("db-dir", "data")?);
    let state = keys.text("state-file", "data/priv_validator_state.json")?;
    Ok(Places {
        engine: data.join("engine"),
        data,
        backend: main.text("db-backend", "goleveldb")?,
        wal: root.join(blocks.text("wal-file", "data/cs.wal/wal")?),
        sign_state: matches!(signer, SignerSettings::File(_)).then(|| root.join(state)),
    })
}

fn read_peers(p2p: &Section<'_>) -> io::Result<PeerSettings> {
    p2p.refuse("allowlist-only")?;
    let limits = PeerSettings::default();
    Ok(PeerSettings {
        persistent: p2p.list("persistent-peers")?,
        bootstrap: p2p.list("bootstrap-peers")?,
        private: p2p.list("private-peer-ids")?,
        max_connected: p2p.number_or_zero("max-connections", limits.max_connected)?,
        max_outgoing: p2p.number_or_zero("max-outgoing-connections", limits.max_outgoing)?,
        ..limits
    })
}

/// The block this node is told to trust, if any.
fn read_trusted(anchor: &Section<'_>) -> io::Result<Option<TrustAnchor>> {
    let height = anchor.number("height", 0)?;
    let hash = hex::decode(anchor.text("hash", "")?).map_err(odd)?;
    match (height, hash.len()) {
        (0, 0) => Ok(None),
        (1.., 32) => Ok(Some(TrustAnchor { height, hash })),
        _ => Err(odd(
            "witness-trust-anchor takes a height and the hash of the block there",
        )),
    }
}

fn read_mempool(pool: &Section<'_>) -> io::Result<MempoolSettings> {
    if !pool.flag("broadcast", true)? {
        warn!("this engine passes transactions on, whatever mempool.broadcast says");
    }
    let limits = MempoolSettings::default();
    let age = pool.duration("ttl-duration", Duration::ZERO)?;
    Ok(MempoolSettings {
        max_transactions: pool.number("size", limits.max_transactions)?,
        max_bytes: pool.number("max-txs-bytes", limits.max_bytes)?,
        max_transaction: pool.number("max-tx-bytes", limits.max_transaction)?,
        remembered: pool.number("cache-size", limits.remembered)?,
        committed: pool.number("committed-cache-size", limits.committed)?,
        remembers_refused: pool.flag("keep-invalid-txs-in-cache", limits.remembers_refused)?,
        max_blocks: pool.number("ttl-num-blocks", 0)?,
        max_age: i64::try_from(age.as_millis()).map_err(odd)?,
        sent_per_second: pool.rate("tx-send-rate-limit", limits.sent_per_second)?,
    })
}

fn read_rpc_settings(rpc: &Section<'_>) -> io::Result<RpcSettings> {
    for name in ["tls-cert-file", "tls-key-file"] {
        rpc.refuse_text(name)?;
    }
    let limits = RpcSettings::default();
    let check_time = rpc.duration("timeout-broadcast-tx", Duration::from_secs(1))?;
    let window = rpc.duration("event-log-window-size", Duration::from_secs(30))?;
    let max_items = rpc.number("event-log-max-items", 0)?;
    Ok(RpcSettings {
        max_connections: rpc.number_or_zero("max-open-connections", limits.max_connections)?,
        max_listeners: rpc.number("max-subscription-clients", limits.max_listeners)?,
        max_body: rpc.number("max-body-bytes", limits.max_body)?,
        check_time: Some(check_time).filter(|time| !time.is_zero()),
        event_log: Some(EventLogSettings { window, max_items }).filter(|log| !log.window.is_zero()),
        is_unsafe: rpc.flag("unsafe", false)?,
    })
}

impl Home {
    /// How connections to peers behave. A peer hangs up on a larger packet than it is set to, and
    /// all nodes of a network are usually set alike. Every other one takes Tenderdash's default.
    pub fn connection(&self) -> ConnectionSettings {
        let limits = ConnectionSettings::default();
        ConnectionSettings {
            max_packet: limits.max_packet.min(self.packet),
            max_received_packet: limits.max_received_packet.max(self.packet),
            ..limits
        }
    }

    /// Reads `config/config.toml` in a node's directory.
    pub fn read(root: &Path) -> io::Result<Self> {
        let text = fs::read_to_string(root.join("config").join("config.toml"))?;
        Self::from_text(root, &text)
    }

    fn from_text(root: &Path, text: &str) -> io::Result<Self> {
        let file: Table = text.parse().map_err(odd)?;
        let section = |name: &'static str| Section {
            name,
            fields: file.get(name).and_then(Value::as_table),
        };
        let main = Section {
            name: "the node",
            fields: Some(&file),
        };
        let mode = match main.text("mode", "full")?.as_str() {
            "validator" => Mode::Validator,
            "full" => Mode::Full,
            "seed" => Mode::Seed,
            mode => return Err(odd(format!("the mode {mode}"))),
        };

        let abci = section("abci");
        let transport = abci.text("transport", "socket")?;
        if !["socket", ""].contains(&transport.as_str()) && mode != Mode::Seed {
            warn!(
                transport,
                "this engine calls applications over sockets only"
            );
        }

        let keys = section("priv-validator");
        let signer = read_signer(&keys, root, mode)?;
        let blocks = section("consensus");
        let places = read_places(&main, &keys, &blocks, root, &signer)?;

        let p2p = section("p2p");
        let peers = read_peers(&p2p)?;
        let visit = p2p.duration("max-incoming-connection-time", Duration::ZERO)?;

        let mempool = read_mempool(&section("mempool"))?;
        let rpc = section("rpc");
        let rpc_settings = read_rpc_settings(&rpc)?;

        let telemetry = section("instrumentation");
        let namespace = telemetry.text("namespace", "tendermint")?;
        let metrics = match telemetry.flag("prometheus", false)? {
            true => telemetry.address("prometheus-listen-addr", ":26660")?,
            false => None,
        };

        let sync = section("statesync");
        let discovery = sync.duration("discovery-time", Duration::from_secs(15))?;
        let retention = main.number("sidecar-retention", 0)?;
        if retention < 0 {
            return Err(odd("sidecar-retention is negative"));
        }
        let place =
            |name: &str, default: &str| Ok::<_, io::Error>(root.join(main.text(name, default)?));
        Ok(Self {
            mode,
            outage: None,
            moniker: main.text("moniker", "engine")?,
            genesis: place("genesis-file", "config/genesis.json")?,
            node_key: place("node-key-file", "config/node_key.json")?,
            data: places.engine.clone(),
            places,
            app: abci.text("address", "tcp://127.0.0.1:26658")?,
            signer,
            listen: p2p
                .address("laddr", "tcp://0.0.0.0:26656")?
                .ok_or_else(|| odd("p2p.laddr is empty"))?,
            external: p2p.address("external-address", "")?,
            peers,
            receive_memory: p2p.number("recv-budget-bytes", 512 << 20)?,
            packet: p2p.number_or_zero(
                "max-packet-msg-payload-size",
                ConnectionSettings::default().max_packet,
            )?,
            longest_visit: Some(visit).filter(|visit| !visit.is_zero()),
            rpc: rpc
                .address("laddr", "tcp://127.0.0.1:26657")?
                .map(|address| (address, rpc_settings)),
            metrics: metrics.map(|address| (address, namespace)),
            mempool,
            state_sync: sync.flag("enable", false)?.then_some(discovery),
            create_empty_blocks: blocks.flag("create-empty-blocks", true)?,
            empty_block_interval: blocks
                .duration("create-empty-blocks-interval", Duration::ZERO)?,
            witness_retention: main.flag("sidecar-pruning", false)?.then_some(retention),
            trusted: read_trusted(&section("witness-trust-anchor"))?,
            witness_archives: p2p.list("witness-archive-peers")?,
        })
    }

    /// The settings of the state machine for an application that proposes this version.
    pub fn machine(&self, proposed_app_version: u64) -> Config {
        let interval = self.empty_block_interval.as_nanos();
        Config {
            create_empty_blocks: self.create_empty_blocks,
            create_empty_blocks_interval: i64::try_from(interval).unwrap_or(i64::MAX),
            proposed_app_version,
            times_repeated_blocks: false,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn should_read_durations_as_go_writes_them() {
        for (text, millis) in [
            ("0s", 0),
            ("0", 0),
            ("10ms", 10),
            ("1.5s", 1_500),
            ("168h0m0s", 604_800_000),
            ("1m30s", 90_000),
        ] {
            assert_eq!(
                duration(text),
                Some(Duration::from_millis(millis)),
                "{text}"
            );
        }
        for text in ["5", "s", "1d", "-1s"] {
            assert_eq!(duration(text), None, "{text}");
        }
    }

    #[test]
    fn should_read_the_settings_of_a_node() {
        let text = r#"
            mode = "validator"
            moniker = "one"
            db-dir = "data"
            sidecar-pruning = true
            sidecar-retention = 500
            [witness-trust-anchor]
            height = 7
            hash = "0101010101010101010101010101010101010101010101010101010101010101"
            [abci]
            address = "tcp://127.0.0.1:30000"
            [priv-validator]
            core-rpc-host = "127.0.0.1:19998"
            core-rpc-username = "user"
            [rpc]
            laddr = "tcp://0.0.0.0:26657"
            [p2p]
            laddr = "tcp://:26656"
            external-address = "tcp://192.0.2.1:26656"
            persistent-peers = "43752d5b8a2cec9415609316c412f94de134b422@192.0.2.2:26656"
            max-connections = 40
            witness-archive-peers = "43752d5b8a2cec9415609316c412f94de134b423@192.0.2.3:26656"
            [statesync]
            enable = true
            discovery-time = "5s"
            fetchers = "4"
            [consensus]
            create-empty-blocks-interval = "3m0s"
        "#;
        let home = Home::from_text(Path::new("/node"), text).expect("settings");
        assert_eq!(home.mode, Mode::Validator);
        assert_eq!(home.genesis, Path::new("/node/config/genesis.json"));
        assert_eq!(home.data, Path::new("/node/data/engine"));
        assert_eq!(home.places.wal, Path::new("/node/data/cs.wal/wal"));
        assert_eq!(home.places.sign_state, None);
        assert_eq!(home.listen, "0.0.0.0:26656");
        assert_eq!(home.external.as_deref(), Some("192.0.2.1:26656"));
        let (address, limits) = home.rpc.as_ref().expect("it answers calls");
        assert_eq!(address, "0.0.0.0:26657");
        assert_eq!(*limits, RpcSettings::default());
        assert_eq!(home.peers.persistent.len(), 1);
        assert_eq!(home.peers.max_connected, 40);
        assert_eq!(home.state_sync, Some(Duration::from_secs(5)));
        assert_eq!(home.witness_retention, Some(500));
        assert_eq!(home.witness_archives.len(), 1);
        let hash = vec![1; 32];
        assert_eq!(home.trusted, Some(TrustAnchor { height: 7, hash }));
        assert_eq!(
            home.machine(1).create_empty_blocks_interval,
            180_000_000_000
        );
        let core = SignerSettings::Core {
            host: "127.0.0.1:19998".to_string(),
            user: "user".to_string(),
            password: String::new(),
        };
        assert_eq!(home.signer, core);
    }

    #[test]
    fn should_send_no_larger_packets_than_its_network_takes() {
        for (text, sent, received) in [
            ("", 1400, 10_240),
            ("[p2p]\nmax-packet-msg-payload-size = 0", 1400, 10_240),
            ("[p2p]\nmax-packet-msg-payload-size = 1024", 1024, 10_240),
            ("[p2p]\nmax-packet-msg-payload-size = 20480", 1400, 20_480),
        ] {
            let home = Home::from_text(Path::new("/"), text).expect("settings");
            let connection = home.connection();
            assert_eq!(connection.max_packet, sent, "{text}");
            assert_eq!(connection.max_received_packet, received, "{text}");
        }
    }

    #[test]
    fn should_read_how_fast_to_pass_transactions_on() {
        for (text, rate) in [
            ("", 0.0),
            ("[mempool]\ntx-send-rate-limit = 10", 10.0),
            ("[mempool]\ntx-send-rate-limit = 0.5", 0.5),
        ] {
            let home = Home::from_text(Path::new("/"), text).expect("settings");
            assert_eq!(home.mempool.sent_per_second, rate, "{text}");
        }
    }

    #[test]
    fn should_refuse_settings_it_cannot_follow() {
        for text in [
            "mode = \"archive\"",
            "[p2p]\nallowlist-only = true",
            "[rpc]\ntls-cert-file = \"cert.pem\"",
            "mode = \"validator\"\n[priv-validator]\nladdr = \"tcp://127.0.0.1:1\"",
            "[p2p]\npersistent-peers = \"nobody\"",
            "[witness-trust-anchor]\nheight = 5",
            "[witness-trust-anchor]\nhash = \"01\"",
            "sidecar-retention = -1",
            "[mempool]\nttl-duration = \"soon\"",
            "[mempool]\ntx-send-rate-limit = -1",
        ] {
            assert!(Home::from_text(Path::new("/"), text).is_err(), "{text}");
        }
    }
}
