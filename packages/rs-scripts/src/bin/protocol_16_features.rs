//! Exercises what protocol version 16 adds, one scenario at a time, against a running
//! network: a devnet, or a local network after its upgrade.
//!
//! Every scenario works on the identity `register-identity` registered, read from the
//! credentials file that script wrote (`--creds`). Each prints what it sends, then what the
//! network answered: `ACCEPTED`, or `REFUSED` with the consensus error code where the refusal
//! carries one. The exit status is zero when the answer is the expected one: accepted, or,
//! with `--expect-error-code`, refused with that code, or, with `--expect-refusal`, refused
//! with any code or none. It is 2 for another answer and 3 for no answer: a transition that
//! could not be made here, or was sent and not answered.
//!
//! The answer is the network's. A transition is built with DPP and sent as it is, with none
//! of the SDK's checks before the broadcast, so that what a node refuses is refused by the
//! node. What the client's own structure check says of it is printed, and decides nothing.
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
use creds::{append_creds, append_creds_from, read_creds};
use dapi_grpc::platform::v0::BroadcastStateTransitionRequest;
use dapi_grpc::tonic::Code;
use dash_sdk::platform::fetch_current_no_parameters::FetchCurrent;
use dash_sdk::platform::transition::broadcast::BroadcastStateTransition;
use dash_sdk::platform::transition::fetch_inputs_with_nonce;
use dash_sdk::platform::transition::masternode_vote_keys::{
    diagnose_voting_key_failure, voter_identity_id, voter_identity_voting_key,
};
use dash_sdk::platform::transition::update_identity::{update_signing_key, UpdateSigningKey};
use dash_sdk::platform::types::epoch::Epoch;
use dash_sdk::platform::{Fetch, Identifier, Identity};
use dash_sdk::{Sdk, SdkBuilder};
use dpp::address_funds::{
    AddressFundsFeeStrategyStep, AddressKeySet, AddressKeySetKey, AddressPublicKey, AddressWitness,
    P2pqshSigningKey, PlatformAddress,
};
use dpp::consensus::codes::ErrorWithCode;
use dpp::dashcore::{signer, Network, PrivateKey, ProTxHash};
use dpp::fee::Credits;
use dpp::identity::accessors::{IdentityGettersV0, IdentitySettersV0};
use dpp::identity::identity_public_key::accessors::v0::IdentityPublicKeyGettersV0;
use dpp::identity::identity_public_key::v0::IdentityPublicKeyV0;
use dpp::identity::signer::Signer;
use dpp::identity::{IdentityPublicKey, KeyID, KeyType, Purpose, SecurityLevel};
use dpp::platform_value::string_encoding::Encoding;
use dpp::platform_value::BinaryData;
use dpp::prelude::AddressNonce;
use dpp::serialization::PlatformSerializable;
use dpp::state_transition::address_funds_transfer_transition::methods::AddressFundsTransferTransitionMethodsV0;
use dpp::state_transition::address_funds_transfer_transition::AddressFundsTransferTransition;
use dpp::state_transition::identity_credit_transfer_to_addresses_transition::methods::IdentityCreditTransferToAddressesTransitionMethodsV0;
use dpp::state_transition::identity_credit_transfer_to_addresses_transition::IdentityCreditTransferToAddressesTransition;
use dpp::state_transition::identity_update_transition::methods::IdentityUpdateTransitionMethodsV0;
use dpp::state_transition::identity_update_transition::IdentityUpdateTransition;
use dpp::state_transition::masternode_vote_transition::methods::MasternodeVoteTransitionMethodsV0;
use dpp::state_transition::masternode_vote_transition::MasternodeVoteTransition;
use dpp::state_transition::proof_result::StateTransitionProofResult;
use dpp::state_transition::{StateTransition, StateTransitionStructureValidation};
use dpp::version::PlatformVersion;
use dpp::voting::emergency_switch::EmergencySwitch;
use dpp::ProtocolError;
use rand::rngs::StdRng;
use rand::{RngCore, SeedableRng};
use rs_dapi_client::transport::TransportError;
use rs_dapi_client::{
    Address as DapiAddress, AddressList, DapiClientError, DapiRequestExecutor, ExecutionError,
    RequestSettings,
};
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
    /// Without it, and without --expect-refusal, the transition is expected to be accepted
    #[arg(long = "expect-error-code", conflicts_with = "expect_refusal")]
    expect_error_code: Option<u32>,

    /// The network is expected to refuse the transition, with any consensus error code or
    /// with none: a node refuses a transition over the size limit before any consensus check
    #[arg(long = "expect-refusal")]
    expect_refusal: bool,

    #[command(subcommand)]
    scenario: Scenario,
}

#[derive(Subcommand, Debug, Clone, PartialEq, Eq)]
enum Scenario {
    /// Print the protocol version and where each emergency switch stands
    Status,

    /// Add a key of one key type to the identity
    AddKey {
        /// The key type's number (5 ML_DSA_65 ... 13 ML_KEM_768_ECDH_P384; 0 to 4 are the
        /// classical ones)
        #[arg(long = "key-type")]
        key_type: u8,

        /// authentication, encryption, decryption, transfer or voting
        #[arg(long = "purpose", default_value = "authentication")]
        purpose: String,

        /// master, critical, high or medium
        #[arg(long = "security-level", default_value = "high")]
        security_level: String,

        /// Give the key an expiry this many seconds from now. From protocol version 16 an
        /// ECDSA_P384 key above MEDIUM is taken only with one, as a temporary classical key: it
        /// lasts at most 14 days and needs `--total-budget`
        #[arg(long = "expires-in-seconds")]
        expires_in_seconds: Option<u64>,

        /// Give the key a total budget of this many credits: at most 10 Dash
        /// (1,000,000,000,000) for a temporary classical key
        #[arg(long = "total-budget")]
        total_budget: Option<u64>,
    },

    /// Send credits from the identity to new platform addresses
    FundAddress {
        /// p2pqkh: the hash of one post-quantum key. p2pqsh: a set of keys with a threshold.
        /// p2pkh: a classical address, which protocol version 16 refuses as a receiver. Its
        /// key is kept like any other, so credits a network takes there can be spent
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

        /// The identity key that signs the transfer. Without it, the identity's first
        /// transfer key the credentials file holds the private key of
        #[arg(long = "signing-key-id")]
        signing_key_id: Option<KeyID>,
    },

    /// Spend from addresses this script funded
    SpendAddresses {
        /// The numbers of the addresses to spend from, as the command that made each printed
        /// it, comma separated. Twelve ML_DSA_65 inputs carrying their keys make a transition
        /// of about 63,300 bytes; thirteen pass the 65,535 byte limit
        #[arg(long = "from", value_delimiter = ',', required = true)]
        from: Vec<u32>,

        /// The witness of a p2pqkh input. carry: the public key, not stored. store: the
        /// public key, with the request to store it. stored: no public key, verified with
        /// the stored one
        #[arg(long = "witness", default_value = "carry")]
        witness: String,

        /// Where the credits go. new: a new p2pqkh address, which a network knows from
        /// protocol version 16. p2pkh: a classical address, which protocol version 16 refuses
        /// as a receiver and an earlier version takes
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
/// byte scalar of an ECDSA_P384 key, the 80 bytes of an ML_DSA_65_ECDSA_P384 or an
/// ML_DSA_65_ECDSA_P384_HASH256 key (a 32 byte seed and a 48 byte scalar), the 112 bytes of an
/// ML_KEM_768_ECDH_P384 key (a 64 byte seed and a 48 byte scalar), and 32 bytes for every other
/// type.
fn private_key_size(key_type: KeyType) -> usize {
    match key_type {
        KeyType::ML_KEM_768 | KeyType::ML_KEM_1024 => 64,
        KeyType::ECDSA_P384 => 48,
        KeyType::ML_DSA_65_ECDSA_P384 | KeyType::ML_DSA_65_ECDSA_P384_HASH256 => 80,
        KeyType::ML_KEM_768_ECDH_P384 => 112,
        _ => 32,
    }
}

fn random_private_key(key_type: KeyType, rng: &mut StdRng) -> Vec<u8> {
    let mut private_key = vec![0u8; private_key_size(key_type)];
    rng.fill_bytes(&mut private_key);
    private_key
}

/// An address this script made, with what spends from it.
#[derive(Clone, PartialEq, Eq)]
enum AddressEntry {
    /// The hash of a secp256k1 key: a classical address, which protocol version 16 refuses
    /// as a receiver. Its key is kept like any other, so that credits a network does take
    /// there can be spent.
    P2pkh { private_key: Vec<u8> },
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
            AddressEntry::P2pkh { .. } => write!(f, "P2pkh"),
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
            AddressEntry::P2pkh { private_key } => format!("p2pkh:{}", hex::encode(private_key)),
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

    /// The entry a line of the credentials file holds, or `None` for a line that holds
    /// none. Nothing of the line is given back with a failure: it holds private keys.
    fn decode(line: &str) -> Option<Self> {
        let key_type = |number: &str| parse_key_type(number.parse::<u8>().ok()?).ok();
        let private_key = |text: &str| hex::decode(text).ok();
        match line.split(':').collect::<Vec<_>>().as_slice() {
            ["p2pkh", key] => Some(AddressEntry::P2pkh {
                private_key: private_key(key)?,
            }),
            ["p2pqkh", number, key] => Some(AddressEntry::P2pqkh {
                key_type: key_type(number)?,
                private_key: private_key(key)?,
            }),
            ["p2pqsh", threshold, number, keys] => Some(AddressEntry::P2pqsh {
                threshold: threshold.parse().ok()?,
                key_type: key_type(number)?,
                private_keys: keys.split(',').map(private_key).collect::<Option<_>>()?,
            }),
            _ => None,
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
            AddressEntry::P2pkh { private_key } => <[u8; 32]>::try_from(private_key.as_slice())
                .ok()
                // The network is not part of the address's hash
                .and_then(|key| PrivateKey::from_byte_array(&key, Network::Regtest).ok())
                .map(|key| PlatformAddress::from(&key))
                .ok_or("no P2pkh address of the key".to_string()),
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
            Some(AddressEntry::P2pkh { private_key }) => signer::sign(data, private_key)
                .map(|signature| AddressWitness::P2pkh {
                    signature: signature.to_vec().into(),
                })
                .map_err(|e| ProtocolError::Generic(e.to_string())),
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

/// What became of a transition.
#[derive(Debug, PartialEq, Eq)]
enum Verdict {
    /// The network executed it, and proved what it left.
    Accepted,
    /// A node refused it, at its own check or in a block, with the consensus error code
    /// where the refusal carries one.
    RefusedByNetwork(Option<u32>),
    /// It could not be made here, so nothing was sent and the network gave no answer.
    NotSent,
    /// It was sent, or may have been, and no answer settles whether it was executed.
    Unknown,
}

/// The answer a run expects of the network.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Expectation {
    Accepted,
    /// Refused with this consensus error code.
    RefusedWithCode(u32),
    /// Refused, with any consensus error code or with none.
    Refused,
}

fn expectation(expect_error_code: Option<u32>, expect_refusal: bool) -> Expectation {
    match (expect_error_code, expect_refusal) {
        (Some(code), _) => Expectation::RefusedWithCode(code),
        (None, true) => Expectation::Refused,
        (None, false) => Expectation::Accepted,
    }
}

/// The exit status of a run: 0 when the network's answer is the expected one, 2 when it is
/// another, 3 when the network gave none. Only a network's answer meets an expectation: a
/// transition this client could not make is never counted as refused.
fn exit_status(verdict: &Verdict, expected: Expectation) -> u8 {
    match (verdict, expected) {
        (Verdict::Accepted, Expectation::Accepted) => 0,
        (Verdict::RefusedByNetwork(_), Expectation::Refused) => 0,
        (Verdict::RefusedByNetwork(Some(code)), Expectation::RefusedWithCode(expected))
            if *code == expected =>
        {
            0
        }
        (Verdict::Accepted | Verdict::RefusedByNetwork(_), _) => 2,
        (Verdict::NotSent | Verdict::Unknown, _) => 3,
    }
}

/// What a node's answer to the broadcast says. `consensus_code` is the code of the consensus
/// error the answer carries, `status` the gRPC status it came with.
///
/// An answer after which the transition may still have been delivered settles nothing. A
/// consensus error is the node's check refusing the transition. With no consensus error, an
/// `InvalidArgument` or `FailedPrecondition` status is still the node's refusal: it is how
/// a node answers a transition over the size limit, which it turns away before any consensus
/// check. Any other failure (no connection, a timeout, an unavailable node) is no answer.
fn broadcast_verdict(
    possibly_accepted: bool,
    consensus_code: Option<u32>,
    status: Option<Code>,
) -> Verdict {
    if possibly_accepted {
        return Verdict::Unknown;
    }
    match (consensus_code, status) {
        (Some(code), _) => Verdict::RefusedByNetwork(Some(code)),
        (None, Some(Code::InvalidArgument | Code::FailedPrecondition)) => {
            Verdict::RefusedByNetwork(None)
        }
        _ => Verdict::Unknown,
    }
}

fn verdict_of_broadcast(error: ExecutionError<DapiClientError>) -> Verdict {
    let status = match &error.inner {
        DapiClientError::Transport(TransportError::Grpc(status)) => Some(status.code()),
        _ => None,
    };
    let node = error
        .address
        .as_ref()
        .map_or("no node".to_string(), |address| address.to_string());
    let possibly_accepted = error.possibly_accepted;
    let error = dash_sdk::Error::from(error.inner);
    let code = error.consensus_error().map(|consensus| consensus.code());
    let verdict = broadcast_verdict(possibly_accepted, code, status);
    match (&verdict, code) {
        (Verdict::RefusedByNetwork(_), Some(code)) => {
            println!("REFUSED by {node} with consensus error {code}: {error}")
        }
        (Verdict::RefusedByNetwork(_), None) => {
            println!("REFUSED by {node} with no consensus error: {error}")
        }
        _ if possibly_accepted => println!(
            "UNKNOWN: {node} gave no answer, and the transition may have reached it: {error}. \
             Check what the network holds before sending again"
        ),
        _ => println!("UNKNOWN: no answer from {node}: {error}"),
    }
    verdict
}

/// What the proved result of a transfer has to show before the transfer is called accepted:
/// the credits each new address holds, and the nonce each input is left at. Empty for a
/// transition whose proof is checked against the transition itself.
#[derive(Debug, Default)]
struct Shown {
    credited: BTreeMap<PlatformAddress, Credits>,
    spent: BTreeMap<PlatformAddress, AddressNonce>,
}

/// Whether `result` shows what `shown` asks. A transfer's result is a proved snapshot of
/// its addresses, which names an address the network holds nothing for as well as one it
/// credited: the snapshot is held to the transfer here.
fn shows(result: &StateTransitionProofResult, shown: &Shown) -> Result<(), String> {
    if shown.credited.is_empty() && shown.spent.is_empty() {
        return Ok(());
    }
    let infos = match result {
        StateTransitionProofResult::VerifiedAddressInfos(infos)
        | StateTransitionProofResult::VerifiedIdentityWithAddressInfos(_, infos)
        | StateTransitionProofResult::VerifiedIdentityFullWithAddressInfos(_, infos)
        | StateTransitionProofResult::VerifiedCreatedIdentityWithAddressInfos(_, infos) => infos,
        other => return Err(format!("the result holds no addresses: {other}")),
    };
    for (address, credits) in &shown.credited {
        match infos.get(address).copied().flatten() {
            Some((_, balance)) if balance == *credits => {}
            Some((_, balance)) => {
                return Err(format!(
                    "a new address holds {balance} credits, not the {credits} sent to it"
                ))
            }
            None => return Err("the network holds nothing for a new address".to_string()),
        }
    }
    for (address, nonce) in &shown.spent {
        match infos.get(address).copied().flatten() {
            Some((held, _)) if held == *nonce => {}
            _ => return Err(format!("an input is not at nonce {nonce}")),
        }
    }
    Ok(())
}

/// What the wait for a sent transition's result says. A refusal here is one a block made,
/// as the node waited on reports it with the consensus error that made it. A proved result that does not show the transfer, and
/// anything else that is no proved result, leaves the transition sent and unanswered.
fn verdict_of_wait(
    result: Result<StateTransitionProofResult, dash_sdk::Error>,
    shown: &Shown,
) -> Verdict {
    match result {
        Ok(value) => {
            let mut text = format!("{value:?}");
            text.truncate(400);
            match shows(&value, shown) {
                Ok(()) => {
                    println!("ACCEPTED: {text}");
                    Verdict::Accepted
                }
                Err(missing) => {
                    println!(
                        "UNKNOWN: the transition was sent, and the proved state does not show \
                         it: {missing}. Proved: {text}"
                    );
                    Verdict::Unknown
                }
            }
        }
        // A refusal in a block carries the consensus error that refused the transition. The
        // same envelope with no consensus error is the node's wait failing (a timeout comes
        // back as code 13), which says nothing of what became of the transition
        Err(dash_sdk::Error::StateTransitionBroadcastError(
            dash_sdk::error::StateTransitionBroadcastError {
                cause: Some(cause),
                receipt: None,
                state_around_block: None,
                message,
                ..
            },
        )) => {
            println!(
                "REFUSED in a block with consensus error {}: {message}",
                cause.code()
            );
            Verdict::RefusedByNetwork(Some(cause.code()))
        }
        Err(error) => {
            println!(
                "UNKNOWN: the transition was sent, and the wait for its result failed: {error}. \
                 Check what the network holds before sending again"
            );
            Verdict::Unknown
        }
    }
}

/// A transition DPP could not make: nothing was sent.
fn not_sent(error: ProtocolError) -> Verdict {
    match &error {
        ProtocolError::ConsensusError(consensus) => println!(
            "NOT SENT: the client could not make the transition, consensus error {}: {error}",
            consensus.code()
        ),
        _ => println!("NOT SENT: the client could not make the transition: {error}"),
    }
    Verdict::NotSent
}

/// Sends `transition` to one node as it is, and waits for what the network made of it.
///
/// None of the SDK's checks run before the broadcast, so a refusal is a node's. What the
/// client's structure check says is printed for the record. The transition is accepted when
/// its proved result shows `shown`.
async fn send(
    sdk: &Sdk,
    transition: StateTransition,
    shown: &Shown,
    platform_version: &PlatformVersion,
) -> Result<Verdict, String> {
    let bytes = transition
        .serialize_to_bytes()
        .map_err(|e| format!("failed to serialize the transition: {e}"))?;
    println!("the transition takes {} bytes", bytes.len());
    for error in transition.validate_structure(platform_version).errors {
        println!(
            "note: the client's structure check would refuse it with consensus error {}: {error}",
            error.code()
        );
    }
    let request = BroadcastStateTransitionRequest {
        witness: Vec::new(),
        state_transition: bytes,
    };
    // One attempt at one node: another node's answer to the same bytes would not say what
    // the first made of them
    let settings = RequestSettings {
        retries: Some(0),
        ..Default::default()
    };
    match sdk.execute(request, settings).await {
        Ok(response) => println!("sent to {}", response.address),
        Err(error) => return Ok(verdict_of_broadcast(error)),
    }
    Ok(verdict_of_wait(
        transition
            .wait_for_affected_state::<StateTransitionProofResult>(sdk, None)
            .await,
        shown,
    ))
}

/// Whether `private_key` is the private key of the identity key `key`.
fn is_the_private_key_of(key: &IdentityPublicKey, private_key: &[u8], network: Network) -> bool {
    key.key_type()
        .public_key_data_from_private_key_slice(private_key, network)
        .is_ok_and(|data| data.as_slice() == key.data().as_slice())
}

/// The identity of the credentials file, as the network holds it, and a signer holding the
/// private key of each of its keys the file has.
///
/// The file is appended to and never rewritten, so under one key id it may hold the private
/// keys of several identities, or one an earlier refused `add-key` wrote. The one taken is
/// the one that is the fetched key's private key, and none where the file holds no such.
async fn load_identity(
    sdk: &Sdk,
    creds: &BTreeMap<String, String>,
    network: Network,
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
        let held = identity_private_keys(creds, key.id())?;
        let Some(private_key) = held
            .iter()
            .find(|private_key| is_the_private_key_of(key, private_key, network))
        else {
            if held.is_empty() {
                continue;
            }
            eprintln!(
                "warning: what the credentials file holds for identity key {} is not that \
                 key's private key: left out",
                key.id()
            );
            continue;
        };
        match <[u8; 32]>::try_from(private_key.as_slice()) {
            Ok(private_key) => signer.add_identity_public_key(key.clone(), private_key),
            Err(_) => signer
                .add_identity_public_key_with_private_key_bytes(key.clone(), private_key.clone()),
        }
    }
    Ok((identity, signer))
}

/// The key that signs a credit transfer from the identity: the one asked for, or its first
/// transfer key in use, and in both cases one `signer` holds the private key of.
fn transfer_signing_key<'a>(
    identity: &'a Identity,
    signer: &SimpleSigner,
    asked: Option<KeyID>,
    platform_version: &PlatformVersion,
) -> Result<&'a IdentityPublicKey, String> {
    let holds = |key: &IdentityPublicKey| Signer::<IdentityPublicKey>::can_sign_with(signer, key);
    match asked {
        Some(id) => {
            let key = identity
                .public_keys()
                .get(&id)
                .ok_or(format!("the identity holds no key {id}"))?;
            if !holds(key) {
                return Err(format!(
                    "the credentials file holds no private key of identity key {id}"
                ));
            }
            Ok(key)
        }
        None => identity
            .public_keys()
            .values()
            .find(|key| key.purpose() == Purpose::TRANSFER && !key.is_disabled() && holds(key))
            .ok_or_else(|| {
                // A key of a type the network takes: ML_DSA_65 where classical keys are
                // refused, secp256k1 before
                let key_type =
                    if IdentityPublicKey::new_classical_keys_are_refused(platform_version) {
                        KeyType::ML_DSA_65
                    } else {
                        KeyType::ECDSA_SECP256K1
                    };
                format!(
                    "the identity holds no transfer key the credentials file has the private key \
                     of. Add one first: add-key --key-type {} --purpose transfer \
                     --security-level critical",
                    key_type as u8
                )
            }),
    }
}

/// The time, in milliseconds since the epoch, `seconds` after `now_ms`.
fn expiry_at(now_ms: u64, seconds: u64) -> Result<u64, String> {
    seconds
        .checked_mul(1_000)
        .and_then(|ms| now_ms.checked_add(ms))
        .ok_or_else(|| "--expires-in-seconds is past the last time a key can expire".to_string())
}

/// `identity` at its next revision, which an update of it is signed for: the network takes
/// an update whose revision is one past the stored one, and DPP signs the revision of the
/// identity it is given.
fn at_next_revision(identity: &Identity) -> Result<Identity, String> {
    let mut next = identity.clone();
    next.set_revision(
        identity
            .revision()
            .checked_add(1)
            .ok_or("the identity is at its last revision")?,
    );
    Ok(next)
}

/// Writes `entries` to the credentials file under the numbers after the last it holds, and
/// gives each its number. The file is locked from the read to the write, so two runs never
/// take the same number.
fn reserve_addresses(path: &str, entries: &[AddressEntry]) -> Result<Vec<u32>, String> {
    append_creds_from(path, |creds| {
        let first = creds
            .keys()
            .filter_map(|key| key.strip_prefix("ADDRESS_")?.parse::<u32>().ok())
            .max()
            .map_or(Some(1), |last| last.checked_add(1));
        let numbers = (0..entries.len())
            .map(|position| first?.checked_add(u32::try_from(position).ok()?))
            .collect::<Option<Vec<u32>>>()
            .ok_or("the credentials file holds no room for another address number")?;
        let lines = numbers
            .iter()
            .zip(entries)
            .map(|(number, entry)| (format!("ADDRESS_{number}"), entry.encode()))
            .collect();
        Ok((lines, numbers))
    })
}

/// Every private key the credentials file holds for the identity key `id`, in the forms it
/// is written in: hex for a key `add-key` made and for the ML_DSA_65_ECDSA_P384 master key
/// `register-identity` made, the seed of an ML_DSA_65 key and the WIF of any other key
/// `register-identity` made.
fn identity_private_keys(
    creds: &BTreeMap<String, String>,
    id: KeyID,
) -> Result<Vec<Vec<u8>>, String> {
    let mut held = Vec::new();
    for suffix in ["PRIVATE_KEY_HEX", "SEED_HEX"] {
        if let Some(text) = creds.get(&format!("IDENTITY_KEY_{id}_{suffix}")) {
            held.push(
                hex::decode(text).map_err(|_| format!("IDENTITY_KEY_{id}_{suffix} is not hex"))?,
            );
        }
    }
    if let Some(wif) = creds.get(&format!("IDENTITY_KEY_{id}_WIF")) {
        held.push(
            PrivateKey::from_wif(wif)
                .map(|key| key.inner.to_bytes().to_vec())
                .map_err(|_| format!("IDENTITY_KEY_{id}_WIF is no WIF"))?,
        );
    }
    Ok(held)
}

/// The addresses of the credentials file, by the number `fund-address` gave each.
fn address_entries(
    creds: &BTreeMap<String, String>,
) -> Result<BTreeMap<u32, AddressEntry>, String> {
    creds
        .iter()
        .filter_map(|(key, value)| {
            let number = key.strip_prefix("ADDRESS_")?.parse::<u32>().ok()?;
            Some(
                AddressEntry::decode(value)
                    .map(|entry| (number, entry))
                    .ok_or(format!("{key} of the credentials file is no address entry")),
            )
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

/// The exit status of an argument clap does not take: 0 for `--help`, which is asked for, and
/// 1 for a usage error, which is the script's and never an answer of the network.
fn usage_exit_status(error: &clap::Error) -> u8 {
    u8::from(error.use_stderr())
}

#[tokio::main]
async fn main() -> ExitCode {
    let args = match Args::try_parse() {
        Ok(args) => args,
        Err(error) => {
            let _ = error.print();
            return ExitCode::from(usage_exit_status(&error));
        }
    };
    match run(args).await {
        Ok(0) => ExitCode::SUCCESS,
        Ok(status) => {
            eprintln!(
                "{}",
                if status == 2 {
                    "the network's answer is not the expected one"
                } else {
                    "the network gave no answer to hold to the expected one"
                }
            );
            ExitCode::from(status)
        }
        Err(error) => {
            eprintln!("error: {error}");
            ExitCode::FAILURE
        }
    }
}

async fn run(args: Args) -> Result<u8, String> {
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
            // Nothing was sent, so there is no answer to hold to an expectation
            return Ok(0);
        }

        Scenario::AddKey {
            key_type,
            purpose,
            security_level,
            expires_in_seconds,
            total_budget,
        } => {
            let key_type = parse_key_type(key_type)?;
            let purpose = parse_purpose(&purpose)?;
            let security_level = parse_security_level(&security_level)?;
            let (identity, mut signer) = load_identity(&sdk, &creds, network).await?;
            let private_key = random_private_key(key_type, &mut rng);
            let data = key_type
                .public_key_data_from_private_key_slice(&private_key, network)
                .map_err(|e| format!("no public key of the generated private key: {e}"))?;
            let id = identity
                .public_keys()
                .keys()
                .max()
                .map_or(Some(0), |id| id.checked_add(1))
                .ok_or("the identity holds no room for another key id")?;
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
            let expires_at = match expires_in_seconds {
                Some(seconds) => {
                    let now = SystemTime::now()
                        .duration_since(UNIX_EPOCH)
                        .map_err(|e| e.to_string())?
                        .as_millis();
                    let now = u64::try_from(now).map_err(|e| e.to_string())?;
                    Some(expiry_at(now, seconds)?)
                }
                None => None,
            };
            if total_budget.is_some() || expires_at.is_some() {
                key = key.with_limits(total_budget, expires_at);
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
            let UpdateSigningKey::Signable(master_key) =
                update_signing_key(&identity, &signer, &sdk.stopped_key_types())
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
                match (total_budget, expires_in_seconds) {
                    (Some(_), Some(_)) => ", with a budget and an expiry",
                    (None, Some(_)) => ", with an expiry",
                    (Some(_), None) => ", with a budget",
                    (None, None) => "",
                },
                master_key.id(),
                master_key.key_type(),
            );
            let transition = IdentityUpdateTransition::try_from_identity_with_signer(
                &at_next_revision(&identity)?,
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
                Err(error) => not_sent(error),
                // The proof is held to the update itself: its revision and the key it adds
                Ok(transition) => {
                    send(&sdk, transition, &Shown::default(), platform_version).await?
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
            let (identity, signer) = load_identity(&sdk, &creds, network).await?;
            // Before any address is made: a transfer nothing here can sign leaves no record
            let signing_key =
                transfer_signing_key(&identity, &signer, signing_key_id, platform_version)?;
            let entries: Vec<AddressEntry> = match kind.to_lowercase().as_str() {
                "p2pkh" => vec![AddressEntry::P2pkh {
                    private_key: random_private_key(KeyType::ECDSA_SECP256K1, &mut rng),
                }],
                "p2pqsh" => vec![AddressEntry::P2pqsh {
                    threshold,
                    key_type,
                    private_keys: (0..keys)
                        .map(|_| random_private_key(key_type, &mut rng))
                        .collect(),
                }],
                "p2pqkh" => (0..count)
                    .map(|_| AddressEntry::P2pqkh {
                        key_type,
                        private_key: random_private_key(key_type, &mut rng),
                    })
                    .collect(),
                other => return Err(format!("unknown kind '{other}': p2pqkh, p2pqsh or p2pkh")),
            };
            let addresses = entries
                .iter()
                .map(|entry| entry.address(platform_version))
                .collect::<Result<Vec<_>, String>>()?;
            let numbers = reserve_addresses(&args.creds, &entries)?;
            let mut recipients = BTreeMap::new();
            for ((number, entry), address) in numbers.iter().zip(&entries).zip(addresses) {
                println!(
                    "address {number}: {entry:?} {}",
                    address.to_bech32m_string(network)
                );
                recipients.insert(address, credits);
            }
            println!(
                "SENDING {credits} credits from the identity to each of {} address(es)",
                recipients.len()
            );
            println!(
                "signed with key {} ({:?})",
                signing_key.id(),
                signing_key.key_type()
            );
            let nonce = sdk
                .get_identity_nonce(identity.id(), true, None)
                .await
                .map_err(|e| format!("failed to fetch the identity nonce: {e}"))?;
            let shown = Shown {
                credited: recipients.clone(),
                spent: BTreeMap::new(),
            };
            let transition = IdentityCreditTransferToAddressesTransition::try_from_identity(
                &identity,
                recipients,
                0,
                &signer,
                Some(signing_key),
                nonce,
                platform_version,
                None,
            )
            .await;
            match transition {
                Err(error) => not_sent(error),
                Ok(transition) => send(&sdk, transition, &shown, platform_version).await?,
            }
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
            let mut amounts = BTreeMap::new();
            for number in &from {
                let entry = held
                    .get(number)
                    .ok_or(format!("the credentials file holds no address {number}"))?;
                let address = entry.address(platform_version)?;
                amounts.insert(address, credits);
                entries.insert(address, entry.clone());
            }
            let total = Credits::try_from(amounts.len())
                .ok()
                .and_then(|inputs| credits.checked_mul(inputs))
                .ok_or("--credits times the inputs is more credits than there can be")?;
            // What the network holds of each input, read before the destination is made
            let inputs: BTreeMap<_, _> = fetch_inputs_with_nonce(&sdk, &amounts)
                .await
                .map_err(|e| format!("failed to read the inputs: {e}"))?
                .into_iter()
                .map(|(address, (nonce, credits))| {
                    nonce
                        .checked_add(1)
                        .map(|next| (address, (next, credits)))
                        .ok_or("an input's nonce is the last one")
                })
                .collect::<Result<_, _>>()?;
            let entry = match to.to_lowercase().as_str() {
                "p2pkh" => AddressEntry::P2pkh {
                    private_key: random_private_key(KeyType::ECDSA_SECP256K1, &mut rng),
                },
                "new" => AddressEntry::P2pqkh {
                    key_type: KeyType::ML_DSA_65,
                    private_key: random_private_key(KeyType::ML_DSA_65, &mut rng),
                },
                other => return Err(format!("unknown recipient '{other}': new or p2pkh")),
            };
            let recipient = entry.address(platform_version)?;
            let numbers = reserve_addresses(&args.creds, std::slice::from_ref(&entry))?;
            println!(
                "address {}: {entry:?} {}",
                numbers[0],
                recipient.to_bech32m_string(network)
            );
            println!(
                "SENDING an address funds transfer of {total} credits from {} input(s) {from:?}, \
                 witness form {form:?}, to {}",
                inputs.len(),
                recipient.to_bech32m_string(network)
            );
            let signer = AddressSigner { entries, form };
            let shown = Shown {
                credited: BTreeMap::from([(recipient, total)]),
                spent: inputs
                    .iter()
                    .map(|(address, (nonce, _))| (*address, *nonce))
                    .collect(),
            };
            let transition = AddressFundsTransferTransition::try_from_inputs_with_signer(
                inputs,
                BTreeMap::from([(recipient, total)]),
                // The fee comes out of what the first input keeps
                vec![AddressFundsFeeStrategyStep::DeductFromInput(0)],
                &signer,
                0,
                platform_version,
            )
            .await;
            match transition {
                Err(error) => not_sent(error),
                Ok(transition) => send(&sdk, transition, &shown, platform_version).await?,
            }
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
            let voting_public_key = voter_identity_voting_key(&voting_address);
            let mut signer = SimpleSigner::default();
            signer.add_identity_public_key(voting_public_key.clone(), *voting_key.inner.to_bytes());
            let vote = sdk
                .emergency_switch_vote(switch, !withdraw)
                .await
                .map_err(|e| format!("no emergency switch vote: {e}"))?;
            let nonce = sdk
                .get_identity_nonce(voter_identity_id(pro_tx_hash, &voting_address), true, None)
                .await
                .map_err(|e| format!("failed to fetch the voter identity's nonce: {e}"))?;
            println!(
                "SENDING a masternode vote: masternode {pro_tx_hash} {} emergency switch {} {switch}",
                if withdraw {
                    "withdraws its flip of"
                } else {
                    "flips"
                },
                switch.id()
            );
            let transition = MasternodeVoteTransition::try_from_vote_with_signer(
                vote,
                &signer,
                Identifier::new(pro_tx_hash.to_byte_array()),
                &voting_public_key,
                nonce,
                platform_version,
                None,
            )
            .await;
            match transition {
                Err(error) => not_sent(error),
                Ok(transition) => {
                    // The proof is held to the vote itself
                    let verdict =
                        send(&sdk, transition, &Shown::default(), platform_version).await?;
                    if matches!(verdict, Verdict::RefusedByNetwork(_)) {
                        // Says why, where the voter identity explains the refusal
                        if let Some(problem) =
                            diagnose_voting_key_failure(&sdk, pro_tx_hash, &voting_address).await
                        {
                            println!("the voting key: {problem:?}");
                        }
                    }
                    verdict
                }
            }
        }
    };
    Ok(exit_status(
        &verdict,
        expectation(args.expect_error_code, args.expect_refusal),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use clap::CommandFactory;
    use dpp::consensus::basic::state_transition::TransitionNoOutputsError;
    use dpp::consensus::ConsensusError;
    use dpp::identity::accessors::IdentitySettersV0;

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
            expectation(add.expect_error_code, add.expect_refusal),
            Expectation::RefusedWithCode(10541)
        );
        let refused = parse(&["--expect-refusal", "spend-addresses", "--from", "1"]).unwrap();
        assert_eq!(
            expectation(refused.expect_error_code, refused.expect_refusal),
            Expectation::Refused
        );
        let accepted = parse(&["status"]).unwrap();
        assert_eq!(
            expectation(accepted.expect_error_code, accepted.expect_refusal),
            Expectation::Accepted
        );
        // One expectation at a time
        assert!(parse(&["--expect-refusal", "--expect-error-code", "10541", "status"]).is_err());
        // A usage error exits 1, never 2, which is an answer of the network; help exits 0
        let usage = parse(&["add-key"]).expect_err("expected a usage error");
        assert_eq!(usage_exit_status(&usage), 1);
        let help = parse(&["--help"]).expect_err("expected help");
        assert_eq!(usage_exit_status(&help), 0);
        assert_eq!(
            add.scenario,
            Scenario::AddKey {
                key_type: 0,
                purpose: "authentication".to_string(),
                security_level: "critical".to_string(),
                expires_in_seconds: None,
                total_budget: None,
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
        assert_eq!(parse_key_type(13), Ok(KeyType::ML_KEM_768_ECDH_P384));
        assert_eq!(
            parse_key_type(14),
            Ok(KeyType::ML_DSA_65_ECDSA_P384_HASH256)
        );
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
            assert_eq!(AddressEntry::decode(&line), Some(entry.clone()));
            // A key is never printed
            let shown = format!("{entry:?}");
            assert!(!line
                .split(':')
                .any(|part| part.len() > 16 && shown.contains(part)));
        }
        assert_eq!(AddressEntry::decode("p2sh:00"), None);
        assert_eq!(AddressEntry::decode("p2pqkh:5:zz"), None);
        // A line that is no entry is named by its field, and nothing of it is shown, whatever
        // it holds: here a character of several bytes where a cut would fall
        let secret = "p2pqkh:5:0707070707\u{e9}0707";
        let error = address_entries(&BTreeMap::from([(
            "ADDRESS_4".to_string(),
            secret.to_string(),
        )]))
        .expect_err("expected a refusal");
        assert!(error.contains("ADDRESS_4"));
        assert!(!error.contains("0707"));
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

    /// Only a network's answer meets an expectation. A transition that could not be made,
    /// or was sent and not answered, meets none, the expectation of a refusal included.
    #[test]
    fn should_hold_only_an_answer_of_the_network_to_the_one_expected() {
        let coded = Expectation::RefusedWithCode(10541);
        assert_eq!(exit_status(&Verdict::Accepted, Expectation::Accepted), 0);
        assert_eq!(exit_status(&Verdict::Accepted, coded), 2);
        assert_eq!(exit_status(&Verdict::Accepted, Expectation::Refused), 2);
        assert_eq!(
            exit_status(&Verdict::RefusedByNetwork(Some(10541)), coded),
            0
        );
        assert_eq!(
            exit_status(&Verdict::RefusedByNetwork(Some(10830)), coded),
            2
        );
        assert_eq!(exit_status(&Verdict::RefusedByNetwork(None), coded), 2);
        assert_eq!(
            exit_status(
                &Verdict::RefusedByNetwork(Some(10541)),
                Expectation::Accepted
            ),
            2
        );
        for refusal in [None, Some(10602)] {
            assert_eq!(
                exit_status(&Verdict::RefusedByNetwork(refusal), Expectation::Refused),
                0
            );
        }
        for expected in [Expectation::Accepted, coded, Expectation::Refused] {
            assert_eq!(exit_status(&Verdict::NotSent, expected), 3);
            assert_eq!(exit_status(&Verdict::Unknown, expected), 3);
        }
    }

    #[test]
    fn should_take_a_refusal_only_from_an_answer_that_settles_it() {
        // The node's check refused the transition
        assert_eq!(
            broadcast_verdict(false, Some(10541), Some(Code::InvalidArgument)),
            Verdict::RefusedByNetwork(Some(10541))
        );
        // A node turns away a transition over the size limit with no consensus error
        assert_eq!(
            broadcast_verdict(false, None, Some(Code::InvalidArgument)),
            Verdict::RefusedByNetwork(None)
        );
        // No answer, or an answer that is not about the transition
        for status in [
            None,
            Some(Code::Unavailable),
            Some(Code::DeadlineExceeded),
            Some(Code::ResourceExhausted),
            Some(Code::Internal),
            Some(Code::AlreadyExists),
        ] {
            assert_eq!(broadcast_verdict(false, None, status), Verdict::Unknown);
        }
        // An earlier attempt may have delivered it, whatever a later answer says
        assert_eq!(
            broadcast_verdict(true, Some(10541), Some(Code::InvalidArgument)),
            Verdict::Unknown
        );
    }

    #[test]
    fn should_read_the_verdict_of_what_the_node_answered() {
        let refusal = |status| ExecutionError {
            possibly_accepted: false,
            inner: DapiClientError::Transport(TransportError::Grpc(status)),
            retries: 0,
            address: None,
        };
        assert_eq!(
            verdict_of_broadcast(refusal(dapi_grpc::tonic::Status::invalid_argument(
                "State Transition exceeds maximum size of 65535 bytes"
            ))),
            Verdict::RefusedByNetwork(None)
        );
        assert_eq!(
            verdict_of_broadcast(refusal(dapi_grpc::tonic::Status::unavailable("down"))),
            Verdict::Unknown
        );
        assert_eq!(
            verdict_of_broadcast(ExecutionError {
                possibly_accepted: false,
                inner: DapiClientError::NoAvailableAddresses,
                retries: 0,
                address: None,
            }),
            Verdict::Unknown
        );
        // A refusal a block made, and a wait that ended with none
        // A refusal a block made carries its consensus error; the code is the consensus
        // error's
        let cause = ConsensusError::from(TransitionNoOutputsError::new());
        let code = cause.code();
        let wait_error = |code, cause| {
            Err(dash_sdk::Error::StateTransitionBroadcastError(
                dash_sdk::error::StateTransitionBroadcastError {
                    code,
                    message: "the node's answer".to_string(),
                    cause,
                    receipt: None,
                    state_around_block: None,
                },
            ))
        };
        assert_eq!(
            verdict_of_wait(wait_error(code, Some(cause)), &Shown::default()),
            Verdict::RefusedByNetwork(Some(code))
        );
        // The same envelope without one is the node's wait failing: a timed out wait comes back
        // as gRPC code 13 (Internal), which says nothing of what became of the transition
        assert_eq!(
            verdict_of_wait(wait_error(13, None), &Shown::default()),
            Verdict::Unknown
        );
        assert_eq!(
            verdict_of_wait(
                Err(dash_sdk::Error::Generic("no result".to_string())),
                &Shown::default()
            ),
            Verdict::Unknown
        );
    }

    /// A transfer is accepted when the proved snapshot of its addresses shows it: the new
    /// address holding what was sent, and each input at the nonce the transfer spent it at.
    /// A snapshot that names the new address with nothing in it is no acceptance.
    #[test]
    fn should_call_a_transfer_accepted_only_when_the_proved_state_shows_it() {
        let receiver = PlatformAddress::P2pqkh([1; 32]);
        let input = PlatformAddress::P2pqkh([2; 32]);
        let shown = Shown {
            credited: BTreeMap::from([(receiver, 700)]),
            spent: BTreeMap::from([(input, 3)]),
        };
        let proved = |receiver_info, input_info| {
            Ok(StateTransitionProofResult::VerifiedAddressInfos(
                BTreeMap::from([(receiver, receiver_info), (input, input_info)]),
            ))
        };
        assert_eq!(
            verdict_of_wait(proved(Some((0, 700)), Some((3, 50))), &shown),
            Verdict::Accepted
        );
        for (receiver_info, input_info) in [
            // Nothing held for the new address
            (None, Some((3, 50))),
            // Another amount
            (Some((0, 699)), Some((3, 50))),
            // The input not spent, or gone
            (Some((0, 700)), Some((2, 550))),
            (Some((0, 700)), None),
        ] {
            assert_eq!(
                verdict_of_wait(proved(receiver_info, input_info), &shown),
                Verdict::Unknown
            );
        }
        // A snapshot that leaves the addresses out shows nothing of the transfer
        assert_eq!(
            verdict_of_wait(
                Ok(StateTransitionProofResult::VerifiedAddressInfos(
                    BTreeMap::new()
                )),
                &shown
            ),
            Verdict::Unknown
        );
        // A transition that names no address is held to its own proof
        assert_eq!(
            verdict_of_wait(
                Ok(StateTransitionProofResult::VerifiedAddressInfos(
                    BTreeMap::new()
                )),
                &Shown::default()
            ),
            Verdict::Accepted
        );
    }

    /// An identity update is signed for the revision after the stored one, which is the one
    /// the network takes.
    #[test]
    fn should_sign_an_identity_update_for_the_next_revision() {
        let mut identity = Identity::create_basic_identity(Identifier::new([5; 32]), version_16())
            .expect("expected an identity");
        identity.set_revision(4);
        let next = at_next_revision(&identity).expect("expected the next revision");
        assert_eq!(next.revision(), 5);
        assert_eq!(next.id(), identity.id());
        identity.set_revision(u64::MAX);
        assert!(at_next_revision(&identity).is_err());
    }

    #[test]
    fn should_refuse_an_expiry_past_the_last_time() {
        assert_eq!(expiry_at(1_000, 3_600), Ok(3_601_000));
        assert!(expiry_at(1_000, u64::MAX / 1_000 + 1).is_err());
        assert!(expiry_at(u64::MAX, 1).is_err());
    }

    /// A `P2pkh` address the script makes is the hash of a key it keeps, and spends with
    /// that key's signature.
    #[tokio::test]
    async fn should_keep_the_key_of_a_p2pkh_address_and_sign_with_it() {
        let mut rng = StdRng::seed_from_u64(19);
        let entry = AddressEntry::P2pkh {
            private_key: random_private_key(KeyType::ECDSA_SECP256K1, &mut rng),
        };
        let address = entry.address(version_16()).expect("expected an address");
        assert!(matches!(address, PlatformAddress::P2pkh(_)));
        assert_eq!(AddressEntry::decode(&entry.encode()), Some(entry.clone()));
        assert_eq!(format!("{entry:?}"), "P2pkh");
        let signer = AddressSigner {
            entries: BTreeMap::from([(address, entry)]),
            form: WitnessForm::Carry,
        };
        let witness = signer
            .sign_create_witness(&address, b"the signable bytes of a transition")
            .await
            .expect("expected a witness");
        assert!(matches!(
            witness,
            AddressWitness::P2pkh { signature } if signature.len() == 65
        ));
        // Bytes that are no secp256k1 key give no address
        assert!(AddressEntry::P2pkh {
            private_key: vec![7; 31]
        }
        .address(version_16())
        .is_err());
    }

    fn scratch_creds(name: &str) -> String {
        let path = std::env::temp_dir().join(format!(
            "protocol-16-features-{}-{name}.env",
            std::process::id()
        ));
        let _ = std::fs::remove_file(&path);
        path.to_string_lossy().into_owned()
    }

    /// Runs that reserve address numbers at the same time each get their own, following the
    /// last the file held.
    #[test]
    fn should_give_each_address_its_own_number_across_runs() {
        let path = scratch_creds("numbers");
        append_creds(
            &path,
            &[("ADDRESS_7".to_string(), "p2pqkh:5:07".to_string())],
        )
        .expect("expected to write");
        let runs: Vec<_> = (0..8u8)
            .map(|run| {
                let path = path.clone();
                std::thread::spawn(move || {
                    let entries: Vec<AddressEntry> = (0..3u8)
                        .map(|position| AddressEntry::P2pqkh {
                            key_type: KeyType::ML_DSA_65,
                            private_key: vec![run, position],
                        })
                        .collect();
                    (
                        reserve_addresses(&path, &entries).expect("expected numbers"),
                        entries,
                    )
                })
            })
            .collect();
        let mut taken = BTreeMap::new();
        for run in runs {
            let (numbers, entries) = run.join().expect("expected the run to end");
            // A run's numbers follow one another
            assert!(numbers.windows(2).all(|pair| pair[1] == pair[0] + 1));
            for (number, entry) in numbers.into_iter().zip(entries) {
                assert!(
                    taken.insert(number, entry).is_none(),
                    "{number} taken twice"
                );
            }
        }
        assert_eq!(
            taken.keys().copied().collect::<Vec<_>>(),
            (8..32).collect::<Vec<_>>()
        );
        // Each number holds what its run wrote
        let held = address_entries(&read_creds(&path).expect("expected to read"))
            .expect("expected the entries");
        for (number, entry) in &taken {
            assert_eq!(held.get(number), Some(entry));
        }
        std::fs::remove_file(&path).expect("expected to remove the scratch file");
    }

    fn identity_key(id: KeyID, purpose: Purpose, private_key: &[u8; 32]) -> IdentityPublicKey {
        IdentityPublicKeyV0 {
            id,
            purpose,
            security_level: SecurityLevel::CRITICAL,
            contract_bounds: None,
            key_type: KeyType::ML_DSA_65,
            read_only: false,
            data: KeyType::ML_DSA_65
                .public_key_data_from_private_key_slice(private_key, Network::Regtest)
                .expect("expected a public key")
                .into(),
            disabled_at: None,
        }
        .into()
    }

    #[test]
    fn should_take_a_private_key_only_for_the_key_it_is_of() {
        let key = identity_key(1, Purpose::AUTHENTICATION, &[1; 32]);
        assert!(is_the_private_key_of(&key, &[1; 32], Network::Regtest));
        // Another identity's key under the same id, and bytes that are no key of the type
        assert!(!is_the_private_key_of(&key, &[2; 32], Network::Regtest));
        assert!(!is_the_private_key_of(&key, &[1; 7], Network::Regtest));
    }

    /// A transfer is signed with a transfer key the signer holds, and where the identity has
    /// none, as one `register-identity` just made has none, it says so before anything else
    /// is done.
    #[test]
    fn should_sign_a_transfer_with_a_transfer_key_the_signer_holds() {
        let authentication = identity_key(0, Purpose::AUTHENTICATION, &[1; 32]);
        let unheld = identity_key(1, Purpose::TRANSFER, &[2; 32]);
        let transfer = identity_key(2, Purpose::TRANSFER, &[3; 32]);
        let mut signer = SimpleSigner::default();
        signer.add_identity_public_key(authentication.clone(), [1; 32]);
        let identity_of = |keys: &[&IdentityPublicKey]| {
            let mut identity =
                Identity::create_basic_identity(Identifier::new([5; 32]), version_16())
                    .expect("expected an identity");
            identity.set_public_keys(keys.iter().map(|key| (key.id(), (*key).clone())).collect());
            identity
        };

        let without = identity_of(&[&authentication, &unheld]);
        let error =
            transfer_signing_key(&without, &signer, None, version_16()).expect_err("expected none");
        assert!(error.contains("add-key --key-type 5 --purpose transfer"));
        // Before protocol version 16 the key to add is a classical one
        let version_15 = PlatformVersion::get(15).expect("expected protocol version 15");
        let error =
            transfer_signing_key(&without, &signer, None, version_15).expect_err("expected none");
        assert!(error.contains("add-key --key-type 0 --purpose transfer"));
        assert!(transfer_signing_key(&without, &signer, Some(1), version_16()).is_err());
        assert!(transfer_signing_key(&without, &signer, Some(9), version_16()).is_err());

        signer.add_identity_public_key(transfer.clone(), [3; 32]);
        let with = identity_of(&[&authentication, &unheld, &transfer]);
        assert_eq!(
            transfer_signing_key(&with, &signer, None, version_16()).map(|key| key.id()),
            Ok(2)
        );
        // The key asked for signs, whatever its purpose: what the network makes of it is
        // the network's to say
        assert_eq!(
            transfer_signing_key(&with, &signer, Some(0), version_16()).map(|key| key.id()),
            Ok(0)
        );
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
        assert_eq!(identity_private_keys(&creds, 0), Ok(vec![secret.to_vec()]));
        assert_eq!(identity_private_keys(&creds, 1), Ok(vec![vec![1u8; 32]]));
        assert_eq!(identity_private_keys(&creds, 2), Ok(vec![vec![2u8; 80]]));
        assert_eq!(identity_private_keys(&creds, 3), Ok(vec![]));
        // A file reused for another identity holds a key id in more than one form: each is
        // given, for the caller to take the one that is the fetched key's
        let mut reused = creds.clone();
        reused.insert(
            "IDENTITY_KEY_0_SEED_HEX".to_string(),
            hex::encode([9u8; 32]),
        );
        assert_eq!(
            identity_private_keys(&reused, 0),
            Ok(vec![vec![9u8; 32], secret.to_vec()])
        );
        let key = identity_key(0, Purpose::AUTHENTICATION, &secret);
        assert_eq!(
            identity_private_keys(&reused, 0)
                .expect("expected the keys")
                .iter()
                .position(|held| is_the_private_key_of(&key, held, Network::Regtest)),
            Some(1)
        );
        assert_eq!(
            address_entries(&creds)
                .expect("expected the entries")
                .keys()
                .collect::<Vec<_>>(),
            [&3]
        );
    }
}
