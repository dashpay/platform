//! Exercises what protocol version 16 adds, one scenario at a time, against a running
//! network: a devnet, or a local network after its upgrade.
//!
//! Every scenario works on the identity `register-identity` registered, read from the
//! credentials file that script wrote (`--creds`). Each prints what it sends, then what the
//! network answered: `ACCEPTED`, or `REFUSED` with the consensus error code. The exit status
//! is zero when the answer is the expected one: accepted, or, with `--expect-error-code`,
//! refused with that code.
//!
//! | Scenario | What it sends |
//! |---|---|
//! | `status` | nothing: prints the protocol version and where each emergency switch stands |
//! | `add-key` | an identity update adding one key of a key type, with its proof of possession where the type has one |
//! | `fund-address` | a credit transfer from the identity to new `P2pqkh` addresses, or to a new `P2pqsh` key set, or to a `P2pkh` address, which protocol version 16 refuses as a receiver |
//! | `spend-addresses` | a transfer from addresses this script funded, with the witness form asked for |
//! | `emergency-switch` | a masternode's flip of an emergency switch |
//!
//! A private key is written to the credentials file before the transition that uses it is
//! sent, so that credits sent to an address are never left without the key that spends them.
//! No key is printed.
//!
//! The Rust client signers (`simple-signer`, the platform wallet) make one witness form for
//! a `P2pqkh` address, the one that carries the public key and does not ask to have it
//! stored, and none for a `P2pqsh` address. The other forms are made here, from DPP's
//! constructors.

// The errors are dpp's `ProtocolError`, which a signer returns, as it is.
#![allow(clippy::result_large_err)]

// The credentials file is shared with the other binaries, and this one uses a part of it.
#[allow(dead_code)]
#[path = "../creds.rs"]
mod creds;

use async_trait::async_trait;
use clap::{Parser, Subcommand};
use creds::{append_creds, read_creds};
use dash_sdk::platform::fetch_current_no_parameters::FetchCurrent;
use dash_sdk::platform::transition::broadcast::BroadcastStateTransition;
use dash_sdk::platform::transition::masternode_vote_keys::{
    put_masternode_vote, voter_identity_voting_key, MasternodeVoteFailure,
};
use dash_sdk::platform::transition::transfer_address_funds::TransferAddressFunds;
use dash_sdk::platform::transition::transfer_to_addresses::TransferToAddresses;
use dash_sdk::platform::transition::update_identity::{update_signing_key, UpdateSigningKey};
use dash_sdk::platform::types::epoch::Epoch;
use dash_sdk::platform::{Fetch, Identifier, Identity};
use dash_sdk::{Sdk, SdkBuilder};
use dpp::address_funds::{
    AddressFundsFeeStrategyStep, AddressKeySet, AddressKeySetKey, AddressPublicKey, AddressWitness,
    P2pqshSigningKey, PlatformAddress,
};
use dpp::consensus::codes::ErrorWithCode;
use dpp::dashcore::{Network, PrivateKey, ProTxHash};
use dpp::fee::Credits;
use dpp::identity::accessors::IdentityGettersV0;
use dpp::identity::identity_public_key::accessors::v0::IdentityPublicKeyGettersV0;
use dpp::identity::identity_public_key::v0::IdentityPublicKeyV0;
use dpp::identity::signer::Signer;
use dpp::identity::{IdentityPublicKey, KeyID, KeyType, Purpose, SecurityLevel};
use dpp::platform_value::string_encoding::Encoding;
use dpp::platform_value::BinaryData;
use dpp::serialization::PlatformSerializable;
use dpp::state_transition::identity_update_transition::methods::IdentityUpdateTransitionMethodsV0;
use dpp::state_transition::identity_update_transition::IdentityUpdateTransition;
use dpp::state_transition::proof_result::StateTransitionProofResult;
use dpp::version::PlatformVersion;
use dpp::voting::emergency_switch::EmergencySwitch;
use dpp::ProtocolError;
use rand::rngs::StdRng;
use rand::{RngCore, SeedableRng};
use rs_dapi_client::{Address as DapiAddress, AddressList};
use simple_signer::signer::SimpleSigner;
use std::collections::BTreeMap;
use std::fmt::{Debug, Formatter};
use std::process::ExitCode;
use std::str::FromStr;
use std::time::{SystemTime, UNIX_EPOCH};

#[derive(Parser, Debug)]
#[command(
    name = "protocol-16-features",
    about = "Exercise what protocol version 16 adds, one scenario at a time"
)]
struct Args {
    /// DAPI addresses, comma separated (https://host:port)
    #[arg(short = 'a', long = "address")]
    address: String,

    /// The network: mainnet, testnet, devnet or regtest
    #[arg(short = 'n', long = "network", default_value = "regtest")]
    network: String,

    /// Dash Core RPC host, which the SDK reads quorum public keys from
    #[arg(long = "core-host", default_value = "127.0.0.1")]
    core_host: String,

    /// Dash Core RPC port
    #[arg(long = "core-port", default_value = "20002")]
    core_port: u16,

    /// Dash Core RPC user. The password is read from CORE_RPC_PASSWORD
    #[arg(long = "core-rpc-user", default_value = "dashrpc")]
    core_rpc_user: String,

    /// The credentials file `register-identity` wrote, which this script reads the identity
    /// from and appends the keys it generates to
    #[arg(long = "creds")]
    creds: String,

    /// The consensus error code the network is expected to refuse the transition with.
    /// Without it the transition is expected to be accepted
    #[arg(long = "expect-error-code")]
    expect_error_code: Option<u32>,

    #[command(subcommand)]
    scenario: Scenario,
}

#[derive(Subcommand, Debug, Clone, PartialEq, Eq)]
enum Scenario {
    /// Print the protocol version and where each emergency switch stands
    Status,

    /// Add a key of one key type to the identity
    AddKey {
        /// The key type's number (5 ML_DSA_65 ... 12 ML_DSA_44; 0 to 4 are the classical ones)
        #[arg(long = "key-type")]
        key_type: u8,

        /// authentication, encryption, decryption, transfer or voting
        #[arg(long = "purpose", default_value = "authentication")]
        purpose: String,

        /// master, critical, high or medium
        #[arg(long = "security-level", default_value = "high")]
        security_level: String,

        /// Give the key an expiry this many seconds from now: a temporary key
        #[arg(long = "expires-in-seconds")]
        expires_in_seconds: Option<u64>,
    },

    /// Send credits from the identity to new platform addresses
    FundAddress {
        /// p2pqkh: the hash of one post-quantum key. p2pqsh: a set of keys with a threshold.
        /// p2pkh: a classical address, which protocol version 16 refuses as a receiver
        #[arg(long = "kind", default_value = "p2pqkh")]
        kind: String,

        /// The key type of the address's keys: 5 (ML_DSA_65), 8 (SLH_DSA_SHA2_128S) or 11
        /// (ML_DSA_65_ECDSA_P384)
        #[arg(long = "key-type", default_value = "5")]
        key_type: u8,

        /// How many addresses to fund in the one transition (p2pqkh only)
        #[arg(long = "count", default_value = "1")]
        count: u16,

        /// The keys of a p2pqsh set
        #[arg(long = "keys", default_value = "3")]
        keys: u8,

        /// How many keys of a p2pqsh set sign a spend
        #[arg(long = "threshold", default_value = "2")]
        threshold: u8,

        /// Credits sent to each address
        #[arg(long = "credits", default_value = "2000000000")]
        credits: Credits,

        /// The identity key that signs the transfer; the SDK chooses one when absent
        #[arg(long = "signing-key-id")]
        signing_key_id: Option<KeyID>,
    },

    /// Spend from addresses this script funded
    SpendAddresses {
        /// The numbers of the addresses to spend from, as `fund-address` printed them, comma
        /// separated. Twelve ML_DSA_65 inputs carrying their keys make a transition of about
        /// 63,300 bytes; thirteen pass the 65,535 byte limit
        #[arg(long = "from", value_delimiter = ',', required = true)]
        from: Vec<u32>,

        /// The witness of a p2pqkh input. carry: the public key, not stored. store: the
        /// public key, with the request to store it. stored: no public key, verified with
        /// the stored one
        #[arg(long = "witness", default_value = "carry")]
        witness: String,

        /// Where the credits go. new: a new p2pqkh address. p2pkh: a classical address,
        /// which protocol version 16 refuses as a receiver
        #[arg(long = "to", default_value = "new")]
        to: String,

        /// Credits spent from each input
        #[arg(long = "credits", default_value = "500000000")]
        credits: Credits,
    },

    /// Flip an emergency switch, or withdraw the flip, as one masternode. The voting key is
    /// read from MASTERNODE_VOTING_KEY_WIF
    EmergencySwitch {
        /// The switch's id, as `status` lists it
        #[arg(long = "switch")]
        switch: u16,

        /// Withdraw the masternode's flip instead of flipping
        #[arg(long = "withdraw")]
        withdraw: bool,

        /// The masternode's ProTxHash, in hex
        #[arg(long = "pro-tx-hash")]
        pro_tx_hash: String,
    },
}

fn parse_network(s: &str) -> Result<Network, String> {
    match s.to_lowercase().as_str() {
        "mainnet" | "main" => Ok(Network::Mainnet),
        "testnet" | "test" => Ok(Network::Testnet),
        "devnet" | "dev" => Ok(Network::Devnet),
        "regtest" | "local" => Ok(Network::Regtest),
        other => Err(format!("unknown network '{other}'")),
    }
}

fn parse_dapi_addresses(arg: &str) -> Result<Vec<DapiAddress>, String> {
    let addresses = arg
        .split(',')
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|s| {
            s.parse::<DapiAddress>()
                .map_err(|e| format!("failed to parse address '{s}': {e}"))
        })
        .collect::<Result<Vec<DapiAddress>, String>>()?;
    if addresses.is_empty() {
        return Err("--address holds no DAPI address".to_string());
    }
    Ok(addresses)
}

fn parse_purpose(s: &str) -> Result<Purpose, String> {
    match s.to_lowercase().as_str() {
        "authentication" => Ok(Purpose::AUTHENTICATION),
        "encryption" => Ok(Purpose::ENCRYPTION),
        "decryption" => Ok(Purpose::DECRYPTION),
        "transfer" => Ok(Purpose::TRANSFER),
        "voting" => Ok(Purpose::VOTING),
        other => Err(format!("unknown purpose '{other}'")),
    }
}

fn parse_security_level(s: &str) -> Result<SecurityLevel, String> {
    match s.to_lowercase().as_str() {
        "master" => Ok(SecurityLevel::MASTER),
        "critical" => Ok(SecurityLevel::CRITICAL),
        "high" => Ok(SecurityLevel::HIGH),
        "medium" => Ok(SecurityLevel::MEDIUM),
        other => Err(format!("unknown security level '{other}'")),
    }
}

fn parse_key_type(number: u8) -> Result<KeyType, String> {
    KeyType::try_from(number).map_err(|_| format!("unknown key type {number}"))
}

/// The witness a spend from a `P2pqkh` address carries.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum WitnessForm {
    /// The public key, with no request to store it.
    Carry,
    /// The public key, with the request to store it for the address.
    Store,
    /// No public key: the node verifies with the one stored for the address.
    Stored,
}

fn parse_witness_form(s: &str) -> Result<WitnessForm, String> {
    match s.to_lowercase().as_str() {
        "carry" => Ok(WitnessForm::Carry),
        "store" => Ok(WitnessForm::Store),
        "stored" => Ok(WitnessForm::Stored),
        other => Err(format!(
            "unknown witness form '{other}': carry, store or stored"
        )),
    }
}

/// The bytes the private key of `key_type` takes: the 64 byte seed of an ML-KEM key, the 48
/// byte scalar of an ECDSA_P384 key, the 80 bytes of an ML_DSA_65_ECDSA_P384 key (a 32 byte
/// seed and a 48 byte scalar), and 32 bytes for every other type.
fn private_key_size(key_type: KeyType) -> usize {
    match key_type {
        KeyType::ML_KEM_768 | KeyType::ML_KEM_1024 => 64,
        KeyType::ECDSA_P384 => 48,
        KeyType::ML_DSA_65_ECDSA_P384 => 80,
        _ => 32,
    }
}

fn random_private_key(key_type: KeyType, rng: &mut StdRng) -> Vec<u8> {
    let mut private_key = vec![0u8; private_key_size(key_type)];
    rng.fill_bytes(&mut private_key);
    private_key
}

/// An address this script funded, with what spends from it.
#[derive(Clone, PartialEq, Eq)]
enum AddressEntry {
    /// The hash of one post-quantum key.
    P2pqkh {
        key_type: KeyType,
        private_key: Vec<u8>,
    },
    /// A set of post-quantum keys, `threshold` of which sign a spend.
    P2pqsh {
        threshold: u8,
        key_type: KeyType,
        private_keys: Vec<Vec<u8>>,
    },
}

// Never prints a private key.
impl Debug for AddressEntry {
    fn fmt(&self, f: &mut Formatter<'_>) -> std::fmt::Result {
        match self {
            AddressEntry::P2pqkh { key_type, .. } => write!(f, "P2pqkh({key_type:?})"),
            AddressEntry::P2pqsh {
                threshold,
                key_type,
                private_keys,
            } => write!(
                f,
                "P2pqsh({threshold} of {} {key_type:?})",
                private_keys.len()
            ),
        }
    }
}

impl AddressEntry {
    /// The line of the credentials file that holds the entry.
    fn encode(&self) -> String {
        match self {
            AddressEntry::P2pqkh {
                key_type,
                private_key,
            } => format!("p2pqkh:{}:{}", *key_type as u8, hex::encode(private_key)),
            AddressEntry::P2pqsh {
                threshold,
                key_type,
                private_keys,
            } => format!(
                "p2pqsh:{threshold}:{}:{}",
                *key_type as u8,
                private_keys
                    .iter()
                    .map(hex::encode)
                    .collect::<Vec<_>>()
                    .join(",")
            ),
        }
    }

    fn decode(line: &str) -> Result<Self, String> {
        let malformed = || {
            format!(
                "malformed address entry '{}...'",
                &line[..line.len().min(12)]
            )
        };
        let key_type = |number: &str| {
            number
                .parse::<u8>()
                .map_err(|_| malformed())
                .and_then(parse_key_type)
        };
        let private_key = |text: &str| hex::decode(text).map_err(|_| malformed());
        match line.split(':').collect::<Vec<_>>().as_slice() {
            ["p2pqkh", number, key] => Ok(AddressEntry::P2pqkh {
                key_type: key_type(number)?,
                private_key: private_key(key)?,
            }),
            ["p2pqsh", threshold, number, keys] => Ok(AddressEntry::P2pqsh {
                threshold: threshold.parse().map_err(|_| malformed())?,
                key_type: key_type(number)?,
                private_keys: keys.split(',').map(private_key).collect::<Result<_, _>>()?,
            }),
            _ => Err(malformed()),
        }
    }

    /// The public key of each key of a `P2pqsh` set, in the set's order.
    fn set_public_keys(
        key_type: KeyType,
        private_keys: &[Vec<u8>],
    ) -> Result<Vec<Vec<u8>>, ProtocolError> {
        private_keys
            .iter()
            .map(|private_key| AddressKeySet::public_key_from_private_key(key_type, private_key))
            .collect()
    }

    fn address(&self, platform_version: &PlatformVersion) -> Result<PlatformAddress, String> {
        match self {
            AddressEntry::P2pqkh {
                key_type,
                private_key,
            } => AddressPublicKey::from_private_key(*key_type, private_key)
                .map(|public_key| public_key.address())
                .map_err(|e| format!("no P2pqkh address of the key: {e}")),
            AddressEntry::P2pqsh {
                threshold,
                key_type,
                private_keys,
            } => {
                let keys = Self::set_public_keys(*key_type, private_keys)
                    .and_then(|public_keys| {
                        public_keys
                            .iter()
                            .map(|public_key| {
                                Ok(AddressKeySetKey {
                                    key_type: *key_type,
                                    key_hash: AddressKeySet::key_hash(*key_type, public_key)?,
                                })
                            })
                            .collect::<Result<Vec<_>, ProtocolError>>()
                    })
                    .map_err(|e| format!("no key set of the keys: {e}"))?;
                AddressKeySet::new(*threshold, keys, platform_version)
                    .map(|set| set.address())
                    .map_err(|e| format!("no P2pqsh address of the key set: {e}"))
            }
        }
    }
}

/// Signs for the addresses this script funded, each `P2pqkh` input with the witness form
/// asked for.
struct AddressSigner {
    entries: BTreeMap<PlatformAddress, AddressEntry>,
    form: WitnessForm,
}

impl Debug for AddressSigner {
    fn fmt(&self, f: &mut Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AddressSigner")
            .field("addresses", &self.entries.len())
            .field("form", &self.form)
            .finish()
    }
}

#[async_trait]
impl Signer<PlatformAddress> for AddressSigner {
    async fn sign(
        &self,
        _key: &PlatformAddress,
        _data: &[u8],
    ) -> Result<BinaryData, ProtocolError> {
        Err(ProtocolError::Generic(
            "an address signs with a witness".to_string(),
        ))
    }

    async fn sign_create_witness(
        &self,
        key: &PlatformAddress,
        data: &[u8],
    ) -> Result<AddressWitness, ProtocolError> {
        match self.entries.get(key) {
            Some(AddressEntry::P2pqkh {
                key_type,
                private_key,
            }) => match self.form {
                WitnessForm::Carry => {
                    AddressWitness::p2pqkh_from_private_key(*key_type, private_key, data, false)
                }
                WitnessForm::Store => {
                    AddressWitness::p2pqkh_from_private_key(*key_type, private_key, data, true)
                }
                WitnessForm::Stored => {
                    AddressWitness::p2pqkh_stored_key_from_private_key(*key_type, private_key, data)
                }
            },
            Some(AddressEntry::P2pqsh {
                threshold,
                key_type,
                private_keys,
            }) => {
                // The first `threshold` keys sign; the others are given by their public keys
                let public_keys = AddressEntry::set_public_keys(*key_type, private_keys)?;
                let keys: Vec<(KeyType, P2pqshSigningKey<'_>)> = private_keys
                    .iter()
                    .zip(&public_keys)
                    .enumerate()
                    .map(|(position, (private_key, public_key))| {
                        if position < usize::from(*threshold) {
                            (*key_type, P2pqshSigningKey::PrivateKey(private_key))
                        } else {
                            (*key_type, P2pqshSigningKey::PublicKey(public_key))
                        }
                    })
                    .collect();
                AddressWitness::p2pqsh_from_keys(*threshold, &keys, data)
            }
            None => Err(ProtocolError::Generic(
                "no key held for the address".to_string(),
            )),
        }
    }

    fn can_sign_with(&self, key: &PlatformAddress) -> bool {
        self.entries.contains_key(key)
    }
}

/// What the network, or the client before it, answered.
#[derive(Debug, PartialEq, Eq)]
enum Verdict {
    Accepted,
    /// Refused, with the consensus error code where the refusal carries one.
    Refused(Option<u32>),
}

/// Whether `verdict` is the one expected: accepted, or refused with `expected_code`.
fn is_expected(verdict: &Verdict, expected_code: Option<u32>) -> bool {
    match (verdict, expected_code) {
        (Verdict::Accepted, None) => true,
        (Verdict::Refused(Some(code)), Some(expected)) => *code == expected,
        _ => false,
    }
}

fn verdict_of_sdk<T: Debug>(result: Result<T, dash_sdk::Error>) -> Verdict {
    match result {
        Ok(value) => {
            let mut shown = format!("{value:?}");
            shown.truncate(400);
            println!("ACCEPTED: {shown}");
            Verdict::Accepted
        }
        Err(error) => {
            let code = error.consensus_error().map(|consensus| consensus.code());
            match code {
                Some(code) => println!("REFUSED with consensus error {code}: {error}"),
                None => println!("REFUSED: {error}"),
            }
            Verdict::Refused(code)
        }
    }
}

/// A refusal the client made before anything was sent.
fn verdict_of_client(error: ProtocolError) -> Verdict {
    let code = match &error {
        ProtocolError::ConsensusError(consensus) => Some(consensus.code()),
        _ => None,
    };
    match code {
        Some(code) => {
            println!("REFUSED by the client, nothing sent, consensus error {code}: {error}")
        }
        None => println!("REFUSED by the client, nothing sent: {error}"),
    }
    Verdict::Refused(code)
}

/// The identity of the credentials file, as the network holds it, and a signer holding the
/// private key of each of its keys the file has.
async fn load_identity(
    sdk: &Sdk,
    creds: &BTreeMap<String, String>,
) -> Result<(Identity, SimpleSigner), String> {
    let id = creds
        .get("IDENTITY_ID")
        .ok_or("the credentials file holds no IDENTITY_ID: run register-identity first")?;
    let id = Identifier::from_string(id, Encoding::Base58)
        .map_err(|e| format!("IDENTITY_ID is no identifier: {e}"))?;
    let identity = Identity::fetch(sdk, id)
        .await
        .map_err(|e| format!("failed to fetch the identity: {e}"))?
        .ok_or("the network holds no such identity")?;
    let mut signer = SimpleSigner::default();
    for key in identity.public_keys().values() {
        let Some(private_key) = identity_private_key(creds, key.id())? else {
            continue;
        };
        match <[u8; 32]>::try_from(private_key.as_slice()) {
            Ok(private_key) => signer.add_identity_public_key(key.clone(), private_key),
            Err(_) => {
                signer.add_identity_public_key_with_private_key_bytes(key.clone(), private_key)
            }
        }
    }
    Ok((identity, signer))
}

/// The private key the credentials file holds for the identity key `id`: a WIF for a
/// secp256k1 key `register-identity` generated, hex for any other.
fn identity_private_key(
    creds: &BTreeMap<String, String>,
    id: KeyID,
) -> Result<Option<Vec<u8>>, String> {
    for suffix in ["PRIVATE_KEY_HEX", "SEED_HEX"] {
        if let Some(text) = creds.get(&format!("IDENTITY_KEY_{id}_{suffix}")) {
            return hex::decode(text)
                .map(Some)
                .map_err(|_| format!("IDENTITY_KEY_{id}_{suffix} is not hex"));
        }
    }
    match creds.get(&format!("IDENTITY_KEY_{id}_WIF")) {
        Some(wif) => PrivateKey::from_wif(wif)
            .map(|key| Some(key.inner.to_bytes().to_vec()))
            .map_err(|_| format!("IDENTITY_KEY_{id}_WIF is no WIF")),
        None => Ok(None),
    }
}

/// The addresses of the credentials file, by the number `fund-address` gave each.
fn address_entries(
    creds: &BTreeMap<String, String>,
) -> Result<BTreeMap<u32, AddressEntry>, String> {
    creds
        .iter()
        .filter_map(|(key, value)| {
            let number = key.strip_prefix("ADDRESS_")?.parse::<u32>().ok()?;
            Some(AddressEntry::decode(value).map(|entry| (number, entry)))
        })
        .collect()
}

/// The protocol version the network runs, learned from a proved answer.
async fn network_platform_version(sdk: &Sdk) -> Result<&'static PlatformVersion, String> {
    Epoch::fetch_current(sdk)
        .await
        .map_err(|e| format!("could not learn the network's protocol version: {e}"))?;
    let info = sdk.protocol_version_info();
    let verified = info
        .verified_version
        .ok_or("the network's protocol version was not verified")?;
    PlatformVersion::get(verified).map_err(|_| {
        format!("the network runs protocol version {verified}, newer than this tool knows")
    })
}

#[tokio::main]
async fn main() -> ExitCode {
    match run().await {
        Ok(true) => ExitCode::SUCCESS,
        Ok(false) => {
            eprintln!("the answer is not the expected one");
            ExitCode::from(2)
        }
        Err(error) => {
            eprintln!("error: {error}");
            ExitCode::FAILURE
        }
    }
}

async fn run() -> Result<bool, String> {
    let args = Args::parse();
    let network = parse_network(&args.network)?;
    let core_password = std::env::var("CORE_RPC_PASSWORD")
        .map_err(|_| "CORE_RPC_PASSWORD is not set".to_string())?;
    let sdk: Sdk = SdkBuilder::new(AddressList::from_iter(parse_dapi_addresses(&args.address)?))
        .with_network(network)
        .with_core(
            &args.core_host,
            args.core_port,
            &args.core_rpc_user,
            &core_password,
        )
        .build()
        .map_err(|e| format!("failed to build the SDK: {e}"))?;
    let platform_version = network_platform_version(&sdk).await?;
    println!(
        "the network runs protocol version {}",
        platform_version.protocol_version
    );
    let creds = read_creds(&args.creds)?;
    let mut rng = StdRng::from_entropy();

    let verdict = match args.scenario {
        Scenario::Status => {
            let snapshot = sdk
                .emergency_switch_snapshot()
                .await
                .map_err(|e| format!("failed to read the emergency switches: {e}"))?;
            for entry in snapshot.switches() {
                println!(
                    "switch {} {}: {:?}, {:?}",
                    entry.switch().id(),
                    entry.switch(),
                    entry.effect(),
                    entry.status()
                );
            }
            Verdict::Accepted
        }

        Scenario::AddKey {
            key_type,
            purpose,
            security_level,
            expires_in_seconds,
        } => {
            let key_type = parse_key_type(key_type)?;
            let purpose = parse_purpose(&purpose)?;
            let security_level = parse_security_level(&security_level)?;
            let (identity, mut signer) = load_identity(&sdk, &creds).await?;
            let private_key = random_private_key(key_type, &mut rng);
            let data = key_type
                .public_key_data_from_private_key_slice(&private_key, network)
                .map_err(|e| format!("no public key of the generated private key: {e}"))?;
            let id = identity.public_keys().keys().max().map_or(0, |id| id + 1);
            let mut key: IdentityPublicKey = IdentityPublicKeyV0 {
                id,
                purpose,
                security_level,
                contract_bounds: None,
                key_type,
                read_only: false,
                data: data.into(),
                disabled_at: None,
            }
            .into();
            if let Some(seconds) = expires_in_seconds {
                let now = SystemTime::now()
                    .duration_since(UNIX_EPOCH)
                    .map_err(|e| e.to_string())?
                    .as_millis() as u64;
                key = key.with_limits(None, Some(now + seconds * 1_000));
            }
            append_creds(
                &args.creds,
                &[(
                    format!("IDENTITY_KEY_{id}_PRIVATE_KEY_HEX"),
                    hex::encode(&private_key),
                )],
            )?;
            // The signer makes the key's proof of possession, where its type has one
            match <[u8; 32]>::try_from(private_key.as_slice()) {
                Ok(private_key) => signer.add_identity_public_key(key.clone(), private_key),
                Err(_) => {
                    signer.add_identity_public_key_with_private_key_bytes(key.clone(), private_key)
                }
            }
            let UpdateSigningKey::Signable(master_key) = update_signing_key(&identity, &signer)
            else {
                return Err(
                    "the credentials file holds no private key of a master key of the identity"
                        .to_string(),
                );
            };
            let nonce = sdk
                .get_identity_nonce(identity.id(), true, None)
                .await
                .map_err(|e| format!("failed to fetch the identity nonce: {e}"))?;
            println!(
                "SENDING an identity update adding key {id}: {key_type:?}, {purpose:?}, \
                 {security_level:?}, {} bytes of key data{}; signed with master key {} ({:?})",
                key.data().len(),
                if expires_in_seconds.is_some() {
                    ", with an expiry"
                } else {
                    ""
                },
                master_key.id(),
                master_key.key_type(),
            );
            let transition = IdentityUpdateTransition::try_from_identity_with_signer(
                &identity,
                &master_key.id(),
                vec![key],
                vec![],
                nonce,
                0,
                &signer,
                platform_version,
                None,
            )
            .await;
            match transition {
                Err(error) => verdict_of_client(error),
                Ok(transition) => {
                    let size = transition
                        .serialize_to_bytes()
                        .map_err(|e| format!("failed to serialize the transition: {e}"))?
                        .len();
                    println!("the transition takes {size} bytes");
                    verdict_of_sdk(
                        transition
                            .broadcast_and_wait::<StateTransitionProofResult>(&sdk, None)
                            .await,
                    )
                }
            }
        }

        Scenario::FundAddress {
            kind,
            key_type,
            count,
            keys,
            threshold,
            credits,
            signing_key_id,
        } => {
            let key_type = parse_key_type(key_type)?;
            let (identity, signer) = load_identity(&sdk, &creds).await?;
            let next_number = address_entries(&creds)?
                .keys()
                .max()
                .map_or(1, |number| number + 1);
            let mut recipients = BTreeMap::new();
            match kind.to_lowercase().as_str() {
                "p2pkh" => {
                    // Nothing can be received at it, so no key is generated for it
                    let mut hash = [0u8; 20];
                    rng.fill_bytes(&mut hash);
                    recipients.insert(PlatformAddress::P2pkh(hash), credits);
                    println!("SENDING {credits} credits from the identity to a P2pkh address");
                }
                kind @ ("p2pqkh" | "p2pqsh") => {
                    let count = if kind == "p2pqsh" { 1 } else { count };
                    let mut lines = Vec::new();
                    for number in next_number..next_number + u32::from(count) {
                        let entry = if kind == "p2pqsh" {
                            AddressEntry::P2pqsh {
                                threshold,
                                key_type,
                                private_keys: (0..keys)
                                    .map(|_| random_private_key(key_type, &mut rng))
                                    .collect(),
                            }
                        } else {
                            AddressEntry::P2pqkh {
                                key_type,
                                private_key: random_private_key(key_type, &mut rng),
                            }
                        };
                        let address = entry.address(platform_version)?;
                        println!(
                            "address {number}: {entry:?} {}",
                            address.to_bech32m_string(network)
                        );
                        lines.push((format!("ADDRESS_{number}"), entry.encode()));
                        recipients.insert(address, credits);
                    }
                    append_creds(&args.creds, &lines)?;
                    println!(
                        "SENDING {credits} credits from the identity to each of {} address(es)",
                        recipients.len()
                    );
                }
                other => return Err(format!("unknown kind '{other}': p2pqkh, p2pqsh or p2pkh")),
            }
            let signing_key = match signing_key_id {
                Some(id) => Some(
                    identity
                        .public_keys()
                        .get(&id)
                        .ok_or(format!("the identity holds no key {id}"))?,
                ),
                None => None,
            };
            if let Some(key) = signing_key {
                println!("signed with key {} ({:?})", key.id(), key.key_type());
            }
            verdict_of_sdk(
                identity
                    .transfer_credits_to_addresses(&sdk, recipients, signing_key, &signer, None)
                    .await,
            )
        }

        Scenario::SpendAddresses {
            from,
            witness,
            to,
            credits,
        } => {
            let form = parse_witness_form(&witness)?;
            let held = address_entries(&creds)?;
            let mut entries = BTreeMap::new();
            let mut inputs = BTreeMap::new();
            for number in &from {
                let entry = held
                    .get(number)
                    .ok_or(format!("the credentials file holds no address {number}"))?;
                let address = entry.address(platform_version)?;
                inputs.insert(address, credits);
                entries.insert(address, entry.clone());
            }
            let total = credits * inputs.len() as Credits;
            let recipient = match to.to_lowercase().as_str() {
                "p2pkh" => {
                    let mut hash = [0u8; 20];
                    rng.fill_bytes(&mut hash);
                    PlatformAddress::P2pkh(hash)
                }
                "new" => {
                    let number = held.keys().max().map_or(1, |number| number + 1);
                    let entry = AddressEntry::P2pqkh {
                        key_type: KeyType::ML_DSA_65,
                        private_key: random_private_key(KeyType::ML_DSA_65, &mut rng),
                    };
                    let address = entry.address(platform_version)?;
                    append_creds(
                        &args.creds,
                        &[(format!("ADDRESS_{number}"), entry.encode())],
                    )?;
                    println!(
                        "address {number}: {entry:?} {}",
                        address.to_bech32m_string(network)
                    );
                    address
                }
                other => return Err(format!("unknown recipient '{other}': new or p2pkh")),
            };
            println!(
                "SENDING an address funds transfer of {total} credits from {} input(s) {from:?}, \
                 witness form {form:?}, to {}",
                inputs.len(),
                recipient.to_bech32m_string(network)
            );
            let signer = AddressSigner { entries, form };
            verdict_of_sdk(
                sdk.transfer_address_funds(
                    inputs,
                    BTreeMap::from([(recipient, total)]),
                    // The fee comes out of what the first input keeps
                    vec![AddressFundsFeeStrategyStep::DeductFromInput(0)],
                    &signer,
                    None,
                )
                .await,
            )
        }

        Scenario::EmergencySwitch {
            switch,
            withdraw,
            pro_tx_hash,
        } => {
            let switch = EmergencySwitch::existing(platform_version)
                .map_err(|e| e.to_string())?
                .iter()
                .copied()
                .find(|existing| existing.id() == switch)
                .ok_or(format!(
                    "no emergency switch {switch} at protocol version {}",
                    platform_version.protocol_version
                ))?;
            let pro_tx_hash = ProTxHash::from_str(&pro_tx_hash)
                .map_err(|e| format!("--pro-tx-hash is no ProTxHash: {e}"))?;
            let voting_key = std::env::var("MASTERNODE_VOTING_KEY_WIF")
                .map_err(|_| "MASTERNODE_VOTING_KEY_WIF is not set".to_string())?;
            let voting_key = PrivateKey::from_wif(&voting_key)
                .map_err(|_| "MASTERNODE_VOTING_KEY_WIF is no WIF".to_string())?;
            let PlatformAddress::P2pkh(voting_address) = PlatformAddress::from(&voting_key) else {
                return Err("a secp256k1 key gives a P2pkh address".to_string());
            };
            let mut signer = SimpleSigner::default();
            signer.add_identity_public_key(
                voter_identity_voting_key(&voting_address),
                *voting_key.inner.to_bytes(),
            );
            let vote = sdk
                .emergency_switch_vote(switch, !withdraw)
                .await
                .map_err(|e| format!("no emergency switch vote: {e}"))?;
            println!(
                "SENDING a masternode vote: masternode {pro_tx_hash} {} emergency switch {} {switch}",
                if withdraw {
                    "withdraws its flip of"
                } else {
                    "flips"
                },
                switch.id()
            );
            match put_masternode_vote(&sdk, &vote, pro_tx_hash, &voting_address, &signer, None)
                .await
            {
                Ok(recorded) => verdict_of_sdk(Ok(recorded)),
                Err(MasternodeVoteFailure::Broadcast(error)) => verdict_of_sdk::<()>(Err(*error)),
                Err(failure) => {
                    println!("REFUSED: {failure:?}");
                    Verdict::Refused(None)
                }
            }
        }
    };
    Ok(is_expected(&verdict, args.expect_error_code))
}

#[cfg(test)]
mod tests {
    use super::*;
    use clap::CommandFactory;

    fn version_16() -> &'static PlatformVersion {
        PlatformVersion::get(16).expect("expected protocol version 16")
    }

    #[test]
    fn should_declare_arguments_clap_accepts() {
        Args::command().debug_assert();
    }

    #[test]
    fn should_parse_each_scenario() {
        let parse = |scenario: &[&str]| {
            let mut arguments = vec![
                "protocol-16-features",
                "--address",
                "https://127.0.0.1:2443",
                "--creds",
                "creds.env",
            ];
            arguments.extend_from_slice(scenario);
            Args::try_parse_from(arguments)
        };
        assert_eq!(parse(&["status"]).unwrap().scenario, Scenario::Status);
        let add = parse(&[
            "--expect-error-code",
            "10541",
            "add-key",
            "--key-type",
            "0",
            "--security-level",
            "critical",
        ])
        .unwrap();
        assert_eq!(add.expect_error_code, Some(10541));
        assert_eq!(
            add.scenario,
            Scenario::AddKey {
                key_type: 0,
                purpose: "authentication".to_string(),
                security_level: "critical".to_string(),
                expires_in_seconds: None,
            }
        );
        assert_eq!(
            parse(&["spend-addresses", "--from", "1,2,3", "--witness", "stored"])
                .unwrap()
                .scenario,
            Scenario::SpendAddresses {
                from: vec![1, 2, 3],
                witness: "stored".to_string(),
                to: "new".to_string(),
                credits: 500_000_000,
            }
        );
        // A spend names its inputs, and a scenario is required
        assert!(parse(&["spend-addresses"]).is_err());
        assert!(parse(&[]).is_err());
        assert!(parse(&["emergency-switch", "--switch", "1"]).is_err());
    }

    #[test]
    fn should_parse_the_words_a_scenario_takes() {
        assert_eq!(parse_purpose("Transfer"), Ok(Purpose::TRANSFER));
        assert!(parse_purpose("owner").is_err());
        assert_eq!(parse_security_level("MEDIUM"), Ok(SecurityLevel::MEDIUM));
        assert!(parse_security_level("low").is_err());
        assert_eq!(parse_witness_form("store"), Ok(WitnessForm::Store));
        assert!(parse_witness_form("keep").is_err());
        assert_eq!(parse_key_type(12), Ok(KeyType::ML_DSA_44));
        assert!(parse_key_type(200).is_err());
        assert!(matches!(parse_network("local"), Ok(Network::Regtest)));
        assert!(parse_dapi_addresses(" , ").is_err());
    }

    /// The private key generated for each key type is one the key type gives a public key
    /// for, of the size key structure validation holds the type's data to.
    #[test]
    fn should_generate_a_private_key_each_key_type_takes() {
        let mut rng = StdRng::seed_from_u64(16);
        for (number, data_size) in [
            (5u8, 1_952),
            (6, 1_184),
            (7, 1_568),
            (8, 32),
            (9, 32),
            (10, 49),
            (11, 2_001),
            (12, 1_312),
        ] {
            let key_type = parse_key_type(number).expect("expected the key type");
            let private_key = random_private_key(key_type, &mut rng);
            let data = key_type
                .public_key_data_from_private_key_slice(&private_key, Network::Regtest)
                .unwrap_or_else(|e| panic!("{key_type:?}: {e}"));
            assert_eq!(data.len(), data_size, "{key_type:?}");
        }
    }

    #[test]
    fn should_read_an_address_entry_back_from_its_line() {
        let mut rng = StdRng::seed_from_u64(17);
        for entry in [
            AddressEntry::P2pqkh {
                key_type: KeyType::ML_DSA_65,
                private_key: random_private_key(KeyType::ML_DSA_65, &mut rng),
            },
            AddressEntry::P2pqkh {
                key_type: KeyType::ML_DSA_65_ECDSA_P384,
                private_key: random_private_key(KeyType::ML_DSA_65_ECDSA_P384, &mut rng),
            },
            AddressEntry::P2pqsh {
                threshold: 2,
                key_type: KeyType::ML_DSA_65,
                private_keys: (0..3)
                    .map(|_| random_private_key(KeyType::ML_DSA_65, &mut rng))
                    .collect(),
            },
        ] {
            let line = entry.encode();
            assert_eq!(AddressEntry::decode(&line), Ok(entry.clone()));
            // A key is never printed
            let shown = format!("{entry:?}");
            assert!(!line
                .split(':')
                .any(|part| part.len() > 16 && shown.contains(part)));
        }
        assert!(AddressEntry::decode("p2pkh:00").is_err());
        assert!(AddressEntry::decode("p2pqkh:5:zz").is_err());
    }

    /// The signer makes the witness form asked for of a `P2pqkh` address (the public key
    /// carried, carried with the request to store it, or left out) and a key set's witness
    /// of a `P2pqsh` address, and none of an address it holds no key of. Whether a witness
    /// verifies is the network's to say: nothing here verifies one.
    #[tokio::test]
    async fn should_make_witnesses_of_the_addresses_they_spend_from() {
        let mut rng = StdRng::seed_from_u64(18);
        let single = AddressEntry::P2pqkh {
            key_type: KeyType::ML_DSA_65,
            private_key: random_private_key(KeyType::ML_DSA_65, &mut rng),
        };
        let set = AddressEntry::P2pqsh {
            threshold: 2,
            key_type: KeyType::ML_DSA_65,
            private_keys: (0..3)
                .map(|_| random_private_key(KeyType::ML_DSA_65, &mut rng))
                .collect(),
        };
        let single_address = single.address(version_16()).expect("expected an address");
        let set_address = set.address(version_16()).expect("expected an address");
        assert!(matches!(single_address, PlatformAddress::P2pqkh(_)));
        assert!(matches!(set_address, PlatformAddress::P2pqsh(_)));
        let entries = BTreeMap::from([(single_address, single), (set_address, set)]);
        let data = b"the signable bytes of a transition";

        for (form, carries_key, stores_key) in [
            (WitnessForm::Carry, true, false),
            (WitnessForm::Store, true, true),
            (WitnessForm::Stored, false, false),
        ] {
            let signer = AddressSigner {
                entries: entries.clone(),
                form,
            };
            assert!(signer.can_sign_with(&single_address));
            let witness = signer
                .sign_create_witness(&single_address, data)
                .await
                .expect("expected a witness");
            match &witness {
                AddressWitness::P2pqkh {
                    store_public_key, ..
                } => {
                    assert!(carries_key);
                    assert_eq!(*store_public_key, stores_key);
                }
                AddressWitness::P2pqkhStoredKey { .. } => assert!(!carries_key),
                other => panic!("unexpected witness {other:?}"),
            }
            // A key set has one form, whatever the form asked for
            let witness = signer
                .sign_create_witness(&set_address, data)
                .await
                .expect("expected a witness");
            assert!(witness.is_p2pqsh());
        }

        let signer = AddressSigner {
            entries,
            form: WitnessForm::Carry,
        };
        let unknown = PlatformAddress::P2pkh([7; 20]);
        assert!(!signer.can_sign_with(&unknown));
        assert!(signer.sign_create_witness(&unknown, data).await.is_err());
    }

    #[test]
    fn should_hold_an_answer_to_the_one_expected() {
        assert!(is_expected(&Verdict::Accepted, None));
        assert!(!is_expected(&Verdict::Accepted, Some(10541)));
        assert!(is_expected(&Verdict::Refused(Some(10541)), Some(10541)));
        assert!(!is_expected(&Verdict::Refused(Some(10830)), Some(10541)));
        assert!(!is_expected(&Verdict::Refused(Some(10541)), None));
        assert!(!is_expected(&Verdict::Refused(None), Some(10541)));
    }

    #[test]
    fn should_read_the_private_key_of_an_identity_key_in_each_form() {
        let secret = [7u8; 32];
        let wif = PrivateKey::from_byte_array(&secret, Network::Regtest)
            .expect("expected a private key")
            .to_wif();
        let creds = BTreeMap::from([
            ("IDENTITY_KEY_0_WIF".to_string(), wif),
            (
                "IDENTITY_KEY_1_SEED_HEX".to_string(),
                hex::encode([1u8; 32]),
            ),
            (
                "IDENTITY_KEY_2_PRIVATE_KEY_HEX".to_string(),
                hex::encode([2u8; 80]),
            ),
            ("ADDRESS_3".to_string(), "p2pqkh:5:0707".to_string()),
        ]);
        assert_eq!(identity_private_key(&creds, 0), Ok(Some(secret.to_vec())));
        assert_eq!(identity_private_key(&creds, 1), Ok(Some(vec![1u8; 32])));
        assert_eq!(identity_private_key(&creds, 2), Ok(Some(vec![2u8; 80])));
        assert_eq!(identity_private_key(&creds, 3), Ok(None));
        assert_eq!(
            address_entries(&creds)
                .expect("expected the entries")
                .keys()
                .collect::<Vec<_>>(),
            [&3]
        );
    }
}
