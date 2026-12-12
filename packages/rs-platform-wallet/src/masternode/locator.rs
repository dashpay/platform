//! Locate a masternode by IP, proTxHash, or private key, and verify key-to-role bindings.

use super::list::{find_in_summaries, MasternodeListQuery, MasternodeListSummary};
use super::record::MasternodeRecord;
use crate::spv::SpvRuntime;
use crate::wallet::platform_wallet::WalletId;
use dash_sdk::platform::types::identity::NonUniquePublicKeyHashQuery;
use dash_sdk::platform::Fetch;
use dashcore::base64::engine::{DecodePaddingMode, GeneralPurpose, GeneralPurposeConfig};
use dashcore::base64::{alphabet, Engine};
use dashcore::blockdata::script::Script;
use dashcore::crypto::ecdsa::EcdsaSecretKey;
use dashcore::eddsa::{EddsaPkBytes, EddsaPkHash};
use dashcore::{Network, PrivateKey, PublicKey};
use dpp::bls::{PublicKey as BlsPublicKey, SecretKey as BlsSecretKey};
use dpp::ed25519_dalek::SigningKey;
use dpp::identifier::MasternodeIdentifiers;
use dpp::identity::accessors::IdentityGettersV0;
use dpp::identity::identity_public_key::accessors::v0::IdentityPublicKeyGettersV0;
use dpp::identity::{Identity, Purpose};
use dpp::prelude::Identifier;
use std::collections::{BTreeSet, HashMap};
use std::net::{IpAddr, SocketAddr};
use std::sync::Arc;
use zeroize::Zeroizing;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum MasternodeKeyRole {
    Owner = 0,
    Voting = 1,
    Operator = 2,
    PlatformNode = 3,
    OwnerPayout = 4,
    OperatorPayout = 5,
}

impl MasternodeKeyRole {
    pub const ALL: [MasternodeKeyRole; 6] = [
        Self::Owner,
        Self::Voting,
        Self::Operator,
        Self::PlatformNode,
        Self::OwnerPayout,
        Self::OperatorPayout,
    ];
    pub fn as_u8(self) -> u8 {
        self as u8
    }
    pub fn from_u8(value: u8) -> Option<Self> {
        Self::ALL.into_iter().find(|r| r.as_u8() == value)
    }
    pub fn is_ecdsa(self) -> bool {
        matches!(
            self,
            Self::Owner | Self::Voting | Self::OwnerPayout | Self::OperatorPayout
        )
    }
}

#[derive(Clone)]
pub enum LocatorSecret {
    Ecdsa {
        secret: Zeroizing<[u8; 32]>,
        compressed: bool,
    },
    Bls(Zeroizing<[u8; 32]>),
    Ed25519(Zeroizing<[u8; 32]>),
}

impl std::fmt::Debug for LocatorSecret {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Ecdsa { compressed, .. } => f
                .debug_struct("Ecdsa")
                .field("compressed", compressed)
                .finish_non_exhaustive(),
            Self::Bls(_) => f.write_str("Bls(..)"),
            Self::Ed25519(_) => f.write_str("Ed25519(..)"),
        }
    }
}

#[derive(Debug, Clone)]
pub enum MasternodeLocatorInput {
    ProTxHash([u8; 32]),
    ServiceAddress { ip: IpAddr, port: Option<u16> },
    Secret(LocatorSecret),
}

#[derive(Debug, Clone, Default)]
pub struct ParsedLocatorInput {
    pub candidates: Vec<MasternodeLocatorInput>,
}

impl ParsedLocatorInput {
    pub fn has_secret(&self) -> bool {
        self.candidates
            .iter()
            .any(|c| matches!(c, MasternodeLocatorInput::Secret(_)))
    }
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum LocatorParseError {
    #[error("nothing to look up")]
    Empty,
    #[error("not an IP address, proTxHash or private key")]
    Unrecognized,
    #[error("this key is for {key_network}, the wallet is on {expected}")]
    WrongNetworkKey {
        key_network: Network,
        expected: Network,
    },
    #[error("the node key's public half does not match its seed")]
    NodeKeyMismatch,
    #[error("not a valid private key")]
    InvalidSecret,
}
fn candidates_from_raw_bytes(
    bytes: &[u8],
    include_pro_tx_hash: bool,
) -> Result<Option<ParsedLocatorInput>, LocatorParseError> {
    if let Ok(raw) = <[u8; 32]>::try_from(bytes) {
        let mut cs = Vec::with_capacity(5);
        if include_pro_tx_hash {
            let mut wire = raw;
            wire.reverse();
            cs.push(MasternodeLocatorInput::ProTxHash(wire));
            if wire != raw {
                cs.push(MasternodeLocatorInput::ProTxHash(raw));
            }
        }
        let sec = MasternodeLocatorInput::Secret;
        if EcdsaSecretKey::from_bytes(&raw).is_ok() {
            cs.push(sec(LocatorSecret::Ecdsa {
                secret: Zeroizing::new(raw),
                compressed: true,
            }));
        }
        if bls_public_keys(&raw).is_some() {
            cs.push(sec(LocatorSecret::Bls(Zeroizing::new(raw))));
        }
        cs.push(sec(LocatorSecret::Ed25519(Zeroizing::new(raw))));
        return Ok(Some(ParsedLocatorInput { candidates: cs }));
    }
    if bytes.len() == 64 {
        let seed: [u8; 32] = bytes[..32]
            .try_into()
            .map_err(|_| LocatorParseError::Unrecognized)?;
        if bytes[32..] != SigningKey::from_bytes(&seed).verifying_key().to_bytes()[..] {
            return Err(LocatorParseError::NodeKeyMismatch);
        }
        let s = LocatorSecret::Ed25519(Zeroizing::new(seed));
        return Ok(Some(ParsedLocatorInput {
            candidates: vec![MasternodeLocatorInput::Secret(s)],
        }));
    }
    Ok(None)
}

pub fn parse_locator_input(
    text: &str,
    network: Network,
) -> Result<ParsedLocatorInput, LocatorParseError> {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return Err(LocatorParseError::Empty);
    }
    let lower = trimmed.to_ascii_lowercase();
    let rest = lower
        .strip_prefix("https://")
        .or_else(|| lower.strip_prefix("http://"))
        .map_or(trimmed, |s| &trimmed[trimmed.len() - s.len()..]);
    let host = rest[..rest.find(['/', '?', '#']).unwrap_or(rest.len())].trim_end_matches('/');
    if let Ok(a) = host.parse::<SocketAddr>() {
        let c = MasternodeLocatorInput::ServiceAddress {
            ip: a.ip(),
            port: Some(a.port()),
        };
        return Ok(ParsedLocatorInput {
            candidates: vec![c],
        });
    }
    if let Ok(ip) = host
        .trim_start_matches('[')
        .trim_end_matches(']')
        .parse::<IpAddr>()
    {
        let c = MasternodeLocatorInput::ServiceAddress { ip, port: None };
        return Ok(ParsedLocatorInput {
            candidates: vec![c],
        });
    }
    if trimmed.len().is_multiple_of(2) && trimmed.chars().all(|c| c.is_ascii_hexdigit()) {
        let bytes = hex::decode(trimmed).map_err(|_| LocatorParseError::Unrecognized)?;
        return candidates_from_raw_bytes(&bytes, true)?.ok_or(LocatorParseError::Unrecognized);
    }
    if let Ok(key) = PrivateKey::from_wif(trimmed) {
        if matches!(key.network, Network::Mainnet) != matches!(network, Network::Mainnet) {
            return Err(LocatorParseError::WrongNetworkKey {
                key_network: key.network,
                expected: network,
            });
        }
        let s = LocatorSecret::Ecdsa {
            secret: key.inner.to_bytes(),
            compressed: key.compressed,
        };
        return Ok(ParsedLocatorInput {
            candidates: vec![MasternodeLocatorInput::Secret(s)],
        });
    }
    let cfg = GeneralPurposeConfig::new().with_decode_padding_mode(DecodePaddingMode::Indifferent);
    if let Ok(bytes) = GeneralPurpose::new(&alphabet::STANDARD, cfg).decode(trimmed) {
        if let Some(parsed) = candidates_from_raw_bytes(&bytes, false)? {
            return Ok(parsed);
        }
    }
    Err(LocatorParseError::Unrecognized)
}

pub fn ecdsa_key_id(secret: &[u8; 32], compressed: bool) -> Option<[u8; 20]> {
    let public = EcdsaSecretKey::from_bytes(secret).ok()?.public_key();
    let pk = if compressed {
        PublicKey::new(public)
    } else {
        PublicKey::new_uncompressed(public)
    };
    Some(pk.pubkey_hash().to_byte_array())
}

pub fn operator_identity_ids(
    pro_tx_hash_display: &[u8; 32],
    operator_public_key: &[u8; 48],
) -> Vec<Identifier> {
    let mut ids = vec![Identifier::create_operator_identifier(
        pro_tx_hash_display,
        operator_public_key,
    )];
    if let Ok(legacy) =
        BlsPublicKey::try_from(operator_public_key.as_slice()).and_then(|k| k.to_legacy_bytes())
    {
        ids.push(Identifier::create_operator_identifier(
            pro_tx_hash_display,
            &legacy,
        ));
    }
    ids
}

pub fn bls_public_keys(secret: &[u8; 32]) -> Option<([u8; 48], [u8; 48])> {
    let pk = BlsSecretKey::from_be_bytes(secret)?.public_key();
    Some((pk.to_bytes(), pk.to_legacy_bytes().ok()?))
}

pub fn ed25519_node_id(seed: &[u8; 32]) -> [u8; 20] {
    let public = SigningKey::from_bytes(seed).verifying_key().to_bytes();
    EddsaPkHash::from(EddsaPkBytes::from_bytes(public)).to_canonical_bytes()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LocatorMatchKind {
    ProTxHash = 0,
    ServiceAddress = 1,
    Key = 2,
}

impl LocatorMatchKind {
    pub fn as_u8(self) -> u8 {
        self as u8
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MasternodeLocateMatch {
    pub summary: MasternodeListSummary,
    pub matched_by: LocatorMatchKind,
    pub matched_keys: Vec<MasternodeKeyRole>,
    pub in_wallet: Option<WalletId>,
    pub already_tracked: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PlatformLookup {
    NotNeeded = 0,
    NotRequested = 1,
    Done = 2,
    Unavailable = 3,
}

impl PlatformLookup {
    pub fn as_u8(&self) -> u8 {
        self.clone() as u8
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MasternodeLocateResult {
    pub matches: Vec<MasternodeLocateMatch>,
    pub platform_lookup: PlatformLookup,
    pub platform_error: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct LocateOptions {
    pub search_platform: bool,
}

#[derive(Debug, thiserror::Error)]
pub enum MasternodeLocateError {
    #[error(transparent)]
    Parse(#[from] LocatorParseError),
    #[error("the masternode list is not available yet")]
    ListUnavailable,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EcdsaKeyCandidate {
    pub key_id: [u8; 20],
}
fn merge_match(
    matches: &mut Vec<MasternodeLocateMatch>,
    summary: &MasternodeListSummary,
    kind: LocatorMatchKind,
    role: Option<MasternodeKeyRole>,
    in_wallet: &HashMap<[u8; 32], WalletId>,
    tracked: &BTreeSet<[u8; 32]>,
) {
    if let Some(existing) = matches
        .iter_mut()
        .find(|m| m.summary.pro_tx_hash == summary.pro_tx_hash)
    {
        if let Some(r) = role {
            if !existing.matched_keys.contains(&r) {
                existing.matched_keys.push(r);
                existing.matched_keys.sort();
            }
        }
        return;
    }
    matches.push(MasternodeLocateMatch {
        summary: summary.clone(),
        matched_by: kind,
        matched_keys: role.into_iter().collect(),
        in_wallet: in_wallet.get(&summary.pro_tx_hash).copied(),
        already_tracked: tracked.contains(&summary.pro_tx_hash),
    });
}

pub fn locate_in_summaries(
    parsed: &ParsedLocatorInput,
    summaries: &[MasternodeListSummary],
    in_wallet: &HashMap<[u8; 32], WalletId>,
    tracked: &BTreeSet<[u8; 32]>,
) -> (Vec<MasternodeLocateMatch>, Vec<EcdsaKeyCandidate>) {
    let (mut matches, mut ecdsa) = (Vec::new(), Vec::new());
    let mut add = |q, kind, role| {
        for s in find_in_summaries(summaries, &q) {
            merge_match(&mut matches, s, kind, role, in_wallet, tracked);
        }
    };
    let key_kind = LocatorMatchKind::Key;
    for candidate in &parsed.candidates {
        match candidate {
            MasternodeLocatorInput::ProTxHash(h) => {
                add(
                    MasternodeListQuery::ProTxHash(*h),
                    LocatorMatchKind::ProTxHash,
                    None,
                );
            }
            MasternodeLocatorInput::ServiceAddress { ip, port } => {
                let q = MasternodeListQuery::ServiceAddress {
                    ip: *ip,
                    port: *port,
                };
                add(q, LocatorMatchKind::ServiceAddress, None);
            }
            MasternodeLocatorInput::Secret(LocatorSecret::Ecdsa { secret, compressed }) => {
                if let Some(key_id) = ecdsa_key_id(secret, *compressed) {
                    ecdsa.push(EcdsaKeyCandidate { key_id });
                    let q = MasternodeListQuery::VotingKeyId(key_id);
                    add(q, key_kind, Some(MasternodeKeyRole::Voting));
                }
            }
            MasternodeLocatorInput::Secret(LocatorSecret::Bls(secret)) => {
                for key in bls_public_keys(secret)
                    .into_iter()
                    .flat_map(|(a, b)| [a, b])
                {
                    let q = MasternodeListQuery::OperatorPublicKey(key);
                    add(q, key_kind, Some(MasternodeKeyRole::Operator));
                }
            }
            MasternodeLocatorInput::Secret(LocatorSecret::Ed25519(seed)) => {
                let q = MasternodeListQuery::PlatformNodeId(ed25519_node_id(seed));
                add(q, key_kind, Some(MasternodeKeyRole::PlatformNode));
            }
        }
    }
    let order: HashMap<[u8; 32], usize> = summaries
        .iter()
        .enumerate()
        .map(|(i, s)| (s.pro_tx_hash, i))
        .collect();
    matches.sort_by_key(|m| {
        order
            .get(&m.summary.pro_tx_hash)
            .copied()
            .unwrap_or(usize::MAX)
    });
    (matches, ecdsa)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlatformKeyRole {
    pub pro_tx_hash: [u8; 32],
    pub role: MasternodeKeyRole,
}

pub fn platform_roles_from_identity(
    identity: &Identity,
    key_id: &[u8; 20],
    summaries: &[MasternodeListSummary],
) -> Vec<PlatformKeyRole> {
    let mut wire = identity.id().to_buffer();
    wire.reverse();
    let matching_keys = || {
        identity
            .public_keys()
            .values()
            .filter(|k| k.data().as_slice() == key_id)
    };
    if let Some(summary) = summaries.iter().find(|s| s.pro_tx_hash == wire) {
        let roles: BTreeSet<_> = matching_keys()
            .filter_map(|k| match k.purpose() {
                Purpose::OWNER => Some(MasternodeKeyRole::Owner),
                Purpose::TRANSFER => Some(MasternodeKeyRole::OwnerPayout),
                _ => None,
            })
            .collect();
        return roles
            .into_iter()
            .map(|role| PlatformKeyRole {
                pro_tx_hash: summary.pro_tx_hash,
                role,
            })
            .collect();
    }
    if !matching_keys().any(|k| k.purpose() == Purpose::TRANSFER) {
        return Vec::new();
    }
    let id = identity.id();
    summaries
        .iter()
        .filter(|s| {
            operator_identity_ids(&s.pro_tx_hash_display(), &s.operator_public_key).contains(&id)
        })
        .map(|s| PlatformKeyRole {
            pro_tx_hash: s.pro_tx_hash,
            role: MasternodeKeyRole::OperatorPayout,
        })
        .collect()
}
const PLATFORM_LOOKUP_MAX_PAGES: usize = 16;

#[derive(Clone)]
pub struct MasternodeLocator {
    pub spv: Arc<SpvRuntime>,
    pub sdk: Arc<dash_sdk::Sdk>,
    pub network: Network,
    pub in_wallet: HashMap<[u8; 32], WalletId>,
    pub tracked: BTreeSet<[u8; 32]>,
}

impl MasternodeLocator {
    pub async fn locate(
        &self,
        text: &str,
        options: LocateOptions,
    ) -> Result<MasternodeLocateResult, MasternodeLocateError> {
        let parsed = parse_locator_input(text, self.network)?;
        let summaries = self
            .spv
            .masternode_list_summaries()
            .await
            .ok_or(MasternodeLocateError::ListUnavailable)?;
        let (mut matches, ecdsa) =
            locate_in_summaries(&parsed, &summaries, &self.in_wallet, &self.tracked);
        let (platform_lookup, platform_error) = if ecdsa.is_empty() {
            (PlatformLookup::NotNeeded, None)
        } else if !options.search_platform {
            (PlatformLookup::NotRequested, None)
        } else {
            let mut roles = Vec::new();
            let mut err = None;
            'outer: for c in &ecdsa {
                let mut after = None;
                for _ in 0..PLATFORM_LOOKUP_MAX_PAGES {
                    let q = NonUniquePublicKeyHashQuery {
                        key_hash: c.key_id,
                        after,
                    };
                    match Identity::fetch(self.sdk.as_ref(), q).await {
                        Ok(Some(id)) => {
                            after = Some(id.id().to_buffer());
                            roles.extend(platform_roles_from_identity(&id, &c.key_id, &summaries));
                        }
                        Ok(None) => break,
                        Err(e) => {
                            err = Some(e.to_string());
                            break 'outer;
                        }
                    }
                }
            }
            if let Some(msg) = err {
                (PlatformLookup::Unavailable, Some(msg))
            } else {
                for found in roles {
                    if let Some(s) = summaries
                        .iter()
                        .find(|s| s.pro_tx_hash == found.pro_tx_hash)
                    {
                        merge_match(
                            &mut matches,
                            s,
                            LocatorMatchKind::Key,
                            Some(found.role),
                            &self.in_wallet,
                            &self.tracked,
                        );
                    }
                }
                (PlatformLookup::Done, None)
            }
        };
        Ok(MasternodeLocateResult {
            matches,
            platform_lookup,
            platform_error,
        })
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct MasternodeKeyReference {
    pub owner_key_hash: Option<[u8; 20]>,
    pub voting_key_id: Option<[u8; 20]>,
    pub operator_public_key: Option<[u8; 48]>,
    pub platform_node_id: Option<[u8; 20]>,
    pub payout_key_hash: Option<[u8; 20]>,
    pub operator_payout_key_hash: Option<[u8; 20]>,
}

impl MasternodeKeyReference {
    pub fn from_summary(s: &MasternodeListSummary) -> Self {
        Self {
            voting_key_id: Some(s.voting_key_id),
            operator_public_key: Some(s.operator_public_key),
            platform_node_id: s.platform_node_id,
            ..Default::default()
        }
    }
    pub fn from_record(r: &MasternodeRecord) -> Self {
        Self {
            owner_key_hash: r.owner_key_hash,
            voting_key_id: r.voting_key_hash,
            operator_public_key: r.operator_public_key,
            platform_node_id: r.platform_node_id,
            payout_key_hash: r.payout_script.as_deref().and_then(p2pkh_script_hash),
            operator_payout_key_hash: None,
        }
    }
    pub fn merged_with(self, o: &Self) -> Self {
        Self {
            owner_key_hash: self.owner_key_hash.or(o.owner_key_hash),
            voting_key_id: self.voting_key_id.or(o.voting_key_id),
            operator_public_key: self.operator_public_key.or(o.operator_public_key),
            platform_node_id: self.platform_node_id.or(o.platform_node_id),
            payout_key_hash: self.payout_key_hash.or(o.payout_key_hash),
            operator_payout_key_hash: self.operator_payout_key_hash.or(o.operator_payout_key_hash),
        }
    }
}

pub fn p2pkh_script_hash(script: &[u8]) -> Option<[u8; 20]> {
    Script::from_bytes(script)
        .p2pkh_public_key_hash_bytes()?
        .try_into()
        .ok()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KeyVerification {
    Matches = 0,
    DoesNotMatch = 1,
    Unverifiable = 2,
}

impl KeyVerification {
    pub fn as_u8(self) -> u8 {
        self as u8
    }
}

pub fn parse_secret_for_role(
    text: &str,
    role: MasternodeKeyRole,
    network: Network,
) -> Result<LocatorSecret, LocatorParseError> {
    parse_locator_input(text, network)?
        .candidates
        .into_iter()
        .find_map(|c| match c {
            MasternodeLocatorInput::Secret(s) => {
                let ok = match &s {
                    LocatorSecret::Ecdsa { .. } => role.is_ecdsa(),
                    LocatorSecret::Bls(_) => role == MasternodeKeyRole::Operator,
                    LocatorSecret::Ed25519(_) => role == MasternodeKeyRole::PlatformNode,
                };
                ok.then_some(s)
            }
            _ => None,
        })
        .ok_or(LocatorParseError::InvalidSecret)
}
fn reference_key_id(r: &MasternodeKeyReference, role: MasternodeKeyRole) -> Option<[u8; 20]> {
    match role {
        MasternodeKeyRole::Owner => r.owner_key_hash,
        MasternodeKeyRole::Voting => r.voting_key_id,
        MasternodeKeyRole::OwnerPayout => r.payout_key_hash,
        MasternodeKeyRole::OperatorPayout => r.operator_payout_key_hash,
        MasternodeKeyRole::PlatformNode => r.platform_node_id,
        MasternodeKeyRole::Operator => None,
    }
}
fn compare<T: PartialEq>(expected: Option<T>, actual: Option<T>) -> KeyVerification {
    match (expected, actual) {
        (Some(e), Some(a)) if e == a => KeyVerification::Matches,
        (Some(_), _) => KeyVerification::DoesNotMatch,
        (None, _) => KeyVerification::Unverifiable,
    }
}

pub fn verify_masternode_key_id(
    reference: &MasternodeKeyReference,
    role: MasternodeKeyRole,
    key_id: &[u8; 20],
) -> KeyVerification {
    compare(reference_key_id(reference, role), Some(*key_id))
}

pub fn verify_masternode_key(
    reference: &MasternodeKeyReference,
    role: MasternodeKeyRole,
    secret: &LocatorSecret,
) -> KeyVerification {
    match (role, secret) {
        (role, LocatorSecret::Ecdsa { secret, compressed }) if role.is_ecdsa() => compare(
            reference_key_id(reference, role),
            ecdsa_key_id(secret, *compressed),
        ),
        (MasternodeKeyRole::Operator, LocatorSecret::Bls(secret)) => {
            match (reference.operator_public_key, bls_public_keys(secret)) {
                (Some(exp), Some((basic, legacy))) if exp == basic || exp == legacy => {
                    KeyVerification::Matches
                }
                (Some(_), _) => KeyVerification::DoesNotMatch,
                (None, _) => KeyVerification::Unverifiable,
            }
        }
        (MasternodeKeyRole::PlatformNode, LocatorSecret::Ed25519(seed)) => {
            verify_masternode_key_id(reference, role, &ed25519_node_id(seed))
        }
        _ => KeyVerification::DoesNotMatch,
    }
}

pub fn verify_masternode_key_text(
    reference: &MasternodeKeyReference,
    role: MasternodeKeyRole,
    text: &str,
    network: Network,
) -> Result<KeyVerification, LocatorParseError> {
    Ok(verify_masternode_key(
        reference,
        role,
        &parse_secret_for_role(text, role, network)?,
    ))
}

#[cfg(test)]
mod tests {
    use super::super::list::test_support::{evonode, masternode};
    use super::super::test_fixtures::identity_with_keys;
    use super::{
        KeyVerification as KV, LocatorMatchKind as MK, LocatorParseError as PE,
        LocatorSecret as Sec, MasternodeKeyReference as Ref, MasternodeKeyRole as Role,
        MasternodeLocatorInput as In, *,
    };
    use dashcore::base64::engine::general_purpose::{STANDARD, STANDARD_NO_PAD};
    use dashcore::hashes::sha256;
    const SECP: [u8; 32] = [0x11u8; 32];
    const REENC: [(&str, &str); 2] = [
        (
            "06ebb5ebd9079d73577e0900c9c10139d7d7213247e32b9b8823cd80e6a18e16a497ac57508e23b4a0e0510bfc880ad9",
            "86ebb5ebd9079d73577e0900c9c10139d7d7213247e32b9b8823cd80e6a18e16a497ac57508e23b4a0e0510bfc880ad9",
        ),
        (
            "910633a672392e26860cbff612b28d84f71beb34c2092d015b0d522905d628d38d746c1088c654632c65c6a7f008095d",
            "b10633a672392e26860cbff612b28d84f71beb34c2092d015b0d522905d628d38d746c1088c654632c65c6a7f008095d",
        ),
    ];
    fn secp_id() -> [u8; 20] {
        ecdsa_key_id(&SECP, true).unwrap()
    }
    fn wif(net: Network) -> String {
        PrivateKey::from_byte_array(&SECP, net).unwrap().to_wif()
    }
    fn k48(h: &str) -> [u8; 48] {
        hex::decode(h).unwrap().try_into().unwrap()
    }
    fn parse(s: &str) -> Result<ParsedLocatorInput, PE> {
        parse_locator_input(s, Network::Mainnet)
    }
    fn sample_list() -> Vec<MasternodeListSummary> {
        let (basic, legacy) = bls_public_keys(&[0x33u8; 32]).unwrap();
        let (mut v, mut op, mut leg, mut node) =
            (masternode(1), evonode(2), masternode(3), evonode(4));
        v.voting_key_id = secp_id();
        op.operator_public_key = basic;
        leg.operator_public_key = legacy;
        node.platform_node_id = Some(ed25519_node_id(&[0x42u8; 32]));
        vec![v, op, leg, node, masternode(5)]
    }
    fn ref_for(role: Role, own: Option<[u8; 20]>, rest: Option<[u8; 20]>) -> Ref {
        let f = |r| if r == role { own } else { rest };
        Ref {
            owner_key_hash: f(Role::Owner),
            voting_key_id: f(Role::Voting),
            operator_public_key: None,
            platform_node_id: f(Role::PlatformNode),
            payout_key_hash: f(Role::OwnerPayout),
            operator_payout_key_hash: f(Role::OperatorPayout),
        }
    }

    #[test]
    fn should_parse_locator_inputs_and_derive_public_ids() {
        let (mn, tn) = (Network::Mainnet, Network::Testnet);
        assert_eq!(parse("   ").unwrap_err(), PE::Empty);
        for bad in ["not a thing", "abcd"] {
            assert_eq!(parse(bad).unwrap_err(), PE::Unrecognized);
        }
        for (text, exp) in [
            ("1.2.3.4", None),
            ("1.2.3.4:9999", Some(9999)),
            (" https://1.2.3.4:443/ ", Some(443)),
            ("http://1.2.3.4", None),
            ("[2001:db8::1]", None),
            ("[2001:db8::1]:9999", Some(9999)),
        ] {
            let cs = parse(text).unwrap().candidates;
            assert!(matches!(cs.as_slice(), [In::ServiceAddress { port, .. }] if *port == exp));
        }
        let mut raw = SECP;
        raw[0] = 0x01;
        assert_eq!(parse(&hex::encode(raw)).unwrap().candidates.len(), 5);
        let pal = parse(&hex::encode(SECP)).unwrap().candidates;
        assert_eq!(
            pal.iter().filter(|c| matches!(c, In::ProTxHash(_))).count(),
            1
        );
        let ff = parse(&"ff".repeat(32)).unwrap();
        let has_ec = ff
            .candidates
            .iter()
            .any(|c| matches!(c, In::Secret(Sec::Ecdsa { .. })));
        assert!(ff.has_secret() && !has_ec);
        let w = parse(&wif(mn)).unwrap().candidates;
        assert!(matches!(
            w.as_slice(),
            [In::Secret(Sec::Ecdsa { secret, compressed: true })] if **secret == SECP
        ));
        let wrong = PE::WrongNetworkKey {
            key_network: tn,
            expected: mn,
        };
        assert_eq!(parse(&wif(tn)).unwrap_err(), wrong);
        assert!(parse_locator_input(&wif(tn), Network::Devnet).is_ok());
        let seed = [0x42u8; 32];
        let pub32 = SigningKey::from_bytes(&seed).verifying_key().to_bytes();
        let mut nk = [seed, pub32].concat();
        for b in [seed.as_slice(), nk.as_slice()] {
            assert_eq!(
                parse(&STANDARD_NO_PAD.encode(b)).unwrap().candidates.len(),
                parse(&STANDARD.encode(b)).unwrap().candidates.len()
            );
        }
        assert!(parse(&hex::encode(&nk)).is_ok());
        nk[40] ^= 1;
        assert_eq!(
            parse(&STANDARD.encode(&nk)).unwrap_err(),
            PE::NodeKeyMismatch
        );
        let pk = PrivateKey::from_byte_array(&SECP, mn).unwrap().public_key();
        assert_eq!(secp_id(), pk.pubkey_hash().to_byte_array());
        assert_ne!(ecdsa_key_id(&SECP, false).unwrap(), secp_id());
        let (basic, legacy) = bls_public_keys(&[0x33u8; 32]).unwrap();
        assert_ne!(basic, legacy);
        assert_eq!(
            &ed25519_node_id(&seed)[..],
            &sha256::Hash::hash(&pub32).to_byte_array()[..20]
        );
    }

    #[test]
    fn should_locate_locally_resolve_platform_roles_and_verify_keys() {
        let list = sample_list();
        let (ew, et) = (HashMap::new(), BTreeSet::new());
        let loc = |s: &str| locate_in_summaries(&parse(s).unwrap(), &list, &ew, &et);
        let mut disp = [5u8; 32];
        disp.reverse();
        let (m, _) = loc(&hex::encode(disp));
        assert_eq!((m.len(), m[0].matched_by), (1, MK::ProTxHash));
        let wmap = HashMap::from([([5; 32], [9; 32])]);
        let (m, _) = locate_in_summaries(&parse("10.0.0.5").unwrap(), &list, &wmap, &et);
        assert_eq!(
            (m[0].matched_by, m[0].in_wallet),
            (MK::ServiceAddress, Some([9; 32]))
        );
        let (m, ec) = loc(&wif(Network::Mainnet));
        assert_eq!(
            (m[0].summary.pro_tx_hash, ec),
            ([1; 32], vec![EcdsaKeyCandidate { key_id: secp_id() }])
        );
        let (m, _) = loc(&hex::encode([0x33u8; 32]));
        assert_eq!(
            m.iter().map(|x| x.summary.pro_tx_hash).collect::<Vec<_>>(),
            vec![[2; 32], [3; 32]]
        );
        assert_eq!(
            loc(&hex::encode([0x42u8; 32])).0[0].matched_keys,
            vec![Role::PlatformNode]
        );
        assert!(loc("192.168.9.9").0.is_empty());
        let mut both = evonode(7);
        both.voting_key_id = secp_id();
        both.platform_node_id = Some(ed25519_node_id(&SECP));
        let (m, _) = locate_in_summaries(&parse(&hex::encode(SECP)).unwrap(), &[both], &ew, &et);
        assert_eq!(m[0].matched_keys, vec![Role::Voting, Role::PlatformNode]);
        let pkr = |pro_tx_hash, role| PlatformKeyRole { pro_tx_hash, role };
        let own = identity_with_keys(
            disp,
            vec![(Purpose::TRANSFER, [0x77; 20]), (Purpose::OWNER, secp_id())],
        );
        let roles = |i: &Identity, k: &[u8; 20], l: &[MasternodeListSummary]| {
            platform_roles_from_identity(i, k, l)
        };
        assert_eq!(roles(&own, &secp_id(), &list), [pkr([5; 32], Role::Owner)]);
        assert_eq!(
            roles(&own, &[0x77; 20], &list),
            [pkr([5; 32], Role::OwnerPayout)]
        );
        assert!(roles(&own, &[1; 20], &list).is_empty());
        let op_id = Identifier::create_operator_identifier(
            &list[1].pro_tx_hash_display(),
            &list[1].operator_public_key,
        );
        let op_i = identity_with_keys(op_id.to_buffer(), vec![(Purpose::TRANSFER, [0x66; 20])]);
        assert_eq!(
            roles(&op_i, &[0x66; 20], &list)[0].role,
            Role::OperatorPayout
        );
        let pth = [0x5Au8; 32];
        for (l, b) in REENC {
            let (l, b) = (k48(l), k48(b));
            let exp = [b, l].map(|k| Identifier::create_operator_identifier(&pth, &k));
            assert_eq!(operator_identity_ids(&pth, &b), exp);
        }
        assert_eq!(operator_identity_ids(&pth, &k48(REENC[0].0)).len(), 1);
        assert_eq!(operator_identity_ids(&pth, &k48(REENC[1].0)).len(), 2);
        let mut reenc = list.clone();
        reenc[1].operator_public_key = k48(REENC[1].1);
        let l_id = Identifier::create_operator_identifier(
            &reenc[1].pro_tx_hash_display(),
            &k48(REENC[1].0),
        );
        let l_i = identity_with_keys(l_id.to_buffer(), vec![(Purpose::TRANSFER, [0x66; 20])]);
        assert_eq!(
            roles(&l_i, &[0x66; 20], &reenc)[0].pro_tx_hash,
            reenc[1].pro_tx_hash
        );
        let foreign = identity_with_keys([0xEE; 32], vec![(Purpose::TRANSFER, secp_id())]);
        assert!(roles(&foreign, &secp_id(), &list).is_empty());
        let net = Network::Mainnet;
        let (ow, op33, op34, ed42) = (
            wif(net),
            hex::encode([0x33u8; 32]),
            hex::encode([0x34u8; 32]),
            hex::encode([0x42u8; 32]),
        );
        let r = Ref {
            owner_key_hash: Some(secp_id()),
            voting_key_id: Some([0xAB; 20]),
            operator_public_key: Some(bls_public_keys(&[0x33; 32]).unwrap().1),
            platform_node_id: Some(ed25519_node_id(&[0x42; 32])),
            ..Default::default()
        };
        let vtext = |role, s: &str| verify_masternode_key_text(&r, role, s, net);
        for (role, text, exp) in [
            (Role::Owner, ow.as_str(), KV::Matches),
            (Role::Voting, ow.as_str(), KV::DoesNotMatch),
            (Role::OwnerPayout, ow.as_str(), KV::Unverifiable),
            (Role::Operator, op33.as_str(), KV::Matches),
            (Role::Operator, op34.as_str(), KV::DoesNotMatch),
            (Role::PlatformNode, ed42.as_str(), KV::Matches),
        ] {
            assert_eq!(vtext(role, text).unwrap(), exp);
        }
        assert_eq!(vtext(Role::Operator, &ow).unwrap_err(), PE::InvalidSecret);
        let ecdsa_roles = [
            Role::Owner,
            Role::Voting,
            Role::OwnerPayout,
            Role::OperatorPayout,
        ];
        for role in ecdsa_roles {
            for compressed in [true, false] {
                let id1 = ecdsa_key_id(&SECP, compressed).unwrap();
                let id2 = ecdsa_key_id(&SECP, !compressed).unwrap();
                let sec = Sec::Ecdsa {
                    secret: Zeroizing::new(SECP),
                    compressed,
                };
                for (own, rest, exp) in [
                    (Some(id1), Some(id2), KV::Matches),
                    (Some(id2), Some(id1), KV::DoesNotMatch),
                    (None, Some(id1), KV::Unverifiable),
                ] {
                    let rf = ref_for(role, own, rest);
                    assert_eq!(verify_masternode_key_id(&rf, role, &id1), exp);
                    assert_eq!(verify_masternode_key(&rf, role, &sec), exp);
                }
            }
        }
        let nid = ed25519_node_id(&[0x42; 32]);
        let pn = ref_for(Role::PlatformNode, Some(nid), None);
        assert_eq!(
            verify_masternode_key_id(&pn, Role::PlatformNode, &nid),
            KV::Matches
        );
        assert_eq!(
            verify_masternode_key_id(&r, Role::Operator, &[0; 20]),
            KV::Unverifiable
        );
        for bad in [[0u8; 32], [0xFF; 32]] {
            let s = Sec::Ecdsa {
                secret: Zeroizing::new(bad),
                compressed: true,
            };
            let r_has = ref_for(Role::Owner, Some(secp_id()), None);
            let r_none = ref_for(Role::Owner, None, Some(secp_id()));
            assert_eq!(
                verify_masternode_key(&r_has, Role::Owner, &s),
                KV::DoesNotMatch
            );
            assert_eq!(
                verify_masternode_key(&r_none, Role::Owner, &s),
                KV::Unverifiable
            );
        }
        let script = [&[0x76, 0xa9, 0x14][..], &[0x55; 20], &[0x88, 0xac]].concat();
        let rec = MasternodeRecord {
            payout_script: Some(script),
            owner_key_hash: Some([1; 20]),
            ..Default::default()
        };
        let merged = Ref::from_summary(&masternode(1)).merged_with(&Ref::from_record(&rec));
        assert_eq!(merged.voting_key_id, Some([1; 20]));
        assert_eq!(merged.payout_key_hash, Some([0x55; 20]));
        assert_eq!(p2pkh_script_hash(&[0, 0x14]), None);
        for role in Role::ALL {
            assert_eq!(Role::from_u8(role.as_u8()), Some(role));
        }
        assert_eq!(Role::from_u8(6), None);
    }
}
