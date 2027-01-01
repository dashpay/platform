//! DashPay invitation link codec and claim — DIP-13 sub-feature 3', legacy-compatible.
//!
//! An invitation packages a one-time ECDSA **voucher** private key together with
//! a reference to the InstantSend-locked funding transaction, so an invitee with
//! no Dash can register their own identity from it. The inviter optionally
//! includes their own DPNS username so the invitee can send a contact request
//! back.
//!
//! The link is the **legacy query form** shared with the reference wallets
//! (`dash-wallet` Android, `dashwallet-ios`), so a link produced here is
//! field-level cross-claimable with those wallets and vice versa:
//!
//! ```text
//! dashpay://invite
//!   ?du=<inviter DPNS username>
//!   &assetlocktx=<funding txid, lowercase big-endian display hex>
//!   &pk=<voucher credit-burn key, WIF, compressed, network-correct>
//!   &islock=<InstantSend lock, lowercase hex>   # or omitted / "null"
//!   [&display-name=<inviter display name>]
//!   [&avatar-url=<inviter avatar url, single %-encoded>]
//! ```
//!
//! The interop contract is **emit strict/canonical, parse lenient** — exactly as
//! tolerantly as the live wallets:
//! - Parse accepts both the `dashpay://invite` scheme and the
//!   `https://invitations.dashpay.io/applink` host, by field name and
//!   order-independent (the two legacy wallets differ in param order).
//! - `islock` is optional: a missing param **and** the literal string `"null"`
//!   (which Android emits for chainlock-confirmed invites) both mean "no instant
//!   lock" — the claim reconstructs a ChainLock proof instead. The hex decodes
//!   as the deterministic InstantSend lock; a lock in the older
//!   non-deterministic format does not decode, so the claim fails rather than
//!   guessing (no live wallet emits that format).
//! - `assetlocktx` is kept as the raw hex string; the claim tries it as-given
//!   then byte-reversed on a fetch miss, mirroring the legacy endianness retry.
//!
//! # Security
//!
//! The `voucher_key` is **bearer money** — whoever holds the link can claim the
//! funded identity. The URI is a secret: callers MUST NOT log or persist it, and
//! the voucher key is never stored (it is HD-derived and re-derivable from the
//! funding index). Parsing is bounded (URI length cap) so a hostile link can't
//! force a large allocation; the WIF is decoded + compression-checked at parse,
//! and its network is validated against the wallet at claim (a wrong-network WIF
//! is a valid key on the wrong chain, caught before the funding fetch).
//!
//! What the design does and does not protect against:
//! - Every theft reduces to "who holds the link". Platform checks the claim's
//!   signature against the key of the asset-lock output, and the new identity's
//!   id is derived from the funding outpoint, so someone who watches a claim in
//!   flight but lacks the voucher key cannot redirect it, and two racing claims
//!   target the same identity (exactly one commits).
//! - The inviter can always re-derive the voucher key, so after handing over a
//!   link it can still claim or reclaim the voucher first. Nothing is stolen
//!   (the funds were the inviter's), but the invitee is denied onboarding with
//!   no sign of why. For the same reason, reclaiming a leaked link is a race the
//!   inviter can lose.
//! - Nothing signs the link, so whoever controls the channel it travels over
//!   can swap in a different invite. The worst outcome is the invitee sending a
//!   contact request to the attacker's identity, which an ordinary contact
//!   request achieves anyway. Signing would not help: the channel is the trust
//!   root.
//! - Because the identity id comes from the funding outpoint, the inviter knows
//!   the invitee's identity id before the invitee claims it.
//! - The legacy wallets wrapped the link in an AppsFlyer OneLink, which sends
//!   the plaintext `pk` to AppsFlyer's servers. We parse that host but never
//!   emit it.

use std::collections::BTreeMap;
use std::sync::{Mutex, PoisonError};
use zeroize::Zeroize;

use crate::platform::types::identity_with_keys::fetch_large_identity;
use dpp::consensus::basic::BasicError;
use dpp::consensus::state::state_error::StateError;
use dpp::consensus::ConsensusError;
use dpp::dashcore::consensus::Decodable;
use dpp::dashcore::crypto::ecdsa::EcdsaSecretKey as SecretKey;
use dpp::dashcore::transaction::special_transaction::TransactionPayload;
use dpp::dashcore::{InstantLock, Network, OutPoint, PrivateKey, ScriptBuf, Transaction, TxOut};
use dpp::identity::accessors::IdentityGettersV0;
use dpp::identity::identity_public_key::accessors::v0::{
    IdentityPublicKeyGettersV0, IdentityPublicKeySettersV0,
};
use dpp::identity::identity_public_key::methods::hash::IdentityPublicKeyHashMethodsV0;
use dpp::identity::signer::Signer;
use dpp::identity::state_transition::asset_lock_proof::chain::ChainAssetLockProof;
use dpp::identity::state_transition::asset_lock_proof::InstantAssetLockProof;
use dpp::identity::v0::IdentityV0;
use dpp::identity::{Identity, IdentityPublicKey, KeyID, Purpose, SecurityLevel};
use dpp::prelude::{AssetLockProof, Identifier, UserFeeIncrease};
use dpp::state_transition::identity_create_transition::v0::IdentityCreateTransitionV0;
use dpp::state_transition::public_key_in_creation::IdentityPublicKeyInCreation;
use dpp::state_transition::StateTransition;
use dpp::version::{PlatformVersion, PLATFORM_VERSIONS};

use crate::core::FetchedCoreTransaction;
use crate::platform::transition::asset_lock_submission::{
    as_asset_lock_transaction_too_many_inputs, is_asset_lock_already_consumed,
    is_instant_lock_proof_invalid, needs_chain_lock_proof, submit_with_cl_height_retry,
};
use crate::platform::transition::broadcast::TypedWaitResult;
use crate::platform::transition::put_identity::{
    identity_create_with_asset_lock_and_private_key, submit_identity_create_and_wait,
};
use crate::platform::transition::put_settings::PutSettings;
use crate::platform::types::identity::PublicKeyHash;
use crate::{Error, ProtocolVersionInfo, Sdk};
use dapi_grpc::platform::v0::{BroadcastStateTransitionRequest, ResponseMetadata};
use rs_dapi_client::RequestSettings;

/// Hard cap on the amount an invitation can lock (0.26 DASH). The voucher is a
/// bearer credential, so the blast radius of a leaked link is bounded here in
/// Rust — not just in the UI. Sized for onboarding at BOTH username tiers: the
/// invitee spends the voucher on identity creation **plus** a DPNS name — a
/// normal name (~0.03 DASH, the legacy `DASH_PAY_FEE`) or a contested/premium
/// name (~0.25 DASH, `DASH_PAY_FEE_CONTESTED`), with the 0.01 margin covering
/// the create/claim fees. The earlier 0.05 value deferred the contested tier
/// "until contested-name-via-invite claim exists" — the claim path is
/// amount-agnostic and contested-invite claims are verified working, and the
/// Android wallet has funded contested invitations at 0.25 since 2024, so the
/// deferral is over. (The pre-merge 0.01 iteration was below even a usable
/// non-contested invitation and rejected its own onboarding default.)
pub const MAX_INVITATION_DUFFS: u64 = 26_000_000;

/// Floor on the amount an invitation can lock (0.003 DASH). A voucher funds a
/// Platform identity operation, and creating an identity — which is what the
/// invitee's claim does, and what a register-target reclaim does — requires the
/// asset lock to carry at least the identity-registration minimum (~0.00228 DASH
/// in credits on the current network; the state transition is rejected with
/// `IdentityAssetLockTransactionOutPointNotEnoughBalanceError` below it). A
/// voucher under this floor produces an invitation that can be neither claimed
/// nor reclaimed, so reject it at creation. Set above the bare floor to leave the
/// new identity a small usable starting balance; tune if the floor changes.
pub const MIN_INVITATION_DUFFS: u64 = 300_000;

/// Default TTL (24h) for an invitation's advisory expiry. The creating wallet
/// sets `expiry_unix = now + MAX_INVITATION_TTL_SECS`. The expiry is **advisory** — a
/// leaked-link finder holds the voucher key and ignores it — so it bounds only
/// the honest UI (don't submit an about-to-go-stale IS proof) and the reclaim
/// signal, NOT a leaked-link window. The real leak bound is `MAX_INVITATION_DUFFS`.
pub const MAX_INVITATION_TTL_SECS: u32 = 24 * 60 * 60;

/// Claim-by-fetch bound: how many times to look up the funding tx (each attempt
/// tries both byte orders) before giving up. InstantSend/ChainLock finality does
/// not guarantee the invitee's DAPI node has indexed the tx yet, so a freshly
/// shared invitation can miss purely from propagation lag; retrying bounds that.
const CLAIM_FETCH_MAX_ATTEMPTS: u32 = 5;

/// Fixed backoff between claim-by-fetch attempts. 5 attempts × 3s ≈ 12s of
/// tolerance for propagation delay before surfacing a "not found" error.
const CLAIM_FETCH_RETRY_DELAY: std::time::Duration = std::time::Duration::from_secs(3);

/// Why an invitation could not be encoded, parsed, inspected or claimed.
#[allow(clippy::large_enum_variant)]
#[derive(Debug, thiserror::Error)]
pub enum InvitationError {
    /// The link, or the funding transaction it names, is not a usable
    /// invitation.
    #[error("invalid invitation: {0}")]
    Invalid(String),

    /// The voucher key is for the other network (a testnet link opened in a
    /// mainnet wallet, or the reverse). Definitive: the claim refuses the link
    /// before any network work.
    #[error("invitation is for the {invitation:?} network but this wallet is on {wallet:?}")]
    NetworkMismatch {
        invitation: Network,
        wallet: Network,
    },

    /// Retry later: the link may be fine but cannot be used yet. Either the
    /// funding transaction has not reached the queried node, or it is not
    /// chain-locked yet and the claim needs a ChainLock proof (the link has
    /// no islock, or Platform refused the claim submitted with its islock
    /// proof). The message says which.
    ///
    /// `after_broadcast` says when it happened: `false` only where no node
    /// could have answered, before the claim was built (the funding
    /// transaction was not found, or a ChainLock invitation is not
    /// chain-locked yet): retry once usable. `true` when the claim was
    /// submitted with its islock proof and refused (a stale islock, a funding
    /// transaction over the input cap, or a size verdict, which reads the same
    /// from the SDK's own check and from a node) with no ChainLock fallback:
    /// the claim may have been sent, so check whether the invitation's
    /// identity exists before claiming again.
    #[error("{message}")]
    NotChainLocked {
        message: String,
        after_broadcast: bool,
    },

    /// The invitation is claimed: an identity already exists at its id. Whose
    /// it is is not decided here; no key the claim submitted proves it (a
    /// shared application key does not prove the master). It may be someone
    /// else's claim, or an earlier claim of the same claimant whose result
    /// was lost; a wallet tells the two apart only by an identity it already
    /// records. Usually found before the broadcast, else from Platform's
    /// consumed-outpoint refusal when the identity is not exactly the
    /// submitted one.
    ///
    /// `after_broadcast` says which: `false` when the preflight lookup found
    /// it and nothing was signed or sent, `true` when Platform refused the
    /// submitted claim and the lookup that followed found it.
    #[error("invitation was already claimed by identity {identity_id}")]
    AlreadyClaimed {
        identity_id: Identifier,
        after_broadcast: bool,
    },

    /// A submitted key is already registered to another identity, so
    /// Platform would refuse the claim and charge the voucher for it.
    /// `identity_id` is that identity when the claim's own lookup found it,
    /// and `None` when the refusal came from Platform after the broadcast
    /// (a node that had not seen the identity yet answered the lookup).
    /// `rejection` is then Platform's refusal itself (consensus error 40207,
    /// or 10501 before protocol v11), kept for its consensus code.
    #[error(
        "a key of this claim is already registered to {}",
        key_owner(identity_id)
    )]
    KeysAlreadyRegistered {
        identity_id: Option<Identifier>,
        #[source]
        rejection: Option<Error>,
    },

    /// The claim's identity lookups could not be verified yet: the trusted
    /// quorum source is not ready (see [`Error::is_quorum_source_unavailable`]).
    /// Nothing was broadcast; retry once the wallet has synced.
    #[error("cannot verify Platform's answer yet, retry once synced: {0}")]
    NotReady(#[source] Error),

    /// An SDK call failed.
    #[error(transparent)]
    Sdk(#[from] Error),
}

/// The `dashpay://invite` custom scheme — the canonical form we emit and the
/// primary form we parse (QR / in-person / deep link). `invite` is the URI
/// authority (Android's `URI_PREFIX`), so the accepted host is exactly `invite`.
const INVITATION_SCHEME: &str = "dashpay";
const INVITATION_SCHEME_HOST: &str = "invite";
/// The full canonical prefix we emit.
const INVITATION_SCHEME_PREFIX: &str = "dashpay://invite";

/// The AppsFlyer OneLink applink the iOS reference wallet emits
/// (`https://invitations.dashpay.io/applink?…`). Parsed as a first-class
/// alternative to the custom scheme (field-level interop).
const INVITATION_APPLINK_HOST: &str = "invitations.dashpay.io";
const INVITATION_APPLINK_PATH: &str = "/applink";

/// Query parameter names — identical to the legacy wallets' contract.
const PARAM_USER: &str = "du";
const PARAM_ASSET_LOCK_TX: &str = "assetlocktx";
const PARAM_PRIVATE_KEY: &str = "pk";
const PARAM_IS_LOCK: &str = "islock";
const PARAM_DISPLAY_NAME: &str = "display-name";
const PARAM_AVATAR_URL: &str = "avatar-url";

/// Android emits this literal for the `islock` value when the funding was
/// confirmed by a ChainLock rather than an InstantSend lock; treat it as "no
/// instant lock" (reconstruct a ChainLock proof at claim), NOT as hex to decode.
const IS_LOCK_NULL_SENTINEL: &str = "null";

/// Max chars of the whole URI accepted before parsing (anti-DoS). A real link —
/// username + txid (64) + WIF (~52) + islock hex (~400) + optional avatar url —
/// is well under 2 KB; 8192 is comfortable headroom while bounding the
/// allocation a hostile link can force.
const MAX_INVITATION_URI_LEN: usize = 8192;

/// Max length (bytes) of a UTF-8 string field (username / display name / avatar
/// url). DPNS labels are short; this only bounds a hostile link.
const MAX_STR_BYTES: usize = 2048;

/// Inviter contact-bootstrap info — present iff the link carries any of `du`,
/// `display-name`, or `avatar-url`. Absent ⇒ pure funding voucher. The link does
/// not carry the inviter's identity id (the legacy format has no such field);
/// the invitee resolves it from `username` via DPNS at contact-bootstrap time.
///
/// `username` is optional: the reference wallets emit `display-name`/`avatar-url`
/// in blocks independent of `du`, so a `du`-less link can still carry inviter
/// metadata (surfaced in the preview even though no contact request is possible
/// without a username).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct InviterInfo {
    /// The inviter's DPNS username (`du`), shown to the invitee and used to
    /// resolve the inviter's identity for the contact request. `None` for a
    /// metadata-only (`du`-less) link.
    pub username: Option<String>,
    /// Optional display name (`display-name`) for the claim UI.
    pub display_name: Option<String>,
    /// Optional avatar url (`avatar-url`) for the claim UI.
    pub avatar_url: Option<String>,
}

/// A decoded invitation, ready for claim.
///
/// Unlike the funding proof (which is fetched at claim), everything here comes
/// straight from the link: the bearer voucher key, the funding txid to fetch,
/// and the optional InstantSend lock hex.
pub struct ParsedInvitation {
    /// One-time ECDSA voucher private key that funds the invitee's identity
    /// create (signs the asset-lock's outer state-transition signature).
    pub voucher_key: SecretKey,
    /// The network the voucher key's WIF was encoded for (`0xCC` ⇒ Mainnet,
    /// `0xEF` ⇒ the testnet family). The claim path rejects a link whose WIF
    /// network does not match the wallet's, turning a wrong-network link into a
    /// clear error instead of a mysterious fetch miss.
    pub voucher_key_network: Network,
    /// The funding transaction id as carried in the link (`assetlocktx`),
    /// lowercased. Kept as the raw hex string so the claim can try it as-given
    /// and byte-reversed on a fetch miss (old iOS links are little-endian).
    pub funding_txid: String,
    /// The InstantSend lock, lowercase consensus hex — `None` when the link
    /// omitted `islock` or set it to `"null"` (a ChainLock-confirmed invite).
    pub islock_hex: Option<String>,
    /// Inviter contact-bootstrap info; `None` ⇒ pure funding voucher (no `du`).
    pub inviter: Option<InviterInfo>,
}

impl Drop for ParsedInvitation {
    /// Scrub the voucher scalar on drop — it is literal bearer money. Mirrors
    /// the resolver signer's key hygiene (`WipingSecretKey`).
    fn drop(&mut self) {
        self.voucher_key.zeroize();
    }
}

impl std::fmt::Debug for ParsedInvitation {
    /// Redacts the voucher key and the funding txid — the whole point of the
    /// type is to carry a bearer secret, which must never reach a log.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ParsedInvitation")
            .field("voucher_key", &"<redacted>")
            .field("funding_txid", &"<redacted>")
            .field("has_islock", &self.islock_hex.is_some())
            .field("inviter", &self.inviter)
            .finish_non_exhaustive()
    }
}

/// The owner [`InvitationError::KeysAlreadyRegistered`] names in its message.
fn key_owner(identity_id: &Option<Identifier>) -> String {
    identity_id.map_or_else(
        || "another identity".to_string(),
        |id| format!("identity {id}"),
    )
}

fn invalid(msg: impl Into<String>) -> InvitationError {
    InvitationError::Invalid(msg.into())
}

/// The P2PKH script the voucher key controls (compressed-pubkey hash160). This
/// is the selector that binds the voucher key to its funded credit output.
fn voucher_credit_script(voucher_key: &SecretKey) -> ScriptBuf {
    let pubkey = voucher_key.public_key();
    let hash = dpp::dashcore::PublicKey::new(pubkey).pubkey_hash();
    ScriptBuf::new_p2pkh(&hash)
}

// ---------------------------------------------------------------------------
// Percent-encoding (URI query values). Only %XX escapes — never `+` for space
// (that is form encoding; `Uri.getQueryParameter` on the legacy wallets does
// not treat `+` as space, so neither do we).
// ---------------------------------------------------------------------------

/// Percent-encode a query value, passing the RFC 3986 unreserved set through
/// untouched (which covers hex, base58 WIF, and DPNS labels) and `%`-escaping
/// everything else. Encoding an already-safe value is a no-op.
fn percent_encode(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for &b in s.as_bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(b as char)
            }
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}

/// Decode a percent-encoded query value (`%XX` → byte). Leaves `+` literal.
/// Errors on a malformed escape or non-UTF-8 result.
fn percent_decode(s: &str) -> Result<String, InvitationError> {
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' {
            let hi = bytes
                .get(i + 1)
                .and_then(|c| (*c as char).to_digit(16))
                .ok_or_else(|| invalid("malformed percent-escape in invitation link"))?;
            let lo = bytes
                .get(i + 2)
                .and_then(|c| (*c as char).to_digit(16))
                .ok_or_else(|| invalid("malformed percent-escape in invitation link"))?;
            out.push((hi * 16 + lo) as u8);
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8(out).map_err(|_| invalid("invitation link field is not valid UTF-8"))
}

/// Split a query string (`k1=v1&k2=v2`) into percent-decoded key/value pairs,
/// order-independent. A blank segment or a segment without `=` is skipped.
fn parse_query(query: &str) -> Result<Vec<(String, String)>, InvitationError> {
    let mut pairs = Vec::new();
    for segment in query.split('&') {
        if segment.is_empty() {
            continue;
        }
        let Some((raw_key, raw_val)) = segment.split_once('=') else {
            continue;
        };
        pairs.push((percent_decode(raw_key)?, percent_decode(raw_val)?));
    }
    Ok(pairs)
}

/// Look up a field by name (first match wins), returning it trimmed. `None` for
/// a missing or blank value.
fn field<'a>(pairs: &'a [(String, String)], name: &str) -> Option<&'a str> {
    pairs
        .iter()
        .find(|(k, _)| k == name)
        .map(|(_, v)| v.trim())
        .filter(|v| !v.is_empty())
}

/// The parts of an invitation URI we gate on. Extracted with a small hand parser
/// (no `url` crate in this crate's deps) so the transport check is anchored to
/// the real scheme/host/path — not a substring/prefix that a decoy URL could
/// smuggle (`dashpay://inviteXYZ`, `https://evil/?next=invitations.dashpay.io/applink&…`).
struct UriParts<'a> {
    scheme: &'a str,
    /// Authority host, lowercased for comparison (userinfo + port stripped).
    host: String,
    path: &'a str,
    query: Option<&'a str>,
}

/// Strip `userinfo@` and `:port` from an authority, leaving the bare host.
fn authority_host(authority: &str) -> &str {
    let after_userinfo = authority.rsplit_once('@').map_or(authority, |(_, h)| h);
    // A bare `host:port` — take the host. (Our hosts are never bracketed IPv6.)
    after_userinfo.split(':').next().unwrap_or(after_userinfo)
}

/// Split `scheme://authority/path?query#fragment` into the parts we gate on.
/// Requires the `://` authority form (both accepted transports use it) and drops
/// the fragment. Returns `None` for a shape we don't recognize as a URI.
fn split_uri(uri: &str) -> Option<UriParts<'_>> {
    let (scheme, rest) = uri.split_once(':')?;
    let rest = rest.strip_prefix("//")?;
    let auth_end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
    let authority = &rest[..auth_end];
    let after_auth = &rest[auth_end..];
    // Drop the fragment, then split path from query.
    let after_auth = after_auth.split('#').next().unwrap_or(after_auth);
    let (path, query) = match after_auth.split_once('?') {
        Some((p, q)) => (p, Some(q)),
        None => (after_auth, None),
    };
    Some(UriParts {
        scheme,
        host: authority_host(authority).to_ascii_lowercase(),
        path,
        query,
    })
}

/// Encode an invitation into a legacy-compatible `dashpay://invite?…` link.
///
/// The returned URI **contains the plaintext voucher key** (WIF) — treat it as a
/// secret (do not log or persist it). `network` sets the WIF network byte
/// (`0xCC` mainnet / `0xEF` testnet) and the key is emitted **compressed** (the
/// credit-output hash160 uses the compressed pubkey). The funding txid and
/// InstantSend lock are read from `asset_lock`; a ChainLock proof emits no
/// `islock`. `inviter` is `Some` only when the inviter opted into the
/// contact-bootstrap (the link then carries `du`/`display-name`/`avatar-url`).
pub fn encode_invitation_uri(
    voucher_key: &SecretKey,
    network: Network,
    asset_lock: &AssetLockProof,
    inviter: Option<&InviterInfo>,
) -> Result<String, InvitationError> {
    // txid (big-endian display hex) + optional islock hex from the proof.
    let (funding_txid, islock_hex) = match asset_lock {
        AssetLockProof::Instant(instant) => {
            let txid = instant.transaction().txid().to_string();
            let islock = hex::encode(dpp::dashcore::consensus::serialize(instant.instant_lock()));
            (txid, Some(islock))
        }
        AssetLockProof::Chain(chain) => (chain.out_point.txid.to_string(), None),
    };

    // WIF, compressed (the default for `PrivateKey::new`), network-correct.
    let private_key = PrivateKey::from_byte_array(&voucher_key.to_bytes(), network)
        .map_err(|e| invalid(format!("invalid invitation voucher key: {e}")))?;
    let mut wif = String::with_capacity(52);
    let wif_result = private_key.fmt_wif(&mut wif);
    drop(private_key);
    wif_result.map_err(|_| invalid("failed to encode invitation voucher key"))?;

    let mut query = String::new();
    let mut push = |key: &str, val: &str| {
        if !query.is_empty() {
            query.push('&');
        }
        query.push_str(key);
        query.push('=');
        query.push_str(&percent_encode(val));
    };

    // `du` is emitted first (canonical) when the inviter opted in with a
    // username; a pure funding voucher emits a `du`-less link (still parseable —
    // iOS accepts it).
    if let Some(username) = inviter.and_then(|info| info.username.as_ref()) {
        if username.len() > MAX_STR_BYTES {
            return Err(invalid("inviter username too long"));
        }
        push(PARAM_USER, username);
    }
    push(PARAM_ASSET_LOCK_TX, &funding_txid);
    push(PARAM_PRIVATE_KEY, &wif);
    if let Some(islock) = &islock_hex {
        push(PARAM_IS_LOCK, islock);
    }
    if let Some(info) = inviter {
        if let Some(display_name) = &info.display_name {
            if display_name.len() > MAX_STR_BYTES {
                return Err(invalid("inviter display name too long"));
            }
            push(PARAM_DISPLAY_NAME, display_name);
        }
        if let Some(avatar_url) = &info.avatar_url {
            if avatar_url.len() > MAX_STR_BYTES {
                return Err(invalid("inviter avatar url too long"));
            }
            push(PARAM_AVATAR_URL, avatar_url);
        }
    }

    let uri = format!("{INVITATION_SCHEME_PREFIX}?{query}");
    // Reject a link the parser itself would reject. `MAX_STR_BYTES` bounds each
    // field's RAW bytes, but percent-encoding can expand a field up to 3×, so
    // several near-cap fields can push the formatted URI past
    // `MAX_INVITATION_URI_LEN` (the exact cap `parse_invitation_uri` enforces).
    // Fail here rather than emit a self-unparseable link — the create path
    // surfaces this as a hard error *after* the funded voucher is recorded, so it
    // stays reclaimable.
    if uri.len() > MAX_INVITATION_URI_LEN {
        return Err(invalid(format!(
            "invitation link too long ({} chars; max {MAX_INVITATION_URI_LEN})",
            uri.len()
        )));
    }
    Ok(uri)
}

/// Parse a legacy-compatible invitation link into a [`ParsedInvitation`].
///
/// Accepts exactly the `dashpay://invite` scheme (host `invite`) and the
/// `https://invitations.dashpay.io/applink` URL (host + path anchored, so a
/// decoy URL that merely mentions the applink cannot smuggle a query in). Fields
/// are matched by name, order-independent. Requires `assetlocktx` + `pk`
/// (non-blank, each appearing at most once); `du` and `islock` are optional (a
/// missing/`"null"` `islock` is a ChainLock invite). The WIF is decoded and
/// compression-checked here; its **network** is captured for the claim path to
/// validate against the wallet (a wrong-network WIF is a valid key on the wrong
/// chain, so it must be caught there, not here). Does **not** fetch or validate
/// the funding tx — that happens at claim.
pub fn parse_invitation_uri(uri: &str) -> Result<ParsedInvitation, InvitationError> {
    if uri.len() > MAX_INVITATION_URI_LEN {
        return Err(invalid(format!(
            "invitation link too long ({} chars; max {MAX_INVITATION_URI_LEN})",
            uri.len()
        )));
    }

    // Anchor the transport gate to the real scheme/host/path, not a prefix or
    // substring: `dashpay://invite` (host == `invite`) or the applink URL
    // (host == invitations.dashpay.io, path == /applink). A trailing slash on
    // the applink path is tolerated.
    let parts = split_uri(uri).ok_or_else(|| invalid("not a valid invitation link URI"))?;
    let accepted = match parts.scheme.to_ascii_lowercase().as_str() {
        INVITATION_SCHEME => {
            parts.host == INVITATION_SCHEME_HOST && (parts.path.is_empty() || parts.path == "/")
        }
        "https" => {
            parts.host == INVITATION_APPLINK_HOST
                && parts.path.trim_end_matches('/') == INVITATION_APPLINK_PATH
        }
        _ => false,
    };
    if !accepted {
        return Err(invalid(
            "not a dashpay://invite or https://invitations.dashpay.io/applink link",
        ));
    }

    let query = parts
        .query
        .ok_or_else(|| invalid("invitation link has no query parameters"))?;
    let pairs = parse_query(query)?;

    // A duplicated required key is ambiguous and dangerous: the two reference
    // wallets bind different occurrences (iOS the last, Android the first), so a
    // `?pk=A&pk=B` link would claim different keys per wallet. Reject it.
    for key in [PARAM_PRIVATE_KEY, PARAM_ASSET_LOCK_TX] {
        if pairs.iter().filter(|(k, _)| k == key).count() > 1 {
            return Err(invalid(format!(
                "invitation link has a duplicated `{key}` field"
            )));
        }
    }

    // iOS minimum: `assetlocktx` + `pk` present and non-blank. Never reject on a
    // missing/`"null"` `islock` or a missing `du`.
    let assetlocktx = field(&pairs, PARAM_ASSET_LOCK_TX)
        .ok_or_else(|| invalid("invitation link is missing the assetlocktx field"))?;
    let pk = field(&pairs, PARAM_PRIVATE_KEY)
        .ok_or_else(|| invalid("invitation link is missing the pk field"))?;

    // WIF: decode + require compression (the credit-output hash uses the
    // compressed pubkey — an uncompressed key would produce a mismatching
    // hash160 and a dead claim). `from_wif` rejects a non-Dash network byte but
    // cannot tell mainnet from testnet against *this* wallet; the claim path does
    // that (see `voucher_key_network`).
    // The decoded native key zeroizes on every exit, including rejection.
    let private_key = PrivateKey::from_wif(pk)
        .map_err(|e| invalid(format!("invitation pk is not a valid WIF key: {e}")))?;
    if !private_key.compressed {
        return Err(invalid("invitation pk must be a compressed WIF key"));
    }
    let voucher_key = SecretKey::from_bytes(&private_key.inner.to_bytes())
        .map_err(|e| invalid(format!("invalid invitation voucher scalar: {e}")))?;
    let voucher_key_network = private_key.network;
    drop(private_key);

    let funding_txid = assetlocktx.to_lowercase();

    // `islock`: a missing param and the literal `"null"` both mean no instant
    // lock. Kept as lowercase hex; decoded to an `InstantLock` only at claim.
    let islock_hex = field(&pairs, PARAM_IS_LOCK)
        .filter(|v| *v != IS_LOCK_NULL_SENTINEL)
        .map(|v| v.to_lowercase());

    // Inviter metadata is parsed field-by-field, independent of `du` (the
    // reference wallets emit `display-name`/`avatar-url` in blocks separate from
    // `du`, so a `du`-less link can still carry them). Present iff any field is.
    // The identity id is not in the link; it is resolved from the username at
    // contact-bootstrap time.
    //
    // Note: an unencoded `&` inside a legacy `avatar-url` would truncate that
    // field at the naive `&` split. Cosmetic (avatar only, low likelihood) — not
    // worth a full nested-query parser; the required fields are unaffected.
    let username = field(&pairs, PARAM_USER).map(str::to_string);
    let display_name = field(&pairs, PARAM_DISPLAY_NAME).map(str::to_string);
    let avatar_url = field(&pairs, PARAM_AVATAR_URL).map(str::to_string);
    let inviter = if username.is_some() || display_name.is_some() || avatar_url.is_some() {
        Some(InviterInfo {
            username,
            display_name,
            avatar_url,
        })
    } else {
        None
    };

    Ok(ParsedInvitation {
        voucher_key,
        voucher_key_network,
        funding_txid,
        islock_hex,
        inviter,
    })
}

/// Whether a voucher WIF encoded for `pk_network` is usable on a wallet running
/// `wallet_network`.
///
/// WIF carries only two network bytes — `0xCC` (Mainnet) and `0xEF` (the whole
/// testnet family: Testnet/Devnet/Regtest) — so the meaningful check is
/// mainnet-vs-not: a testnet/devnet/regtest wallet accepts any `0xEF` WIF, and a
/// mainnet wallet accepts only a `0xCC` WIF. This catches a testnet link pasted
/// into a mainnet wallet (a valid key on the wrong chain) as a clear error
/// rather than a mysterious funding-tx fetch miss.
pub fn wif_network_matches(pk_network: Network, wallet_network: Network) -> bool {
    matches!(pk_network, Network::Mainnet) == matches!(wallet_network, Network::Mainnet)
}

/// Select the funded credit output the voucher key controls.
///
/// The link carries the voucher key but not the output index; scan the fetched
/// asset-lock transaction's credit outputs for the one whose `script_pubkey`
/// matches the voucher key's P2PKH (compressed pubkey), and return its index.
/// Rejects a transaction with no matching credit output. The pk↔output binding
/// is itself consensus-enforced, so this is a fail-fast + correct-index guard,
/// not a security boundary — but selecting (rather than hard-coding index 0) is
/// required: a legacy invite's credit output need not be at index 0.
pub fn voucher_output_index(
    transaction: &Transaction,
    voucher_key: &SecretKey,
) -> Result<u32, InvitationError> {
    voucher_credit_output(transaction, voucher_key).map(|(index, _)| index)
}

/// [`voucher_output_index`] plus the selected credit output itself, so a
/// caller that needs the voucher's value reads it from the same match.
pub fn voucher_credit_output<'a>(
    transaction: &'a Transaction,
    voucher_key: &SecretKey,
) -> Result<(u32, &'a TxOut), InvitationError> {
    let Some(TransactionPayload::AssetLockPayloadType(payload)) =
        &transaction.special_transaction_payload
    else {
        return Err(invalid(
            "funding transaction is not an asset-lock special transaction",
        ));
    };
    let expected = voucher_credit_script(voucher_key);
    payload
        .credit_outputs
        .iter()
        .enumerate()
        .find(|(_, out)| out.script_pubkey == expected)
        .map(|(index, out)| (index as u32, out))
        .ok_or_else(|| {
            invalid("voucher key does not control any credit output of the funding transaction")
        })
}

/// The invitee's pre-claim view of an invitation, from
/// [`Sdk::invitation_claim_status`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InvitationClaimStatus {
    /// The identity the claim would create (derived from the credit outpoint).
    pub prospective_identity_id: Identifier,
    /// Value of the credit output the voucher key controls (duffs).
    pub amount_duffs: u64,
    /// The claim would submit an InstantSend proof (the link carried an islock).
    pub is_instant: bool,
    /// The funding transaction is chain-locked. `false` with `is_instant ==
    /// false` is a ChainLock-only invitation whose claim must wait for it.
    pub is_chain_locked: bool,
    /// An identity exists at `prospective_identity_id` — definitively claimed.
    /// `false` does NOT prove the voucher is unspent (see
    /// [`Sdk::invitation_prospective_identity_id`]).
    pub already_claimed: bool,
}

/// Pre-flight the caller-supplied identity keys map: id=0 must be a MASTER-level
/// AUTHENTICATION key (it signs the IdentityCreate transition).
fn preflight_keys_map(keys_map: &BTreeMap<u32, IdentityPublicKey>) -> Result<(), InvitationError> {
    if keys_map.is_empty() {
        return Err(InvitationError::Invalid(
            "keys_map must contain at least one identity public key".to_string(),
        ));
    }
    match keys_map.get(&0) {
        Some(k)
            if k.security_level() == SecurityLevel::MASTER
                && k.purpose() == Purpose::AUTHENTICATION => {}
        Some(_) => {
            return Err(InvitationError::Invalid(
                "keys_map[0] must be a MASTER-level AUTHENTICATION key \
                 (required to sign the IdentityCreate transition)"
                    .to_string(),
            ))
        }
        None => {
            return Err(InvitationError::Invalid(
                "keys_map must include key id=0 with MASTER security level".to_string(),
            ))
        }
    }
    // The transition carries each key's own id, not its map position, so a
    // key filed under another slot is refused: the map's keys are then no
    // longer a promise that the ids are unique. Two keys sharing an id would
    // be refused by Platform with 10501, the code a key registered elsewhere
    // also got before protocol v11, which the claim reads as
    // `KeysAlreadyRegistered`.
    if let Some((slot, key)) = keys_map.iter().find(|(slot, key)| key.id() != **slot) {
        return Err(InvitationError::Invalid(format!(
            "keys_map entry {slot} holds key id {id}; file each key under its own id \
             (key {id} goes in entry {id})",
            id = key.id()
        )));
    }
    // More keys than any protocol version this build knows lets an identity
    // create carry are refused here, before a lookup is started for each:
    // the network's version is known only after those lookups, and a version
    // newer than this build is refused then anyway.
    let most_keys = PLATFORM_VERSIONS
        .iter()
        .map(|version| {
            version
                .dpp
                .state_transitions
                .identities
                .max_public_keys_in_creation
        })
        .max()
        .unwrap_or_default() as usize;
    if keys_map.len() > most_keys {
        return Err(InvitationError::Invalid(format!(
            "keys_map holds {} keys, but an identity is created with at most \
             {most_keys}; claim with at most {most_keys} keys and add the rest \
             to the identity after the claim",
            keys_map.len()
        )));
    }
    Ok(())
}

/// The protocol version whose rules judge a claim's keys: the one the network
/// signed in a verified answer, whose rules Platform applies to the claim. The
/// version this SDK builds operations with does not judge them: it may be
/// older or newer than the network's, and from protocol version 16 the rules
/// are not stricter at each version (16 refuses an ECDSA_HASH160 key 15
/// takes, 15 cannot decode a post-quantum key 16 takes). That the SDK can build
/// the keys' format is checked apart, by [`validate_claim_keys_active`].
/// Refused when no verified answer showed the network's version, or when this
/// build lacks its rules: the keys cannot be checked, and Platform refuses bad
/// ones only after charging part of the voucher.
fn claim_keys_platform_version(
    info: &ProtocolVersionInfo,
) -> Result<&'static PlatformVersion, InvitationError> {
    let network = info.verified_version.ok_or_else(|| {
        invalid("the network's protocol version was not verified, so the identity keys cannot be checked")
    })?;
    PlatformVersion::get(network).map_err(|_| {
        invalid(format!(
            "the network runs protocol version {network}, newer than this SDK knows \
             (up to {}), so the identity keys cannot be checked",
            info.maximum_supported_version
        ))
    })
}

/// Refuse a disabled key, which the claim would register enabled, and a key
/// set that Platform's structural validation of an identity create would refuse (duplicate key data, too many keys, master key count,
/// security levels), using that validation itself. Platform refuses those
/// only after it has charged part of the voucher.
fn validate_claim_keys_structure(
    keys_map: &BTreeMap<KeyID, IdentityPublicKey>,
    platform_version: &PlatformVersion,
) -> Result<(), InvitationError> {
    let keys = IdentityPublicKeyInCreation::from_enabled_keys(keys_map.values()).map_err(|e| {
        invalid(format!(
            "the claim cannot register these identity keys: {e}"
        ))
    })?;
    let result = IdentityPublicKeyInCreation::validate_identity_public_keys_structure(
        &keys,
        true,
        platform_version,
    )
    .map_err(|e| invalid(format!("could not validate the identity keys: {e}")))?;
    match result.errors.first() {
        Some(error) => Err(invalid(format!(
            "Platform would refuse these identity keys: {error}"
        ))),
        None => Ok(()),
    }
}

/// Refuse a key set whose format the network's protocol version does not
/// accept yet (a version 1 key or a group-bound key before the version that
/// introduced them), by DPP's own activation rule for an identity create.
/// The node would drop such a claim undecoded, so it is refused before the
/// signer is asked for anything. The version this SDK builds operations with
/// (a pin, or what it detected) must accept the format as well. Without a
/// verified network version [`claim_keys_platform_version`] has already
/// refused the claim.
fn validate_claim_keys_active(
    keys_map: &BTreeMap<KeyID, IdentityPublicKey>,
    info: &ProtocolVersionInfo,
) -> Result<(), InvitationError> {
    let Some(network) = info.verified_version else {
        return Ok(());
    };
    let transition = StateTransition::IdentityCreate(
        IdentityCreateTransitionV0 {
            public_keys: keys_map.values().map(Into::into).collect(),
            ..Default::default()
        }
        .into(),
    );
    let active = transition.active_version_range();
    if !active.contains(&network) {
        return Err(invalid(format!(
            "the network runs protocol version {network}, but these identity keys \
             need protocol version {} or later; claim with version 0 keys that are \
             not bound to a contract group",
            active.start()
        )));
    }
    if !active.contains(&info.effective_version) {
        return Err(invalid(format!(
            "this SDK builds with protocol version {}, but these identity keys \
             need protocol version {} or later; claim with version 0 keys that are \
             not bound to a contract group, or build with the network's version",
            info.effective_version,
            active.start()
        )));
    }
    Ok(())
}

/// Byte-reverse a txid hex string. Old iOS invitation links carry the funding
/// txid in little-endian internal order; DAPI keys `getTransaction` by the
/// big-endian display id, so the claim retries with the id reversed on a miss
/// (mirrors Android's `Sha256Hash.wrap(id).reversedBytes` retry).
fn reverse_txid_hex(txid_hex: &str) -> Result<String, InvitationError> {
    let mut bytes = hex::decode(txid_hex).map_err(|e| {
        InvitationError::Invalid(format!("invitation funding txid is not valid hex: {e}"))
    })?;
    if bytes.len() != 32 {
        return Err(InvitationError::Invalid(
            "invitation funding txid must contain exactly 32 bytes".to_string(),
        ));
    }
    bytes.reverse();
    Ok(hex::encode(bytes))
}

impl Sdk {
    /// The identity id this invitation WOULD create, without claiming it.
    ///
    /// Platform derives a created identity's id from the asset-lock outpoint,
    /// so the id is knowable before the claim. The claim is otherwise the only
    /// way to learn a voucher is spent, which is why a used invitation surfaces
    /// as a raw "asset lock … already completely used" after the invitee has
    /// picked a username and entered their PIN.
    ///
    /// # Detects claims, not consumption — the signal is ONE-WAY
    ///
    /// An identity existing under the returned id means the voucher was
    /// **definitely** claimed. Its absence does **not** mean the voucher is
    /// usable.
    ///
    /// The lock can also be consumed by `IdentityTopUp` — an inviter reclaiming
    /// the voucher into one of its existing identities — which credits an
    /// EXISTING identity rather than creating the derived one. Afterwards no
    /// identity exists at this id, yet a claim still fails deterministically
    /// because the asset-lock output is already spent.
    ///
    /// Platform exposes no client query for spent asset locks (drive tracks
    /// them under `SpentAssetLockTransactions`, but no DAPI endpoint surfaces
    /// it), so consumption cannot be checked from here. Callers must therefore
    /// treat this as a fast-fail for the common case only: reject the
    /// invitation when an identity exists, and otherwise proceed WITHOUT
    /// concluding the voucher is usable. It narrows when the late failure
    /// happens; it does not remove it.
    ///
    /// Costs one funding-tx fetch: the outpoint is not in the link (the credit
    /// output is selected by pk↔script match, not by index), so the tx has to
    /// be refetched exactly as the claim does. Same wrong-network fail-fast as
    /// [`Sdk::claim_invitation`], so a testnet link on mainnet reports the
    /// network mismatch rather than a confusing fetch miss.
    pub async fn invitation_prospective_identity_id(
        &self,
        invitation: &ParsedInvitation,
    ) -> Result<Identifier, InvitationError> {
        let funding = inspect_invitation_funding(self, invitation).await?;
        Ok(identity_id_for_out_point(funding.out_point))
    }

    /// What an invitation is worth and whether it was already claimed — the
    /// invitee's pre-claim check, one network round trip before any username
    /// is picked.
    ///
    /// The amount is the tier signal: the link does not say whether it funds a
    /// contested or a non-contested username, the value of the voucher's credit
    /// output does (the inviter chose it). It is read from the same refetched
    /// funding transaction the claim uses, so it is exactly what the claim
    /// would spend.
    ///
    /// `already_claimed` carries the one-way caveat of
    /// [`Sdk::invitation_prospective_identity_id`]: `true` is definitive,
    /// `false` does not prove the voucher is unspent (a reclaim top-up consumes
    /// it without creating the derived identity).
    ///
    /// It describes the funding transaction rather than requiring a buildable
    /// proof: a ChainLock-only link whose funding tx is not chain-locked yet
    /// reports `is_instant == false, is_chain_locked == false` and its amount
    /// instead of failing (the claim of such a link waits for the ChainLock).
    /// A failed identity lookup still fails the whole call.
    ///
    /// Costs one funding-tx fetch (with the claim's bounded propagation retry)
    /// and one identity fetch. Same wrong-network fail-fast as the claim.
    pub async fn invitation_claim_status(
        &self,
        invitation: &ParsedInvitation,
    ) -> Result<InvitationClaimStatus, InvitationError> {
        let funding = inspect_invitation_funding(self, invitation).await?;
        let prospective_identity_id = identity_id_for_out_point(funding.out_point);
        let already_claimed = fetch_large_identity(self, prospective_identity_id, None)
            .await
            .map_err(lookup_failure)?
            .0
            .is_some();
        Ok(InvitationClaimStatus {
            prospective_identity_id,
            amount_duffs: funding.credit_output_duffs,
            is_instant: funding.instant_lock.is_some(),
            is_chain_locked: funding.is_chain_locked,
            already_claimed,
        })
    }

    /// Claim a DashPay invitation: register a NEW identity for the invitee,
    /// funded by the imported voucher.
    ///
    /// The link carries only the voucher key + funding txid (+ optional islock),
    /// not the funding proof — so this **refetches** the funding transaction
    /// from Core and reconstructs the asset-lock proof, mirroring the legacy
    /// Android claim (`TopUpRepository.obtainAssetLockTransaction`):
    /// 1. Fetch the tx by `funding_txid`; retry byte-reversed on a miss (old iOS
    ///    links are little-endian).
    /// 2. Fail-fast that the fetched tx is really the funding tx, and (if an
    ///    islock is present) that the islock locks it.
    /// 3. Select the funded credit output by pk↔script match (not index 0).
    /// 4. Build an `InstantAssetLockProof` when an islock is present (the fast
    ///    path), else a `ChainAssetLockProof` once the funding tx is chain-locked.
    ///
    /// The IS proof is the *fast* path only: a voucher islock is signed at
    /// creation, so by the time the invitee claims (minutes-to-hours later, and on
    /// testnet possibly across a quorum rotation) Drive may reject the islock as
    /// stale with `InvalidInstantAssetLockProofSignatureError` — its own message
    /// asks to "try chain asset lock proof instead". An islock proof over a
    /// funding tx with many inputs can also make the claim larger than
    /// `max_state_transition_size`, or carry more inputs than an islock proof
    /// may (`IdentityAssetLockTransactionTooManyInputsError`). When the funding
    /// tx is already chain-locked (the usual case by claim time), this
    /// resubmits a `ChainAssetLockProof` over the SAME credit output — for the
    /// size case only if the claim fits with it, and for the input cap case
    /// only if the islock proof's own transaction is over the cap. If the tx is not yet
    /// chain-locked no fallback is possible and the claim returns
    /// [`InvitationError::NotChainLocked`] with `after_broadcast: true`: the
    /// refused claim may have been sent, so check the invitation's identity
    /// before claiming again.
    ///
    /// The invitee's own identity keys (`keys_map`) are signed by
    /// `identity_signer`; the asset-lock's outer state-transition signature is
    /// produced from the **imported voucher key** (`invitation.voucher_key`)
    /// via the SDK's in-process raw-key path. The invitee owns neither the
    /// lock's inputs nor its tracking. `keys_map[0]` must be a MASTER-level
    /// AUTHENTICATION key.
    ///
    /// Before anything is broadcast, the claim looks up the identity at the
    /// invitation's id and every identity registered under a submitted key's
    /// hash, because Platform would charge the voucher
    /// for a claim whose keys are taken. It returns, without broadcasting:
    /// - [`InvitationError::AlreadyClaimed`] when an identity is already
    ///   there, whoever's it is (no submitted key proves whose);
    /// - [`InvitationError::KeysAlreadyRegistered`] when another identity
    ///   already holds one of the keys;
    /// - [`InvitationError::NotReady`] or [`InvitationError::Sdk`] when a
    ///   lookup fails.
    ///
    /// A node that lags behind can still miss either identity. Platform then
    /// refuses the broadcast: taken keys come back as
    /// [`InvitationError::KeysAlreadyRegistered`] with no id, and a consumed
    /// outpoint whose identity carries exactly the submitted keys returns that
    /// identity.
    ///
    /// The caller records the returned identity in its own wallet; nothing is
    /// persisted here. The contact-bootstrap is a separate step: on success the
    /// caller may send the inviter a contact request.
    pub async fn claim_invitation<S>(
        &self,
        invitation: ParsedInvitation,
        keys_map: BTreeMap<KeyID, IdentityPublicKey>,
        identity_signer: &S,
        settings: Option<PutSettings>,
    ) -> Result<Identity, InvitationError>
    where
        S: Signer<IdentityPublicKey> + Send + Sync,
    {
        self.claim_invitation_with_wait_result(invitation, keys_map, identity_signer, settings)
            .await
            .map(InvitationClaimed::into_identity)
    }

    /// [`Self::claim_invitation`] that returns the claimed identity with what the wait for its
    /// create established: the guarantee, the metadata, the receipt and the state before the
    /// create's block, as the asset-lock create's twin returns them
    /// ([`PutIdentityWithWaitResult::put_to_platform_and_wait_for_response_with_private_key_with_wait_result`](crate::platform::transition::put_identity::PutIdentityWithWaitResult::put_to_platform_and_wait_for_response_with_private_key_with_wait_result)),
    /// for the submission that created it (the islock proof, or the ChainLock fallback).
    ///
    /// A claim that landed earlier, adopted from a read of the identity at the invitation's
    /// id, was not waited for, and is told apart: it comes as
    /// [`InvitationClaimed::Adopted`], with that read's metadata and no result of a wait.
    pub async fn claim_invitation_with_wait_result<S>(
        &self,
        invitation: ParsedInvitation,
        keys_map: BTreeMap<KeyID, IdentityPublicKey>,
        identity_signer: &S,
        settings: Option<PutSettings>,
    ) -> Result<InvitationClaimed, InvitationError>
    where
        S: Signer<IdentityPublicKey> + Send + Sync,
    {
        // Boxed so that this future does not grow by both halves: each holds
        // the signed transitions inline.
        let prepared = Box::pin(self.prepare_invitation_claim(
            invitation,
            keys_map,
            identity_signer,
            settings,
        ))
        .await?;
        Box::pin(self.send_prepared_invitation_claim(prepared, identity_signer)).await
    }

    /// The first half of [`Self::claim_invitation`]: everything up to and including signing.
    /// Nothing is broadcast, so a caller can store the signed transitions
    /// ([`PreparedInvitationClaim::signed_transitions`]) before
    /// [`Self::send_prepared_invitation_claim`] sends them.
    ///
    /// It refetches the funding transaction and rebuilds the proof, runs the lookups and the key
    /// checks of the one-call claim, and returns its refusals unchanged
    /// ([`InvitationError::AlreadyClaimed`], [`InvitationError::KeysAlreadyRegistered`],
    /// [`InvitationError::NotReady`], all before anything is signed).
    ///
    /// The claim is signed at `settings`' `user_fee_increase`, once for the proof it is
    /// submitted with first, and once more for the ChainLock fallback when the link carries an
    /// islock and the funding transaction is already chain-locked. The fallback is signed here
    /// rather than when the islock proof is refused, so that a caller that stored both can
    /// still send it after a restart, when it no longer has the voucher key. Both spend the
    /// same credit output, so at most one of them executes.
    ///
    /// A claim none of whose transitions could be built is refused as the one-call claim
    /// refuses it: an islock claim over this SDK's size limit with no ChainLock fallback is
    /// [`InvitationError::NotChainLocked`] with `after_broadcast: true`, which does not tell
    /// this SDK's size check from a node's.
    pub async fn prepare_invitation_claim<S>(
        &self,
        invitation: ParsedInvitation,
        keys_map: BTreeMap<KeyID, IdentityPublicKey>,
        identity_signer: &S,
        settings: Option<PutSettings>,
    ) -> Result<PreparedInvitationClaim, InvitationError>
    where
        S: Signer<IdentityPublicKey> + Send + Sync,
    {
        preflight_keys_map(&keys_map)?;
        ensure_invitation_network(&invitation, self.network)?;

        // Reconstruct the funding asset-lock proof by refetching the tx. Consensus
        // enforces pk↔output, islock↔tx, and identity_id↔outpoint, so the local
        // guards are for fast-fail + correct-index selection, not theft
        // prevention (a crafted link at worst yields a failed claim).
        let fetched = fetch_funding_tx(self, &invitation).await?;
        let ReconstructedProof {
            primary,
            chain_fallback,
            out_point,
        } = assemble_asset_lock_proof(
            fetched.transaction,
            fetched.is_chain_locked,
            fetched.height,
            &invitation,
        )?;
        let prospective_identity_id = identity_id_for_out_point(out_point);

        let key_hashes = claim_key_hashes(&keys_map)?;
        if !keys_map.contains_key(&0) {
            return Err(invalid("keys_map must include key id=0"));
        }
        let preflight = preflight_claim(
            prospective_identity_id,
            &key_hashes,
            || async {
                fetch_large_identity(self, prospective_identity_id, None)
                    .await
                    .map(|(identity, _)| identity)
            },
            |hash| async move {
                fetch_large_identity(self, PublicKeyHash(hash), None)
                    .await
                    .map(|(identity, _)| identity)
            },
        );

        claim_unless_refused(preflight, || async move {
            // Checked here, after the preflight: its lookups are proved, so the
            // network's signed protocol version is known, and the keys are
            // judged by the rules Platform will apply rather than by the
            // version an SDK starts with or is pinned to.
            let version_info = self.protocol_version_info();
            let rules = claim_keys_platform_version(&version_info)?;
            validate_claim_keys_structure(&keys_map, rules)?;
            validate_claim_keys_active(&keys_map, &version_info)?;

            // Scrubbed on every exit path by the native secret-key owner.
            let voucher_priv = voucher_private_key(&invitation, self.network)?;

            // Build the placeholder identity ONCE so every signed attempt
            // submits the same key set without a `keys_map` clone.
            let placeholder = Identity::V0(IdentityV0 {
                id: Identifier::default(),
                public_keys: keys_map,
                balance: 0,
                revision: 0,
            });

            // Boxed, as the `PutIdentity` methods that build the same create
            // are: the future is large.
            let sign = |proof: AssetLockProof| async {
                let signed = Box::pin(identity_create_with_asset_lock_and_private_key(
                    &placeholder,
                    self,
                    proof.clone(),
                    &voucher_priv,
                    identity_signer,
                    settings,
                ))
                .await;
                PreparedAttempt { proof, signed }
            };
            let primary = sign(primary).await;
            // A primary refused for a reason a ChainLock proof does not mend
            // ends the claim, as it does when it is submitted: the signer is
            // not asked for the fallback.
            let fallback_may_be_sent = match &primary.signed {
                Ok(_) => true,
                Err(error) => needs_chain_lock_proof(error, &primary.proof),
            };
            let chain_fallback = match chain_fallback {
                Some(proof) if fallback_may_be_sent => Some(sign(proof).await),
                _ => None,
            };
            drop(voucher_priv);

            PreparedInvitationClaim {
                prospective_identity_id,
                out_point,
                primary,
                chain_fallback,
                invitation,
                placeholder,
                settings,
            }
            .refuse_unbuilt()
            .await
        })
        .await
    }

    /// The second half of [`Self::claim_invitation`]: broadcast a claim
    /// [`Self::prepare_invitation_claim`] signed and wait for its result, as the one-call
    /// claim does. The transition signed for the first proof is submitted as prepared; the
    /// prepared ChainLock fallback follows only when the islock proof is unusable (a stale
    /// islock, a claim too large with it, a funding transaction over the input cap).
    ///
    /// Each submission keeps the retry for a ChainLock height Platform has not reached yet.
    /// That retry raises `user_fee_increase`, which changes the signed bytes, so it alone
    /// signs again here, with `identity_signer` and the voucher key the prepared claim holds
    /// until this call ends. Those transitions are not among
    /// [`PreparedInvitationClaim::signed_transitions`].
    ///
    /// The result is [`Self::claim_invitation_with_wait_result`]'s, which tells a claim that
    /// landed earlier and is adopted from one this call waited for.
    pub async fn send_prepared_invitation_claim<S>(
        &self,
        prepared: PreparedInvitationClaim,
        identity_signer: &S,
    ) -> Result<InvitationClaimed, InvitationError>
    where
        S: Signer<IdentityPublicKey> + Send + Sync,
    {
        let prospective_identity_id = prepared.prospective_identity_id;
        prepared
            .send_with(
                self,
                identity_signer,
                |transition, request, settings| async move {
                    // Boxed, as the `PutIdentity` method that sends the same
                    // create is: the future is large.
                    Box::pin(submit_identity_create_and_wait(
                        self,
                        &transition,
                        request,
                        settings,
                    ))
                    .await
                },
                // Read with the metadata, for the result
                || {
                    fetch_large_identity(
                        self,
                        prospective_identity_id,
                        Some(RequestSettings::default()),
                    )
                },
            )
            .await
    }
}

/// A signed identity create with the broadcast request built from it.
type SignedCreate = (StateTransition, BroadcastStateTransitionRequest);

/// One proof a claim can be submitted with, and the claim signed for it at the settings it was
/// prepared with, or why that could not be built.
struct PreparedAttempt {
    proof: AssetLockProof,
    signed: Result<SignedCreate, Error>,
}

/// An invitation claim signed and not yet sent, from [`Sdk::prepare_invitation_claim`]; sent by
/// [`Sdk::send_prepared_invitation_claim`].
///
/// [`Self::signed_transitions`] is what a caller stores before sending. The value itself is not
/// stored: it holds the invitation, with its voucher key, to sign the claim again for the
/// ChainLock height retry, and scrubs the key when it is dropped.
pub struct PreparedInvitationClaim {
    prospective_identity_id: Identifier,
    out_point: OutPoint,
    primary: PreparedAttempt,
    /// Signed over the same credit output, when the primary is an InstantSend proof and the
    /// funding transaction is chain-locked.
    chain_fallback: Option<PreparedAttempt>,
    invitation: ParsedInvitation,
    /// The keys every attempt submits, under a placeholder id.
    placeholder: Identity,
    settings: Option<PutSettings>,
}

impl std::fmt::Debug for PreparedInvitationClaim {
    /// Names the claim only: the value holds the invitation, a bearer secret.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PreparedInvitationClaim")
            .field("prospective_identity_id", &self.prospective_identity_id)
            .field("signed_transitions", &self.signed_transitions().count())
            .finish_non_exhaustive()
    }
}

impl PreparedInvitationClaim {
    /// The identity the claim creates (derived from the credit outpoint).
    pub fn prospective_identity_id(&self) -> Identifier {
        self.prospective_identity_id
    }

    /// The voucher's credit outpoint, which every transition of the claim spends.
    pub fn out_point(&self) -> OutPoint {
        self.out_point
    }

    /// The signed identity creates of this claim, in the order
    /// [`Sdk::send_prepared_invitation_claim`] submits them: the one for the proof the claim is
    /// submitted with first, then the ChainLock fallback when there is one. There is at least
    /// one. An islock claim too large to submit is left out, and its fallback is then the only
    /// one.
    ///
    /// They spend the same outpoint, so at most one executes, and they hold no private key.
    pub fn signed_transitions(&self) -> impl Iterator<Item = &StateTransition> {
        std::iter::once(&self.primary)
            .chain(&self.chain_fallback)
            .filter_map(|attempt| attempt.signed.as_ref().ok())
            .map(|(transition, _)| transition)
    }

    /// Refuse a claim none of whose transitions could be built, with the error the submission
    /// seam gives when each proof is refused that way ([`submit_claim_with_chain_lock_fallback`]).
    /// Nothing is submitted: the seam is only handed the refusals.
    async fn refuse_unbuilt(self) -> Result<Self, InvitationError> {
        if self.signed_transitions().next().is_some() {
            return Ok(self);
        }
        let Self {
            primary,
            chain_fallback,
            ..
        } = self;
        let (fallback_proof, fallback_signed) = match chain_fallback {
            Some(attempt) => (Some(attempt.proof), Some(attempt.signed)),
            None => (None, None),
        };
        let mut unbuilt = std::iter::once(primary.signed).chain(fallback_signed);
        let refused = submit_claim_with_chain_lock_fallback(primary.proof, fallback_proof, |_| {
            let refusal = match unbuilt.next() {
                Some(Err(refusal)) => refusal,
                _ => Error::Generic("the invitation claim could not be signed".to_string()),
            };
            std::future::ready(Err::<std::convert::Infallible, _>(refusal))
        })
        .await;
        match refused {
            Err(refusal) => Err(refusal),
            Ok(never) => match never {},
        }
    }

    /// Submit the prepared claim: the body of [`Sdk::send_prepared_invitation_claim`], with
    /// its two network steps injected (tests script them). `submit` sends one signed create
    /// and waits for its result; `fetch` reads the identity at the invitation's id, for
    /// [`adopt_already_landed_claim`].
    async fn send_with<S, Sub, SubFut, F, FFut>(
        self,
        sdk: &Sdk,
        identity_signer: &S,
        submit: Sub,
        fetch: F,
    ) -> Result<InvitationClaimed, InvitationError>
    where
        S: Signer<IdentityPublicKey> + Send + Sync,
        Sub: Fn(StateTransition, BroadcastStateTransitionRequest, Option<PutSettings>) -> SubFut,
        SubFut: std::future::Future<Output = Result<TypedWaitResult<Identity>, Error>>,
        F: FnOnce() -> FFut,
        FFut: std::future::Future<Output = Result<(Option<Identity>, ResponseMetadata), Error>>,
    {
        let Self {
            out_point,
            primary,
            chain_fallback,
            invitation,
            placeholder,
            settings,
            ..
        } = self;
        // Signs only a retry at a raised fee, scrubbed on every exit path by
        // the native secret-key owner.
        let voucher_priv = voucher_private_key(&invitation, sdk.network)?;
        let prepared_fee = user_fee_increase(settings);
        let (fallback_proof, fallback_signed) = match chain_fallback {
            Some(attempt) => (Some(attempt.proof), Some(attempt.signed)),
            None => (None, None),
        };
        // The fallback is the ChainLock proof that follows an InstantSend primary.
        let has_fallback = fallback_proof.is_some();
        // Each prepared transition is submitted once, at the fee it was signed with.
        let primary_signed = Mutex::new(Some(primary.signed));
        let fallback_signed = Mutex::new(fallback_signed);

        // Submit the primary proof first and — only when the IS proof is
        // unusable (a stale islock, a claim too large to submit with it,
        // or a funding transaction over the input cap) — the ChainLock
        // fallback over the SAME credit output. Each submission is wrapped
        // in the CL-height-too-low retry (Platform's observed Core tip briefly
        // behind the proof's chain-locked height; harmless for an IS
        // proof, which never triggers it).
        let (placeholder, voucher_priv, submit) = (&placeholder, &voucher_priv, &submit);
        let (primary_signed, fallback_signed) = (&primary_signed, &fallback_signed);
        let submitted =
            submit_claim_with_chain_lock_fallback(primary.proof, fallback_proof, move |proof| {
                let prepared = if has_fallback && matches!(proof, AssetLockProof::Chain(_)) {
                    fallback_signed
                } else {
                    primary_signed
                };
                submit_with_cl_height_retry(settings, move |s| {
                    let proof = proof.clone();
                    async move {
                        let as_prepared = (user_fee_increase(s) == prepared_fee)
                            .then(|| take_prepared(prepared))
                            .flatten();
                        let (transition, request) = match as_prepared {
                            Some(signed) => signed?,
                            None => {
                                Box::pin(identity_create_with_asset_lock_and_private_key(
                                    placeholder,
                                    sdk,
                                    proof,
                                    voucher_priv,
                                    identity_signer,
                                    s,
                                ))
                                .await?
                            }
                        };
                        submit(transition, request, s).await
                    }
                })
            })
            .await;

        // A lost-ACK duplicate of this very submission ("already in the
        // mempool / in chain") is resolved inside the result wait. What
        // reaches here is a claim repeated after an earlier one landed,
        // refused because its outpoint is consumed: adopt the identity
        // when it carries exactly the keys we submitted.
        keys_taken_on_broadcast(
            adopt_already_landed_claim(submitted, &out_point, placeholder.public_keys(), fetch)
                .await,
        )
    }
}

/// The transition prepared for a proof, the first time it is asked for.
fn take_prepared(
    prepared: &Mutex<Option<Result<SignedCreate, Error>>>,
) -> Option<Result<SignedCreate, Error>> {
    prepared
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .take()
}

/// The fee increase a claim is signed with at `settings`.
fn user_fee_increase(settings: Option<PutSettings>) -> UserFeeIncrease {
    settings
        .and_then(|settings| settings.user_fee_increase)
        .unwrap_or_default()
}

/// The voucher key as the key that signs the asset lock's outer ST signature
/// (ECDSA over the credit-output pubkey hash).
fn voucher_private_key(
    invitation: &ParsedInvitation,
    network: Network,
) -> Result<PrivateKey, InvitationError> {
    PrivateKey::from_byte_array(&invitation.voucher_key.to_bytes(), network)
        .map_err(|e| invalid(format!("invalid invitation voucher scalar: {e}")))
}

/// The 20-byte hash of every key a claim submits: what Platform checks
/// against its unique-key index before it creates the identity
/// (`validate_unique_identity_public_key_hashes_not_in_state`), deduplicated.
fn claim_key_hashes(
    keys_map: &BTreeMap<KeyID, IdentityPublicKey>,
) -> Result<Vec<[u8; 20]>, InvitationError> {
    let mut hashes = Vec::with_capacity(keys_map.len());
    for (id, key) in keys_map {
        let hash = key
            .public_key_hash()
            .map_err(|e| invalid(format!("identity key {id} has no public key hash: {e}")))?;
        if !hashes.contains(&hash) {
            hashes.push(hash);
        }
    }
    Ok(hashes)
}

/// Go on with the claim only when its preflight lets it through, and read
/// a refusal of taken keys as [`InvitationError::KeysAlreadyRegistered`].
///
/// `preflight` and `submit` are the injectable seams (production passes
/// [`preflight_claim`] and the signing of the claim, which broadcasts nothing;
/// the submission that follows reads Platform's refusal the same way).
async fn claim_unless_refused<T, P, S, SFut>(preflight: P, submit: S) -> Result<T, InvitationError>
where
    P: std::future::Future<Output = Result<(), InvitationError>>,
    S: FnOnce() -> SFut,
    SFut: std::future::Future<Output = Result<T, InvitationError>>,
{
    preflight.await?;
    keys_taken_on_broadcast(submit().await)
}

/// Look the claim up before it is broadcast, so that it is never sent when
/// Platform would refuse it and charge the voucher.
///
/// Fetches the identity at the invitation's id first: a proved identity there
/// decides the claim alone, so the claim's key hashes are not sent. Otherwise
/// fetches the identity under every submitted key hash, concurrently, and
/// decides from all the answers, the invitation's identity first:
/// 1. it exists → [`InvitationError::AlreadyClaimed`], whoever's it is;
/// 2. any key hash names the invitation's identity → as in 1 (the lookup by
///    id failed or reached a node that had not seen it yet), whatever the
///    other key hashes found;
/// 3. a key hash names another identity →
///    [`InvitationError::KeysAlreadyRegistered`] (the first such identity);
/// 4. a lookup failed → [`InvitationError::NotReady`] when any failed
///    lookup could not be verified yet, else [`InvitationError::Sdk`].
///
/// Nothing is adopted or recorded here.
///
/// `fetch_by_id` and `fetch_by_hash` are the injectable seams (production
/// passes `Identity::fetch` by id and by `PublicKeyHash`).
async fn preflight_claim<FI, FIFut, FH, FHFut>(
    prospective_identity_id: Identifier,
    key_hashes: &[[u8; 20]],
    fetch_by_id: FI,
    fetch_by_hash: FH,
) -> Result<(), InvitationError>
where
    FI: FnOnce() -> FIFut,
    FIFut: std::future::Future<Output = Result<Option<Identity>, Error>>,
    FH: Fn([u8; 20]) -> FHFut,
    FHFut: std::future::Future<Output = Result<Option<Identity>, Error>>,
{
    // A failed lookup by id does not stop the key-hash answers from
    // deciding: one of them may name the invitation's identity or a taken key.
    let mut lookup_error = None;
    let mut foreign_owner = None;
    match fetch_by_id().await {
        Ok(Some(identity)) => return Err(already_claimed(&identity, false)),
        Ok(None) => {}
        Err(error) => lookup_error = Some(error),
    }
    let by_hash =
        futures::future::join_all(key_hashes.iter().map(|hash| fetch_by_hash(*hash))).await;
    for result in by_hash {
        match result {
            // Each lookup may reach a different node: one that already has
            // the invitation's identity can answer a key hash while the one
            // asked by id had not seen it yet.
            Ok(Some(identity)) if identity.id() == prospective_identity_id => {
                return Err(already_claimed(&identity, false));
            }
            // A later key hash may still name the invitation's identity,
            // which decides first.
            Ok(Some(identity)) => {
                foreign_owner.get_or_insert(identity.id());
            }
            Ok(None) => {}
            // Keep "not verified yet" over any other failure: it is the one
            // that tells the caller to retry once synced.
            Err(error) => {
                let keep = lookup_error
                    .as_ref()
                    .is_some_and(Error::is_quorum_source_unavailable);
                if !keep {
                    lookup_error = Some(error);
                }
            }
        }
    }
    if let Some(identity_id) = foreign_owner {
        return Err(InvitationError::KeysAlreadyRegistered {
            identity_id: Some(identity_id),
            rejection: None,
        });
    }
    match lookup_error {
        Some(error) => Err(lookup_failure(error)),
        None => Ok(()),
    }
}

/// The invitation's identity exists. No submitted key decides whose it is:
/// a key the claim shares with that identity (a delegated application key,
/// say) does not show that the claimant controls its master.
/// `after_broadcast` is whether the claim was submitted before it was found.
fn already_claimed(identity: &Identity, after_broadcast: bool) -> InvitationError {
    InvitationError::AlreadyClaimed {
        identity_id: identity.id(),
        after_broadcast,
    }
}

/// A preflight lookup that failed: [`InvitationError::NotReady`] when the
/// trusted quorum source could not vouch for the answer yet.
fn lookup_failure(error: Error) -> InvitationError {
    if error.is_quorum_source_unavailable() {
        InvitationError::NotReady(error)
    } else {
        InvitationError::Sdk(error)
    }
}

/// Platform refused the broadcast claim because one of its keys is already
/// registered to another identity: 40207 (`DuplicatedIdentityPublicKeyIdStateError`),
/// or 10501 (`DuplicatedIdentityPublicKeyIdBasicError`) before protocol v11.
/// That refusal is final for these keys, so it becomes
/// [`InvitationError::KeysAlreadyRegistered`], which keeps the refusal for
/// its consensus code. 10501 is also Platform's answer
/// to two keys sharing an id inside one transition, which
/// [`preflight_keys_map`] refuses before anything is sent.
fn keys_taken_on_broadcast<T>(result: Result<T, InvitationError>) -> Result<T, InvitationError> {
    match result {
        Err(InvitationError::Sdk(error)) if is_identity_key_already_registered(&error) => {
            Err(InvitationError::KeysAlreadyRegistered {
                identity_id: None,
                rejection: Some(error),
            })
        }
        other => other,
    }
}

fn is_identity_key_already_registered(error: &Error) -> bool {
    matches!(
        error.consensus_error(),
        Some(ConsensusError::StateError(
            StateError::DuplicatedIdentityPublicKeyIdStateError(_)
        )) | Some(ConsensusError::BasicError(
            BasicError::DuplicatedIdentityPublicKeyIdBasicError(_)
        ))
    )
}

/// The wrong-network guard, the funding-tx fetch and its inspection: what
/// the invitee's read-only queries need, without requiring the tx to be
/// claimable yet (see [`inspect_funding_tx`]).
async fn inspect_invitation_funding(
    sdk: &Sdk,
    invitation: &ParsedInvitation,
) -> Result<InvitationFunding, InvitationError> {
    ensure_invitation_network(invitation, sdk.network)?;
    let fetched = fetch_funding_tx(sdk, invitation).await?;
    inspect_funding_tx(&fetched.transaction, fetched.is_chain_locked, invitation)
}

/// Fetch the invitation's funding transaction with the bounded propagation
/// retry (see [`fetch_funding_tx_with_retry`]); a miss after every attempt
/// is [`InvitationError::NotChainLocked`], a retry-later signal.
async fn fetch_funding_tx(
    sdk: &Sdk,
    invitation: &ParsedInvitation,
) -> Result<FetchedCoreTransaction, InvitationError> {
    fetch_funding_tx_with_retry(
        &invitation.funding_txid,
        |txid| async move { Ok(sdk.get_transaction(&txid).await?) },
        || rs_dapi_client::transport::sleep(CLAIM_FETCH_RETRY_DELAY),
    )
    .await
}

/// Fetch the claim's funding transaction with the bounded propagation retry —
/// the injectable orchestration seam of [`fetch_funding_tx`] (tests
/// script `fetch`/`delay`; production passes `Sdk::get_transaction` and
/// `rs_dapi_client::transport::sleep`, which also runs in the browser where
/// `tokio::time::sleep` does not).
///
/// Two independent concerns are layered here:
///   1. Byte order — old iOS links carry the txid little-endian, so a
///      canonical miss is retried byte-reversed **within the same attempt**
///      (a compatibility fallback, not a temporal retry). A transport error is
///      NOT masked as a miss — it propagates immediately (it is not a "not
///      indexed yet" signal, so retrying it would only hide it).
///   2. Propagation lag — InstantSend/ChainLock finality does not guarantee
///      the queried DAPI node has indexed the tx yet, so a fresh invitation
///      can miss on both byte orders purely from propagation delay. Retry up
///      to [`CLAIM_FETCH_MAX_ATTEMPTS`] attempts with one `delay` between
///      attempts — and none after the last (the caller surfaces the miss
///      immediately).
///
/// Every attempt missing on both byte orders is
/// [`InvitationError::NotChainLocked`]: the transaction may simply not have
/// reached the queried node yet, so the caller should retry later rather than
/// treat the link as invalid.
async fn fetch_funding_tx_with_retry<T, F, FFut, D, DFut>(
    funding_txid: &str,
    mut fetch: F,
    mut delay: D,
) -> Result<T, InvitationError>
where
    F: FnMut(String) -> FFut,
    FFut: std::future::Future<Output = Result<Option<T>, InvitationError>>,
    D: FnMut() -> DFut,
    DFut: std::future::Future<Output = ()>,
{
    // A malformed txid is an invalid link; reject it before any request so a
    // node's error for it never surfaces in place of `Invalid`.
    let reversed = reverse_txid_hex(funding_txid)?;
    for attempt in 0..CLAIM_FETCH_MAX_ATTEMPTS {
        if let Some(tx) = fetch(funding_txid.to_string()).await? {
            return Ok(tx);
        }
        if let Some(tx) = fetch(reversed.clone()).await? {
            return Ok(tx);
        }
        if attempt + 1 < CLAIM_FETCH_MAX_ATTEMPTS {
            delay().await;
        }
    }
    Err(InvitationError::NotChainLocked {
        message: "invitation funding transaction not found (tried both byte orders across \
                  repeated attempts); it may not have propagated to the queried DAPI node \
                  yet — retry shortly"
            .to_string(),
        after_broadcast: false,
    })
}

/// Submit the claim's reconstructed proof with the IS → ChainLock fallback —
/// the injectable orchestration seam of the claim submission (tests script
/// `submit`; production passes the placeholder-identity put wrapped in
/// `submit_with_cl_height_retry`).
///
/// `primary` is submitted first. Exactly ONE recovery is attempted, and only
/// for an InstantSend primary whose rejection indicts the proof kind rather
/// than the claim (as in `needs_chain_lock_proof`):
/// - Platform rejected a stale islock — its signing quorum rotated out, or it
///   is no longer "recent"; Platform's own message asks us to "try chain asset
///   lock proof instead";
/// - the islock proof made the claim too large to submit, and a ChainLock
///   proof in its place fits;
/// - Platform refused the funding transaction for having more inputs than an
///   islock proof may carry (from protocol 15; before it the ChainLock proof
///   is refused the same way).
///
/// On that rejection the ChainLock `chain_fallback` over the SAME credit output
/// is submitted —
/// or, when the funding tx was not yet chain-locked so no fallback could be
/// built, [`InvitationError::NotChainLocked`] with `after_broadcast: true`
/// surfaces instead of the raw consensus error (the refusal may be a node's
/// answer to the sent claim). Every other error — from the primary or from the
/// fallback itself — propagates as [`InvitationError::Sdk`] with no
/// further submission.
async fn submit_claim_with_chain_lock_fallback<T, F, Fut>(
    primary: AssetLockProof,
    chain_fallback: Option<AssetLockProof>,
    mut submit: F,
) -> Result<T, InvitationError>
where
    F: FnMut(AssetLockProof) -> Fut,
    Fut: std::future::Future<Output = Result<T, Error>>,
{
    // `submit` consumes the primary and the classifier reads it on failure,
    // so an InstantSend primary is copied first; a ChainLock primary has
    // nothing smaller to fall back to.
    let instant_primary = matches!(primary, AssetLockProof::Instant(_)).then(|| primary.clone());
    match submit(primary).await {
        Ok(created) => Ok(created),
        Err(e)
            if instant_primary
                .as_ref()
                .is_some_and(|proof| needs_chain_lock_proof(&e, proof)) =>
        {
            let Some(chain_proof) = chain_fallback else {
                // Every refusal here may come from a node that received the
                // signed claim: a stale islock and the input cap are
                // Platform's verdicts, and a size verdict decodes the same
                // whether `checked_broadcast_request` raised it before sending
                // or an endpoint returned it after (#6284 tracks evidence that
                // tells the two apart). So the claim may have been sent.
                let reason = if is_instant_lock_proof_invalid(&e) {
                    "was rejected by Platform (stale — quorum rotated or no longer recent)"
                } else if as_asset_lock_transaction_too_many_inputs(&e).is_some() {
                    "was rejected by Platform (the funding transaction has more inputs than \
                     an islock proof may carry)"
                } else {
                    "was refused as too large (by this SDK's size check, or by a node that \
                     received it)"
                };
                return Err(InvitationError::NotChainLocked {
                    message: format!(
                        "invitation claim with its islock proof {reason}, and the funding \
                         transaction is not yet chain-locked, so no ChainLock fallback is \
                         possible. The claim may have been sent: check whether the \
                         invitation's identity exists before claiming again"
                    ),
                    after_broadcast: true,
                });
            };
            tracing::warn!(
                "invitation IS-lock proof unusable on claim ({}); retrying with a \
                 ChainLock proof over the same funding outpoint",
                e
            );
            // The primary may have been sent (see above), so whatever the
            // fallback answers — a local refusal before its own broadcast
            // included — does not prove the claim was never accepted.
            submit(chain_proof)
                .await
                .map_err(|fallback| InvitationError::Sdk(fallback.into_unconfirmed()))
        }
        Err(e) => Err(InvitationError::Sdk(e)),
    }
}

/// Refuse a link whose voucher key is for the other network before any
/// network work: a testnet WIF is a valid key on the wrong chain, so it would
/// otherwise surface as a confusing funding-tx fetch miss.
fn ensure_invitation_network(
    invitation: &ParsedInvitation,
    wallet_network: Network,
) -> Result<(), InvitationError> {
    if wif_network_matches(invitation.voucher_key_network, wallet_network) {
        Ok(())
    } else {
        Err(InvitationError::NetworkMismatch {
            invitation: invitation.voucher_key_network,
            wallet: wallet_network,
        })
    }
}

/// The identity id Platform derives from an asset-lock outpoint. Both proof
/// kinds hash only the outpoint, so the ChainLock derivation (which ignores
/// its height) gives the id for either.
fn identity_id_for_out_point(out_point: OutPoint) -> Identifier {
    ChainAssetLockProof::new(0, out_point.into()).create_identifier()
}

/// What a claim of an invitation came to: the identity, with how this call knows of it.
#[derive(Debug, PartialEq)]
pub enum InvitationClaimed {
    /// A submission of this call created the identity, and its wait established this.
    Created(TypedWaitResult<Identity>),
    /// Platform refused this call's submission because the voucher is spent, and a proved read
    /// then found the identity. Nothing was waited for.
    Adopted(AdoptedInvitationClaim),
}

/// The identity of a claim that had already landed, as a proved read found it
/// ([`InvitationClaimed::Adopted`]).
///
/// The read shows the effect and no more: at `metadata`'s height an identity is at the
/// invitation's id that carries exactly the keys this call submitted. It does not show which
/// state transition created it.
#[derive(Debug, Clone, PartialEq)]
pub struct AdoptedInvitationClaim {
    /// The identity read at the invitation's id.
    pub identity: Identity,
    /// The verified metadata of the read.
    pub metadata: ResponseMetadata,
    /// Whether a submission of this call may be the one that created the identity. `true`
    /// where Platform's verdict that the voucher is spent came after an earlier submission of
    /// this call whose result is not known: the islock proof before the ChainLock fallback, or
    /// a broadcast that got no answer. `false` where the only submission was refused outright,
    /// so an earlier call's claim created it.
    pub own_submission_may_have_landed: bool,
}

impl InvitationClaimed {
    /// The claimed identity.
    pub fn identity(&self) -> &Identity {
        match self {
            Self::Created(created) => &created.value,
            Self::Adopted(adopted) => &adopted.identity,
        }
    }

    /// The claimed identity, taken out.
    pub fn into_identity(self) -> Identity {
        match self {
            Self::Created(created) => created.value,
            Self::Adopted(adopted) => adopted.identity,
        }
    }
}

/// Recognize a claim Platform already executed. A claim repeated after an
/// earlier attempt landed (reported as a failure, or interrupted) is refused
/// because its outpoint is consumed; the identity at the prospective id is
/// ours when it carries exactly the keys we submitted, at least one of them
/// an ECDSA or BLS key, and is then the claim's result. Another identity
/// there is [`InvitationError::AlreadyClaimed`]; no identity or a failed
/// lookup reports the original rejection.
///
/// The consumed verdict is also read through an unconfirmed wrapper: a ChainLock
/// fallback after an InstantSend primary that may have landed comes back
/// unconfirmed, and Platform's answer that its outpoint is consumed is then the
/// usual sign that the primary created the identity. The wrapper stays on the
/// error reported when the identity is not adopted.
///
/// `fetch` looks up the identity at the prospective id, with the metadata of its answer: the
/// injectable seam (production passes `Identity::fetch_with_metadata`). An adopted identity was
/// read, not waited for, and is returned as such ([`InvitationClaimed::Adopted`]), with that
/// read's metadata. A submission that was waited for passes through as
/// [`InvitationClaimed::Created`].
async fn adopt_already_landed_claim<F, Fut>(
    submitted: Result<TypedWaitResult<Identity>, InvitationError>,
    out_point: &OutPoint,
    submitted_keys: &BTreeMap<KeyID, IdentityPublicKey>,
    fetch: F,
) -> Result<InvitationClaimed, InvitationError>
where
    F: FnOnce() -> Fut,
    Fut: std::future::Future<Output = Result<(Option<Identity>, ResponseMetadata), Error>>,
{
    let error = match submitted {
        Ok(created) => return Ok(InvitationClaimed::Created(created)),
        Err(InvitationError::Sdk(error)) if reports_consumed_out_point(&error, out_point) => error,
        Err(other) => return Err(other),
    };
    match fetch().await {
        Ok((Some(identity), metadata)) if identity_carries_keys(&identity, submitted_keys) => {
            tracing::info!(
                identity_id = %identity.id(),
                "invitation claim was already accepted by Platform; adopting its identity"
            );
            Ok(InvitationClaimed::Adopted(AdoptedInvitationClaim {
                identity,
                metadata,
                // Platform's verdict came wrapped as unconfirmed: a submission of this call
                // may have reached a node before the one that answered.
                own_submission_may_have_landed: matches!(
                    error,
                    Error::StateTransitionResultUnconfirmed(_)
                ),
            }))
        }
        Ok((Some(identity), _)) => Err(already_claimed(&identity, true)),
        Ok((None, _)) => Err(InvitationError::Sdk(error)),
        Err(lookup) => {
            tracing::warn!(
                error = %lookup,
                "could not look up the identity of a consumed invitation; reporting the rejection"
            );
            Err(InvitationError::Sdk(error))
        }
    }
}

/// Whether `error` is Platform's verdict that `out_point` is consumed, also
/// when it arrives wrapped as unconfirmed (see [`adopt_already_landed_claim`]).
fn reports_consumed_out_point(error: &Error, out_point: &OutPoint) -> bool {
    match error {
        Error::StateTransitionResultUnconfirmed(inner) => {
            reports_consumed_out_point(inner, out_point)
        }
        other => is_asset_lock_already_consumed(other, out_point),
    }
}

/// The identity carries exactly `expected` public keys — every field of each
/// key equal, other than `disabled_at`, which is not part of identity creation.
/// A key limit the owner raised after creation also reads as a mismatch, which
/// reports the original rejection rather than adopting.
/// Key data is what only our signer could have produced, so a match means the
/// identity was created by our claim, not by a finder of the link; the other
/// fields (purpose, security level, bounds, limits) are what we asked for.
/// That holds only for a key Platform admits with a signature, its proof of
/// possession: a key of a unique type (`KeyType::is_unique_key_type`, DPP's
/// own definition, which the post-quantum signing types meet as ECDSA and BLS
/// do). A set of hash-only or ML-KEM keys anyone could copy, so it never
/// matches.
fn identity_carries_keys(
    identity: &Identity,
    expected: &BTreeMap<KeyID, IdentityPublicKey>,
) -> bool {
    let creation_fields = |key: &IdentityPublicKey| {
        let mut key = key.clone();
        key.remove_disabled_at();
        key
    };
    let actual = identity.public_keys();
    expected
        .values()
        .any(|key| key.key_type().is_unique_key_type())
        && actual.len() == expected.len()
        && expected.iter().all(|(id, key)| {
            actual
                .get(id)
                .is_some_and(|found| creation_fields(found) == creation_fields(key))
        })
}

/// The claim's reconstructed funding proof, plus an optional ChainLock fallback.
///
/// `primary` is submitted first: an [`AssetLockProof::Instant`] when the link
/// carried an islock (the fast path), or an [`AssetLockProof::Chain`] when it did
/// not. `chain_fallback` is a ChainLock proof over the SAME credit output,
/// populated ONLY when `primary` is InstantSend AND the funding tx is already
/// chain-locked — [`Sdk::claim_invitation`]'s IS → ChainLock fallback
/// resubmits it if Platform rejects the primary IS proof as stale
/// (`InvalidInstantAssetLockProofSignatureError`), the IS proof makes the
/// claim too large and the ChainLock proof fits, or Platform refuses the IS
/// proof's transaction for its input count
/// (`IdentityAssetLockTransactionTooManyInputsError`). It is `None` when the primary is
/// already a ChainLock proof (nothing to fall back to) or when the funding tx is
/// not yet chain-locked (no ChainLock proof can be built — the claim must be
/// retried once the block confirms).
#[derive(Debug)]
struct ReconstructedProof {
    primary: AssetLockProof,
    chain_fallback: Option<AssetLockProof>,
    /// The voucher's credit outpoint both proofs spend.
    out_point: OutPoint,
}

/// What an invitation's funding transaction says before any proof is built.
#[derive(Debug)]
struct InvitationFunding {
    /// The voucher's credit outpoint; the claim's identity id derives from it.
    out_point: OutPoint,
    /// Value of that credit output (duffs): what the invitation is worth.
    credit_output_duffs: u64,
    /// The link's islock, decoded and checked to lock this transaction.
    instant_lock: Option<InstantLock>,
    /// The funding transaction is chain-locked.
    is_chain_locked: bool,
}

/// Check a fetched funding transaction against the link and select the
/// voucher's credit output: the pure core shared by the claim's proof
/// assembly and the read-only queries. Validates the tx is the funding tx
/// (either byte order), selects the voucher's credit output, and decodes the
/// link's islock (checking it locks this tx). Chain-lock finality is reported,
/// not required: only building a ChainLock proof needs it.
fn inspect_funding_tx(
    transaction: &Transaction,
    is_chain_locked: bool,
    invitation: &ParsedInvitation,
) -> Result<InvitationFunding, InvitationError> {
    // Fail-fast: the fetched tx must actually be the funding tx (either byte
    // order).
    let fetched_txid = transaction.txid().to_string();
    let reversed_txid = reverse_txid_hex(&invitation.funding_txid).ok();
    if !fetched_txid.eq_ignore_ascii_case(&invitation.funding_txid)
        && reversed_txid.as_deref() != Some(fetched_txid.as_str())
    {
        return Err(InvitationError::Invalid(
            "fetched transaction id does not match the invitation funding txid".to_string(),
        ));
    }

    // Select the funded credit output the voucher key controls (not index 0
    // — a legacy invite's credit output need not be first).
    let (output_index, credit_output) =
        voucher_credit_output(transaction, &invitation.voucher_key)?;

    let instant_lock = match &invitation.islock_hex {
        Some(islock_hex) => {
            let islock_bytes = hex::decode(islock_hex).map_err(|e| {
                InvitationError::Invalid(format!("invitation islock is not valid hex: {e}"))
            })?;
            // The hex is not self-describing; the modern deterministic islock
            // (ISDLOCK) carries its version byte, which is exactly what the
            // consensus decoder reads first.
            let instant_lock = InstantLock::consensus_decode(&mut islock_bytes.as_slice())
                .map_err(|e| {
                    InvitationError::Invalid(format!("invitation islock could not be decoded: {e}"))
                })?;
            if instant_lock.txid != transaction.txid() {
                return Err(InvitationError::Invalid(
                    "invitation islock does not lock the funding transaction".to_string(),
                ));
            }
            Some(instant_lock)
        }
        None => None,
    };

    Ok(InvitationFunding {
        out_point: OutPoint::new(transaction.txid(), output_index),
        credit_output_duffs: credit_output.value,
        instant_lock,
        is_chain_locked,
    })
}

/// Assemble the asset-lock proof from an already-fetched funding transaction — the
/// pure, testable core of the claim reconstruction (the fetch/retry lives in
/// [`fetch_funding_tx`]). Checks the tx with [`inspect_funding_tx`], then
/// builds an InstantSend proof (link carried an islock) or a ChainLock proof
/// (islock absent), requiring chain-lock finality for the latter.
///
/// When an islock is present AND the funding tx is already chain-locked, the
/// returned [`ReconstructedProof`] also carries a `chain_fallback` ChainLock proof
/// over the same credit output, so the caller can recover from a stale or
/// oversized islock proof without refetching the tx.
fn assemble_asset_lock_proof(
    transaction: Transaction,
    is_chain_locked: bool,
    height: u32,
    invitation: &ParsedInvitation,
) -> Result<ReconstructedProof, InvitationError> {
    let InvitationFunding {
        out_point,
        instant_lock,
        ..
    } = inspect_funding_tx(&transaction, is_chain_locked, invitation)?;

    // A ChainLock proof over the selected credit output. Buildable only once the
    // funding block is chain-locked; `height` is the tx's mined height (the
    // `ChainAssetLockProof`'s `core_chain_locked_height`). Reused both as the
    // primary for an islock-less invite and as the IS → ChainLock fallback.
    let chain_lock_proof =
        || AssetLockProof::Chain(ChainAssetLockProof::new(height, out_point.into()));

    match instant_lock {
        Some(instant_lock) => {
            // Fast path: submit the InstantSend proof. If the islock is stale
            // (quorum rotated / no longer "recent") Platform rejects it, and the
            // claim falls back to `chain_fallback` — available only when the
            // funding tx is already chain-locked (the usual case by claim time,
            // since the voucher was funded minutes-to-hours earlier).
            let chain_fallback = is_chain_locked.then(chain_lock_proof);
            let primary = AssetLockProof::Instant(InstantAssetLockProof::new(
                instant_lock,
                transaction,
                out_point.vout,
            ));
            Ok(ReconstructedProof {
                primary,
                chain_fallback,
                out_point,
            })
        }
        None => {
            // ChainLock invite: the proof references the outpoint + a chain-locked
            // core height. Require the funding tx to be chain-locked so the proof
            // proves finality; the inviter/invitee retries once the block is
            // chain-locked otherwise. There is no separate fallback — this IS the
            // ChainLock proof.
            if !is_chain_locked {
                return Err(InvitationError::NotChainLocked {
                    message: "chainlock invitation funding transaction is not yet \
                              chain-locked; retry once it confirms"
                        .to_string(),
                    after_broadcast: false,
                });
            }
            Ok(ReconstructedProof {
                primary: chain_lock_proof(),
                chain_fallback: None,
                out_point,
            })
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use dpp::dashcore::consensus::Encodable;
    use dpp::dashcore::transaction::special_transaction::asset_lock::AssetLockPayload;
    use dpp::identity::KeyType;

    fn voucher() -> SecretKey {
        SecretKey::from_bytes(&[0x11u8; 32]).expect("valid scalar")
    }

    fn inviter_info() -> InviterInfo {
        InviterInfo {
            username: Some("alice".to_string()),
            display_name: Some("Alice Example".to_string()),
            avatar_url: Some("https://example.com/a b.png?x=1".to_string()),
        }
    }

    /// Build an asset-lock tx whose credit output at `index` pays the voucher
    /// key (and `index` decoy outputs before it that do not).
    fn asset_lock_tx_paying_voucher_at(key: &SecretKey, index: usize) -> Transaction {
        let decoy = SecretKey::from_bytes(&[0x22u8; 32]).unwrap();
        let mut credit_outputs = Vec::new();
        for _ in 0..index {
            credit_outputs.push(TxOut {
                value: 50_000,
                script_pubkey: voucher_credit_script(&decoy),
            });
        }
        credit_outputs.push(TxOut {
            value: 100_000,
            script_pubkey: voucher_credit_script(key),
        });
        let payload = AssetLockPayload {
            version: 1,
            credit_outputs,
        };
        Transaction {
            version: 3,
            lock_time: 0,
            input: vec![],
            output: vec![],
            special_transaction_payload: Some(TransactionPayload::AssetLockPayloadType(payload)),
        }
    }

    fn instant_proof_paying_voucher() -> AssetLockProof {
        let key = voucher();
        let tx = asset_lock_tx_paying_voucher_at(&key, 0);
        AssetLockProof::Instant(InstantAssetLockProof::new(InstantLock::default(), tx, 0))
    }

    #[test]
    fn should_round_trip_a_wif_keeping_compression_and_network() {
        for (network, first_byte) in [(Network::Mainnet, 204u8), (Network::Testnet, 239u8)] {
            let wif = PrivateKey::from_byte_array(&voucher().to_bytes(), network)
                .expect("valid voucher")
                .to_wif();
            let decoded = PrivateKey::from_wif(&wif).expect("wif decodes");
            assert!(decoded.compressed, "voucher WIF must be compressed");
            assert_eq!(decoded.network, network, "network preserved");
            assert_eq!(decoded.inner.to_bytes(), voucher().to_bytes());
            // Network byte matches bitcoinj/legacy (0xCC mainnet, 0xEF testnet).
            let raw = dpp::dashcore::base58::decode_check(&wif).unwrap();
            assert_eq!(raw[0], first_byte);
        }
    }

    #[test]
    fn should_round_trip_an_encoded_link_with_inviter_info() {
        let proof = instant_proof_paying_voucher();
        let info = inviter_info();
        let uri = encode_invitation_uri(&voucher(), Network::Testnet, &proof, Some(&info))
            .expect("encode");
        assert!(uri.starts_with("dashpay://invite?"));

        let parsed = parse_invitation_uri(&uri).expect("parse");
        assert_eq!(parsed.voucher_key.to_bytes(), voucher().to_bytes());
        assert_eq!(parsed.inviter, Some(info));
        assert!(parsed.islock_hex.is_some());
        // The parsed txid matches the proof's transaction id (big-endian).
        let expected_txid = match &proof {
            AssetLockProof::Instant(i) => i.transaction().txid().to_string(),
            _ => unreachable!(),
        };
        assert_eq!(parsed.funding_txid, expected_txid);
    }

    #[test]
    fn should_round_trip_an_encoded_link_without_inviter_info() {
        let proof = instant_proof_paying_voucher();
        let uri =
            encode_invitation_uri(&voucher(), Network::Mainnet, &proof, None).expect("encode");
        let parsed = parse_invitation_uri(&uri).expect("parse");
        assert!(parsed.inviter.is_none(), "du-less link ⇒ no inviter");
        assert!(!uri.contains("du="), "pure voucher emits no du");
    }

    /// Params in a non-canonical order must still parse (field-level, not
    /// byte-level, interop — the two legacy wallets differ in order).
    #[test]
    fn should_parse_a_link_regardless_of_field_order() {
        let wif = PrivateKey::from_byte_array(&voucher().to_bytes(), Network::Testnet)
            .expect("valid voucher")
            .to_wif();
        let uri = format!("dashpay://invite?islock=deadbeef&pk={wif}&du=bob&assetlocktx=aabbcc");
        let parsed = parse_invitation_uri(&uri).expect("parse");
        assert_eq!(parsed.funding_txid, "aabbcc");
        assert_eq!(parsed.islock_hex.as_deref(), Some("deadbeef"));
        assert_eq!(
            parsed.inviter.as_ref().unwrap().username.as_deref(),
            Some("bob")
        );
    }

    /// The `https://invitations.dashpay.io/applink` host is accepted as a
    /// first-class alternative to the custom scheme (iOS emits it).
    #[test]
    fn should_parse_a_link_on_the_applink_host() {
        let wif = PrivateKey::from_byte_array(&voucher().to_bytes(), Network::Testnet)
            .expect("valid voucher")
            .to_wif();
        let uri = format!(
            "https://invitations.dashpay.io/applink?du=carol&assetlocktx=aabb&pk={wif}&islock=cc"
        );
        let parsed = parse_invitation_uri(&uri).expect("parse applink");
        assert_eq!(
            parsed.inviter.as_ref().unwrap().username.as_deref(),
            Some("carol")
        );
        assert_eq!(parsed.funding_txid, "aabb");
    }

    /// The link carries the plaintext voucher WIF, so a bearer link must not be
    /// accepted over cleartext `http`. Neither mobile wallet emits an `http` link.
    #[test]
    fn should_reject_an_applink_over_plain_http() {
        let wif = PrivateKey::from_byte_array(&voucher().to_bytes(), Network::Testnet)
            .expect("valid voucher")
            .to_wif();
        let uri =
            format!("http://invitations.dashpay.io/applink?du=carol&assetlocktx=aabb&pk={wif}");
        assert!(matches!(
            parse_invitation_uri(&uri),
            Err(InvitationError::Invalid(_))
        ));
    }

    /// `islock` present / absent / `"null"`: only a real hex value yields
    /// `Some`; both a missing param and the literal `"null"` yield `None`
    /// (a ChainLock-confirmed invite Android's own validator accepts).
    #[test]
    fn should_parse_an_islock_that_is_present_absent_or_null() {
        let wif = PrivateKey::from_byte_array(&voucher().to_bytes(), Network::Testnet)
            .expect("valid voucher")
            .to_wif();
        let present = format!("dashpay://invite?assetlocktx=aa&pk={wif}&islock=00aa11");
        assert_eq!(
            parse_invitation_uri(&present)
                .unwrap()
                .islock_hex
                .as_deref(),
            Some("00aa11")
        );

        let absent = format!("dashpay://invite?assetlocktx=aa&pk={wif}");
        assert!(parse_invitation_uri(&absent).unwrap().islock_hex.is_none());

        let null = format!("dashpay://invite?assetlocktx=aa&pk={wif}&islock=null");
        assert!(
            parse_invitation_uri(&null).unwrap().islock_hex.is_none(),
            "islock=null must be treated as no instant lock"
        );
    }

    /// A `du`-less link still parses (iOS accepts du-less links).
    #[test]
    fn should_parse_a_link_without_a_du_field() {
        let wif = PrivateKey::from_byte_array(&voucher().to_bytes(), Network::Testnet)
            .expect("valid voucher")
            .to_wif();
        let uri = format!("dashpay://invite?assetlocktx=aa&pk={wif}&islock=bb");
        let parsed = parse_invitation_uri(&uri).expect("parse");
        assert!(parsed.inviter.is_none());
    }

    #[test]
    fn should_reject_a_link_missing_pk_or_assetlocktx() {
        let wif = PrivateKey::from_byte_array(&voucher().to_bytes(), Network::Testnet)
            .expect("valid voucher")
            .to_wif();
        // No pk.
        assert!(parse_invitation_uri("dashpay://invite?assetlocktx=aa").is_err());
        // No assetlocktx.
        assert!(parse_invitation_uri(&format!("dashpay://invite?pk={wif}")).is_err());
        // Blank assetlocktx is treated as missing.
        assert!(parse_invitation_uri(&format!("dashpay://invite?assetlocktx=&pk={wif}")).is_err());
    }

    #[test]
    fn should_reject_a_link_with_the_wrong_scheme_or_host() {
        assert!(parse_invitation_uri("https://example.com/foo?pk=x").is_err());
        assert!(parse_invitation_uri("dashpay://contact?pk=x").is_err());
    }

    #[test]
    fn should_reject_an_uncompressed_wif() {
        let mut private_key = PrivateKey::from_byte_array(&voucher().to_bytes(), Network::Testnet)
            .expect("valid voucher");
        private_key.compressed = false;
        let uncompressed = private_key.to_wif();
        let uri = format!("dashpay://invite?assetlocktx=aa&pk={uncompressed}");
        let err = parse_invitation_uri(&uri).unwrap_err();
        assert!(err.to_string().contains("compressed"));
    }

    #[test]
    fn should_reject_a_malformed_wif() {
        let err = parse_invitation_uri("dashpay://invite?assetlocktx=aa&pk=not-a-wif").unwrap_err();
        assert!(err.to_string().contains("WIF"));
    }

    #[test]
    fn should_reject_an_oversized_uri() {
        let huge = format!("dashpay://invite?pk={}", "z".repeat(MAX_INVITATION_URI_LEN));
        let err = parse_invitation_uri(&huge).unwrap_err();
        assert!(err.to_string().contains("too long"));
    }

    /// A hand-crafted Android-style link (params in Android's emit order, with
    /// display-name + avatar-url) parses to the right fields.
    #[test]
    fn should_parse_an_android_style_link() {
        let wif = PrivateKey::from_byte_array(&voucher().to_bytes(), Network::Mainnet)
            .expect("valid voucher")
            .to_wif();
        // Android order: du, assetlocktx, pk, islock, display-name, avatar-url.
        let uri = format!(
            "dashpay://invite?du=satoshi&assetlocktx={txid}&pk={wif}&islock={islock}&display-name=Sat%20Oshi&avatar-url=https%3A%2F%2Fimg.example%2Fa.png",
            txid = "e8b43025641eea4fd21190f01bd870ef90f1a8b199d8fc3376c5b62c0b1a179d",
            islock = "01"
        );
        let parsed = parse_invitation_uri(&uri).expect("parse android link");
        assert_eq!(
            parsed.funding_txid,
            "e8b43025641eea4fd21190f01bd870ef90f1a8b199d8fc3376c5b62c0b1a179d"
        );
        assert_eq!(parsed.islock_hex.as_deref(), Some("01"));
        let inviter = parsed.inviter.as_ref().expect("inviter");
        assert_eq!(inviter.username.as_deref(), Some("satoshi"));
        assert_eq!(inviter.display_name.as_deref(), Some("Sat Oshi"));
        assert_eq!(
            inviter.avatar_url.as_deref(),
            Some("https://img.example/a.png")
        );
    }

    /// The voucher output is selected by pk↔script match, not hard-coded to 0.
    #[test]
    fn should_select_the_output_that_pays_the_voucher_key() {
        let key = voucher();
        // Voucher output sits at index 2, behind two decoy outputs.
        let tx = asset_lock_tx_paying_voucher_at(&key, 2);
        assert_eq!(voucher_output_index(&tx, &key).unwrap(), 2);
    }

    /// The credit output comes back with its index, so its value is the
    /// voucher's, not a decoy's.
    #[test]
    fn should_return_the_voucher_credit_output_with_its_index() {
        let key = voucher();
        let tx = asset_lock_tx_paying_voucher_at(&key, 2);
        let (index, output) = voucher_credit_output(&tx, &key).unwrap();
        assert_eq!(index, 2);
        assert_eq!(output.value, 100_000, "the decoys before it carry 50_000");
        assert_eq!(output.script_pubkey, voucher_credit_script(&key));
    }

    #[test]
    fn should_reject_a_funding_tx_with_no_output_paying_the_voucher() {
        let key = voucher();
        let other = SecretKey::from_bytes(&[0x33u8; 32]).unwrap();
        let tx = asset_lock_tx_paying_voucher_at(&other, 0);
        let err = voucher_output_index(&tx, &key).unwrap_err();
        assert!(err.to_string().contains("does not control"));
    }

    #[test]
    fn should_reject_a_funding_tx_that_is_not_an_asset_lock() {
        let key = voucher();
        let tx = Transaction {
            version: 2,
            lock_time: 0,
            input: vec![],
            output: vec![],
            special_transaction_payload: None,
        };
        assert!(voucher_output_index(&tx, &key).is_err());
    }

    /// A `du`-less link that still carries `display-name`/`avatar-url` must
    /// surface them (the reference wallets emit those independently of `du`).
    #[test]
    fn should_keep_inviter_metadata_when_the_du_field_is_missing() {
        let wif = PrivateKey::from_byte_array(&voucher().to_bytes(), Network::Testnet)
            .expect("valid voucher")
            .to_wif();
        let uri = format!(
            "dashpay://invite?assetlocktx=aa&pk={wif}&display-name=No%20User&avatar-url=https%3A%2F%2Fimg%2Fx.png"
        );
        let parsed = parse_invitation_uri(&uri).expect("parse");
        let inviter = parsed.inviter.as_ref().expect("metadata-only inviter");
        assert!(inviter.username.is_none(), "no du ⇒ no username");
        assert_eq!(inviter.display_name.as_deref(), Some("No User"));
        assert_eq!(inviter.avatar_url.as_deref(), Some("https://img/x.png"));
    }

    /// A duplicated required key is ambiguous (iOS binds the last, Android the
    /// first) — reject rather than claim a wallet-dependent key.
    #[test]
    fn should_reject_a_link_with_duplicate_required_keys() {
        let wif = PrivateKey::from_byte_array(&voucher().to_bytes(), Network::Testnet)
            .expect("valid voucher")
            .to_wif();
        let other = PrivateKey::from_byte_array(&[0x44u8; 32], Network::Testnet)
            .expect("valid scalar")
            .to_wif();
        let dup_pk = format!("dashpay://invite?assetlocktx=aa&pk={wif}&pk={other}");
        assert!(parse_invitation_uri(&dup_pk)
            .unwrap_err()
            .to_string()
            .contains("duplicated"));

        let dup_tx = format!("dashpay://invite?assetlocktx=aa&assetlocktx=bb&pk={wif}");
        assert!(parse_invitation_uri(&dup_tx)
            .unwrap_err()
            .to_string()
            .contains("duplicated"));
    }

    /// The scheme/host gate must be anchored: a suffixed scheme host
    /// (`dashpay://inviteXYZ`) and a decoy URL that merely *mentions* the applink
    /// host in its own query must both be rejected — otherwise the decoy's query
    /// (with a `pk`/`assetlocktx`) would be parsed.
    #[test]
    fn should_reject_a_link_with_a_decoy_scheme_or_host() {
        let wif = PrivateKey::from_byte_array(&voucher().to_bytes(), Network::Testnet)
            .expect("valid voucher")
            .to_wif();
        // Suffixed authority — not exactly `invite`.
        let suffixed = format!("dashpay://inviteXYZ?assetlocktx=aa&pk={wif}");
        assert!(parse_invitation_uri(&suffixed).is_err());
        // Decoy host: the real host is evil.example; the applink string only
        // appears inside the decoy's own query value.
        let decoy = format!(
            "https://evil.example/r?next=invitations.dashpay.io/applink&assetlocktx=aa&pk={wif}"
        );
        assert!(parse_invitation_uri(&decoy).is_err());
        // Wrong path on the right host.
        let wrong_path = format!("https://invitations.dashpay.io/evil?assetlocktx=aa&pk={wif}");
        assert!(parse_invitation_uri(&wrong_path).is_err());
    }

    /// WIF network compatibility is mainnet-vs-not: a testnet WIF is rejected on
    /// a mainnet wallet, but accepted on any testnet-family wallet.
    #[test]
    fn should_match_wif_networks_by_mainnet_versus_testnet_family() {
        assert!(wif_network_matches(Network::Mainnet, Network::Mainnet));
        assert!(wif_network_matches(Network::Testnet, Network::Testnet));
        // WIF decodes 0xEF to Testnet; a devnet/regtest wallet must still accept.
        assert!(wif_network_matches(Network::Testnet, Network::Devnet));
        assert!(wif_network_matches(Network::Testnet, Network::Regtest));
        // Cross mainnet/testnet is rejected (the wrong-chain paste).
        assert!(!wif_network_matches(Network::Testnet, Network::Mainnet));
        assert!(!wif_network_matches(Network::Mainnet, Network::Testnet));
    }

    // --- assemble_asset_lock_proof: the claim-time proof reconstruction guards ---

    fn parsed(
        key: SecretKey,
        funding_txid: String,
        islock_hex: Option<String>,
    ) -> ParsedInvitation {
        ParsedInvitation {
            voucher_key: key,
            voucher_key_network: Network::Testnet,
            funding_txid,
            islock_hex,
            inviter: None,
        }
    }

    /// A backend answering with an unrelated tx (id matches neither byte order) is
    /// rejected before any proof is built.
    #[test]
    fn should_reject_a_fetched_tx_whose_id_does_not_match() {
        let key = voucher();
        let tx = asset_lock_tx_paying_voucher_at(&key, 0);
        let inv = parsed(key, "00".repeat(32), None);
        let err = assemble_asset_lock_proof(tx, true, 100, &inv).unwrap_err();
        assert!(format!("{err}").contains("does not match"));
    }

    /// A ChainLock invite (no islock) whose funding tx is not yet chain-locked is
    /// not claimable yet — the proof must prove finality — and that is the
    /// retry-later signal, not an invalid link.
    #[test]
    fn should_ask_to_retry_a_chainlock_invitation_until_it_is_chain_locked() {
        let key = voucher();
        let tx = asset_lock_tx_paying_voucher_at(&key, 0);
        let txid = tx.txid().to_string();
        let inv = parsed(key, txid, None);
        let err = assemble_asset_lock_proof(tx, false, 100, &inv).unwrap_err();
        assert!(
            matches!(
                err,
                InvitationError::NotChainLocked {
                    after_broadcast: false,
                    ..
                }
            ),
            "expected the retry-later signal, got {err:?}"
        );
    }

    /// A chain-locked ChainLock invite (no islock) assembles a ChainLock proof at
    /// the tx's voucher output, with no separate fallback (the primary IS the CL
    /// proof).
    #[test]
    fn should_assemble_a_chainlock_proof_once_chain_locked() {
        let key = voucher();
        let tx = asset_lock_tx_paying_voucher_at(&key, 0);
        let txid = tx.txid().to_string();
        let inv = parsed(key, txid, None);
        let reconstructed = assemble_asset_lock_proof(tx, true, 100, &inv).unwrap();
        assert!(matches!(reconstructed.primary, AssetLockProof::Chain(_)));
        assert!(
            reconstructed.chain_fallback.is_none(),
            "an islock-less chainlock invite has no separate fallback"
        );
    }

    /// An islock that locks the funding tx, with the tx already chain-locked,
    /// yields an InstantSend primary (fast path) PLUS a ChainLock fallback over the
    /// same credit output — what the claim path submits if the IS proof is stale,
    /// makes the claim too large, or its transaction is over the input cap.
    #[test]
    fn should_carry_a_chain_fallback_for_a_chain_locked_islock_invitation() {
        let key = voucher();
        let tx = asset_lock_tx_paying_voucher_at(&key, 0);
        let txid = tx.txid().to_string();
        let islock = InstantLock {
            txid: tx.txid(),
            ..Default::default()
        };
        let mut islock_bytes = Vec::new();
        islock.consensus_encode(&mut islock_bytes).unwrap();
        let inv = parsed(key, txid, Some(hex::encode(islock_bytes)));
        let reconstructed = assemble_asset_lock_proof(tx, true, 100, &inv).unwrap();
        assert!(
            matches!(reconstructed.primary, AssetLockProof::Instant(_)),
            "the islock fast path must be tried first"
        );
        assert!(
            matches!(reconstructed.chain_fallback, Some(AssetLockProof::Chain(_))),
            "a chain-locked funding tx must carry a ChainLock fallback for the IS → ChainLock fallback"
        );
    }

    /// An islock that locks the funding tx, but the tx NOT yet chain-locked, yields
    /// the IS primary with NO fallback: if that islock is later rejected there is
    /// no ChainLock proof to fall back to, and the claim must be retried once the
    /// block confirms.
    #[test]
    fn should_have_no_chain_fallback_for_an_islock_invitation_that_is_not_chain_locked() {
        let key = voucher();
        let tx = asset_lock_tx_paying_voucher_at(&key, 0);
        let txid = tx.txid().to_string();
        let islock = InstantLock {
            txid: tx.txid(),
            ..Default::default()
        };
        let mut islock_bytes = Vec::new();
        islock.consensus_encode(&mut islock_bytes).unwrap();
        let inv = parsed(key, txid, Some(hex::encode(islock_bytes)));
        let reconstructed = assemble_asset_lock_proof(tx, false, 100, &inv).unwrap();
        assert!(matches!(reconstructed.primary, AssetLockProof::Instant(_)));
        assert!(
            reconstructed.chain_fallback.is_none(),
            "an un-chain-locked funding tx cannot produce a ChainLock fallback"
        );
    }

    /// `funding_txid` is public, so a hand-built invitation can carry it in
    /// uppercase, in either byte order.
    #[test]
    fn should_accept_an_uppercase_funding_txid_in_either_byte_order() {
        let tx = asset_lock_tx_paying_voucher_at(&voucher(), 0);
        let txid = tx.txid().to_string();
        let reversed = reverse_txid_hex(&txid).unwrap();
        assert_ne!(txid, txid.to_uppercase());

        for spelling in [txid.to_uppercase(), reversed.to_uppercase()] {
            let invitation = parsed(voucher(), spelling, None);
            let funding = inspect_funding_tx(&tx, true, &invitation).unwrap();
            assert_eq!(funding.out_point, OutPoint::new(tx.txid(), 0));
        }
    }

    /// The prospective identity id is derived from the *selected* credit
    /// output's outpoint. Selection itself is pinned next to
    /// `voucher_output_index`; what matters here is that the id follows it — a
    /// voucher sitting behind a decoy must not yield the index-0 id, or the
    /// "has this invitation been used?" check answers about a stranger's
    /// identity and reports a perfectly good voucher as spent.
    #[test]
    fn should_derive_the_prospective_id_from_the_selected_credit_output() {
        let key = voucher();
        let decoy = SecretKey::from_bytes(&[0x22u8; 32]).unwrap();
        let payload = AssetLockPayload {
            version: 1,
            credit_outputs: vec![
                TxOut {
                    value: 100_000,
                    script_pubkey: voucher_credit_script(&decoy),
                },
                TxOut {
                    value: 25_000_000,
                    script_pubkey: voucher_credit_script(&key),
                },
            ],
        };
        let tx = Transaction {
            version: 3,
            lock_time: 0,
            input: vec![],
            output: vec![],
            special_transaction_payload: Some(TransactionPayload::AssetLockPayloadType(payload)),
        };
        let txid = tx.txid();
        let inv = parsed(key, txid.to_string(), None);

        let funding = inspect_funding_tx(&tx, true, &inv).unwrap();
        assert_eq!(
            funding.credit_output_duffs, 25_000_000,
            "the amount must come from the voucher's output, not the decoy at index 0"
        );
        let proof = assemble_asset_lock_proof(tx, true, 100, &inv).unwrap();
        let id = proof.primary.create_identifier().unwrap();
        assert_eq!(
            identity_id_for_out_point(funding.out_point),
            id,
            "the read-only queries must derive the id the claim creates"
        );

        let from_index_0 =
            ChainAssetLockProof::new(100, OutPoint::new(txid, 0).into()).create_identifier();
        let from_index_1 =
            ChainAssetLockProof::new(100, OutPoint::new(txid, 1).into()).create_identifier();

        assert_ne!(id, from_index_0, "id must not come from credit output 0");
        assert_eq!(id, from_index_1);
    }

    /// The prospective id is a pure function of the asset-lock OUTPOINT, so it
    /// carries no information about whether that lock has been consumed.
    ///
    /// This is why the claimed-check is one-way. A voucher claimed normally
    /// creates the identity at this id, and the check sees it. A voucher
    /// RECLAIMED into an existing identity — an `IdentityTopUp` the inviter
    /// funds with the voucher's asset lock — spends the very same outpoint but
    /// creates nothing here, so the check still finds no identity while a claim
    /// would fail deterministically.
    ///
    /// Pinned as an executable fact because the id derivation is what a reader
    /// would otherwise assume encodes "spent": it does not, and Platform
    /// exposes no client query for spent asset locks to fill the gap.
    #[test]
    fn should_derive_the_prospective_id_from_the_outpoint_alone() {
        let key = voucher();
        let payload = AssetLockPayload {
            version: 1,
            credit_outputs: vec![TxOut {
                value: 100_000,
                script_pubkey: voucher_credit_script(&key),
            }],
        };
        let tx = Transaction {
            version: 3,
            lock_time: 0,
            input: vec![],
            output: vec![],
            special_transaction_payload: Some(TransactionPayload::AssetLockPayloadType(payload)),
        };
        let txid = tx.txid();
        let inv = parsed(key, txid.to_string(), None);

        let id = assemble_asset_lock_proof(tx, true, 100, &inv)
            .unwrap()
            .primary
            .create_identifier()
            .unwrap();

        // Nothing but (txid, vout) feeds it — the same value a reclaim would
        // leave behind untouched.
        let from_outpoint =
            ChainAssetLockProof::new(100, OutPoint::new(txid, 0).into()).create_identifier();
        assert_eq!(
            id, from_outpoint,
            "the id must be derivable from the outpoint alone, which is exactly \
             why its absence cannot prove the lock is unspent"
        );
    }

    /// A test identity key: `byte` fills the key data, so two keys differ
    /// exactly when their bytes do.
    fn test_key(id: KeyID, byte: u8) -> IdentityPublicKey {
        use dpp::identity::identity_public_key::v0::IdentityPublicKeyV0;
        use dpp::identity::KeyType;
        use dpp::platform_value::BinaryData;

        IdentityPublicKey::V0(IdentityPublicKeyV0 {
            id,
            purpose: Purpose::AUTHENTICATION,
            security_level: SecurityLevel::MASTER,
            contract_bounds: None,
            key_type: KeyType::ECDSA_SECP256K1,
            read_only: false,
            data: BinaryData::new(vec![byte; 33]),
            disabled_at: None,
        })
    }

    fn identity_with_keys(keys: BTreeMap<KeyID, IdentityPublicKey>) -> Identity {
        Identity::V0(IdentityV0 {
            id: Identifier::default(),
            public_keys: keys,
            balance: 0,
            revision: 0,
        })
    }

    fn our_keys() -> BTreeMap<KeyID, IdentityPublicKey> {
        [(0, test_key(0, 1)), (1, test_key(1, 2))].into()
    }

    /// A hash-only (`ECDSA_HASH160`) key: Platform admits it without a
    /// signature, so it proves nothing about who submitted it.
    fn hash_key(id: KeyID, byte: u8) -> IdentityPublicKey {
        use dpp::identity::KeyType;
        use dpp::platform_value::BinaryData;

        let mut key = test_key(id, byte);
        key.set_key_type(KeyType::ECDSA_HASH160);
        key.set_data(BinaryData::new(vec![byte; 20]));
        key
    }

    /// `key` moved below the master: a claim carries one master key.
    fn high(mut key: IdentityPublicKey) -> IdentityPublicKey {
        key.set_security_level(SecurityLevel::HIGH);
        key
    }

    /// A full ECDSA key with a real secp256k1 point, at HIGH.
    fn signed_high_key(id: KeyID, byte: u8) -> IdentityPublicKey {
        use dpp::platform_value::BinaryData;

        let secret = secp256k1::SecretKey::from_secret_bytes([byte; 32]).expect("valid scalar");
        let mut key = high(test_key(id, byte));
        key.set_data(BinaryData::new(
            secp256k1::PublicKey::from_secret_key(&secret)
                .serialize()
                .to_vec(),
        ));
        key
    }

    /// A hash-only master beside our full ECDSA key 1.
    fn hash_master_keys() -> BTreeMap<KeyID, IdentityPublicKey> {
        [(0, hash_key(0, 1)), (1, signed_high_key(1, 2))].into()
    }

    /// Only hash-only keys: nothing in it was signed.
    fn all_hash_keys() -> BTreeMap<KeyID, IdentityPublicKey> {
        [(0, hash_key(0, 1)), (1, high(hash_key(1, 2)))].into()
    }

    /// The hash-key fixtures are key sets an identity create can carry, so
    /// the tests that use them describe claims that could have landed.
    #[test]
    fn should_build_hash_key_fixtures_platform_accepts() {
        // Protocol version 15, the last that lets a new identity register
        // these classical keys.
        let platform_version = PlatformVersion::get(15).expect("protocol version 15");
        assert!(validate_claim_keys_structure(&hash_master_keys(), platform_version).is_ok());
        assert!(validate_claim_keys_structure(&all_hash_keys(), platform_version).is_ok());
    }

    /// A claim that already landed is recognized as ours only by its keys:
    /// the same key set is ours, anything else (a finder of the link claiming
    /// first) is not.
    #[test]
    fn should_recognize_a_claimed_identity_only_by_our_keys() {
        let ours = our_keys();
        assert!(identity_carries_keys(
            &identity_with_keys(ours.clone()),
            &ours
        ));
        let theirs: BTreeMap<KeyID, IdentityPublicKey> =
            [(0, test_key(0, 9)), (1, test_key(1, 2))].into();
        assert!(!identity_carries_keys(&identity_with_keys(theirs), &ours));
        let fewer: BTreeMap<KeyID, IdentityPublicKey> = [(0, test_key(0, 1))].into();
        assert!(!identity_carries_keys(&identity_with_keys(fewer), &ours));
    }

    /// An exact match counts only through a signed key: a hash-only master
    /// beside our full key matches, a set of hash-only keys anyone could
    /// copy never does.
    #[test]
    fn should_recognize_an_exact_match_only_through_a_full_key() {
        let hash_master = hash_master_keys();
        assert!(identity_carries_keys(
            &identity_with_keys(hash_master.clone()),
            &hash_master
        ));
        let all_hash = all_hash_keys();
        assert!(!identity_carries_keys(
            &identity_with_keys(all_hash.clone()),
            &all_hash
        ));
    }

    /// The signed key that makes a match ours can be of any type Platform
    /// admits with a proof of possession, a post-quantum signing key included:
    /// an invitee whose only signing key is an SLH_DSA_SHA2_128S or an
    /// ML_DSA_65 master recognizes its own identity. An ML-KEM key carries no
    /// signature, so beside hash-only keys it proves nothing either.
    #[test]
    fn should_recognize_an_exact_match_through_any_key_with_a_proof_of_possession() {
        use dpp::platform_value::BinaryData;

        let key_of_type = |id: KeyID, key_type: KeyType, purpose: Purpose| {
            let mut key = test_key(id, 7);
            key.set_key_type(key_type);
            key.set_purpose(purpose);
            key.set_data(BinaryData::new(vec![7; key_type.default_size()]));
            key
        };
        for key_type in [
            KeyType::SLH_DSA_SHA2_128S,
            KeyType::ML_DSA_65,
            KeyType::BLS12_381,
        ] {
            assert!(key_type.is_unique_key_type(), "{key_type}");
            let keys: BTreeMap<KeyID, IdentityPublicKey> = [
                (0, key_of_type(0, key_type, Purpose::AUTHENTICATION)),
                (1, high(hash_key(1, 2))),
            ]
            .into();
            assert!(
                identity_carries_keys(&identity_with_keys(keys.clone()), &keys),
                "{key_type}"
            );
            // The same key set with other key data is somebody else's.
            let mut theirs = keys.clone();
            let mut other = key_of_type(0, key_type, Purpose::AUTHENTICATION);
            other.set_data(BinaryData::new(vec![8; key_type.default_size()]));
            theirs.insert(0, other);
            assert!(
                !identity_carries_keys(&identity_with_keys(theirs), &keys),
                "{key_type}"
            );
        }

        for key_type in [
            KeyType::ML_KEM_768,
            KeyType::ML_KEM_1024,
            KeyType::ML_KEM_768_ECDH_P384,
        ] {
            assert!(!key_type.is_unique_key_type(), "{key_type}");
            let keys: BTreeMap<KeyID, IdentityPublicKey> = [
                (0, hash_key(0, 1)),
                (1, high(key_of_type(1, key_type, Purpose::ENCRYPTION))),
            ]
            .into();
            assert!(
                !identity_carries_keys(&identity_with_keys(keys.clone()), &keys),
                "{key_type}"
            );
        }
    }

    /// Matching key data is not enough: a key that differs from what we
    /// submitted in purpose, security level, read-only flag or usage limits is
    /// not our identity. `disabled_at` is not part of creation and is ignored.
    #[test]
    fn should_not_adopt_an_identity_whose_keys_differ_beyond_their_data() {
        let ours = our_keys();
        let with_key = |key: IdentityPublicKey| {
            let mut keys = ours.clone();
            keys.insert(1, key);
            identity_with_keys(keys)
        };
        let base = test_key(1, 2);

        let mut other_purpose = base.clone();
        other_purpose.set_purpose(Purpose::ENCRYPTION);
        let mut other_level = base.clone();
        other_level.set_security_level(SecurityLevel::CRITICAL);
        let mut read_only = base.clone();
        read_only.set_read_only(true);
        for differing in [other_purpose, other_level, read_only] {
            assert!(!identity_carries_keys(&with_key(differing), &ours));
        }

        // Usage limits exist only on V1 keys: with ours V1 too, only the budget differs.
        let mut ours_v1 = ours.clone();
        ours_v1.insert(1, base.clone().with_limits(None, None));
        let budgeted = base.clone().with_limits(Some(1_000), None);
        assert!(identity_carries_keys(
            &identity_with_keys(ours_v1.clone()),
            &ours_v1
        ));
        let mut theirs = ours_v1.clone();
        theirs.insert(1, budgeted);
        assert!(!identity_carries_keys(
            &identity_with_keys(theirs),
            &ours_v1
        ));

        let mut disabled = base;
        disabled.set_disabled_at(1);
        assert!(identity_carries_keys(&with_key(disabled), &ours));
    }

    /// A testnet link in a mainnet wallet is refused with the typed
    /// `InvitationError::NetworkMismatch`.
    #[test]
    fn should_refuse_an_invitation_for_the_other_network() {
        let inv = parsed(voucher(), "00".repeat(32), None);
        assert!(ensure_invitation_network(&inv, Network::Testnet).is_ok());
        assert!(matches!(
            ensure_invitation_network(&inv, Network::Mainnet),
            Err(InvitationError::NetworkMismatch {
                invitation: Network::Testnet,
                wallet: Network::Mainnet,
            })
        ));
    }

    /// A ChainLock-only link whose funding tx is not chain-locked yet cannot
    /// be claimed, but the read-only view still reads its amount and outpoint
    /// and reports the missing ChainLock instead of failing.
    #[test]
    fn should_inspect_a_chainlock_invitation_before_it_is_chain_locked() {
        let key = voucher();
        let tx = asset_lock_tx_paying_voucher_at(&key, 0);
        let txid = tx.txid();
        let inv = parsed(key, txid.to_string(), None);

        let funding = inspect_funding_tx(&tx, false, &inv).unwrap();
        assert_eq!(funding.credit_output_duffs, 100_000);
        assert_eq!(funding.out_point, OutPoint::new(txid, 0));
        assert!(funding.instant_lock.is_none());
        assert!(!funding.is_chain_locked);
        assert!(
            assemble_asset_lock_proof(tx, false, 100, &inv).is_err(),
            "the claim itself still waits for the ChainLock"
        );
    }

    /// The InstantSend read-only view carries the decoded islock, and its id
    /// matches the claim's InstantSend primary.
    #[test]
    fn should_inspect_an_instant_invitation_with_the_claims_identity_id() {
        let key = voucher();
        let tx = asset_lock_tx_paying_voucher_at(&key, 0);
        let txid = tx.txid().to_string();
        let islock = InstantLock {
            txid: tx.txid(),
            ..Default::default()
        };
        let mut islock_bytes = Vec::new();
        islock.consensus_encode(&mut islock_bytes).unwrap();
        let inv = parsed(key, txid, Some(hex::encode(islock_bytes)));

        let funding = inspect_funding_tx(&tx, true, &inv).unwrap();
        assert!(funding.instant_lock.is_some());
        assert_eq!(funding.credit_output_duffs, 100_000);
        let primary = assemble_asset_lock_proof(tx, true, 100, &inv)
            .unwrap()
            .primary;
        assert_eq!(
            identity_id_for_out_point(funding.out_point),
            primary.create_identifier().unwrap()
        );
    }

    /// Two keys with the same id would be refused by Platform with the code
    /// the claim reads as "keys already registered", so they never leave.
    #[test]
    fn should_refuse_a_keys_map_whose_key_ids_differ_from_their_slots() {
        let mut keys = our_keys();
        keys.insert(2, test_key(1, 3));
        assert!(matches!(
            preflight_keys_map(&keys),
            Err(InvitationError::Invalid(_))
        ));
        assert!(preflight_keys_map(&our_keys()).is_ok());
    }

    /// A keys map larger than any known protocol version lets an identity
    /// create carry is refused before a lookup is started for each key; one
    /// at the limit passes.
    #[test]
    fn should_refuse_more_keys_than_any_version_allows_before_the_lookups() {
        let most = PLATFORM_VERSIONS
            .iter()
            .map(|v| {
                v.dpp
                    .state_transitions
                    .identities
                    .max_public_keys_in_creation
            })
            .max()
            .expect("versions") as u32;
        let mut keys = our_keys();
        for id in 1..most {
            keys.insert(id, test_key(id, id as u8 + 1));
        }
        assert!(preflight_keys_map(&keys).is_ok());
        keys.insert(most, test_key(most, most as u8 + 1));
        assert!(matches!(
            preflight_keys_map(&keys),
            Err(InvitationError::Invalid(_))
        ));
    }

    /// A key set Platform's structural validation refuses (here two keys with
    /// the same data, refused with 10500 after part of the voucher is charged)
    /// never leaves; a valid set passes.
    #[test]
    fn should_refuse_keys_platform_refuses_structurally() {
        let high = |id: KeyID, byte: u8| {
            let mut key = test_key(id, byte);
            key.set_security_level(SecurityLevel::HIGH);
            key
        };
        // Protocol version 15, the last that lets a new identity register
        // secp256k1 keys without an expiry.
        let platform_version = PlatformVersion::get(15).expect("protocol version 15");
        let valid: BTreeMap<KeyID, IdentityPublicKey> =
            [(0, test_key(0, 1)), (1, high(1, 2))].into();
        assert!(validate_claim_keys_structure(&valid, platform_version).is_ok());

        let duplicate_data: BTreeMap<KeyID, IdentityPublicKey> =
            [(0, test_key(0, 1)), (1, high(1, 1))].into();
        assert!(matches!(
            validate_claim_keys_structure(&duplicate_data, platform_version),
            Err(InvitationError::Invalid(_))
        ));

        let mut disabled = valid;
        disabled.get_mut(&1).expect("key 1").set_disabled_at(1);
        let refused = validate_claim_keys_structure(&disabled, platform_version);
        assert!(
            matches!(&refused, Err(InvitationError::Invalid(reason)) if reason.contains("1 is disabled")),
            "{refused:?}"
        );
    }

    /// The claim's keys are judged by the network's verified version, so an
    /// SDK started or pinned at an older version still refuses keys the
    /// network's rules refuse, and one pinned at a newer version does not refuse
    /// keys the network takes. A hash key whose data is not 20 bytes passes
    /// protocol version 13 and is refused by the latest. Without a verified
    /// version, or with one this build has no rules for, the keys cannot be
    /// checked and the claim is refused.
    #[test]
    fn should_judge_claim_keys_by_the_networks_verified_version() {
        use dpp::identity::identity_public_key::v0::IdentityPublicKeyV0;
        use dpp::platform_value::BinaryData;

        let latest = PlatformVersion::latest().protocol_version;
        let info = |verified: Option<u32>, effective: u32| ProtocolVersionInfo {
            verified_version: verified,
            effective_version: effective,
            maximum_supported_version: latest,
            newer_protocol_available: verified.is_some_and(|v| v > latest),
        };
        let short_hash_key = IdentityPublicKey::V0(IdentityPublicKeyV0 {
            id: 1,
            purpose: Purpose::AUTHENTICATION,
            security_level: SecurityLevel::HIGH,
            contract_bounds: None,
            key_type: KeyType::ECDSA_HASH160,
            read_only: false,
            data: BinaryData::new(vec![7; 19]),
            disabled_at: None,
        });
        let keys: BTreeMap<KeyID, IdentityPublicKey> =
            [(0, test_key(0, 1)), (1, short_hash_key)].into();

        let v13 = PlatformVersion::get(13).expect("v13");
        assert!(validate_claim_keys_structure(&keys, v13).is_ok());

        // Started or pinned at 13, network verified at the latest.
        let rules = claim_keys_platform_version(&info(Some(latest), 13)).expect("known");
        assert_eq!(rules.protocol_version, latest);
        assert!(matches!(
            validate_claim_keys_structure(&keys, rules),
            Err(InvitationError::Invalid(_))
        ));

        // Pinned ahead of the network: the network's rules all the same.
        let rules = claim_keys_platform_version(&info(Some(13), latest)).expect("known");
        assert_eq!(rules.protocol_version, 13);

        assert!(matches!(
            claim_keys_platform_version(&info(None, latest)),
            Err(InvitationError::Invalid(_))
        ));
        assert!(matches!(
            claim_keys_platform_version(&info(Some(latest + 1), 13)),
            Err(InvitationError::Invalid(_))
        ));
    }

    /// The claim looks up the hash of every key it submits, once each, and a
    /// key with no valid hash stops the claim before any lookup.
    #[test]
    fn should_hash_every_submitted_key_once() {
        use dpp::identity::identity_public_key::v0::IdentityPublicKeyV0;
        use dpp::platform_value::BinaryData;

        let hash_key = |id: KeyID, byte: u8| {
            IdentityPublicKey::V0(IdentityPublicKeyV0 {
                id,
                purpose: Purpose::AUTHENTICATION,
                security_level: SecurityLevel::HIGH,
                contract_bounds: None,
                key_type: KeyType::ECDSA_HASH160,
                read_only: false,
                data: BinaryData::new(vec![byte; 20]),
                disabled_at: None,
            })
        };
        let keys: BTreeMap<KeyID, IdentityPublicKey> = [
            (0, hash_key(0, 1)),
            (1, hash_key(1, 2)),
            (2, hash_key(2, 1)),
        ]
        .into();
        assert_eq!(claim_key_hashes(&keys).unwrap(), vec![[1u8; 20], [2u8; 20]]);

        // `test_key` data is 33 bytes that are not a secp256k1 point.
        assert!(matches!(
            claim_key_hashes(&our_keys()),
            Err(InvitationError::Invalid(_))
        ));
    }

    // --- preflight_claim: never broadcast a claim Platform would charge for ---

    mod claim_preflight {
        use std::cell::RefCell;

        use super::super::{claim_unless_refused, preflight_claim, Error, InvitationError};
        use super::{identity_with_keys, our_keys, test_key};
        use crate::error::ContextProviderError;
        use dpp::identity::accessors::{IdentityGettersV0, IdentitySettersV0};
        use dpp::identity::{Identity, IdentityPublicKey, KeyID};
        use dpp::prelude::Identifier;
        use std::collections::BTreeMap;

        const OUR_HASH: [u8; 20] = [1u8; 20];
        const OTHER_HASH: [u8; 20] = [2u8; 20];

        fn identity(id: u8, keys: BTreeMap<KeyID, IdentityPublicKey>) -> Identity {
            let mut identity = identity_with_keys(keys);
            identity.set_id(Identifier::new([id; 32]));
            identity
        }

        fn ours() -> Identity {
            identity(1, our_keys())
        }

        fn theirs() -> Identity {
            identity(2, [(0, test_key(0, 9))].into())
        }

        fn not_ready() -> Error {
            Error::ContextProviderError(ContextProviderError::QuorumSourceUnavailable(
                "not verified yet".to_string(),
            ))
        }

        fn timeout() -> Error {
            Error::Generic("timeout".to_string())
        }

        /// Run the preflight with a scripted lookup by id and by each hash,
        /// recording the hashes it looked up.
        async fn preflight(
            by_id: Result<Option<Identity>, Error>,
            by_hash: impl Fn([u8; 20]) -> Result<Option<Identity>, Error>,
        ) -> (Result<(), InvitationError>, Vec<[u8; 20]>) {
            let looked_up = RefCell::new(Vec::new());
            let result = preflight_claim(
                ours().id(),
                &[OUR_HASH, OTHER_HASH],
                || async { by_id },
                |hash| {
                    looked_up.borrow_mut().push(hash);
                    let answer = by_hash(hash);
                    async move { answer }
                },
            )
            .await;
            (result, looked_up.into_inner())
        }

        #[tokio::test]
        async fn should_let_the_claim_through_when_nothing_is_registered() {
            let (result, looked_up) = preflight(Ok(None), |_| Ok(None)).await;
            assert!(result.is_ok());
            assert_eq!(looked_up, vec![OUR_HASH, OTHER_HASH]);
        }

        /// A proved identity at the invitation's id decides the claim, so
        /// none of the claim's key hashes is sent.
        #[tokio::test]
        async fn should_send_no_key_hash_once_the_invitations_identity_is_found() {
            let (result, looked_up) = preflight(Ok(Some(theirs())), |_| Ok(None)).await;
            assert!(matches!(
                result,
                Err(InvitationError::AlreadyClaimed {
                    after_broadcast: false,
                    ..
                })
            ));
            assert!(looked_up.is_empty(), "looked up {looked_up:?}");

            let (result, looked_up) = preflight(Ok(Some(ours())), |_| Ok(None)).await;
            assert!(matches!(
                result,
                Err(InvitationError::AlreadyClaimed {
                    after_broadcast: false,
                    ..
                })
            ));
            assert!(looked_up.is_empty(), "looked up {looked_up:?}");
        }

        /// No submitted key decides whose the invitation's identity is: an
        /// identity that carries every key the claim submits (our own landed
        /// claim, or one that shares a delegated application key with it) is
        /// reported as claimed, ownership unknown, and nothing is broadcast.
        #[tokio::test]
        async fn should_not_take_any_submitted_key_for_ownership() {
            let submit_calls = std::cell::Cell::new(0);
            let result = claim_unless_refused(
                async { preflight(Ok(Some(ours())), |_| Ok(None)).await.0 },
                || {
                    submit_calls.set(submit_calls.get() + 1);
                    async { Ok(ours()) }
                },
            )
            .await;
            assert!(matches!(
                result,
                Err(InvitationError::AlreadyClaimed { identity_id, after_broadcast: false })
                    if identity_id == ours().id()
            ));
            assert_eq!(submit_calls.get(), 0, "nothing may be broadcast");
        }

        #[tokio::test]
        async fn should_report_a_claim_by_someone_else() {
            let (result, _) = preflight(Ok(Some(theirs())), |_| Ok(None)).await;
            assert!(matches!(
                result,
                Err(InvitationError::AlreadyClaimed { identity_id, after_broadcast: false }) if identity_id == theirs().id()
            ));
        }

        /// The invitation's identity decides before any key hash does.
        #[tokio::test]
        async fn should_put_the_invitations_identity_before_taken_keys() {
            let (result, _) = preflight(Ok(Some(theirs())), |_| Ok(Some(ours()))).await;
            assert!(matches!(
                result,
                Err(InvitationError::AlreadyClaimed {
                    after_broadcast: false,
                    ..
                })
            ));

            // The lookup by id failed, but a key hash names the invitation's
            // own identity: that answer stands.
            let (result, _) = preflight(Err(timeout()), |_| Ok(Some(ours()))).await;
            assert!(matches!(
                result,
                Err(InvitationError::AlreadyClaimed { identity_id, after_broadcast: false }) if identity_id == ours().id()
            ));
            let (result, _) = preflight(Err(timeout()), |_| Ok(None)).await;
            assert!(matches!(result, Err(InvitationError::Sdk(_))));
        }

        /// Another identity of this wallet already holds the keys (the slot
        /// was registered before): Platform would refuse the claim and charge
        /// the voucher, so it is never sent.
        #[tokio::test]
        async fn should_refuse_keys_another_identity_holds() {
            let (result, _) = preflight(Ok(None), |hash| {
                Ok((hash == OTHER_HASH).then(|| identity(3, our_keys())))
            })
            .await;
            assert!(matches!(
                result,
                Err(InvitationError::KeysAlreadyRegistered { identity_id: Some(id), .. })
                    if id == Identifier::new([3; 32])
            ));
        }

        /// A key that is known to be taken is the answer, even when another
        /// key's lookup failed.
        #[tokio::test]
        async fn should_prefer_a_taken_key_over_a_failed_lookup() {
            let (result, _) = preflight(Ok(None), |hash| {
                if hash == OUR_HASH {
                    Err(timeout())
                } else {
                    Ok(Some(theirs()))
                }
            })
            .await;
            assert!(matches!(
                result,
                Err(InvitationError::KeysAlreadyRegistered {
                    identity_id: Some(_),
                    ..
                })
            ));
        }

        #[tokio::test]
        async fn should_not_claim_when_a_lookup_cannot_be_verified_yet() {
            let (result, _) = preflight(Err(not_ready()), |_| Ok(None)).await;
            assert!(matches!(result, Err(InvitationError::NotReady(_))));

            let (result, _) = preflight(Ok(None), |hash| {
                if hash == OTHER_HASH {
                    Err(Error::NoAvailableAddressesToRetry(Box::new(not_ready())))
                } else {
                    Ok(None)
                }
            })
            .await;
            assert!(matches!(result, Err(InvitationError::NotReady(_))));
        }

        /// The node asked by id has not seen the invitation's identity yet,
        /// but a node asked by key hash has: the invitation is claimed, not
        /// "keys taken".
        #[tokio::test]
        async fn should_read_the_invitations_identity_found_by_hash_as_a_claim() {
            let (result, _) = preflight(Ok(None), |_| Ok(Some(ours()))).await;
            assert!(matches!(
                result,
                Err(InvitationError::AlreadyClaimed { identity_id, after_broadcast: false }) if identity_id == ours().id()
            ));

            let squatter = identity(1, [(0, test_key(0, 9))].into());
            let (result, _) = preflight(Ok(None), move |_| Ok(Some(squatter.clone()))).await;
            assert!(matches!(
                result,
                Err(InvitationError::AlreadyClaimed {
                    after_broadcast: false,
                    ..
                })
            ));
        }

        /// A key hash that names the invitation's identity decides whatever
        /// an earlier key hash found: the order the keys were submitted in
        /// does not turn the claim into "keys taken".
        #[tokio::test]
        async fn should_put_the_invitations_identity_before_an_earlier_taken_key() {
            for by_id in [Ok(None), Err(timeout())] {
                let (result, _) = preflight(by_id, |hash| {
                    Ok(Some(if hash == OUR_HASH { theirs() } else { ours() }))
                })
                .await;
                assert!(matches!(
                    result,
                    Err(InvitationError::AlreadyClaimed { identity_id, after_broadcast: false })
                        if identity_id == ours().id()
                ));
            }
        }

        /// A refused preflight never reaches the submission (which signs and
        /// broadcasts), and Platform's refusal of taken keys is typed.
        #[tokio::test]
        async fn should_broadcast_only_after_the_preflight_lets_the_claim_through() {
            let refused = claim_unless_refused::<Identity, _, _, _>(
                async {
                    Err(InvitationError::AlreadyClaimed {
                        identity_id: ours().id(),
                        after_broadcast: false,
                    })
                },
                || async { panic!("a refused claim must never be broadcast") },
            )
            .await;
            assert!(matches!(
                refused,
                Err(InvitationError::AlreadyClaimed {
                    after_broadcast: false,
                    ..
                })
            ));

            let taken = claim_unless_refused::<Identity, _, _, _>(async { Ok(()) }, || async {
                Err(super::taken_keys_refusal())
            })
            .await;
            assert!(matches!(
                taken,
                Err(InvitationError::KeysAlreadyRegistered {
                    identity_id: None,
                    rejection: Some(_),
                })
            ));

            let claimed = claim_unless_refused(async { Ok(()) }, || async { Ok(ours()) }).await;
            assert!(claimed.is_ok());
        }

        /// "Not verified yet" outlives any other failed key-hash lookup, so
        /// the caller keeps its retry-once-synced signal.
        #[tokio::test]
        async fn should_keep_not_ready_over_a_failed_lookup_by_id() {
            let (result, _) = preflight(Err(timeout()), |_| Err(not_ready())).await;
            assert!(matches!(result, Err(InvitationError::NotReady(_))));

            let (result, _) = preflight(Err(not_ready()), |_| Err(timeout())).await;
            assert!(matches!(result, Err(InvitationError::NotReady(_))));
        }

        /// A key known to be taken decides even when the lookup by id failed.
        #[tokio::test]
        async fn should_refuse_taken_keys_when_the_lookup_by_id_failed() {
            let (result, _) = preflight(Err(timeout()), |_| Ok(Some(theirs()))).await;
            assert!(matches!(
                result,
                Err(InvitationError::KeysAlreadyRegistered {
                    identity_id: Some(_),
                    ..
                })
            ));
        }

        #[tokio::test]
        async fn should_keep_not_ready_over_another_failed_lookup() {
            for not_ready_hash in [OUR_HASH, OTHER_HASH] {
                let (result, _) = preflight(Ok(None), |hash| {
                    if hash == not_ready_hash {
                        Err(not_ready())
                    } else {
                        Err(timeout())
                    }
                })
                .await;
                assert!(matches!(result, Err(InvitationError::NotReady(_))));
            }
        }

        #[tokio::test]
        async fn should_not_claim_when_a_lookup_fails() {
            let (result, _) = preflight(Ok(None), |_| Err(timeout())).await;
            assert!(matches!(
                result,
                Err(InvitationError::Sdk(Error::Generic(_)))
            ));
        }
    }

    /// Platform's 40207 refusal of a claim whose keys are taken.
    fn taken_keys_refusal() -> InvitationError {
        use dpp::consensus::state::identity::duplicated_identity_public_key_id_state_error::DuplicatedIdentityPublicKeyIdStateError;
        use dpp::consensus::state::state_error::StateError;
        use dpp::consensus::ConsensusError;

        InvitationError::Sdk(Error::Protocol(dpp::ProtocolError::ConsensusError(
            Box::new(ConsensusError::StateError(
                StateError::DuplicatedIdentityPublicKeyIdStateError(
                    DuplicatedIdentityPublicKeyIdStateError::new(vec![0]),
                ),
            )),
        )))
    }

    // --- keys_taken_on_broadcast: Platform's refusal of taken keys ---

    mod taken_keys_backstop {
        use super::super::{keys_taken_on_broadcast, Error, InvitationError};
        use super::{identity_with_keys, our_keys};
        use dpp::consensus::basic::identity::{
            DataContractBoundsNotPresentError, DuplicatedIdentityPublicKeyIdBasicError,
        };
        use dpp::consensus::basic::BasicError;
        use dpp::consensus::codes::ErrorWithCode;
        use dpp::consensus::state::identity::duplicated_identity_public_key_id_state_error::DuplicatedIdentityPublicKeyIdStateError;
        use dpp::consensus::state::state_error::StateError;
        use dpp::consensus::ConsensusError;
        use dpp::identity::Identity;
        use dpp::prelude::Identifier;

        fn refused(error: ConsensusError) -> InvitationError {
            InvitationError::Sdk(Error::Protocol(dpp::ProtocolError::ConsensusError(
                Box::new(error),
            )))
        }

        #[test]
        fn should_read_a_duplicate_key_refusal_as_taken_keys() {
            for error in [
                ConsensusError::StateError(StateError::DuplicatedIdentityPublicKeyIdStateError(
                    DuplicatedIdentityPublicKeyIdStateError::new(vec![0]),
                )),
                ConsensusError::BasicError(BasicError::DuplicatedIdentityPublicKeyIdBasicError(
                    DuplicatedIdentityPublicKeyIdBasicError::new(vec![0]),
                )),
            ] {
                let code = error.code();
                // The refusal stays with the typed outcome, for its consensus code.
                match keys_taken_on_broadcast::<Identity>(Err(refused(error))) {
                    Err(InvitationError::KeysAlreadyRegistered {
                        identity_id: None,
                        rejection: Some(rejection),
                    }) => assert_eq!(rejection.consensus_error().map(|e| e.code()), Some(code)),
                    other => panic!("expected taken keys, got {other:?}"),
                }
            }
        }

        /// Platform charges the voucher for other refusals too (a key's
        /// contract bounds); those are not about taken keys.
        #[test]
        fn should_pass_other_refusals_and_successes_through() {
            let bounds = ConsensusError::BasicError(BasicError::DataContractBoundsNotPresentError(
                DataContractBoundsNotPresentError::new(Identifier::new([4; 32])),
            ));
            assert!(matches!(
                keys_taken_on_broadcast::<Identity>(Err(refused(bounds))),
                Err(InvitationError::Sdk(Error::Protocol(_)))
            ));
            assert!(keys_taken_on_broadcast(Ok(identity_with_keys(our_keys()))).is_ok());
        }
    }

    // --- adopt_already_landed_claim: recognizing our own earlier claim ---

    mod claim_adoption {
        use std::cell::Cell;

        use super::super::adopt_already_landed_claim;
        use super::super::{
            AdoptedInvitationClaim, Error, InvitationClaimed, InvitationError, ResponseMetadata,
            TypedWaitResult,
        };
        use super::{all_hash_keys, hash_master_keys, identity_with_keys, our_keys, test_key};
        use dpp::consensus::basic::identity::IdentityAssetLockTransactionOutPointAlreadyConsumedError;
        use dpp::consensus::basic::BasicError;
        use dpp::consensus::ConsensusError;
        use dpp::dashcore::{OutPoint, Txid};
        use dpp::identity::{Identity, IdentityPublicKey, KeyID};
        use std::collections::BTreeMap;

        fn out_point() -> OutPoint {
            OutPoint::new(Txid::from_byte_array([7u8; 32]), 1)
        }

        /// Platform's consumed-outpoint rejection for `out_point`.
        fn consumed(out_point: OutPoint) -> InvitationError {
            InvitationError::Sdk(Error::Protocol(dpp::ProtocolError::ConsensusError(
                Box::new(ConsensusError::BasicError(
                    BasicError::IdentityAssetLockTransactionOutPointAlreadyConsumedError(
                        IdentityAssetLockTransactionOutPointAlreadyConsumedError::new(
                            out_point.txid,
                            out_point.vout as usize,
                        ),
                    ),
                )),
            )))
        }

        fn is_consumed(result: &Result<Identity, InvitationError>) -> bool {
            matches!(result, Err(InvitationError::Sdk(Error::Protocol(_))))
        }

        /// Run the seam with a scripted lookup, counting how often it is called.
        async fn adopt(
            submitted: Result<Identity, InvitationError>,
            lookup: Result<Option<Identity>, Error>,
        ) -> (Result<Identity, InvitationError>, u32) {
            adopt_submitting(&our_keys(), submitted, lookup).await
        }

        /// [`adopt`] for a claim that submitted `keys`.
        async fn adopt_submitting(
            keys: &BTreeMap<KeyID, IdentityPublicKey>,
            submitted: Result<Identity, InvitationError>,
            lookup: Result<Option<Identity>, Error>,
        ) -> (Result<Identity, InvitationError>, u32) {
            let calls = Cell::new(0);
            let submitted = submitted
                .map(|identity| TypedWaitResult::from_read(identity, ResponseMetadata::default()));
            let result = adopt_already_landed_claim(submitted, &out_point(), keys, || {
                calls.set(calls.get() + 1);
                async { lookup.map(|identity| (identity, ResponseMetadata::default())) }
            })
            .await;
            (result.map(InvitationClaimed::into_identity), calls.get())
        }

        /// A hash-only master beside our full key still adopts our landed
        /// claim; a claim of hash-only keys never adopts, since anyone could
        /// have submitted the same hashes first.
        #[tokio::test]
        async fn should_adopt_only_through_a_full_key() {
            let (result, _) = adopt_submitting(
                &hash_master_keys(),
                Err(consumed(out_point())),
                Ok(Some(identity_with_keys(hash_master_keys()))),
            )
            .await;
            assert!(result.is_ok(), "our full key proves the landed claim ours");

            let (result, _) = adopt_submitting(
                &all_hash_keys(),
                Err(consumed(out_point())),
                Ok(Some(identity_with_keys(all_hash_keys()))),
            )
            .await;
            assert!(matches!(
                result,
                Err(InvitationError::AlreadyClaimed {
                    after_broadcast: true,
                    ..
                })
            ));
        }

        #[tokio::test]
        async fn should_pass_a_successful_claim_through_without_a_lookup() {
            let (result, lookups) = adopt(Ok(identity_with_keys(our_keys())), Ok(None)).await;
            assert!(result.is_ok());
            assert_eq!(lookups, 0);
        }

        #[tokio::test]
        async fn should_adopt_our_identity_behind_a_consumed_outpoint() {
            let (result, lookups) = adopt(
                Err(consumed(out_point())),
                Ok(Some(identity_with_keys(our_keys()))),
            )
            .await;
            assert!(result.is_ok(), "our own landed claim is the claim's result");
            assert_eq!(lookups, 1);
        }

        /// A ChainLock fallback answered unconfirmed with the consumed verdict
        /// (its InstantSend primary landed first) still adopts our identity;
        /// with nothing to adopt it keeps the unconfirmed error.
        #[tokio::test]
        async fn should_adopt_our_identity_behind_an_unconfirmed_consumed_verdict() {
            let unconfirmed_consumed = || match consumed(out_point()) {
                InvitationError::Sdk(error) => Err(InvitationError::Sdk(error.into_unconfirmed())),
                other => panic!("consumed() builds an SDK error, got {other:?}"),
            };

            let (result, lookups) = adopt(
                unconfirmed_consumed(),
                Ok(Some(identity_with_keys(our_keys()))),
            )
            .await;
            assert!(result.is_ok(), "our own landed claim is the claim's result");
            assert_eq!(lookups, 1);

            let (result, _) = adopt(unconfirmed_consumed(), Ok(None)).await;
            match result {
                Err(InvitationError::Sdk(error)) => {
                    assert!(error.is_state_transition_result_unconfirmed(), "{error:?}")
                }
                other => panic!("expected the unconfirmed error, got {other:?}"),
            }
        }

        #[tokio::test]
        async fn should_report_a_claim_by_someone_else_first() {
            let theirs: BTreeMap<KeyID, IdentityPublicKey> = [(0, test_key(0, 9))].into();
            let (result, _) = adopt(
                Err(consumed(out_point())),
                Ok(Some(identity_with_keys(theirs))),
            )
            .await;
            assert!(matches!(
                result,
                Err(InvitationError::AlreadyClaimed {
                    after_broadcast: true,
                    ..
                })
            ));
        }

        /// An identity that shares our master key but not exactly the keys we
        /// submitted is not adopted, and no shared key makes it ours: it is
        /// reported as claimed.
        #[tokio::test]
        async fn should_report_an_identity_sharing_our_master_key_as_claimed() {
            let changed: BTreeMap<KeyID, IdentityPublicKey> =
                [(0, test_key(0, 1)), (1, test_key(1, 7))].into();
            let (result, _) = adopt(
                Err(consumed(out_point())),
                Ok(Some(identity_with_keys(changed))),
            )
            .await;
            assert!(matches!(
                result,
                Err(InvitationError::AlreadyClaimed {
                    after_broadcast: true,
                    ..
                })
            ));
        }

        /// A reclaim top-up consumes the outpoint without creating the
        /// identity: nothing to adopt.
        #[tokio::test]
        async fn should_report_the_rejection_when_no_identity_exists() {
            let (result, _) = adopt(Err(consumed(out_point())), Ok(None)).await;
            assert!(is_consumed(&result));
        }

        /// A failed lookup must not replace the rejection that explains the
        /// failure.
        #[tokio::test]
        async fn should_keep_the_rejection_when_the_lookup_fails() {
            let (result, _) = adopt(
                Err(consumed(out_point())),
                Err(Error::Generic("timeout".to_string())),
            )
            .await;
            assert!(is_consumed(&result));
        }

        /// A consumed report for another outpoint is not about this claim.
        #[tokio::test]
        async fn should_ignore_a_consumed_report_for_another_outpoint() {
            let other = OutPoint::new(Txid::from_byte_array([8u8; 32]), 1);
            let (result, lookups) = adopt(
                Err(consumed(other)),
                Ok(Some(identity_with_keys(our_keys()))),
            )
            .await;
            assert!(is_consumed(&result));
            assert_eq!(lookups, 0);
        }

        #[tokio::test]
        async fn should_pass_unrelated_errors_through_without_a_lookup() {
            let (result, lookups) = adopt(
                Err(InvitationError::Sdk(Error::Generic(
                    "unrelated".to_string(),
                ))),
                Ok(Some(identity_with_keys(our_keys()))),
            )
            .await;
            assert!(matches!(
                result,
                Err(InvitationError::Sdk(Error::Generic(_)))
            ));
            assert_eq!(lookups, 0);
        }

        /// An adopted claim was read, not waited for, and says so: it carries the read's
        /// metadata and no result of a wait. Refused outright, it was an earlier call's; refused
        /// after a submission of this call whose result is not known, it may be this call's own.
        /// A claim its submission confirmed keeps its wait's result, and nothing is read.
        #[tokio::test]
        async fn should_tell_an_adopted_claim_from_one_this_call_waited_for() {
            let read_at = ResponseMetadata {
                height: 7,
                ..Default::default()
            };
            let unconfirmed = |refusal: InvitationError| match refusal {
                InvitationError::Sdk(error) => InvitationError::Sdk(error.into_unconfirmed()),
                other => other,
            };
            for (refusal, own_submission_may_have_landed) in [
                (consumed(out_point()), false),
                (unconfirmed(consumed(out_point())), true),
            ] {
                let adopted =
                    adopt_already_landed_claim(Err(refusal), &out_point(), &our_keys(), || async {
                        Ok((Some(identity_with_keys(our_keys())), read_at.clone()))
                    })
                    .await
                    .expect("our landed claim is adopted");
                assert_eq!(
                    adopted,
                    InvitationClaimed::Adopted(AdoptedInvitationClaim {
                        identity: identity_with_keys(our_keys()),
                        metadata: read_at.clone(),
                        own_submission_may_have_landed,
                    })
                );
            }

            let waited_at = ResponseMetadata {
                height: 42,
                ..Default::default()
            };
            let waited =
                || TypedWaitResult::from_read(identity_with_keys(our_keys()), waited_at.clone());
            let confirmed =
                adopt_already_landed_claim(Ok(waited()), &out_point(), &our_keys(), || async {
                    panic!("a confirmed claim is not read")
                })
                .await
                .expect("a confirmed claim passes through");
            assert_eq!(confirmed, InvitationClaimed::Created(waited()));
        }
    }

    /// An islock that locks a DIFFERENT tx than the funding tx is rejected (the
    /// txid-binding guard), so a link can't pair a valid islock with a foreign tx.
    #[test]
    fn should_reject_an_islock_that_locks_another_tx() {
        let key = voucher();
        let tx = asset_lock_tx_paying_voucher_at(&key, 0);
        let txid = tx.txid().to_string();
        // A default islock carries a zeroed txid, which won't equal the funding tx.
        let mut islock_bytes = Vec::new();
        InstantLock::default()
            .consensus_encode(&mut islock_bytes)
            .unwrap();
        let inv = parsed(key, txid, Some(hex::encode(islock_bytes)));
        let err = assemble_asset_lock_proof(tx, true, 100, &inv).unwrap_err();
        assert!(format!("{err}").contains("does not lock the funding transaction"));
    }

    // --- fetch_funding_tx_with_retry: the claim propagation-retry seam ---

    mod fetch_retry {
        use std::collections::VecDeque;
        use std::sync::atomic::{AtomicU32, Ordering};
        use std::sync::{Arc, Mutex};

        use super::super::InvitationError;
        use super::super::{
            fetch_funding_tx_with_retry, reverse_txid_hex, CLAIM_FETCH_MAX_ATTEMPTS,
        };

        /// A canonical 64-hex txid whose byte-reversed form differs from it.
        fn canonical_txid() -> String {
            format!("{}{}", "11".repeat(31), "22")
        }

        /// Scripted fetch: pops the next result per call and records the txid
        /// each call asked for; plus a counter-only delay.
        #[allow(clippy::type_complexity)]
        fn harness(
            script: Vec<Result<Option<u32>, InvitationError>>,
        ) -> (
            Arc<Mutex<VecDeque<Result<Option<u32>, InvitationError>>>>,
            Arc<Mutex<Vec<String>>>,
            Arc<AtomicU32>,
        ) {
            (
                Arc::new(Mutex::new(script.into_iter().collect())),
                Arc::new(Mutex::new(Vec::new())),
                Arc::new(AtomicU32::new(0)),
            )
        }

        async fn run(
            script: Vec<Result<Option<u32>, InvitationError>>,
        ) -> (Result<u32, InvitationError>, Vec<String>, u32) {
            let canonical = canonical_txid();
            let (queue, calls, delays) = harness(script);
            let (queue_f, calls_f, delays_f) =
                (Arc::clone(&queue), Arc::clone(&calls), Arc::clone(&delays));
            let result = fetch_funding_tx_with_retry(
                &canonical,
                move |txid| {
                    let queue = Arc::clone(&queue_f);
                    let calls = Arc::clone(&calls_f);
                    async move {
                        calls.lock().expect("calls").push(txid);
                        queue
                            .lock()
                            .expect("script")
                            .pop_front()
                            .expect("script exhausted — the loop fetched more than scripted")
                    }
                },
                move || {
                    let delays = Arc::clone(&delays_f);
                    async move {
                        delays.fetch_add(1, Ordering::SeqCst);
                    }
                },
            )
            .await;
            let recorded = calls.lock().expect("calls").clone();
            (result, recorded, delays.load(Ordering::SeqCst))
        }

        /// A txid that is hex but not 32 bytes is an invalid link, not a
        /// propagation miss: it fails before any lookup.
        #[tokio::test]
        async fn should_reject_a_short_txid_instead_of_retrying() {
            let (queue, calls, delays) = harness(vec![]);
            let (queue_f, calls_f, delays_f) =
                (Arc::clone(&queue), Arc::clone(&calls), Arc::clone(&delays));
            let result = fetch_funding_tx_with_retry(
                "aa",
                move |txid| {
                    let queue = Arc::clone(&queue_f);
                    let calls = Arc::clone(&calls_f);
                    async move {
                        calls.lock().expect("calls").push(txid);
                        queue
                            .lock()
                            .expect("script")
                            .pop_front()
                            .expect("one lookup")
                    }
                },
                move || {
                    let delays = Arc::clone(&delays_f);
                    async move {
                        delays.fetch_add(1, Ordering::SeqCst);
                    }
                },
            )
            .await;
            assert!(matches!(result, Err(InvitationError::Invalid(_))));
            assert!(calls.lock().expect("calls").is_empty());
            assert_eq!(delays.load(Ordering::SeqCst), 0);
        }

        /// A first-call canonical hit returns immediately: one lookup, no
        /// reversed fallback, no delay.
        #[tokio::test]
        async fn should_return_a_canonical_hit_immediately() {
            let (result, calls, delays) = run(vec![Ok(Some(7))]).await;
            assert_eq!(result.expect("no error"), 7);
            assert_eq!(calls, vec![canonical_txid()]);
            assert_eq!(delays, 0);
        }

        /// A canonical miss falls back to the byte-reversed lookup WITHIN the
        /// same attempt (the legacy-iOS little-endian compatibility path) — no
        /// delay is spent on the byte-order fallback.
        #[tokio::test]
        async fn should_try_the_reversed_txid_in_the_same_attempt_without_a_delay() {
            let (result, calls, delays) = run(vec![Ok(None), Ok(Some(9))]).await;
            assert_eq!(result.expect("no error"), 9);
            assert_eq!(
                calls,
                vec![
                    canonical_txid(),
                    reverse_txid_hex(&canonical_txid()).expect("reversible")
                ]
            );
            assert_eq!(delays, 0);
        }

        /// A hit on a later attempt (propagation lag) succeeds after exactly
        /// one delay per fully-missed attempt.
        #[tokio::test]
        async fn should_wait_once_per_fully_missed_attempt_before_a_hit() {
            // Attempts 1 and 2 miss on both orders; attempt 3 hits canonically.
            let (result, calls, delays) =
                run(vec![Ok(None), Ok(None), Ok(None), Ok(None), Ok(Some(3))]).await;
            assert_eq!(result.expect("no error"), 3);
            assert_eq!(calls.len(), 5);
            assert_eq!(delays, 2);
        }

        /// Exhausting every attempt is the retry-later signal (the tx may not
        /// have reached the node yet), not an invalid link, after 2 lookups per
        /// attempt, with NO delay after the final attempt.
        #[tokio::test]
        async fn should_ask_to_retry_later_after_every_attempt_misses() {
            let script = (0..CLAIM_FETCH_MAX_ATTEMPTS * 2)
                .map(|_| Ok(None))
                .collect();
            let (result, calls, delays) = run(script).await;
            assert!(
                matches!(
                    result,
                    Err(InvitationError::NotChainLocked {
                        after_broadcast: false,
                        ..
                    })
                ),
                "a funding tx that never appears must be a retry-later signal, got {result:?}"
            );
            assert_eq!(calls.len(), (CLAIM_FETCH_MAX_ATTEMPTS * 2) as usize);
            assert_eq!(delays, CLAIM_FETCH_MAX_ATTEMPTS - 1);
        }

        /// A transport error is NOT masked as a miss: it propagates
        /// immediately, with no further lookups and no extra delay.
        #[tokio::test]
        async fn should_propagate_a_transport_error_immediately() {
            // Attempt 1 misses both orders (1 delay); attempt 2's canonical
            // lookup errors.
            let (result, calls, delays) = run(vec![
                Ok(None),
                Ok(None),
                Err(InvitationError::Invalid(
                    "simulated transport failure".to_string(),
                )),
            ])
            .await;
            assert!(
                matches!(result, Err(InvitationError::Invalid(_))),
                "transport error must propagate, got {result:?}"
            );
            assert_eq!(calls.len(), 3, "no lookup may follow the error");
            assert_eq!(delays, 1);
        }
    }

    // --- submit_claim_with_chain_lock_fallback: the claim submission seam ---

    mod claim_submission {
        use std::collections::VecDeque;
        use std::sync::{Arc, Mutex};

        use super::super::submit_claim_with_chain_lock_fallback;
        use super::super::{Error, InvitationError};
        use super::{asset_lock_tx_paying_voucher_at, voucher};
        use dpp::consensus::basic::identity::{
            IdentityAssetLockTransactionTooManyInputsError,
            InvalidInstantAssetLockProofSignatureError,
        };
        use dpp::consensus::basic::state_transition::StateTransitionMaxSizeExceededError;
        use dpp::consensus::ConsensusError;
        use dpp::dashcore::{InstantLock, TxIn};
        use dpp::identity::state_transition::asset_lock_proof::chain::ChainAssetLockProof;
        use dpp::identity::state_transition::asset_lock_proof::InstantAssetLockProof;
        use dpp::prelude::AssetLockProof;

        /// One of the rejections the seam recovers from (the others are a size
        /// refusal and an input cap refusal): Platform's stale-islock consensus error, in the
        /// `Protocol(ConsensusError)` shape `is_instant_lock_proof_invalid`
        /// matches.
        fn stale_islock_rejection() -> Error {
            Error::Protocol(dpp::ProtocolError::ConsensusError(Box::new(
                InvalidInstantAssetLockProofSignatureError::new().into(),
            )))
        }

        /// The SDK's pre-broadcast refusal of a transition one byte over
        /// `max_state_transition_size`: the IS primary's proof is far larger
        /// than a ChainLock proof, so the ChainLock fallback fits.
        fn oversized_rejection() -> Error {
            ConsensusError::from(StateTransitionMaxSizeExceededError::new(20_481, 20_480)).into()
        }

        /// Platform's refusal of a funding transaction with one input more than
        /// the asset lock input cap (consensus 10534).
        fn too_many_inputs_rejection() -> Error {
            ConsensusError::from(IdentityAssetLockTransactionTooManyInputsError::new(
                101, 100,
            ))
            .into()
        }

        /// An InstantSend primary over a funding tx with one input more than the
        /// asset lock input cap.
        fn instant_primary_over_the_input_cap() -> AssetLockProof {
            let mut transaction = asset_lock_tx_paying_voucher_at(&voucher(), 0);
            transaction.input = vec![TxIn::default(); 101];
            AssetLockProof::Instant(InstantAssetLockProof::new(
                InstantLock::default(),
                transaction,
                0,
            ))
        }

        /// Any error the seam must NOT treat as an unusable IS proof.
        fn unrelated_sdk_error() -> Error {
            Error::Config("simulated unrelated rejection".to_string())
        }

        /// An InstantSend primary — the variant is what the assertions key on,
        /// so a scripted submission log reads as primary-vs-fallback directly.
        fn instant_primary() -> AssetLockProof {
            AssetLockProof::Instant(InstantAssetLockProof::new(
                InstantLock::default(),
                asset_lock_tx_paying_voucher_at(&voucher(), 0),
                0,
            ))
        }

        fn chain_fallback_proof() -> AssetLockProof {
            AssetLockProof::Chain(ChainAssetLockProof::new(100, [0u8; 36]))
        }

        /// Drive the seam with a scripted submit: each call records the proof
        /// it was handed and pops the next scripted result.
        async fn run(
            chain_fallback: Option<AssetLockProof>,
            script: Vec<Result<u32, Error>>,
        ) -> (Result<u32, InvitationError>, Vec<AssetLockProof>) {
            run_with_primary(instant_primary(), chain_fallback, script).await
        }

        /// [`run`] with `primary` in place of the one-input InstantSend primary.
        async fn run_with_primary(
            primary: AssetLockProof,
            chain_fallback: Option<AssetLockProof>,
            script: Vec<Result<u32, Error>>,
        ) -> (Result<u32, InvitationError>, Vec<AssetLockProof>) {
            let queue: Arc<Mutex<VecDeque<Result<u32, Error>>>> =
                Arc::new(Mutex::new(script.into_iter().collect()));
            let submitted: Arc<Mutex<Vec<AssetLockProof>>> = Arc::new(Mutex::new(Vec::new()));
            let (queue_f, submitted_f) = (Arc::clone(&queue), Arc::clone(&submitted));
            let result =
                submit_claim_with_chain_lock_fallback(primary, chain_fallback, move |proof| {
                    let queue = Arc::clone(&queue_f);
                    let submitted = Arc::clone(&submitted_f);
                    async move {
                        submitted.lock().expect("submitted").push(proof);
                        queue
                            .lock()
                            .expect("script")
                            .pop_front()
                            .expect("script exhausted — the seam submitted more than scripted")
                    }
                })
                .await;
            let recorded = submitted.lock().expect("submitted").clone();
            (result, recorded)
        }

        /// A successful primary submission returns immediately: one submission,
        /// and the ChainLock fallback is never touched even though it exists.
        #[tokio::test]
        async fn should_not_submit_the_fallback_when_the_primary_succeeds() {
            let (result, submitted) = run(Some(chain_fallback_proof()), vec![Ok(7)]).await;
            assert_eq!(result.expect("primary success"), 7);
            assert_eq!(submitted.len(), 1, "exactly one submission");
            assert!(
                matches!(submitted[0], AssetLockProof::Instant(_)),
                "the IS primary must be what was submitted"
            );
        }

        /// A stale-islock rejection of the primary resubmits the ChainLock
        /// fallback over the same outpoint, and the fallback's success is the
        /// claim's success.
        #[tokio::test]
        async fn should_resubmit_the_chain_fallback_after_a_stale_islock() {
            let (result, submitted) = run(
                Some(chain_fallback_proof()),
                vec![Err(stale_islock_rejection()), Ok(9)],
            )
            .await;
            assert_eq!(result.expect("fallback success"), 9);
            assert_eq!(submitted.len(), 2, "primary then fallback");
            assert!(
                matches!(submitted[0], AssetLockProof::Instant(_)),
                "the IS primary must be tried first"
            );
            assert!(
                matches!(submitted[1], AssetLockProof::Chain(_)),
                "the resubmission must carry the ChainLock fallback"
            );
        }

        /// The primary may have been sent before the fallback, so a fallback
        /// that fails, even locally before its own broadcast, leaves the claim
        /// unconfirmed rather than never sent.
        #[tokio::test]
        async fn should_keep_the_claim_unconfirmed_when_the_fallback_fails() {
            let (result, submitted) = run(
                Some(chain_fallback_proof()),
                vec![
                    Err(stale_islock_rejection()),
                    Err(Error::Generic("signer key unavailable".to_string())),
                ],
            )
            .await;
            assert_eq!(submitted.len(), 2, "primary then fallback");
            match result {
                Err(InvitationError::Sdk(error)) => {
                    assert!(error.is_state_transition_result_unconfirmed(), "{error:?}")
                }
                other => panic!("expected an unconfirmed SDK error, got {other:?}"),
            }
        }

        /// An InstantSend proof over a funding tx with many inputs makes the
        /// claim too large to submit; the ChainLock fallback over the same
        /// outpoint is submitted instead.
        #[tokio::test]
        async fn should_resubmit_the_chain_fallback_when_the_islock_proof_is_too_large() {
            let (result, submitted) = run(
                Some(chain_fallback_proof()),
                vec![Err(oversized_rejection()), Ok(9)],
            )
            .await;
            assert_eq!(result.expect("fallback success"), 9);
            assert_eq!(submitted.len(), 2, "primary then fallback");
            assert!(
                matches!(submitted[1], AssetLockProof::Chain(_)),
                "the resubmission must carry the ChainLock fallback"
            );
        }

        /// An oversized IS primary with no fallback (funding tx not yet
        /// chain-locked) is after the broadcast: the size verdict reads the
        /// same from `checked_broadcast_request` and from an endpoint's gRPC
        /// consensus metadata (`From<DapiClientError>` decodes both to this
        /// `Protocol(ConsensusError)`), so the claim may have been sent.
        #[tokio::test]
        async fn should_surface_the_retry_signal_for_a_too_large_islock_proof_without_fallback() {
            let (result, submitted) = run(None, vec![Err(oversized_rejection())]).await;

            match result {
                Err(InvitationError::NotChainLocked {
                    message,
                    after_broadcast: true,
                }) => {
                    assert!(
                        message.contains("too large"),
                        "unexpected message: {message}"
                    );
                    assert!(
                        message.contains("may have been sent") && !message.contains("retry"),
                        "an after-broadcast refusal must send the caller to check the claim, \
                         not to retry: {message}"
                    );
                }
                other => panic!("expected the not-chain-locked retry signal, got {other:?}"),
            }
            assert_eq!(
                submitted.len(),
                1,
                "no second submission without a fallback"
            );
        }

        /// From protocol 15 the input cap holds only the transaction an islock
        /// proof embeds: a claim refused for its funding transaction's inputs
        /// is submitted again with the ChainLock fallback over the same outpoint.
        #[tokio::test]
        async fn should_resubmit_the_chain_fallback_when_the_islock_proofs_transaction_is_over_the_input_cap(
        ) {
            let (result, submitted) = run_with_primary(
                instant_primary_over_the_input_cap(),
                Some(chain_fallback_proof()),
                vec![Err(too_many_inputs_rejection()), Ok(9)],
            )
            .await;
            assert_eq!(result.expect("fallback success"), 9);
            assert_eq!(submitted.len(), 2, "primary then fallback");
            assert!(
                matches!(submitted[1], AssetLockProof::Chain(_)),
                "the resubmission must carry the ChainLock fallback"
            );
        }

        /// Without a fallback (funding tx not yet chain-locked) the retry signal
        /// names the input cap, not the transition's size.
        #[tokio::test]
        async fn should_surface_the_retry_signal_for_an_islock_proof_over_the_input_cap_without_fallback(
        ) {
            let (result, submitted) = run_with_primary(
                instant_primary_over_the_input_cap(),
                None,
                vec![Err(too_many_inputs_rejection())],
            )
            .await;

            match result {
                Err(InvitationError::NotChainLocked {
                    message,
                    after_broadcast: true,
                }) => {
                    assert!(
                        message.contains("more inputs"),
                        "unexpected message: {message}"
                    );
                }
                other => panic!("expected the not-chain-locked retry signal, got {other:?}"),
            }
            assert_eq!(
                submitted.len(),
                1,
                "no second submission without a fallback"
            );
        }

        /// A 10534 for an islock primary whose own transaction is within the cap
        /// is not about that proof: it propagates after one submission even
        /// though a ChainLock fallback exists.
        #[tokio::test]
        async fn should_not_resubmit_a_too_many_inputs_refusal_of_an_islock_proof_within_the_cap() {
            let (result, submitted) = run(
                Some(chain_fallback_proof()),
                vec![Err(too_many_inputs_rejection())],
            )
            .await;
            assert!(
                matches!(result, Err(InvitationError::Sdk(_))),
                "expected the refusal to propagate, got {result:?}"
            );
            assert_eq!(submitted.len(), 1, "no fallback for an unrelated refusal");
        }

        /// A claim too large by more than the IS proof can give back would be
        /// too large with the ChainLock proof as well: the error propagates
        /// after one submission.
        #[tokio::test]
        async fn should_not_resubmit_when_the_chain_fallback_would_still_be_too_large() {
            let too_large_for_any_proof: Error =
                ConsensusError::from(StateTransitionMaxSizeExceededError::new(1_000_000, 20_480))
                    .into();

            let (result, submitted) = run(
                Some(chain_fallback_proof()),
                vec![Err(too_large_for_any_proof)],
            )
            .await;

            assert!(
                matches!(result, Err(InvitationError::Sdk(_))),
                "the size error must propagate as Sdk, got {result:?}"
            );
            assert_eq!(submitted.len(), 1, "the fallback must not be submitted");
        }

        /// A stale-islock rejection with NO fallback (funding tx not yet
        /// chain-locked) surfaces `InvitationError::NotChainLocked` — the clear retry
        /// signal — after exactly one submission.
        #[tokio::test]
        async fn should_ask_to_retry_when_a_stale_islock_has_no_chain_fallback() {
            let (result, submitted) = run(None, vec![Err(stale_islock_rejection())]).await;
            assert!(
                matches!(
                    result,
                    Err(InvitationError::NotChainLocked {
                        after_broadcast: true,
                        ..
                    })
                ),
                "expected the not-chain-locked retry signal, got {result:?}"
            );
            assert_eq!(
                submitted.len(),
                1,
                "no second submission is possible without a fallback"
            );
        }

        /// An unrelated SDK error propagates unchanged after one submission:
        /// the fallback exists but must NOT be tried for it.
        #[tokio::test]
        async fn should_propagate_an_unrelated_error_without_a_second_submission() {
            let (result, submitted) = run(
                Some(chain_fallback_proof()),
                vec![Err(unrelated_sdk_error())],
            )
            .await;
            assert!(
                matches!(result, Err(InvitationError::Sdk(_))),
                "the unrelated error must propagate as Sdk, got {result:?}"
            );
            assert_eq!(
                submitted.len(),
                1,
                "an unrelated error must not trigger the fallback"
            );
        }

        /// The recovery is attempted exactly once: a fallback rejection — even
        /// one wearing the stale-islock shape again — propagates rather than
        /// looping.
        #[tokio::test]
        async fn should_not_recover_a_rejected_fallback_again() {
            let (result, submitted) = run(
                Some(chain_fallback_proof()),
                vec![Err(stale_islock_rejection()), Err(stale_islock_rejection())],
            )
            .await;
            assert!(
                matches!(result, Err(InvitationError::Sdk(_))),
                "the fallback's own rejection must propagate as Sdk, got {result:?}"
            );
            assert_eq!(submitted.len(), 2, "no third submission may follow");
        }
    }

    /// `Sdk::claim_invitation` against a mock SDK: the funding transaction
    /// comes from Core, the preflight looks up the invitation's id and every
    /// submitted key hash, and a refusal ends the claim before anything is
    /// signed. The mock answers no broadcast and the signer signs nothing, so
    /// a claim that reached the submission would fail with another error.
    #[cfg(feature = "mocks")]
    mod claim_through_the_sdk {
        use super::super::{claim_key_hashes, identity_id_for_out_point, Error, InvitationError};
        use super::{asset_lock_tx_paying_voucher_at, identity_with_keys, parsed, voucher};
        use crate::platform::types::identity::PublicKeyHash;
        use crate::SdkBuilder;
        use dapi_grpc::core::v0::{GetTransactionRequest, GetTransactionResponse};
        use dapi_grpc::platform::v0::ResponseMetadata;
        use dpp::address_funds::AddressWitness;
        use dpp::dashcore::consensus::Encodable;
        use dpp::dashcore::{Network, OutPoint};
        use dpp::identity::accessors::IdentitySettersV0;
        use dpp::identity::identity_public_key::v0::IdentityPublicKeyV0;
        use dpp::identity::signer::Signer;
        use dpp::identity::{Identity, IdentityPublicKey, KeyID, KeyType, Purpose, SecurityLevel};
        use dpp::platform_value::BinaryData;
        use dpp::prelude::Identifier;
        use dpp::version::PlatformVersion;
        use dpp::ProtocolError;
        use secp256k1::{PublicKey, SecretKey};
        use std::collections::BTreeMap;

        #[derive(Debug)]
        struct UnusedSigner;

        #[async_trait::async_trait]
        impl Signer<IdentityPublicKey> for UnusedSigner {
            async fn sign(
                &self,
                _key: &IdentityPublicKey,
                _data: &[u8],
            ) -> Result<BinaryData, ProtocolError> {
                Err(ProtocolError::Generic(
                    "not signing in this test".to_string(),
                ))
            }

            async fn sign_create_witness(
                &self,
                _key: &IdentityPublicKey,
                _data: &[u8],
            ) -> Result<AddressWitness, ProtocolError> {
                Err(ProtocolError::Generic(
                    "not signing in this test".to_string(),
                ))
            }

            fn can_sign_with(&self, _key: &IdentityPublicKey) -> bool {
                true
            }
        }

        /// The last protocol version that lets a new identity register every
        /// classical key type. (Protocol version 16 still takes the secp256k1
        /// keys these tests claim with, and refuses the other classical
        /// types.)
        const LAST_VERSION_ADMITTING_CLASSICAL_KEYS: u32 = 15;

        /// Two keys with real secp256k1 points, which Platform hashes for
        /// its unique-key index: the master key and one more.
        fn claim_keys() -> BTreeMap<KeyID, IdentityPublicKey> {
            [0x31u8, 0x32]
                .into_iter()
                .zip(0..)
                .map(|(byte, id)| {
                    let secret = SecretKey::from_secret_bytes([byte; 32]).expect("valid scalar");
                    let key = IdentityPublicKey::V0(IdentityPublicKeyV0 {
                        id,
                        purpose: Purpose::AUTHENTICATION,
                        security_level: if id == 0 {
                            SecurityLevel::MASTER
                        } else {
                            SecurityLevel::HIGH
                        },
                        contract_bounds: None,
                        key_type: KeyType::ECDSA_SECP256K1,
                        read_only: false,
                        data: BinaryData::new(
                            PublicKey::from_secret_key(&secret).serialize().to_vec(),
                        ),
                        disabled_at: None,
                    });
                    (id, key)
                })
                .collect()
        }

        fn identity_at(id: Identifier) -> Identity {
            let mut identity = identity_with_keys(claim_keys());
            identity.set_id(id);
            identity
        }

        /// Claim a chain-locked invitation with `claim_keys()`. `by_id` answers
        /// the lookup of the invitation's identity and `by_hash` the lookup of
        /// each submitted key hash; it gets the invitation's id.
        async fn claim(
            by_id: impl FnOnce(Identifier) -> Option<Identity>,
            by_hash: impl Fn([u8; 20], Identifier) -> Option<Identity>,
        ) -> (Result<Identity, InvitationError>, Identifier) {
            claim_with_keys(claim_keys(), by_id, by_hash).await
        }

        /// [`claim`] with the given keys, by an SDK and on a network at
        /// protocol version 15, the last that admits the secp256k1 keys these
        /// tests claim with. From 16 a claim carries post-quantum keys, which
        /// wallets do not derive yet.
        async fn claim_with_keys(
            keys: BTreeMap<KeyID, IdentityPublicKey>,
            by_id: impl FnOnce(Identifier) -> Option<Identity>,
            by_hash: impl Fn([u8; 20], Identifier) -> Option<Identity>,
        ) -> (Result<Identity, InvitationError>, Identifier) {
            claim_on(
                Some(
                    PlatformVersion::get(LAST_VERSION_ADMITTING_CLASSICAL_KEYS)
                        .expect("protocol version 15"),
                ),
                Some(LAST_VERSION_ADMITTING_CLASSICAL_KEYS),
                keys,
                by_id,
                by_hash,
            )
            .await
        }

        /// [`claim_with_keys`] with an SDK pinned to `pinned` (else unpinned),
        /// on a network whose verified answers are signed at `network` (else
        /// none was verified). The mock answers without proofs, so the
        /// network's version is recorded as a verified answer would record it.
        async fn claim_on(
            pinned: Option<&'static PlatformVersion>,
            network: Option<u32>,
            keys: BTreeMap<KeyID, IdentityPublicKey>,
            by_id: impl FnOnce(Identifier) -> Option<Identity>,
            by_hash: impl Fn([u8; 20], Identifier) -> Option<Identity>,
        ) -> (Result<Identity, InvitationError>, Identifier) {
            let key = voucher();
            let tx = asset_lock_tx_paying_voucher_at(&key, 0);
            let txid = tx.txid().to_string();
            let invitation_id = identity_id_for_out_point(OutPoint::new(tx.txid(), 0));
            let mut raw = Vec::new();
            tx.consensus_encode(&mut raw)
                .expect("encode the funding tx");

            let mut builder = SdkBuilder::new_mock().with_network(Network::Testnet);
            if let Some(version) = pinned {
                builder = builder.with_version(version);
            }
            let mut sdk = builder.build().expect("mock sdk");
            if let Some(protocol_version) = network {
                let metadata = ResponseMetadata {
                    protocol_version,
                    height: 1,
                    time_ms: chrono::Utc::now().timestamp_millis() as u64,
                    ..Default::default()
                };
                sdk.accept_verified_metadata("test", &metadata, None)
                    .expect("fresh metadata");
            }
            sdk.mock()
                .expect_request(
                    &GetTransactionRequest { id: txid.clone() },
                    GetTransactionResponse {
                        transaction: raw,
                        height: 100,
                        is_chain_locked: true,
                        ..Default::default()
                    },
                )
                .await
                .expect("expect the funding tx");
            sdk.mock()
                .expect_fetch(invitation_id, by_id(invitation_id))
                .await
                .expect("expect the lookup by id");
            for hash in claim_key_hashes(&keys).expect("key hashes") {
                sdk.mock()
                    .expect_fetch(PublicKeyHash(hash), by_hash(hash, invitation_id))
                    .await
                    .expect("expect the lookup by key hash");
            }

            let result = sdk
                .claim_invitation(parsed(key, txid, None), keys, &UnusedSigner, None)
                .await;
            (result, invitation_id)
        }

        #[tokio::test]
        async fn should_stop_the_claim_at_an_identity_found_by_id() {
            let (result, invitation_id) = claim(|id| Some(identity_at(id)), |_, _| None).await;
            assert!(
                matches!(
                    result,
                    Err(InvitationError::AlreadyClaimed { identity_id, after_broadcast: false })
                        if identity_id == invitation_id
                ),
                "got {result:?}"
            );
        }

        /// The lookup of the last submitted key, not only the master key,
        /// decides: another identity holding it stops the claim.
        #[tokio::test]
        async fn should_stop_the_claim_at_a_taken_key_found_by_its_hash() {
            let foreign = Identifier::new([9; 32]);
            let last_hash = *claim_key_hashes(&claim_keys())
                .expect("key hashes")
                .last()
                .expect("a key hash");
            let (result, _) = claim(
                |_| None,
                |hash, _| (hash == last_hash).then(|| identity_at(foreign)),
            )
            .await;
            assert!(
                matches!(
                    result,
                    Err(InvitationError::KeysAlreadyRegistered { identity_id: Some(id), rejection: None })
                        if id == foreign
                ),
                "got {result:?}"
            );
        }

        /// Keys Platform's structural validation refuses (two with the same
        /// data) pass the preflight lookups but stop before anything is signed.
        #[tokio::test]
        async fn should_refuse_structurally_invalid_keys_before_signing() {
            use dpp::identity::identity_public_key::accessors::v0::{
                IdentityPublicKeyGettersV0, IdentityPublicKeySettersV0,
            };

            let mut keys = claim_keys();
            let master_data = keys[&0].data().clone();
            keys.get_mut(&1).expect("key 1").set_data(master_data);
            let (result, _) = claim_with_keys(keys, |_| None, |_, _| None).await;
            assert!(
                matches!(&result, Err(InvitationError::Invalid(message))
                    if message.starts_with("Platform would refuse these identity keys")),
                "got {result:?}"
            );
        }

        /// A master key with a budget passes protocol version 13's structural
        /// validation and is refused by the latest. An SDK pinned to 13 on a
        /// network that signed its answers at the latest still refuses it
        /// before signing; on a network at 13 the key's version 1 format,
        /// which 13 cannot decode, refuses it before signing instead.
        #[tokio::test]
        async fn should_judge_keys_by_the_networks_version_on_a_pinned_sdk() {
            use dpp::identity::identity_public_key::v1::IdentityPublicKeyV1;

            let mut keys = claim_keys();
            let IdentityPublicKey::V0(master) = keys[&0].clone() else {
                panic!("claim_keys() builds V0 keys");
            };
            keys.insert(
                0,
                IdentityPublicKey::V1(IdentityPublicKeyV1::from_v0_with_limits(
                    master,
                    Some(1_000),
                    None,
                )),
            );
            let v13 = PlatformVersion::get(13).expect("v13");
            let latest = PlatformVersion::latest().protocol_version;

            let (result, _) =
                claim_on(Some(v13), Some(latest), keys.clone(), |_| None, |_, _| None).await;
            assert!(
                matches!(&result, Err(InvitationError::Invalid(message))
                    if message.starts_with("Platform would refuse these identity keys")),
                "got {result:?}"
            );

            let (result, _) = claim_on(Some(v13), Some(13), keys, |_| None, |_, _| None).await;
            assert!(
                matches!(&result, Err(InvitationError::Invalid(message))
                    if message.starts_with("the network runs protocol version 13, but these identity keys need protocol version 14")),
                "got {result:?}"
            );
        }

        /// On a network at protocol version 13 a claim of version 0 keys goes
        /// on to the signer, and one carrying a version 1 key, even without a
        /// budget or an expiry, is refused before signing: 13 cannot decode
        /// an identity create with that key format.
        #[tokio::test]
        async fn should_refuse_a_key_format_the_networks_version_cannot_decode() {
            use dpp::identity::identity_public_key::v1::IdentityPublicKeyV1;

            let v13 = PlatformVersion::get(13).expect("v13");

            let (result, _) =
                claim_on(Some(v13), Some(13), claim_keys(), |_| None, |_, _| None).await;
            assert!(
                matches!(
                    &result,
                    Err(InvitationError::Sdk(Error::Protocol(ProtocolError::Generic(message))))
                        if message == "not signing in this test"
                ),
                "got {result:?}"
            );

            let mut keys = claim_keys();
            let IdentityPublicKey::V0(master) = keys[&0].clone() else {
                panic!("claim_keys() builds V0 keys");
            };
            keys.insert(
                0,
                IdentityPublicKey::V1(IdentityPublicKeyV1::from_v0_with_limits(master, None, None)),
            );
            let (result, _) =
                claim_on(Some(v13), Some(13), keys.clone(), |_| None, |_, _| None).await;
            assert!(
                matches!(&result, Err(InvitationError::Invalid(message))
                    if message.starts_with("the network runs protocol version 13, but these identity keys need protocol version 14")),
                "got {result:?}"
            );

            // The same keys reach the signer on a network at protocol version
            // 15, the last that admits secp256k1 keys without an expiry.
            let version_15 = PlatformVersion::get(LAST_VERSION_ADMITTING_CLASSICAL_KEYS)
                .expect("protocol version 15");
            let (result, _) = claim_on(
                Some(version_15),
                Some(version_15.protocol_version),
                keys,
                |_| None,
                |_, _| None,
            )
            .await;
            assert!(
                matches!(
                    &result,
                    Err(InvitationError::Sdk(Error::Protocol(ProtocolError::Generic(message))))
                        if message == "not signing in this test"
                ),
                "got {result:?}"
            );
        }

        /// An SDK pinned to protocol version 13 builds the claim with 13's
        /// rules even on a newer network: version 0 keys go on to the signer,
        /// and a version 1 key without a budget or an expiry, which 13 cannot
        /// carry, is refused before signing.
        #[tokio::test]
        async fn should_refuse_a_key_format_the_pinned_sdk_version_cannot_build() {
            use dpp::identity::identity_public_key::v1::IdentityPublicKeyV1;

            let v13 = PlatformVersion::get(13).expect("v13");
            // A newer network: 15, the last that admits these secp256k1 keys.
            let newer = LAST_VERSION_ADMITTING_CLASSICAL_KEYS;

            let (result, _) =
                claim_on(Some(v13), Some(newer), claim_keys(), |_| None, |_, _| None).await;
            assert!(
                matches!(
                    &result,
                    Err(InvitationError::Sdk(Error::Protocol(ProtocolError::Generic(message))))
                        if message == "not signing in this test"
                ),
                "got {result:?}"
            );

            let mut keys = claim_keys();
            let IdentityPublicKey::V0(master) = keys[&0].clone() else {
                panic!("claim_keys() builds V0 keys");
            };
            keys.insert(
                0,
                IdentityPublicKey::V1(IdentityPublicKeyV1::from_v0_with_limits(master, None, None)),
            );
            let (result, _) = claim_on(Some(v13), Some(newer), keys, |_| None, |_, _| None).await;
            assert!(
                matches!(&result, Err(InvitationError::Invalid(message))
                    if message.starts_with("this SDK builds with protocol version 13, but these identity keys need protocol version 14")),
                "got {result:?}"
            );
        }

        /// Without a verified answer the network's protocol version is not
        /// known, so the keys cannot be checked and nothing is signed.
        #[tokio::test]
        async fn should_refuse_when_the_networks_version_was_not_verified() {
            let (result, _) = claim_on(None, None, claim_keys(), |_| None, |_, _| None).await;
            assert!(
                matches!(&result, Err(InvitationError::Invalid(message))
                    if message.contains("protocol version was not verified")),
                "got {result:?}"
            );
        }

        /// An SDK built at the latest protocol version claims on a network that
        /// still runs protocol version 15 with the keys that network takes:
        /// secp256k1 keys reach the signer, judged by 15's rules, though the
        /// SDK's own version would refuse them.
        #[tokio::test]
        async fn should_judge_keys_by_the_networks_older_version_on_a_newer_sdk() {
            let latest = PlatformVersion::latest();
            let (result, _) = claim_on(
                Some(latest),
                Some(LAST_VERSION_ADMITTING_CLASSICAL_KEYS),
                claim_keys(),
                |_| None,
                |_, _| None,
            )
            .await;
            assert!(
                matches!(
                    &result,
                    Err(InvitationError::Sdk(Error::Protocol(ProtocolError::Generic(message))))
                        if message == "not signing in this test"
                ),
                "got {result:?}"
            );
        }

        /// From protocol version 16 a new identity cannot register an
        /// ECDSA_HASH160 key, so a claim carrying one is refused before
        /// anything is signed, by the same structure check Platform runs.
        #[tokio::test]
        async fn should_refuse_a_hash160_key_on_a_network_at_the_latest_version() {
            let latest = PlatformVersion::latest();
            let mut keys = claim_keys();
            keys.insert(
                1,
                IdentityPublicKey::V0(IdentityPublicKeyV0 {
                    id: 1,
                    purpose: Purpose::AUTHENTICATION,
                    security_level: SecurityLevel::HIGH,
                    contract_bounds: None,
                    key_type: KeyType::ECDSA_HASH160,
                    read_only: false,
                    data: BinaryData::new(vec![0x32; 20]),
                    disabled_at: None,
                }),
            );
            let (result, _) = claim_on(
                Some(latest),
                Some(latest.protocol_version),
                keys,
                |_| None,
                |_, _| None,
            )
            .await;
            assert!(
                matches!(&result, Err(InvitationError::Invalid(message))
                    if message.starts_with("Platform would refuse these identity keys")),
                "got {result:?}"
            );
        }

        /// Protocol version 16 still takes secp256k1 keys, a MASTER key
        /// included, so a claim whose keys are all secp256k1 passes the key
        /// check there and goes on to the submission.
        #[tokio::test]
        async fn should_take_secp256k1_keys_on_a_network_at_the_latest_version() {
            let latest = PlatformVersion::latest();
            let (result, _) = claim_on(
                Some(latest),
                Some(latest.protocol_version),
                claim_keys(),
                |_| None,
                |_, _| None,
            )
            .await;
            assert!(
                matches!(
                    &result,
                    Err(InvitationError::Sdk(Error::Protocol(ProtocolError::Generic(message))))
                        if message == "not signing in this test"
                ),
                "got {result:?}"
            );
        }

        /// With nothing registered the claim goes on to the submission and
        /// fails only at the signer: the mock answers the lookups the two
        /// tests above stopped at.
        #[tokio::test]
        async fn should_reach_the_submission_when_nothing_is_registered() {
            let (result, _) = claim(|_| None, |_, _| None).await;
            assert!(
                matches!(
                    &result,
                    Err(InvitationError::Sdk(Error::Protocol(ProtocolError::Generic(message))))
                        if message == "not signing in this test"
                ),
                "got {result:?}"
            );
        }

        /// The claim as its two halves: [`Sdk::prepare_invitation_claim`] signs and sends
        /// nothing, and the submission of what it signed
        /// ([`PreparedInvitationClaim::send_with`], with the network steps scripted) sends those
        /// bytes. The mock SDK answers the funding transaction and the lookups only, so a
        /// broadcast would find no expectation.
        mod prepare_then_send {
            use super::super::super::{ParsedInvitation, PreparedInvitationClaim};
            use super::*;
            use crate::platform::dashpay::InvitationClaimed;
            use crate::platform::transition::broadcast::TypedWaitResult;
            use crate::platform::transition::broadcast_request::{
                decode_submission, BroadcastRequestForStateTransition,
            };
            use crate::platform::transition::put_settings::PutSettings;
            use crate::sdk::put_test_support::{broadcast_count, CountingSigner};
            use crate::Sdk;
            use dpp::consensus::basic::identity::{
                InvalidAssetLockProofCoreChainHeightError,
                InvalidInstantAssetLockProofSignatureError,
            };
            use dpp::consensus::ConsensusError;
            use dpp::dashcore::InstantLock;
            use dpp::identity::accessors::IdentityGettersV0;
            use dpp::identity::state_transition::AssetLockProved;
            use dpp::prelude::AssetLockProof;
            use dpp::serialization::PlatformSerializable;
            use dpp::state_transition::split_form::RawStateTransition;
            use dpp::state_transition::StateTransition;
            use std::collections::VecDeque;
            use std::sync::atomic::Ordering;
            use std::sync::Mutex;

            /// What the invitation's link and its funding transaction are like.
            #[derive(Clone, Copy)]
            struct Funding {
                islock: bool,
                chain_locked: bool,
            }

            const ISLOCK_AND_CHAIN_LOCKED: Funding = Funding {
                islock: true,
                chain_locked: true,
            };
            const CHAIN_LOCKED_ONLY: Funding = Funding {
                islock: false,
                chain_locked: true,
            };

            /// A mock SDK at protocol version 15 that answers the funding transaction of an
            /// invitation and the claim's lookups, with the invitation and its id.
            async fn sdk_answering(
                funding: Funding,
                by_id: impl FnOnce(Identifier) -> Option<Identity>,
                by_hash: impl Fn([u8; 20]) -> Option<Identity>,
            ) -> (Sdk, ParsedInvitation, Identifier) {
                let key = voucher();
                let tx = asset_lock_tx_paying_voucher_at(&key, 0);
                let txid = tx.txid().to_string();
                let invitation_id = identity_id_for_out_point(OutPoint::new(tx.txid(), 0));
                let mut raw = Vec::new();
                tx.consensus_encode(&mut raw)
                    .expect("encode the funding tx");
                let islock_hex = funding.islock.then(|| {
                    let islock = InstantLock {
                        txid: tx.txid(),
                        ..Default::default()
                    };
                    let mut bytes = Vec::new();
                    islock
                        .consensus_encode(&mut bytes)
                        .expect("encode the islock");
                    hex::encode(bytes)
                });

                let mut sdk = SdkBuilder::new_mock()
                    .with_network(Network::Testnet)
                    .with_version(
                        PlatformVersion::get(LAST_VERSION_ADMITTING_CLASSICAL_KEYS)
                            .expect("protocol version 15"),
                    )
                    .build()
                    .expect("mock sdk");
                let metadata = ResponseMetadata {
                    protocol_version: LAST_VERSION_ADMITTING_CLASSICAL_KEYS,
                    height: 1,
                    time_ms: chrono::Utc::now().timestamp_millis() as u64,
                    ..Default::default()
                };
                sdk.accept_verified_metadata("test", &metadata, None)
                    .expect("fresh metadata");
                sdk.mock()
                    .expect_request(
                        &GetTransactionRequest { id: txid.clone() },
                        GetTransactionResponse {
                            transaction: raw,
                            height: 100,
                            is_chain_locked: funding.chain_locked,
                            ..Default::default()
                        },
                    )
                    .await
                    .expect("expect the funding tx");
                sdk.mock()
                    .expect_fetch(invitation_id, by_id(invitation_id))
                    .await
                    .expect("expect the lookup by id");
                for hash in claim_key_hashes(&claim_keys()).expect("key hashes") {
                    sdk.mock()
                        .expect_fetch(PublicKeyHash(hash), by_hash(hash))
                        .await
                        .expect("expect the lookup by key hash");
                }
                (sdk, parsed(key, txid, islock_hex), invitation_id)
            }

            /// Prepare the claim of an unclaimed invitation with `claim_keys()`, signed by
            /// `signer` at `settings`.
            async fn prepare(
                funding: Funding,
                signer: &CountingSigner,
                settings: Option<PutSettings>,
            ) -> (Sdk, PreparedInvitationClaim, Identifier) {
                let (sdk, invitation, invitation_id) =
                    sdk_answering(funding, |_| None, |_| None).await;
                let prepared = sdk
                    .prepare_invitation_claim(invitation, claim_keys(), signer, settings)
                    .await
                    .expect("the claim is prepared");
                (sdk, prepared, invitation_id)
            }

            fn bytes(transition: &StateTransition) -> Vec<u8> {
                transition.serialize_to_bytes().expect("serialize")
            }

            fn signed_bytes(prepared: &PreparedInvitationClaim) -> Vec<Vec<u8>> {
                prepared.signed_transitions().map(bytes).collect()
            }

            fn proof_of(transition: &StateTransition) -> &AssetLockProof {
                let StateTransition::IdentityCreate(create) = transition else {
                    panic!("a claim is an identity create, got {transition:?}");
                };
                create.asset_lock_proof()
            }

            fn stale_islock() -> Error {
                ConsensusError::from(InvalidInstantAssetLockProofSignatureError::new()).into()
            }

            fn chain_lock_height_not_reached() -> Error {
                ConsensusError::from(InvalidAssetLockProofCoreChainHeightError::new(100, 99)).into()
            }

            /// Send `prepared` with a scripted submission: each call records the signed
            /// create it was handed and answers with the next scripted result, `Ok` as the
            /// created identity. The request must carry the transition's own bytes. No
            /// identity is read.
            async fn send(
                sdk: &Sdk,
                prepared: PreparedInvitationClaim,
                signer: &CountingSigner,
                script: Vec<Result<(), Error>>,
            ) -> (
                Result<InvitationClaimed, InvitationError>,
                Vec<StateTransition>,
            ) {
                let created = identity_at(prepared.prospective_identity_id());
                let script = Mutex::new(VecDeque::from(script));
                let submitted = Mutex::new(Vec::new());
                let result = prepared
                    .send_with(
                        sdk,
                        signer,
                        |transition, request, _| {
                            assert_eq!(request.state_transition, bytes(&transition));
                            submitted.lock().expect("submitted").push(transition);
                            let answer = script
                                .lock()
                                .expect("script")
                                .pop_front()
                                .expect("script exhausted: more was submitted than scripted");
                            let created = created.clone();
                            async move {
                                answer.map(|()| {
                                    TypedWaitResult::from_read(created, ResponseMetadata::default())
                                })
                            }
                        },
                        || async { Err(Error::Generic("no read is expected".to_string())) },
                    )
                    .await;
                assert!(script.lock().expect("script").is_empty());
                (result, submitted.into_inner().expect("submitted"))
            }

            /// Preparing signs the claim for the islock proof and for the ChainLock fallback
            /// over the same outpoint, names the identity it creates, and sends neither.
            #[tokio::test]
            async fn should_sign_both_proofs_of_a_claim_without_broadcasting() {
                let signer = CountingSigner::default();
                let (sdk, prepared, invitation_id) =
                    prepare(ISLOCK_AND_CHAIN_LOCKED, &signer, None).await;

                assert_eq!(prepared.prospective_identity_id(), invitation_id);
                assert_eq!(
                    identity_id_for_out_point(prepared.out_point()),
                    invitation_id
                );
                let transitions: Vec<_> = prepared.signed_transitions().collect();
                assert_eq!(transitions.len(), 2);
                assert!(matches!(
                    proof_of(transitions[0]),
                    AssetLockProof::Instant(_)
                ));
                assert!(matches!(proof_of(transitions[1]), AssetLockProof::Chain(_)));
                // Each transition is signed by both keys of the claim.
                assert_eq!(signer.0.load(Ordering::SeqCst), 2 * claim_keys().len());
                for transition in transitions {
                    let request = transition
                        .broadcast_request_for_state_transition()
                        .expect("a broadcast request");
                    assert_eq!(broadcast_count(&sdk, &request).await, 0);
                }
            }

            /// Without a ChainLock fallback to sign (the funding transaction is not
            /// chain-locked, or the link has no islock) the claim is signed once.
            #[tokio::test]
            async fn should_sign_a_claim_once_when_it_has_no_fallback() {
                for (funding, instant) in [
                    (
                        Funding {
                            islock: true,
                            chain_locked: false,
                        },
                        true,
                    ),
                    (CHAIN_LOCKED_ONLY, false),
                ] {
                    let signer = CountingSigner::default();
                    let (_, prepared, _) = prepare(funding, &signer, None).await;
                    let transitions: Vec<_> = prepared.signed_transitions().collect();
                    assert_eq!(transitions.len(), 1);
                    assert_eq!(
                        matches!(proof_of(transitions[0]), AssetLockProof::Instant(_)),
                        instant
                    );
                    assert_eq!(signer.0.load(Ordering::SeqCst), claim_keys().len());
                }
            }

            /// The preflight's refusals come back from the prepare step as from the one-call
            /// claim, before the signer is asked for anything.
            #[tokio::test]
            async fn should_refuse_a_claimed_invitation_and_taken_keys_without_signing() {
                let signer = CountingSigner::default();

                let (sdk, invitation, invitation_id) = sdk_answering(
                    ISLOCK_AND_CHAIN_LOCKED,
                    |id| Some(identity_at(id)),
                    |_| None,
                )
                .await;
                let result = sdk
                    .prepare_invitation_claim(invitation, claim_keys(), &signer, None)
                    .await;
                assert!(
                    matches!(
                        result,
                        Err(InvitationError::AlreadyClaimed { identity_id, after_broadcast: false })
                            if identity_id == invitation_id
                    ),
                    "got {result:?}"
                );

                let foreign = Identifier::new([9; 32]);
                let (sdk, invitation, _) = sdk_answering(
                    ISLOCK_AND_CHAIN_LOCKED,
                    |_| None,
                    |_| Some(identity_at(foreign)),
                )
                .await;
                let result = sdk
                    .prepare_invitation_claim(invitation, claim_keys(), &signer, None)
                    .await;
                assert!(
                    matches!(
                        result,
                        Err(InvitationError::KeysAlreadyRegistered { identity_id: Some(id), rejection: None })
                            if id == foreign
                    ),
                    "got {result:?}"
                );

                assert_eq!(signer.0.load(Ordering::SeqCst), 0);
            }

            /// A signer that fails ends the prepare step with its error, as it ends the
            /// one-call claim, and is not asked to sign the fallback as well.
            #[tokio::test]
            async fn should_report_a_signing_failure_from_the_prepare_step() {
                let (sdk, invitation, _) =
                    sdk_answering(ISLOCK_AND_CHAIN_LOCKED, |_| None, |_| None).await;
                let result = sdk
                    .prepare_invitation_claim(invitation, claim_keys(), &UnusedSigner, None)
                    .await;
                assert!(
                    matches!(
                        &result,
                        Err(InvitationError::Sdk(Error::Protocol(ProtocolError::Generic(message))))
                            if message == "not signing in this test"
                    ),
                    "got {result:?}"
                );
            }

            /// What a caller stores is what a restarted wallet sends: the signed bytes decode,
            /// as a stored submission is decoded, to the same transition with the same id,
            /// encode to the same bytes again, and a second prepare of the same claim signs
            /// the same bytes.
            #[tokio::test]
            async fn should_keep_the_signed_bytes_of_a_prepared_claim_stable() {
                let (sdk, prepared, _) =
                    prepare(ISLOCK_AND_CHAIN_LOCKED, &CountingSigner::default(), None).await;
                for transition in prepared.signed_transitions() {
                    let stored = bytes(transition);
                    let raw = RawStateTransition {
                        transaction: stored.clone(),
                        witness: None,
                    };
                    let decoded = decode_submission(&raw, sdk.version()).expect("decode");
                    let decoded = decoded.signed_inside().expect("its bytes are what is sent");
                    assert_eq!(decoded, transition);
                    assert_eq!(bytes(decoded), stored);
                    assert_eq!(
                        decoded.transaction_id().expect("id"),
                        transition.transaction_id().expect("id")
                    );
                }

                let (_, again, _) =
                    prepare(ISLOCK_AND_CHAIN_LOCKED, &CountingSigner::default(), None).await;
                assert_eq!(signed_bytes(&again), signed_bytes(&prepared));
            }

            /// Sending submits the transition signed for the islock proof, byte for byte,
            /// and neither signs again nor touches the fallback when it is accepted.
            #[tokio::test]
            async fn should_send_the_prepared_transition_as_it_was_signed() {
                let signer = CountingSigner::default();
                let (sdk, prepared, invitation_id) =
                    prepare(ISLOCK_AND_CHAIN_LOCKED, &signer, None).await;
                let stored = signed_bytes(&prepared);
                let signed_at_prepare = signer.0.load(Ordering::SeqCst);

                let (result, submitted) = send(&sdk, prepared, &signer, vec![Ok(())]).await;

                let created = result.expect("the claim is created").into_identity();
                assert_eq!(created.id(), invitation_id);
                let submitted: Vec<_> = submitted.iter().map(bytes).collect();
                assert_eq!(submitted, stored[..1]);
                assert_eq!(signer.0.load(Ordering::SeqCst), signed_at_prepare);
            }

            /// A stale islock is followed by the fallback signed at the prepare step, byte
            /// for byte: nothing is signed after the first broadcast.
            #[tokio::test]
            async fn should_send_the_prepared_fallback_after_a_stale_islock() {
                let signer = CountingSigner::default();
                let (sdk, prepared, _) = prepare(ISLOCK_AND_CHAIN_LOCKED, &signer, None).await;
                let stored = signed_bytes(&prepared);
                let signed_at_prepare = signer.0.load(Ordering::SeqCst);

                let (result, submitted) =
                    send(&sdk, prepared, &signer, vec![Err(stale_islock()), Ok(())]).await;

                assert!(result.is_ok(), "got {result:?}");
                let submitted: Vec<_> = submitted.iter().map(bytes).collect();
                assert_eq!(submitted, stored);
                assert_eq!(signer.0.load(Ordering::SeqCst), signed_at_prepare);
            }

            /// A fallback that is refused too leaves the claim unconfirmed, as in the
            /// one-call claim: the islock claim before it may have been accepted.
            #[tokio::test]
            async fn should_keep_the_claim_unconfirmed_when_the_prepared_fallback_is_refused() {
                let signer = CountingSigner::default();
                let (sdk, prepared, _) = prepare(ISLOCK_AND_CHAIN_LOCKED, &signer, None).await;

                let (result, submitted) = send(
                    &sdk,
                    prepared,
                    &signer,
                    vec![
                        Err(stale_islock()),
                        Err(Error::Config("refused".to_string())),
                    ],
                )
                .await;

                assert!(
                    matches!(
                        &result,
                        Err(InvitationError::Sdk(
                            Error::StateTransitionResultUnconfirmed(_)
                        ))
                    ),
                    "got {result:?}"
                );
                assert_eq!(submitted.len(), 2);
            }

            /// A stale islock with no fallback prepared is the retry-later signal of the
            /// one-call claim, after the one submission.
            #[tokio::test]
            async fn should_ask_to_retry_when_a_stale_islock_has_no_prepared_fallback() {
                let signer = CountingSigner::default();
                let funding = Funding {
                    islock: true,
                    chain_locked: false,
                };
                let (sdk, prepared, _) = prepare(funding, &signer, None).await;

                let (result, submitted) =
                    send(&sdk, prepared, &signer, vec![Err(stale_islock())]).await;

                assert!(
                    matches!(
                        &result,
                        Err(InvitationError::NotChainLocked {
                            after_broadcast: true,
                            ..
                        })
                    ),
                    "got {result:?}"
                );
                assert_eq!(submitted.len(), 1);
            }

            /// Only the ChainLock height retry signs again: it raises the fee, so its bytes
            /// differ from the prepared ones, which were submitted first.
            #[tokio::test(start_paused = true)]
            async fn should_sign_again_only_to_retry_a_chain_lock_height_not_reached() {
                let signer = CountingSigner::default();
                let settings = Some(PutSettings {
                    user_fee_increase: Some(3),
                    ..Default::default()
                });
                let (sdk, prepared, _) = prepare(CHAIN_LOCKED_ONLY, &signer, settings).await;
                let stored = signed_bytes(&prepared);
                let signed_at_prepare = signer.0.load(Ordering::SeqCst);

                let (result, submitted) = send(
                    &sdk,
                    prepared,
                    &signer,
                    vec![Err(chain_lock_height_not_reached()), Ok(())],
                )
                .await;

                assert!(result.is_ok(), "got {result:?}");
                assert_eq!(submitted.len(), 2);
                assert_eq!(bytes(&submitted[0]), stored[0]);
                assert_eq!(submitted[0].user_fee_increase(), 3);
                assert_eq!(submitted[1].user_fee_increase(), 4);
                assert_eq!(proof_of(&submitted[1]), proof_of(&submitted[0]));
                assert_eq!(
                    signer.0.load(Ordering::SeqCst),
                    signed_at_prepare + claim_keys().len()
                );
            }
        }
    }
}
