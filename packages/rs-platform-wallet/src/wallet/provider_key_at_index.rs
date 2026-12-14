//! On-demand per-index derivation of a wallet's provider key-material
//! keys — the BLS masternode **operator** keys
//! ([`AccountType::ProviderOperatorKeys`], FFI tag 10) and the Ed25519
//! **platform-node** keys ([`AccountType::ProviderPlatformKeys`], FFI
//! tag 11).
//!
//! These two accounts don't hold on-chain addresses or a balance; each
//! holds an extended public key over its own curve from which the
//! wallet derives one key per index. This module joins that account
//! xpub (and, when a private key is wanted, the account seed) back to
//! per-index key material so a caller can list / reveal a provider key
//! without knowing anything about the DIP-3 derivation-path shapes —
//! the whole lookup-and-derive happens here, on the Rust side, in a
//! single call. Mirrors the sibling
//! [`derive_core_address_private_key`](PlatformWallet::derive_core_address_private_key).
//!
//! # The curve asymmetry (why the two kinds behave differently)
//!
//! The managed pool derives an operator key at
//! [`AddressPoolType::Absent`](key_wallet::managed_account::address_pool::AddressPoolType::Absent)
//! — a **non-hardened** child index — and a platform-node key at
//! [`AddressPoolType::AbsentHardened`](key_wallet::managed_account::address_pool::AddressPoolType::AbsentHardened)
//! — a **hardened** child index. That single fact drives everything:
//!
//! - **Operator (BLS/BIP32):** non-hardened derivation works from the
//!   account *public* key (`ckd_pub`), so the 48-byte operator public
//!   key at an index needs neither a seed nor the mnemonic resolver.
//! - **Platform node (Ed25519/SLIP-10):** SLIP-10 Ed25519 is
//!   hardened-only — there is **no** public-key derivation. Even the
//!   32-byte public key at an index requires the account private key,
//!   so listing platform-node keys always needs the seed (hence the
//!   resolver for external-signable wallets).
//!
//! # Key source
//!
//! This module is a thin adapter over key-wallet's **gate-free provider
//! key-derivation entry points** (rust-dashcore #881, issue #880). Those
//! functions derive the BLS operator and Ed25519 platform-node keys in
//! each curve's own HD scheme, are wallet-state-agnostic (no
//! `is_watch_only` gate), and match dashbls / DashSync:
//!
//! - **Operator public** at index `i` = [`BLSAccount::operator_public_key_at`]
//!   — the account xpub's non-hardened legacy `ckd_pub` child; no seed.
//! - **Operator private** at `i` = [`BLSAccount::operator_private_key_at`]
//!   — raw seed → BLS master → legacy DIP-3 account path → non-hardened
//!   legacy child; no account state.
//! - **Platform node** at `i` = [`EdDSAAccount::platform_node_key_at`] —
//!   raw seed → SLIP-10 master → DIP-3 account path → hardened child `i'`;
//!   no account state.
//!
//! We use these directly rather than the account's older
//! `derive_bls_key_at_index` / `derive_from_seed_*` convenience wrappers,
//! which gate on `is_watch_only` *asymmetrically* (the public wrapper
//! needs a watch-only account; `derive_from_seed_*` needs a
//! **non**-watch-only one) and so can't both serve a resident and a
//! restored external-signable wallet. The #880 entry points have no such
//! gate.
//!
//! Because the operator public key comes from the stored account xpub
//! while the operator private key comes from the raw seed, the
//! private-reveal path runs an **always-on cross-check** that the two
//! agree on the same G1 point (`operator_private_key_at(..).public_key()`
//! vs `operator_public_key_at(..)`) — the entry points derive
//! independently and do not verify against each other, so a stale /
//! corrupt persisted xpub would otherwise let a mismatched (public,
//! private) pair escape. On mismatch we return an error rather than a key.
//!
//! The raw 64-byte seed is obtained two ways:
//! `Some(seed)` for external-signable / watch-only wallets whose mnemonic
//! the caller resolved on demand; `None` to take a resident key-bearing
//! wallet's own [`wallet_seed_bytes`](key_wallet::wallet::Wallet::wallet_seed_bytes).
//! The seed and any returned scalar are wrapped in [`Zeroizing`] so they
//! are scrubbed when dropped.

#[cfg(feature = "eddsa")]
use dashcore::address::Payload;
use dashcore::bls_sig_utils::BlsScheme;
use dashcore::eddsa::{EddsaPkBytes, EddsaPkHash, EddsaSecretKey};
use dashcore::Address;
#[cfg(feature = "eddsa")]
use dashcore::PubkeyHash;
use key_wallet::account::derivation::AccountDerivation;
use key_wallet::account::{AccountType, BLSAccount, EdDSAAccount};
use key_wallet::bip32::{ChildIndex, ChildNumber, DerivationPath, ExtendedPrivKey};
use key_wallet::error::Error as KeyWalletError;
use key_wallet::managed_account::address_pool::{AddressPoolType, AddressState, PublicKeyType};
use key_wallet::managed_account::managed_account_trait::ManagedAccountTrait;
use key_wallet::wallet::managed_wallet_info::ManagedWalletInfo;
use key_wallet::{AddressInfo, AddressPool, Network};
use zeroize::Zeroizing;

use super::platform_wallet::PlatformWallet;
use crate::changeset::ProviderPlatformNodePubKey;
use crate::error::PlatformWalletError;

/// Number of platform-node (Ed25519) keys pre-derived and persisted at
/// wallet registration.
///
/// Ed25519/SLIP-10 is hardened-only, so the wallet can never extend
/// this pool later via the gap-limit the way funds pools do — there is
/// no public derivation to walk without the seed. Pre-generating a
/// fixed batch while the seed is in hand at registration is the only
/// option; 20 mirrors the standard address gap limit so the Node Keys
/// screen has a full first page to show from persistence alone.
pub const PLATFORM_NODE_KEY_PREDERIVE_COUNT: u32 = 20;

/// Default provider-key pre-derivation / scan window: how many operator
/// (BLS) indices the managed provider pool tracks — and the
/// derive-and-compare ownership scan covers — for a wallet whose pool was
/// never extended past registration.
pub const PROVIDER_KEY_WINDOW: u32 = 20;

/// Derive the first `count` platform-node (Ed25519) public keys from a
/// **seed-bearing** [`Wallet`](key_wallet::wallet::Wallet), returning
/// the 32-byte public key + 20-byte Tenderdash node id
/// (`SHA256(pubkey)[..20]`, #884) per hardened index.
///
/// Used at registration (`PlatformWalletManager::register_wallet`)
/// to snapshot the pool while the seed is available, because the
/// platform-node curve is hardened-only and the pool can never be
/// extended later from an external-signable / watch-only wallet. Each key
/// is the gate-free [`EdDSAAccount::platform_node_key_at`] entry point
/// (rust-dashcore #881) — raw seed → SLIP-10 master → DIP-3 account path
/// → hardened child `i'` — so it is byte-identical to what
/// [`PlatformWallet::derive_provider_key_at_index`] and account creation
/// produce. Only the public parts leave this function — the raw seed is
/// wrapped in [`Zeroizing`] and scrubbed on drop.
///
/// # Errors
/// [`PlatformWalletError::AddressNotFound`] if the wallet has no
/// platform-node account, or [`PlatformWalletError::KeyDerivation`] if
/// there's no resident seed to derive from (i.e. it's already
/// external-signable / watch-only) or any per-index derivation fails.
pub fn derive_platform_node_public_keys(
    wallet: &key_wallet::wallet::Wallet,
    network: key_wallet::Network,
    count: u32,
) -> Result<Vec<ProviderPlatformNodePubKey>, PlatformWalletError> {
    let account_type = AccountType::ProviderPlatformKeys;

    // Existence check — a missing platform-node account is a caller error,
    // not a derivation failure (the seed-based entry point below needs no
    // account state).
    if wallet
        .accounts
        .eddsa_account_of_type(account_type)
        .is_none()
    {
        return Err(PlatformWalletError::AddressNotFound(
            "wallet has no Ed25519 provider-platform-keys account".to_string(),
        ));
    }

    // Raw 64-byte BIP39 seed — the exact input `add_eddsa_account` feeds
    // to `EdDSAAccount::from_seed`. `None` once the wallet has been
    // downgraded to external-signable, but registration snapshots this
    // while the wallet is still seed-bearing.
    let seed: Zeroizing<[u8; 64]> = wallet.wallet_seed_bytes().ok_or_else(|| {
        PlatformWalletError::KeyDerivation(
            "wallet has no resident seed to pre-derive platform-node keys".to_string(),
        )
    })?;

    let mut out = Vec::with_capacity(count as usize);
    for index in 0..count {
        let signing_key = ChildIndex::new(index)
            .map_err(key_wallet::Error::Bip32)
            .and_then(|child| EdDSAAccount::platform_node_key_at(seed.as_ref(), network, child))
            .map_err(|e| {
                PlatformWalletError::KeyDerivation(format!(
                    "failed to derive Ed25519 platform-node key at index {index}: {e}"
                ))
            })?;
        let public_key: [u8; 32] = EddsaSecretKey::from(&signing_key).public_key().to_bytes();
        // The 20-byte platform node id = SHA256(ed25519 pubkey)[..20] — the
        // Tenderdash/CometBFT convention (rust-dashcore #884) that a ProRegTx
        // `platform_node_id` field carries, NOT a hash160.
        let node_id: [u8; 20] =
            EddsaPkHash::from(EddsaPkBytes::from_bytes(public_key)).to_canonical_bytes();
        out.push(ProviderPlatformNodePubKey {
            index,
            public_key,
            node_id,
        });
    }
    Ok(out)
}

/// Why [`insert_platform_node_key`], [`insert_platform_node_entry`], or
/// [`restore_platform_node_entry`] could not store a platform-node entry.
#[derive(Debug, thiserror::Error)]
pub enum PlatformNodePoolError {
    /// The wallet has no managed provider-platform account.
    #[error("wallet has no managed provider platform account")]
    NoManagedAccount,
    /// The managed provider-platform account lacks its hardened-only pool.
    #[error("provider platform account has no AbsentHardened pool")]
    MissingHardenedPool,
    /// The index cannot form a hardened child number.
    #[error("platform-node index {index} cannot form a hardened child number")]
    InvalidChildIndex {
        index: u32,
        #[source]
        source: KeyWalletError,
    },
    /// The hardened-only pool refused the entry.
    #[error("platform-node pool refused the entry at index {index}")]
    PoolRefused {
        index: u32,
        #[source]
        source: KeyWalletError,
    },
}

/// Build and insert one restored platform-node entry into a hardened
/// `ProviderPlatformKeys` [`AddressPool`] at hardened `index`, preserving
/// `state` and any public key already stored for `address` at `index` when
/// `public_key` is `None`.
///
/// This is the single owner shared by typed (`Some(public_key)`) and keyless
/// (`None`) platform-node restoration as well as [`insert_platform_node_entry`]:
/// every entry receives the canonical `ProviderPlatformKeys` account path plus
/// the hardened child `index'`.
///
/// As with [`insert_platform_node_entry`], `address` and `public_key` are
/// stored verbatim and are **not** re-derived against the 20-byte platform node
/// id (`SHA256(pubkey)[..20]`, rust-dashcore #884).
///
/// # Errors
/// [`PlatformNodePoolError::InvalidChildIndex`] when `index` cannot form a
/// hardened child number, or [`PlatformNodePoolError::PoolRefused`] when `pool`
/// refuses the entry.
pub fn restore_platform_node_entry(
    pool: &mut AddressPool,
    network: Network,
    index: u32,
    address: Address,
    public_key: Option<[u8; 32]>,
    state: AddressState,
) -> Result<(), PlatformNodePoolError> {
    let resolved_key = public_key
        .map(|bytes| PublicKeyType::EdDSA(bytes.to_vec()))
        .or_else(|| {
            pool.addresses()
                .get(&index)
                .filter(|info| info.address == address)
                .and_then(|info| info.public_key.clone())
        });
    let info = platform_node_entry(network, index, address, resolved_key, state)?;
    insert_built_platform_node_entry(pool, info)
}

/// Build and insert one platform-node (Ed25519) entry into a hardened
/// `ProviderPlatformKeys` [`AddressPool`] at hardened `index`, with its usage
/// state, so it flows out as an ordinary typed [`PublicKeyType::EdDSA`] address
/// row.
///
/// This is a persisted-row restore API: it stores the supplied `address` and
/// `public_key` verbatim and does **not** verify that `address` is the key's
/// 20-byte platform node id (`SHA256(pubkey)[..20]`, rust-dashcore #884);
/// callers must pass a matching pair.
///
/// The recorded path is the `ProviderPlatformKeys` account path plus the
/// hardened child `index'`, so entries produced by Platform registration
/// ([`populate_platform_node_pool`]) and SQLite restore share one shape.
///
/// # Errors
/// [`PlatformNodePoolError::InvalidChildIndex`] when `index` cannot form a
/// hardened child number, or [`PlatformNodePoolError::PoolRefused`] when `pool`
/// refuses the entry.
pub fn insert_platform_node_entry(
    pool: &mut AddressPool,
    network: Network,
    index: u32,
    address: Address,
    public_key: [u8; 32],
    used: bool,
) -> Result<(), PlatformNodePoolError> {
    let state = if used {
        AddressState::Used
    } else {
        AddressState::Available
    };
    restore_platform_node_entry(pool, network, index, address, Some(public_key), state)
}

fn insert_built_platform_node_entry(
    pool: &mut AddressPool,
    info: AddressInfo,
) -> Result<(), PlatformNodePoolError> {
    let index = info.index;
    pool.insert(info)
        .map_err(|source| PlatformNodePoolError::PoolRefused { index, source })
}

/// Store one platform-node (Ed25519) key in the managed
/// `ProviderPlatformKeys` pool of `wallet_info` at its hardened `index`, with
/// its usage state, so it flows out as an ordinary typed
/// [`PublicKeyType::EdDSA`] address row.
///
/// This is a persisted-row restore API: it stores the supplied `address` and
/// `public_key` verbatim and does **not** verify that `address` is the key's
/// 20-byte platform node id (`SHA256(pubkey)[..20]`, rust-dashcore #884);
/// callers must pass a matching pair.
///
/// The recorded path is the `ProviderPlatformKeys` account path plus the
/// hardened child `index'`, so entries produced by Platform registration
/// ([`populate_platform_node_pool`]) and SQLite restore share one shape.
///
/// # Errors
/// [`PlatformNodePoolError`] when the wallet has no platform-node account or
/// hardened pool, the hardened child cannot be built, or the pool refuses the
/// entry.
pub fn insert_platform_node_key(
    wallet_info: &mut ManagedWalletInfo,
    network: Network,
    index: u32,
    address: Address,
    public_key: [u8; 32],
    used: bool,
) -> Result<(), PlatformNodePoolError> {
    let pool = platform_node_pool(wallet_info)?;
    insert_platform_node_entry(pool, network, index, address, public_key, used)
}

/// The hardened-only pool of the wallet's managed platform-node account.
fn platform_node_pool(
    wallet_info: &mut ManagedWalletInfo,
) -> Result<&mut AddressPool, PlatformNodePoolError> {
    wallet_info
        .accounts
        .provider_platform_keys
        .as_mut()
        .ok_or(PlatformNodePoolError::NoManagedAccount)?
        .managed_account_type_mut()
        .address_pools_mut()
        .into_iter()
        .find(|pool| pool.pool_type() == AddressPoolType::AbsentHardened)
        .ok_or(PlatformNodePoolError::MissingHardenedPool)
}

/// The pool entry of a platform-node address at hardened `index`.
fn platform_node_entry(
    network: Network,
    index: u32,
    address: Address,
    public_key: Option<PublicKeyType>,
    state: AddressState,
) -> Result<AddressInfo, PlatformNodePoolError> {
    let account_path = AccountType::ProviderPlatformKeys.derivation_path(network);
    let child = ChildIndex::new(index)
        .map(ChildNumber::Hardened)
        .map_err(KeyWalletError::Bip32)
        .map_err(|source| PlatformNodePoolError::InvalidChildIndex { index, source })?;
    let mut children: Vec<ChildNumber> = account_path.as_ref().to_vec();
    children.push(child);
    Ok(AddressInfo {
        address,
        public_key,
        index,
        path: DerivationPath::from(children),
        state,
    })
}

/// Insert a pre-derived platform-node (Ed25519) key batch into the
/// managed `ProviderPlatformKeys` pool of a `ManagedWalletInfo`, each key
/// unused. Entries have the shape [`insert_platform_node_key`] stores and are
/// staged on a copy of the pool, so a refused key leaves the pool untouched.
///
/// Called at registration (`PlatformWalletManager::register_wallet`),
/// AFTER `ManagedWalletInfo::from_wallet` has created the (empty)
/// platform-node account but BEFORE the address-pool snapshot is taken,
/// so the EdDSA keys ride the normal address-persistence pipeline and the
/// in-memory pool matches what a restore reconstructs. SLIP-10 Ed25519 is
/// hardened-only, so this pool can never be extended later from the account
/// xpub — this one-time registration-side population is the only source of
/// these keys. The `node_id` field is trusted here — it was just computed by
/// [`derive_platform_node_public_keys`] from the same pubkey.
///
/// A no-op when the wallet has no managed platform-node account or no
/// `AbsentHardened` pool on it.
///
/// # Errors
/// [`PlatformWalletError::KeyDerivation`] if a hardened child index cannot
/// be built, or the pool refuses a key whose address it already holds at
/// another index.
#[cfg(feature = "eddsa")]
pub fn populate_platform_node_pool(
    wallet_info: &mut ManagedWalletInfo,
    keys: &[ProviderPlatformNodePubKey],
    network: Network,
) -> Result<(), PlatformWalletError> {
    if keys.is_empty() {
        return Ok(());
    }
    // No platform-node account or hardened pool: nothing to populate.
    let Ok(pool) = platform_node_pool(wallet_info) else {
        return Ok(());
    };
    let to_key_derivation = |error: PlatformNodePoolError| match error {
        PlatformNodePoolError::InvalidChildIndex { index, source } => {
            let detail = match &source {
                KeyWalletError::Bip32(bip32_error) => format!("{bip32_error:?}"),
                other => other.to_string(),
            };
            PlatformWalletError::KeyDerivation(format!(
                "failed to build hardened child index {index}: {detail}"
            ))
        }
        PlatformNodePoolError::PoolRefused { index, source } => PlatformWalletError::KeyDerivation(
            format!("failed to store platform node key {index} in its pool: {source}"),
        ),
        other => PlatformWalletError::KeyDerivation(other.to_string()),
    };
    // Build and validate every entry before inserting any into the staged pool
    // so a later invalid child index is reported ahead of an earlier duplicate.
    let mut entries = Vec::with_capacity(keys.len());
    for key in keys {
        let payload = Payload::PubkeyHash(PubkeyHash::from_byte_array(key.node_id));
        let address = Address::new(network, payload);
        let entry = platform_node_entry(
            network,
            key.index,
            address,
            Some(PublicKeyType::EdDSA(key.public_key.to_vec())),
            AddressState::Available,
        )
        .map_err(&to_key_derivation)?;
        entries.push(entry);
    }
    // Insert into a copy and keep it only once every key landed, so a
    // refused key leaves the pool untouched.
    let mut staged = pool.clone();
    for entry in entries {
        insert_built_platform_node_entry(&mut staged, entry).map_err(&to_key_derivation)?;
    }
    *pool = staged;
    Ok(())
}

/// Which provider key-material account to derive from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProviderKeyKind {
    /// BLS masternode operator keys
    /// ([`AccountType::ProviderOperatorKeys`], FFI tag 10).
    Operator,
    /// Ed25519 platform-node keys
    /// ([`AccountType::ProviderPlatformKeys`], FFI tag 11).
    PlatformNode,
    /// secp256k1 masternode owner keys
    /// ([`AccountType::ProviderOwnerKeys`], FFI tag 9).
    Owner,
    /// secp256k1 masternode voting keys
    /// ([`AccountType::ProviderVotingKeys`], FFI tag 8).
    Voting,
}

impl ProviderKeyKind {
    /// The upstream account type this kind maps to.
    fn account_type(self) -> AccountType {
        match self {
            ProviderKeyKind::Operator => AccountType::ProviderOperatorKeys,
            ProviderKeyKind::PlatformNode => AccountType::ProviderPlatformKeys,
            ProviderKeyKind::Owner => AccountType::ProviderOwnerKeys,
            ProviderKeyKind::Voting => AccountType::ProviderVotingKeys,
        }
    }
}

/// One provider key derived at a single index, in the forms a caller
/// wants to display.
pub struct ProviderDerivedKey {
    /// The key index within the provider pool (`#0..`).
    pub index: u32,
    /// Raw curve public key bytes in the MODERN (IETF) serialization: 48
    /// for a BLS operator key (this is exactly the bytes a ProRegTx
    /// `operator_public_key` field carries), 32 for an Ed25519
    /// platform-node key.
    pub public_key_bytes: Vec<u8>,
    /// The SAME BLS G1 point serialized in the Dash **legacy** scheme (48
    /// bytes; same point, legacy flag bits in `byte[0]`) — the form
    /// dashbls/DashSync use across the BLS HD chain. `Some` only for
    /// operator (BLS) keys; `None` for Ed25519 platform-node keys, which
    /// have no legacy variant. Produced Rust-side via
    /// `ExtendedBLSPubKey::to_bytes_legacy` (key-wallet #879) — never
    /// transformed in Swift.
    pub legacy_public_key_bytes: Option<Vec<u8>>,
    /// The 20-byte platform node id — `SHA256(ed25519 pubkey)[..20]`, the
    /// Tenderdash/CometBFT convention (rust-dashcore #884), which the
    /// ProRegTx `platform_node_id` field carries and the pool matcher
    /// compares against. `Some` for [`ProviderKeyKind::PlatformNode`];
    /// `None` for [`ProviderKeyKind::Operator`] (whose on-chain field is
    /// the raw 48-byte BLS public key, not a hash).
    pub node_id: Option<[u8; 20]>,
    /// Raw private-key scalar (32 bytes), present only when the caller
    /// asked for it. BLS / Ed25519 keys have no WIF, so for those this is
    /// the only private form. Zeroized on drop.
    pub private_key: Option<Zeroizing<Vec<u8>>>,
    /// The key's P2PKH address. `Some` only for the secp256k1 families
    /// ([`ProviderKeyKind::Owner`] / [`ProviderKeyKind::Voting`]), whose
    /// keys appear on-chain as the ProRegTx owner / voting addresses;
    /// `None` for BLS / Ed25519, which have no address form.
    pub address: Option<String>,
    /// WIF encoding of `private_key`, on the same terms: `Some` only for
    /// the secp256k1 families and only when a private key was requested.
    /// Encoded here rather than by the caller so the network byte and
    /// compression flag have one home. Zeroized on drop.
    pub private_key_wif: Option<Zeroizing<String>>,
}

impl ProviderDerivedKey {
    /// A BLS operator key's 48 public bytes in the basic serialization, with
    /// the legacy serialization of the same key when it was derived. `None`
    /// for a key that is not 48 bytes: the other provider key families.
    ///
    /// A masternode-list entry holds one serialization or the other, so the
    /// callers that look a wallet key up in the list need both.
    pub(crate) fn operator_key_forms(&self) -> Option<([u8; 48], Option<[u8; 48]>)> {
        let basic = self.public_key_bytes.as_slice().try_into().ok()?;
        let legacy = self
            .legacy_public_key_bytes
            .as_deref()
            .and_then(|bytes| bytes.try_into().ok());
        Some((basic, legacy))
    }
}

/// The operator seed↔xpub cross-check guard, factored out so it can be
/// unit-tested without a full [`PlatformWallet`].
///
/// Derives the operator secret at `index` from the raw `seed` via the
/// gate-free #881 entry point, then verifies its public key equals
/// `xpub_modern` (the modern serialization the account xpub produced).
/// The two #881 entry points derive independently and do **not** verify
/// against each other, so this refuses to return a mismatched
/// `(public, private)` pair — a stale / corrupt persisted xpub would
/// otherwise let one escape (signing would then produce a signature that
/// doesn't verify against the displayed public key).
///
/// Returns the secret's big-endian scalar bytes when `include_private`,
/// `None` otherwise; [`PlatformWalletError::KeyDerivation`] on mismatch or
/// derivation failure.
fn checked_operator_private_bytes_at(
    xpub_modern: &[u8],
    seed: &[u8],
    network: key_wallet::Network,
    index: u32,
    include_private: bool,
) -> Result<Option<Zeroizing<Vec<u8>>>, PlatformWalletError> {
    let secret = ChildIndex::new(index)
        .map_err(key_wallet::Error::Bip32)
        .and_then(|child| BLSAccount::operator_private_key_at(seed, network, child))
        .map_err(|e| {
            PlatformWalletError::KeyDerivation(format!(
                "failed to derive BLS operator key at index {index}: {e}"
            ))
        })?;
    if secret
        .as_scheme(BlsScheme::Modern)
        .public_key()
        .map_err(|e| PlatformWalletError::KeyDerivation(e.to_string()))?
        .as_bytes()
        != xpub_modern
    {
        return Err(PlatformWalletError::KeyDerivation(format!(
            "BLS operator key at index {index}: seed-derived public key does not match the \
             account xpub derivation — the wallet seed and its stored operator account xpub \
             disagree; refusing to return a mismatched key"
        )));
    }
    Ok(include_private.then(|| Zeroizing::new(secret.to_bytes().to_vec())))
}

impl PlatformWallet {
    /// One past the highest operator-key index the wallet's managed
    /// provider pool tracks: its `highest_generated` watermark plus one,
    /// floored at [`PROVIDER_KEY_WINDOW`] — the exact window the
    /// derive-and-compare ownership scan
    /// (`provider_masternode_txs_blocking`) covers. A rotation must select
    /// inside it: a beyond-window index derives a perfectly valid key that
    /// the wallet's ownership lookup could never attribute back to this
    /// wallet afterwards.
    ///
    /// Blocking (wallet-manager `blocking_read` — never call from an async
    /// runtime worker); errors when the wallet was concurrently removed.
    pub fn provider_operator_tracked_window(&self) -> Result<u32, PlatformWalletError> {
        use key_wallet::managed_account::managed_account_trait::ManagedAccountTrait;

        let wm = self.wallet_manager().blocking_read();
        let info = wm
            .get_wallet_info(&self.wallet_id())
            .ok_or_else(|| PlatformWalletError::WalletNotFound(hex::encode(self.wallet_id())))?;
        Ok(info
            .core_wallet
            .accounts
            .provider_operator_keys
            .as_ref()
            .and_then(|acct| {
                acct.managed_account_type()
                    .address_pools()
                    .iter()
                    .filter_map(|pool| pool.highest_generated())
                    .max()
            })
            .map(|highest| highest.saturating_add(1))
            .unwrap_or(PROVIDER_KEY_WINDOW)
            .max(PROVIDER_KEY_WINDOW))
    }

    /// One past the highest voting-key index the wallet's managed
    /// provider-voting address pool holds an entry for. Unlike operator
    /// keys — whose ownership is resolved by a derive-and-compare scan
    /// over a floored window — voting ownership joins against the pool's
    /// ACTUAL persisted entries (key-wallet's
    /// `check_provider_voting_key_in_transaction_for_match` walks the
    /// pool's address index, and hosts join their persisted address
    /// rows), so a rotation must select an index the pool registered.
    ///
    /// Blocking (wallet-manager `blocking_read` — never call from an async
    /// runtime worker); errors when the wallet was concurrently removed.
    pub fn provider_voting_tracked_window(&self) -> Result<u32, PlatformWalletError> {
        use key_wallet::managed_account::managed_account_trait::ManagedAccountTrait;

        let wm = self.wallet_manager().blocking_read();
        let info = wm
            .get_wallet_info(&self.wallet_id())
            .ok_or_else(|| PlatformWalletError::WalletNotFound(hex::encode(self.wallet_id())))?;
        Ok(info
            .core_wallet
            .accounts
            .provider_voting_keys
            .as_ref()
            .and_then(|acct| {
                acct.managed_account_type()
                    .address_pools()
                    .iter()
                    .filter_map(|pool| pool.highest_generated())
                    .max()
            })
            .map(|highest| highest.saturating_add(1))
            .unwrap_or(0))
    }

    /// Derive this wallet's provider key of `kind` at `index`.
    ///
    /// Public-only when `resolved_seed` is `None` and `include_private`
    /// is `false` — but note the curve asymmetry documented at the module
    /// level: a [`ProviderKeyKind::Operator`] public key derives straight
    /// from the account xpub with no seed, whereas a
    /// [`ProviderKeyKind::PlatformNode`] key (Ed25519, SLIP-10
    /// hardened-only) always needs the seed even for its public key, so a
    /// watch-only wallet must supply `resolved_seed` to list platform-node
    /// keys at all.
    ///
    /// `resolved_seed` selects the key source: `Some(seed)` — the wallet's
    /// **raw BIP39 seed** — for external-signable / watch-only wallets
    /// whose mnemonic the caller resolved on demand; `None` to take a
    /// resident key-bearing wallet's own
    /// [`wallet_seed_bytes`](key_wallet::wallet::Wallet::wallet_seed_bytes).
    /// `include_private` additionally requests the raw private scalar.
    ///
    /// The BLS operator and Ed25519 platform-node kinds delegate to
    /// key-wallet's gate-free provider-key entry points, which consume the
    /// raw seed directly. secp256k1 has no such entry point, so the owner
    /// and voting kinds take the public side off the account xpub and
    /// derive the private side inline: raw seed to master xpriv to the
    /// account's own DIP-3 path to a non-hardened child at `index`. Either
    /// route yields a key byte-identical to what `Wallet::from_mnemonic`
    /// account creation produces, and neither feeds a secp256k1 child
    /// scalar into a BLS/Ed25519 master, which would yield keys that
    /// differ from the ones the wallet's own accounts hold.
    ///
    /// # Errors
    /// - [`PlatformWalletError::AddressNotFound`] if this wallet has no
    ///   account of the requested kind.
    /// - [`PlatformWalletError::KeyDerivation`] if key derivation fails —
    ///   including passing `None` for an external-signable / watch-only
    ///   wallet that has no resident seed when one is required.
    pub fn derive_provider_key_at_index(
        &self,
        kind: ProviderKeyKind,
        index: u32,
        resolved_seed: Option<&[u8]>,
        include_private: bool,
    ) -> Result<ProviderDerivedKey, PlatformWalletError> {
        let network = self.network();
        let account_type = kind.account_type();

        // Single read-lock: the account read and the resident-seed read
        // both borrow the in-process wallet from the same guard. No Swift
        // callback runs under this guard — the mnemonic resolver (if any)
        // already ran on the FFI side and produced `resolved_seed` before
        // we were called.
        let state = self.state_blocking();
        // Resolved fallibly, once: the host can remove the wallet while an
        // FFI caller still holds this `PlatformWallet` handle (the
        // candidates extern awaits the masternode list between resolving
        // the handle and deriving), and that race must surface as an
        // error — the guard's panicking accessor would abort at the
        // non-unwinding C boundary.
        let in_process_wallet = state
            .try_wallet()
            .ok_or_else(|| PlatformWalletError::WalletNotFound(hex::encode(self.wallet_id())))?;

        // Raw 64-byte BIP39 seed — the exact input the account's curve
        // master consumes (#879). Only obtained when a seed-bearing path
        // is actually needed: an operator public listing derives straight
        // from the account xpub, but an operator private reveal and *all*
        // platform-node derivations (Ed25519/SLIP-10 is hardened-only)
        // require it.
        let need_seed = include_private || matches!(kind, ProviderKeyKind::PlatformNode);

        let seed: Option<Zeroizing<Vec<u8>>> = if need_seed {
            let raw = match resolved_seed {
                // Caller-resolved raw seed (external-signable / watch-only).
                Some(seed) => Zeroizing::new(seed.to_vec()),
                None => {
                    // Resident key-bearing wallet — take its own raw BIP39
                    // seed. `None` for a watch-only / external-signable
                    // wallet (no resident seed), which the caller must
                    // instead service with a `resolved_seed`.
                    let raw = in_process_wallet.wallet_seed_bytes().ok_or_else(|| {
                        PlatformWalletError::KeyDerivation(
                            "wallet has no resident seed (external-signable / watch-only); a \
                             resolved seed is required to derive this provider key"
                                .to_string(),
                        )
                    })?;
                    Zeroizing::new(raw.to_vec())
                }
            };
            Some(raw)
        } else {
            None
        };

        match kind {
            ProviderKeyKind::Operator => {
                let account = in_process_wallet
                    .accounts
                    .bls_account_of_type(account_type)
                    .ok_or_else(|| {
                        PlatformWalletError::AddressNotFound(
                            "wallet has no BLS provider-operator-keys account".to_string(),
                        )
                    })?;

                // The operator public key at this index — the account
                // xpub's non-hardened legacy `ckd_pub` child, via the
                // gate-free #881 entry point (works for resident and
                // restored / watch-only accounts). Both serializations of
                // the same G1 point come off the returned extended key.
                let xpub = ChildIndex::new(index)
                    .map_err(key_wallet::Error::Bip32)
                    .and_then(|child| account.operator_public_key_at(child))
                    .map_err(|e| {
                        PlatformWalletError::KeyDerivation(format!(
                            "failed to derive BLS operator public key at index {index}: {e}"
                        ))
                    })?;
                let public_key_bytes = xpub.to_bytes().to_vec();
                // Same G1 point in Dash legacy serialization (key-wallet
                // #879) — for the "BLS Public Key (Legacy)" display row.
                let legacy_public_key_bytes = Some(
                    xpub.to_bytes_legacy()
                        .map_err(|e| PlatformWalletError::KeyDerivation(e.to_string()))?
                        .to_vec(),
                );

                let private_key = match &seed {
                    // Private reveal: the operator secret scalar from the
                    // raw seed (#881 entry point), gated by the always-on
                    // seed↔xpub cross-check (`checked_operator_private_bytes_at`).
                    Some(seed) => checked_operator_private_bytes_at(
                        &public_key_bytes,
                        seed.as_ref(),
                        network,
                        index,
                        include_private,
                    )?,
                    // Public-only: no seed, no private scalar.
                    None => None,
                };

                Ok(ProviderDerivedKey {
                    index,
                    public_key_bytes,
                    legacy_public_key_bytes,
                    node_id: None,
                    private_key,
                    // BLS keys have no address or WIF form.
                    address: None,
                    private_key_wif: None,
                })
            }
            ProviderKeyKind::PlatformNode => {
                // Existence check — a missing account is a caller error,
                // not a derivation failure (the seed-based entry point below
                // needs no account state).
                if in_process_wallet
                    .accounts
                    .eddsa_account_of_type(account_type)
                    .is_none()
                {
                    return Err(PlatformWalletError::AddressNotFound(
                        "wallet has no Ed25519 provider-platform-keys account".to_string(),
                    ));
                }

                // `need_seed` is always true for this kind.
                let seed = seed
                    .as_ref()
                    .expect("platform-node derivation always seeds");

                // Gate-free #881 entry point (the exact routine
                // `derive_platform_node_public_keys` uses, so the per-index
                // reveal can never diverge from the persisted batch): raw
                // seed → SLIP-10 master → DIP-3 account path → hardened
                // child `index'`. No account state involved.
                let signing_key = ChildIndex::new(index)
                    .map_err(key_wallet::Error::Bip32)
                    .and_then(|child| {
                        EdDSAAccount::platform_node_key_at(seed.as_ref(), network, child)
                    })
                    .map_err(|e| {
                        PlatformWalletError::KeyDerivation(format!(
                            "failed to derive Ed25519 platform-node key at index {index}: {e}"
                        ))
                    })?;
                let verifying_bytes: [u8; 32] =
                    EddsaSecretKey::from(&signing_key).public_key().to_bytes();
                let public_key_bytes = verifying_bytes.to_vec();

                // The 20-byte platform node id = SHA256(ed25519 pubkey)[..20]
                // — the Tenderdash/CometBFT convention (rust-dashcore #884)
                // the ProRegTx `platform_node_id` field carries, NOT a hash160.
                let node_id: [u8; 20] =
                    EddsaPkHash::from(EddsaPkBytes::from_bytes(verifying_bytes))
                        .to_canonical_bytes();

                let private_key =
                    include_private.then(|| Zeroizing::new(signing_key.to_bytes().to_vec()));

                Ok(ProviderDerivedKey {
                    index,
                    public_key_bytes,
                    // Ed25519 platform-node keys have no BLS legacy variant.
                    legacy_public_key_bytes: None,
                    node_id: Some(node_id),
                    private_key,
                    // Ed25519 platform-node keys have no address or WIF form.
                    address: None,
                    private_key_wif: None,
                })
            }
            ProviderKeyKind::Owner | ProviderKeyKind::Voting => {
                let account = in_process_wallet
                    .accounts
                    .account_of_type(account_type)
                    .ok_or_else(|| {
                        PlatformWalletError::AddressNotFound(format!(
                            "wallet has no secp256k1 {} account",
                            match kind {
                                ProviderKeyKind::Owner => "provider-owner-keys",
                                _ => "provider-voting-keys",
                            }
                        ))
                    })?;

                // Provider key accounts hold one pool with no
                // internal/external split, derived at a non-hardened child
                // index — so the public side comes off the account xpub and
                // needs no seed, exactly like the BLS operator family.
                let public_key = account
                    .derive_public_key_at(AddressPoolType::Absent, index, None)
                    .map_err(|e| {
                        PlatformWalletError::KeyDerivation(format!(
                            "failed to derive provider public key at index {index}: {e}"
                        ))
                    })?;
                let address = account
                    .derive_address_at(AddressPoolType::Absent, index, None)
                    .map_err(|e| {
                        PlatformWalletError::KeyDerivation(format!(
                            "failed to derive provider address at index {index}: {e}"
                        ))
                    })?;

                let (private_key, private_key_wif) = match &seed {
                    Some(seed) => {
                        // Derived inline rather than through
                        // `Account::derive_from_seed_private_key_at`, which
                        // gates on `is_watch_only` and so refuses exactly the
                        // external-signable wallets this seed argument exists
                        // to serve (see the module docs on the BLS / Ed25519
                        // families using the gate-free #881 entry points for
                        // the same reason; secp256k1 has no such entry point).
                        //
                        // Shape mirrors `BLSAccount::operator_private_key_at`:
                        // raw seed → master xpriv → the account's own DIP-3
                        // path → non-hardened child `index`. The account path
                        // is resolved from the account type, so it is applied
                        // exactly once.
                        let master =
                            ExtendedPrivKey::new_master(network, seed.as_ref()).map_err(|e| {
                                PlatformWalletError::KeyDerivation(format!(
                                    "failed to build master xpriv: {e}"
                                ))
                            })?;
                        // The ACCOUNT's own path, not `account_type.derivation_path(network)`.
                        // The public side above comes off `account.account_xpub`, built from
                        // this path using the ACCOUNT's network; resolving it again from the
                        // type plus the wallet's network makes the coin type an independent
                        // input, and the two disagree the moment those networks differ.
                        // Taking it from the account is agreement by construction, so the
                        // cross-check below verifies the seed rather than the path.
                        let account_path = account.derivation_path();
                        let child =
                            ChildIndex::new(index)
                                .map(ChildNumber::Normal)
                                .map_err(|e| {
                                    PlatformWalletError::KeyDerivation(format!(
                                        "invalid provider key index {index}: {e}"
                                    ))
                                })?;
                        let child_xpriv = master
                            .derive_priv(&account_path)
                            .and_then(|acct| {
                                let child_path: key_wallet::bip32::DerivationPath =
                                    vec![child].into();
                                acct.derive_priv(&child_path)
                            })
                            .map_err(|e| {
                                PlatformWalletError::KeyDerivation(format!(
                                    "failed to derive provider private key at index {index}: {e}"
                                ))
                            })?;
                        let private = child_xpriv.to_priv();
                        let derived_public = private.public_key();

                        // Secret-key owners and exported scalar copies zeroize on drop.
                        let outputs = if derived_public == public_key {
                            Some((
                                Zeroizing::new(private.inner.to_bytes().to_vec()),
                                Zeroizing::new(private.to_wif()),
                            ))
                        } else {
                            None
                        };
                        drop(private);
                        drop(child_xpriv);

                        let Some((scalar, wif)) = outputs else {
                            return Err(PlatformWalletError::KeyDerivation(format!(
                                "provider key at index {index} is inconsistent: the seed-derived \
                                 private key's public key does not match the account xpub's"
                            )));
                        };
                        (Some(scalar), Some(wif))
                    }
                    None => (None, None),
                };

                Ok(ProviderDerivedKey {
                    index,
                    public_key_bytes: public_key.to_bytes(),
                    // secp256k1 keys have no BLS legacy variant.
                    legacy_public_key_bytes: None,
                    node_id: None,
                    private_key,
                    address: Some(address.to_string()),
                    private_key_wif,
                })
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use key_wallet::mnemonic::Mnemonic;
    use key_wallet::wallet::initialization::WalletAccountCreationOptions;
    use key_wallet::wallet::Wallet;
    use key_wallet::Network;

    // Canonical all-`abandon` BIP-39 test vector — deterministic, so the
    // derived key material below is a stable golden vector.
    const TEST_MNEMONIC: &str = "abandon abandon abandon abandon abandon abandon \
         abandon abandon abandon abandon abandon about";

    // A second, distinct BIP-39 vector (the standard `0x7f7f…` entropy
    // test mnemonic) whose seed does NOT correspond to `TEST_MNEMONIC`'s
    // account xpub — used for the operator cross-check negative path.
    const TEST_MNEMONIC_B: &str =
        "legal winner thank year wave sausage worth useful legal winner thank yellow";

    fn seed_bearing_wallet(network: Network) -> Wallet {
        let mnemonic = Mnemonic::from_phrase(TEST_MNEMONIC).expect("valid test mnemonic");
        Wallet::from_mnemonic(mnemonic, network, WalletAccountCreationOptions::Default)
            .expect("wallet construction")
    }

    fn second_seed_bearing_wallet(network: Network) -> Wallet {
        let mnemonic = Mnemonic::from_phrase(TEST_MNEMONIC_B).expect("valid test mnemonic B");
        Wallet::from_mnemonic(mnemonic, network, WalletAccountCreationOptions::Default)
            .expect("wallet B construction")
    }

    /// The load-bearing invariants for platform-node keys, pinned so a
    /// derivation regression can't silently hand out wrong key material:
    /// `node_id == SHA256(pubkey)[..20]` (the Tenderdash convention,
    /// rust-dashcore #884) at every index, all indices distinct, the
    /// snapshot's per-index public key corresponds to the #881 seed entry
    /// point, and golden secret / node-id vectors pinned to key-wallet's
    /// `provider_key_derivation_tests.rs`.
    #[test]
    fn platform_node_keys_are_consistent_and_pinned() {
        let wallet = seed_bearing_wallet(Network::Mainnet);
        let seed = wallet.wallet_seed_bytes().expect("resident seed");

        let keys = derive_platform_node_public_keys(&wallet, Network::Mainnet, 20)
            .expect("platform-node derivation");

        assert_eq!(keys.len(), 20, "requested 20 keys");
        for (i, k) in keys.iter().enumerate() {
            assert_eq!(k.index, i as u32, "index ordering");
            let expected_node_id: [u8; 20] =
                EddsaPkHash::from(EddsaPkBytes::from_bytes(k.public_key)).to_canonical_bytes();
            assert_eq!(
                k.node_id, expected_node_id,
                "node_id must be SHA256(ed25519 pubkey)[..20] at index {i}"
            );

            // The snapshot's per-index public key must be the public key of
            // the #881 seed entry point at that index — the same routine
            // `derive_provider_key_at_index` uses for the per-index reveal,
            // so the persisted batch and the reveal can't diverge.
            let via_api = EdDSAAccount::platform_node_key_at(
                &*seed,
                Network::Mainnet,
                ChildIndex::new(i as u32).expect("test index is a valid child index"),
            )
            .expect("platform_node_key_at");
            assert_eq!(
                k.public_key,
                EddsaSecretKey::from(&via_api).public_key().to_bytes(),
                "snapshot pubkey must equal platform_node_key_at at {i}"
            );
        }

        // All indices produce distinct keys (hardened SLIP-10 children).
        let mut pubs: Vec<[u8; 32]> = keys.iter().map(|k| k.public_key).collect();
        pubs.sort();
        pubs.dedup();
        assert_eq!(pubs.len(), 20, "all 20 platform-node keys must be distinct");

        // Golden vector — mainnet platform-node key 0 secret scalar
        // (`m/9'/5'/3'/4'/0'`), pinned to the SLIP-10 reference in
        // key-wallet `provider_key_derivation_tests.rs`. This is the value
        // DashSync/dashwallet-ios produce.
        let sk0 = EdDSAAccount::platform_node_key_at(&*seed, Network::Mainnet, ChildIndex::ZERO)
            .expect("platform_node_key_at");
        assert_eq!(
            hex::encode(sk0.to_bytes()),
            "5fa238b12be77347abf9b5957bd902d16c6aaca28d25c4267ffacbd7458dceb1",
            "mainnet platform-node index-0 secret golden (dashbls/SLIP-10 reference)"
        );
        // The snapshot's index-0 public key corresponds to that golden secret.
        assert_eq!(
            keys[0].public_key,
            EddsaSecretKey::from(&sk0).public_key().to_bytes(),
            "snapshot index-0 pubkey must match the golden secret's public key"
        );
        // Golden pubkey + Tenderdash node-id (SHA256[..20]) for mainnet
        // index 0, pinned to key-wallet's post-#884
        // `provider_key_derivation_tests.rs` reference vectors.
        assert_eq!(
            hex::encode(keys[0].public_key),
            "3130c14339391cf26a68d86879e180ee9a16b660f5aa91f560f67c0abe8cf789",
            "mainnet platform-node index-0 pubkey golden"
        );
        assert_eq!(
            hex::encode(keys[0].node_id),
            "302f2615e6955cce8ed3cff81e8011bfd3a2991f",
            "mainnet platform-node index-0 node-id golden (Tenderdash SHA256[..20], #884)"
        );
    }

    /// Operator (BLS) keys pinned to the dashbls reference vectors from
    /// key-wallet `provider_key_derivation_tests.rs` — the values
    /// DashSync/dashwallet-ios produce — on both networks, via the #881
    /// gate-free entry points this module now calls. Also exercises the
    /// always-on seed↔xpub cross-check (`operator_private_key_at(..)`'s
    /// public key must equal `operator_public_key_at(..)`), the guard that
    /// refuses to hand out a mismatched (public, private) pair.
    #[test]
    fn operator_keys_match_dashbls_reference_and_cross_check() {
        // --- Mainnet (`m/9'/5'/3'/3'/0`) ---
        let wallet = seed_bearing_wallet(Network::Mainnet);
        let seed = wallet.wallet_seed_bytes().expect("resident seed");
        let account = wallet
            .accounts
            .bls_account_of_type(AccountType::ProviderOperatorKeys)
            .expect("operator account");

        // Public: the gate-free #881 entry point (works on this resident
        // account and on watch-only accounts alike).
        let xpub0 = account
            .operator_public_key_at(ChildIndex::ZERO)
            .expect("operator public");
        assert_eq!(
            hex::encode(xpub0.to_bytes_legacy().expect("legacy public key")),
            "078cad04aae29eb76171937eb7101452b401b026efbc27db840f130374e6a9ec8443d917277f8921e0ba6678a7709875",
            "operator key0 legacy pubkey golden (dashbls reference)"
        );
        assert_eq!(
            hex::encode(xpub0.to_bytes()),
            "878cad04aae29eb76171937eb7101452b401b026efbc27db840f130374e6a9ec8443d917277f8921e0ba6678a7709875",
            "operator key0 modern pubkey golden (dashbls reference)"
        );

        // Private: the gate-free #881 seed entry point (no account state).
        let sk0 = BLSAccount::operator_private_key_at(&*seed, Network::Mainnet, ChildIndex::ZERO)
            .expect("operator private");
        assert_eq!(
            hex::encode(sk0.to_bytes()),
            "11122e1ad656d0610ce0f80d40da874d67ea656a3e66ed371c915ec3a488a43a",
            "operator key0 secret golden (dashbls reference)"
        );
        // The always-on cross-check the adapter runs: the seed-derived
        // secret's public key must equal the account-xpub-derived public.
        assert_eq!(
            sk0.as_scheme(BlsScheme::Modern)
                .public_key()
                .expect("BLS public key")
                .to_bytes(),
            xpub0.public_key.to_bytes(),
            "seed-derived operator pubkey must equal the account-xpub derivation"
        );

        // --- Testnet (`m/9'/1'/3'/3'/0`) ---
        let wallet_t = seed_bearing_wallet(Network::Testnet);
        let seed_t = wallet_t.wallet_seed_bytes().expect("resident seed");
        let account_t = wallet_t
            .accounts
            .bls_account_of_type(AccountType::ProviderOperatorKeys)
            .expect("operator account");
        let xpub0_t = account_t
            .operator_public_key_at(ChildIndex::ZERO)
            .expect("operator public");
        assert_eq!(
            hex::encode(xpub0_t.to_bytes_legacy().expect("legacy public key")),
            "09d8beabae708de1638487f1aff44b38e8c07d9b09f22d76329d6c8ec01e2ad4d030b660bca40ddbd222373a72c5bcef",
            "testnet operator key0 legacy pubkey golden (dashbls reference)"
        );
        let sk0_t =
            BLSAccount::operator_private_key_at(&*seed_t, Network::Testnet, ChildIndex::ZERO)
                .expect("operator private");
        assert_eq!(
            hex::encode(sk0_t.to_bytes()),
            "3346dfd71627f9f31cad3ee66fe7b673c32cb077b2eb38c621d7e61c30e46dbd",
            "testnet operator key0 secret golden (dashbls reference)"
        );
        assert_eq!(
            sk0_t
                .as_scheme(BlsScheme::Modern)
                .public_key()
                .expect("BLS public key")
                .to_bytes(),
            xpub0_t.public_key.to_bytes(),
            "testnet seed-derived operator pubkey must equal the account-xpub derivation"
        );
    }

    /// Negative path for the operator seed↔xpub cross-check that
    /// `derive_provider_key_at_index` runs on every private reveal (via
    /// `checked_operator_private_bytes_at`): an operator private key
    /// derived from a seed that does NOT correspond to the account xpub
    /// must be REJECTED with `KeyDerivation`, never returned as a
    /// mismatched (public, private) pair. Pins the guard so it can't be
    /// silently weakened.
    #[test]
    fn operator_cross_check_rejects_mismatched_seed() {
        // Account xpub from mnemonic A.
        let wallet_a = seed_bearing_wallet(Network::Mainnet);
        let account_a = wallet_a
            .accounts
            .bls_account_of_type(AccountType::ProviderOperatorKeys)
            .expect("operator account");
        let xpub_a_modern = account_a
            .operator_public_key_at(ChildIndex::ZERO)
            .expect("operator public")
            .to_bytes()
            .to_vec();
        let seed_a = wallet_a.wallet_seed_bytes().expect("seed A");

        // A distinct wallet whose seed does not match A's xpub.
        let wallet_b = second_seed_bearing_wallet(Network::Mainnet);
        let seed_b = wallet_b.wallet_seed_bytes().expect("seed B");
        assert_ne!(seed_a, seed_b, "the two fixtures must differ");

        // Mismatch: A's xpub, B's seed → the guard must reject.
        let err =
            checked_operator_private_bytes_at(&xpub_a_modern, &*seed_b, Network::Mainnet, 0, true)
                .expect_err("a seed not matching the account xpub must be rejected");
        assert!(
            matches!(err, PlatformWalletError::KeyDerivation(_)),
            "cross-check mismatch must surface as KeyDerivation, got {err:?}"
        );

        // Control: A's own seed passes and yields the golden secret.
        let ok =
            checked_operator_private_bytes_at(&xpub_a_modern, &*seed_a, Network::Mainnet, 0, true)
                .expect("the matching seed must pass the cross-check");
        assert_eq!(
            hex::encode(&*ok.expect("private scalar returned when include_private")),
            "11122e1ad656d0610ce0f80d40da874d67ea656a3e66ed371c915ec3a488a43a",
            "the matching seed returns the golden operator secret"
        );
    }

    /// Re-deriving the same (mnemonic, network) is byte-stable — the watch
    /// -only restore path re-persists nothing, so display must be reproducible.
    #[test]
    fn platform_node_keys_are_stable_across_calls() {
        let wallet = seed_bearing_wallet(Network::Mainnet);
        let a = derive_platform_node_public_keys(&wallet, Network::Mainnet, 5).unwrap();
        let b = derive_platform_node_public_keys(&wallet, Network::Mainnet, 5).unwrap();
        assert_eq!(
            a.iter().map(|k| k.public_key).collect::<Vec<_>>(),
            b.iter().map(|k| k.public_key).collect::<Vec<_>>(),
            "platform-node derivation must be deterministic"
        );
    }

    /// Mainnet and testnet derive different platform-node key material from
    /// the same mnemonic (network-scoped DIP-9 coin type).
    #[test]
    fn platform_node_keys_differ_across_networks() {
        let mainnet = derive_platform_node_public_keys(
            &seed_bearing_wallet(Network::Mainnet),
            Network::Mainnet,
            1,
        )
        .unwrap();
        let testnet = derive_platform_node_public_keys(
            &seed_bearing_wallet(Network::Testnet),
            Network::Testnet,
            1,
        )
        .unwrap();
        assert_ne!(
            mainnet[0].public_key, testnet[0].public_key,
            "same mnemonic must yield different platform-node keys per network"
        );
    }

    /// Registration-side: populating the managed platform-node pool from a
    /// derived batch must land typed [`PublicKeyType::EdDSA`] rows in the
    /// account's `AbsentHardened` pool — the source the address-persistence
    /// pipeline snapshots and the masternode-ownership scan reads. Pins the
    /// pool shape (typed key + node-id-derived address + advancing
    /// watermark) independent of any FFI plumbing.
    #[cfg(feature = "eddsa")]
    #[test]
    fn populate_platform_node_pool_lands_typed_eddsa_rows() {
        use key_wallet::managed_account::address_pool::{AddressPoolType, PublicKeyType};
        use key_wallet::managed_account::managed_account_trait::ManagedAccountTrait;
        use key_wallet::wallet::managed_wallet_info::ManagedWalletInfo;

        let wallet = seed_bearing_wallet(Network::Mainnet);
        let keys = derive_platform_node_public_keys(&wallet, Network::Mainnet, 5)
            .expect("platform-node derivation");

        let mut info = ManagedWalletInfo::from_wallet(&wallet, 0);
        populate_platform_node_pool(&mut info, &keys, Network::Mainnet)
            .expect("populate must succeed");

        let account = info
            .accounts
            .provider_platform_keys
            .as_ref()
            .expect("managed platform-node account must exist");
        let pool = account
            .managed_account_type()
            .address_pools()
            .iter()
            .find(|p| p.pool_type() == AddressPoolType::AbsentHardened)
            .cloned()
            .expect("AbsentHardened pool must exist");

        assert_eq!(
            pool.addresses().len(),
            keys.len(),
            "one row per derived key"
        );
        for k in &keys {
            let entry = pool
                .addresses()
                .get(&k.index)
                .expect("row present at derived index");
            match &entry.public_key {
                Some(PublicKeyType::EdDSA(bytes)) => assert_eq!(
                    bytes.as_slice(),
                    &k.public_key,
                    "typed Ed25519 key must be stored byte-for-byte"
                ),
                other => panic!("expected a typed EdDSA row, got {other:?}"),
            }
            // The row address is the P2PKH payload of the node id, so a
            // scan recomputing SHA256[..20] from the pubkey maps back to
            // this index.
            let expected_node_id =
                EddsaPkHash::from(EddsaPkBytes::from_bytes(k.public_key)).to_canonical_bytes();
            assert_eq!(
                k.node_id, expected_node_id,
                "node id must be the Tenderdash SHA256[..20]"
            );
        }
        assert_eq!(
            pool.highest_generated(),
            Some(keys.len() as u32 - 1),
            "highest_generated must advance to the last populated index"
        );
    }

    #[cfg(feature = "eddsa")]
    #[test]
    fn populate_platform_node_pool_validates_batch_before_mutating() {
        let wallet = seed_bearing_wallet(Network::Mainnet);
        let keys = derive_platform_node_public_keys(&wallet, Network::Mainnet, 3)
            .expect("platform-node derivation");
        let invalid_child_index = 1u32 << 31;
        let expected_invalid_index_msg = format!(
            "failed to build hardened child index {invalid_child_index}: \
             InvalidChildNumber({invalid_child_index})"
        );
        let dup_address = Address::new(
            Network::Mainnet,
            Payload::PubkeyHash(PubkeyHash::from_byte_array(keys[0].node_id)),
        );
        let expected_dup_msg = format!(
            "failed to store platform node key 1 in its pool: \
             Invalid parameter: {dup_address} is already stored at another index"
        );

        let mut invalid_index = keys[..2].to_vec();
        invalid_index[1].index = invalid_child_index;
        // Passes entry construction; the pool refuses the second insert.
        let mut duplicate_node_id = keys[..2].to_vec();
        duplicate_node_id[1].node_id = duplicate_node_id[0].node_id;

        for (label, batch, expected_msg) in [
            ("invalid_index", invalid_index, &expected_invalid_index_msg),
            ("duplicate_node_id", duplicate_node_id, &expected_dup_msg),
        ] {
            let mut wallet_info = ManagedWalletInfo::from_wallet(&wallet, 0);

            let result = populate_platform_node_pool(&mut wallet_info, &batch, Network::Mainnet);

            match result {
                Err(PlatformWalletError::KeyDerivation(msg)) => {
                    assert_eq!(
                        &msg, expected_msg,
                        "{label}: unexpected KeyDerivation message"
                    );
                }
                other => panic!("{label}: expected Err(KeyDerivation), got {other:?}"),
            }
            let account = wallet_info
                .accounts
                .provider_platform_keys
                .as_ref()
                .expect("managed platform-node account");
            let pool = account
                .managed_account_type()
                .address_pools()
                .into_iter()
                .find(|pool| pool.pool_type() == AddressPoolType::AbsentHardened)
                .expect("AbsentHardened pool");
            assert!(
                pool.addresses().is_empty(),
                "{label}: a refused later key must not leave earlier keys inserted"
            );
        }
    }

    #[cfg(feature = "eddsa")]
    #[test]
    fn populate_platform_node_pool_validates_all_indices_before_inserting() {
        let wallet = seed_bearing_wallet(Network::Mainnet);
        let mut batch = derive_platform_node_public_keys(&wallet, Network::Mainnet, 3)
            .expect("platform-node derivation");
        let invalid_child_index = 1u32 << 31;
        // Duplicate address at index 1 followed by an invalid hardened child
        // index at index 2: entry construction validates every index first.
        batch[1].node_id = batch[0].node_id;
        batch[2].index = invalid_child_index;

        let mut wallet_info = ManagedWalletInfo::from_wallet(&wallet, 0);
        let result = populate_platform_node_pool(&mut wallet_info, &batch, Network::Mainnet);

        let expected = format!(
            "failed to build hardened child index {invalid_child_index}: \
             InvalidChildNumber({invalid_child_index})"
        );
        match result {
            Err(PlatformWalletError::KeyDerivation(msg)) => {
                assert_eq!(msg, expected);
            }
            other => panic!("expected Err(KeyDerivation), got {other:?}"),
        }
        let account = wallet_info
            .accounts
            .provider_platform_keys
            .as_ref()
            .expect("managed platform-node account");
        let pool = account
            .managed_account_type()
            .address_pools()
            .into_iter()
            .find(|pool| pool.pool_type() == AddressPoolType::AbsentHardened)
            .expect("AbsentHardened pool");
        assert!(
            pool.addresses().is_empty(),
            "failed batch must leave pool untouched"
        );
    }

    /// The secp256k1 (owner / voting) families must derive at the DIP-3
    /// account path applied EXACTLY once: `m/9'/coin'/3'/{2'|1'}/index`.
    ///
    /// This is the invariant the Swift key-wallet route silently violated —
    /// it pre-derived the account root and handed that in as the "master",
    /// so the account path was applied twice and every owner/voting key came
    /// from `m/9'/5'/3'/1'/9'/5'/3'/1'/index`. Nothing failed locally: the
    /// key was well-formed and deterministic, and only a counterparty
    /// holding the real key could tell (Platform rejected the masternode
    /// vote as having no voter identity, because the voter identity is
    /// derived from the signing key's own hash160).
    #[test]
    fn ecdsa_provider_keys_derive_at_the_dip3_path() {
        use key_wallet::bip32::{DerivationPath, ExtendedPrivKey};
        use std::str::FromStr;

        for (network, coin) in [(Network::Mainnet, "5'"), (Network::Testnet, "1'")] {
            let wallet = seed_bearing_wallet(network);
            let seed = wallet.wallet_seed_bytes().expect("resident seed");
            let master = ExtendedPrivKey::new_master(network, &*seed).expect("master xpriv");

            for (kind, family) in [
                (ProviderKeyKind::Owner, "2'"),
                (ProviderKeyKind::Voting, "1'"),
            ] {
                let account = wallet
                    .accounts
                    .account_of_type(kind.account_type())
                    .expect("provider account");

                for index in [0u32, 1, 19] {
                    let derived = account
                        .derive_from_seed_private_key_at(&*seed, index)
                        .expect("account-based derivation");

                    let path =
                        DerivationPath::from_str(&format!("m/9'/{coin}/3'/{family}/{index}"))
                            .expect("explicit DIP-3 path");
                    let expected = master.derive_priv(&path).expect("path derivation");

                    assert_eq!(
                        derived.inner.to_bytes(),
                        expected.private_key.to_bytes(),
                        "{kind:?} key at index {index} on {network:?} must come from \
                         m/9'/{coin}/3'/{family}/{index}"
                    );
                }
            }
        }
    }

    /// The doubled path must NOT be what we derive. Guards the specific
    /// regression rather than merely asserting the correct value, so a future
    /// change that reintroduces pre-derivation fails here explicitly.
    #[test]
    fn ecdsa_provider_keys_do_not_double_apply_the_account_path() {
        use key_wallet::bip32::{DerivationPath, ExtendedPrivKey};
        use std::str::FromStr;

        let wallet = seed_bearing_wallet(Network::Mainnet);
        let seed = wallet.wallet_seed_bytes().expect("resident seed");
        let account = wallet
            .accounts
            .account_of_type(ProviderKeyKind::Voting.account_type())
            .expect("voting account");

        let derived = account
            .derive_from_seed_private_key_at(&*seed, 19)
            .expect("account-based derivation");

        let master = ExtendedPrivKey::new_master(Network::Mainnet, &*seed).expect("master");
        let doubled = master
            .derive_priv(
                &DerivationPath::from_str("m/9'/5'/3'/1'/9'/5'/3'/1'/19").expect("doubled path"),
            )
            .expect("doubled derivation");

        assert_ne!(
            derived.inner.to_bytes(),
            doubled.private_key.to_bytes(),
            "the account derivation path is being applied twice again"
        );
    }

    /// A WATCH-ONLY account must still derive its secp256k1 private key from
    /// a supplied seed.
    ///
    /// This is the shape the iOS app actually runs: the wallet is
    /// external-signable, its seed lives in the Keychain, and the caller
    /// resolves it on demand. The first cut of this branch went through
    /// `Account::derive_from_seed_private_key_at`, which gates on
    /// `is_watch_only` and so refused exactly the wallets the seed argument
    /// exists to serve — "Watch-only wallet: private keys not available".
    ///
    /// The seed-bearing tests above passed the whole time, which is the point
    /// of this one: they never exercised the gate.
    #[test]
    fn ecdsa_provider_keys_derive_for_a_watch_only_account() {
        use key_wallet::bip32::{DerivationPath, ExtendedPrivKey};
        use std::str::FromStr;

        let wallet = seed_bearing_wallet(Network::Mainnet);
        let seed = wallet.wallet_seed_bytes().expect("resident seed");
        let master = ExtendedPrivKey::new_master(Network::Mainnet, &*seed).expect("master");

        for (kind, family) in [
            (ProviderKeyKind::Owner, "2'"),
            (ProviderKeyKind::Voting, "1'"),
        ] {
            let account_type = kind.account_type();
            let watch_only = wallet
                .accounts
                .account_of_type(account_type)
                .expect("provider account")
                .to_watch_only();
            assert!(
                watch_only.is_watch_only,
                "precondition: account is watch-only"
            );

            // The gated wrapper refuses this account — pinned so a future
            // change back to it fails here rather than on a device.
            assert!(
                watch_only
                    .derive_from_seed_private_key_at(&*seed, 19)
                    .is_err(),
                "the gated wrapper is expected to refuse a watch-only account"
            );

            // The path this module actually uses is gate-free and must agree
            // with the explicit DIP-3 path.
            let account_path = account_type.derivation_path(Network::Mainnet);
            let child = ChildNumber::Normal(ChildIndex::new_const(19));
            let child_path: DerivationPath = vec![child].into();
            let derived = master
                .derive_priv(&account_path)
                .and_then(|acct| acct.derive_priv(&child_path))
                .expect("gate-free derivation")
                .to_priv();

            let expected = master
                .derive_priv(
                    &DerivationPath::from_str(&format!("m/9'/5'/3'/{family}/19"))
                        .expect("explicit path"),
                )
                .expect("path derivation");

            assert_eq!(
                derived.inner.to_bytes(),
                expected.private_key.to_bytes(),
                "{kind:?} watch-only derivation must match m/9'/5'/3'/{family}/19"
            );
        }
    }
}

#[cfg(all(test, feature = "eddsa"))]
mod platform_node_pool_tests {
    use super::*;
    use crate::changeset::provider_key_account::provider_key_test_wallet;

    #[test]
    fn should_restore_used_bookkeeping_when_inserting_a_used_platform_node_key() {
        let wallet = provider_key_test_wallet();
        let key = derive_platform_node_public_keys(&wallet, Network::Testnet, 8)
            .expect("platform-node derivation")
            .pop()
            .expect("derived key");
        let payload = Payload::PubkeyHash(PubkeyHash::from_byte_array(key.node_id));
        let address = Address::new(Network::Testnet, payload);
        let mut wallet_info = ManagedWalletInfo::from_wallet(&wallet, 0);

        insert_platform_node_key(
            &mut wallet_info,
            Network::Testnet,
            key.index,
            address,
            key.public_key,
            true,
        )
        .expect("restore used platform-node row");

        let account = wallet_info
            .accounts
            .provider_platform_keys
            .as_ref()
            .expect("managed platform-node account");
        let pool = account
            .managed_account_type()
            .address_pools()
            .into_iter()
            .find(|pool| pool.pool_type() == AddressPoolType::AbsentHardened)
            .cloned()
            .expect("AbsentHardened pool");
        let restored = pool.addresses().get(&key.index).expect("restored entry");
        assert!(restored.is_used());
        assert_eq!(pool.highest_used(), Some(key.index));
    }

    #[test]
    fn should_refuse_a_platform_node_key_without_a_managed_account() {
        let wallet = provider_key_test_wallet();
        let mut wallet_info = ManagedWalletInfo::from_wallet(&wallet, 0);
        wallet_info.accounts.provider_platform_keys = None;
        let address = Address::new(
            Network::Testnet,
            Payload::PubkeyHash(PubkeyHash::from_byte_array([0x42; 20])),
        );

        let err = insert_platform_node_key(
            &mut wallet_info,
            Network::Testnet,
            0,
            address.clone(),
            [0x24; 32],
            false,
        )
        .expect_err("an unmanaged account must not report a successful insert");

        assert!(matches!(err, PlatformNodePoolError::NoManagedAccount));
    }

    #[test]
    fn should_clear_stale_used_bookkeeping_when_a_platform_node_key_is_downgraded() {
        let wallet = provider_key_test_wallet();
        let keys = derive_platform_node_public_keys(&wallet, Network::Testnet, 8)
            .expect("platform-node derivation");
        let mut wallet_info = ManagedWalletInfo::from_wallet(&wallet, 0);

        for key in [&keys[2], &keys[7]] {
            let payload = Payload::PubkeyHash(PubkeyHash::from_byte_array(key.node_id));
            let address = Address::new(Network::Testnet, payload);
            insert_platform_node_key(
                &mut wallet_info,
                Network::Testnet,
                key.index,
                address.clone(),
                key.public_key,
                true,
            )
            .expect("insert used platform-node row");
        }

        for (key, expected_highest) in [(&keys[7], Some(keys[2].index)), (&keys[2], None)] {
            let payload = Payload::PubkeyHash(PubkeyHash::from_byte_array(key.node_id));
            let address = Address::new(Network::Testnet, payload);
            insert_platform_node_key(
                &mut wallet_info,
                Network::Testnet,
                key.index,
                address.clone(),
                key.public_key,
                false,
            )
            .expect("downgrade platform-node row to available");

            let account = wallet_info
                .accounts
                .provider_platform_keys
                .as_ref()
                .expect("managed platform-node account");
            let pool = account
                .managed_account_type()
                .address_pools()
                .into_iter()
                .find(|pool| pool.pool_type() == AddressPoolType::AbsentHardened)
                .expect("AbsentHardened pool");
            assert!(!pool.addresses()[&key.index].is_used());
            assert_eq!(pool.highest_used(), expected_highest);
        }
    }

    #[test]
    fn should_refuse_a_platform_node_key_without_a_hardened_pool() {
        let wallet = provider_key_test_wallet();
        let keys = derive_platform_node_public_keys(&wallet, Network::Testnet, 1)
            .expect("platform-node derivation");
        let mut info = ManagedWalletInfo::from_wallet(&wallet, 0);
        let account = info
            .accounts
            .provider_platform_keys
            .as_mut()
            .expect("managed platform-node account must exist");
        for pool in account.managed_account_type_mut().address_pools_mut() {
            *pool = AddressPool::new_without_generation(
                pool.base_path().clone(),
                AddressPoolType::Absent,
                pool.gap_limit(),
                pool.network(),
            );
        }

        let key = &keys[0];
        let address = Address::new(
            Network::Testnet,
            Payload::PubkeyHash(PubkeyHash::from_byte_array(key.node_id)),
        );
        let result = insert_platform_node_key(
            &mut info,
            Network::Testnet,
            key.index,
            address.clone(),
            key.public_key,
            false,
        );
        assert!(matches!(
            result,
            Err(PlatformNodePoolError::MissingHardenedPool)
        ));
    }

    #[test]
    fn should_build_same_entry_as_populate_platform_node_pool() {
        let wallet = provider_key_test_wallet();
        let keys = derive_platform_node_public_keys(&wallet, Network::Testnet, 2)
            .expect("platform-node derivation");

        let mut populated_info = ManagedWalletInfo::from_wallet(&wallet, 0);
        populate_platform_node_pool(&mut populated_info, &keys, Network::Testnet)
            .expect("populate platform-node pool");
        let populated_pool = platform_node_pool(&mut populated_info).expect("populated pool");

        let mut direct_info = ManagedWalletInfo::from_wallet(&wallet, 0);
        let direct_pool = platform_node_pool(&mut direct_info).expect("direct pool");
        for key in &keys {
            let address = Address::new(
                Network::Testnet,
                Payload::PubkeyHash(PubkeyHash::from_byte_array(key.node_id)),
            );
            insert_platform_node_entry(
                direct_pool,
                Network::Testnet,
                key.index,
                address,
                key.public_key,
                false,
            )
            .expect("insert platform-node entry");
        }

        let expected_account_path =
            AccountType::ProviderPlatformKeys.derivation_path(Network::Testnet);
        for key in &keys {
            let from_populate = populated_pool
                .addresses()
                .get(&key.index)
                .expect("populated entry");
            let from_entry = direct_pool
                .addresses()
                .get(&key.index)
                .expect("direct entry");
            let mut expected_path = expected_account_path.clone();
            expected_path.push(ChildNumber::Hardened(
                ChildIndex::new(key.index).expect("valid hardened child index"),
            ));
            let expected_address: Address = Address::new(
                Network::Testnet,
                Payload::PubkeyHash(PubkeyHash::from_byte_array(key.node_id)),
            );
            let expected_public_key = Some(PublicKeyType::EdDSA(key.public_key.to_vec()));

            assert_eq!(from_entry.address, expected_address);
            assert_eq!(from_entry.path, expected_path);
            assert_eq!(from_entry.public_key, expected_public_key);
            assert_eq!(from_entry.state, AddressState::Available);
            assert_eq!(from_entry.address, from_populate.address);
            assert_eq!(from_entry.path, from_populate.path);
            assert_eq!(from_entry.public_key, from_populate.public_key);
            assert_eq!(from_entry.state, from_populate.state);
        }
    }

    #[test]
    fn should_map_invalid_hardened_child_index_to_invalid_child_index() {
        let wallet = provider_key_test_wallet();
        let mut wallet_info = ManagedWalletInfo::from_wallet(&wallet, 0);
        let pool = platform_node_pool(&mut wallet_info).expect("AbsentHardened pool");
        let address = Address::new(
            Network::Testnet,
            Payload::PubkeyHash(PubkeyHash::from_byte_array([0x42; 20])),
        );
        let invalid_index = 1 << 31;

        let err = insert_platform_node_entry(
            pool,
            Network::Testnet,
            invalid_index,
            address,
            [0x24; 32],
            false,
        )
        .expect_err("hardened child index >= 2^31 must fail");

        assert!(matches!(
            err,
            PlatformNodePoolError::InvalidChildIndex { index, .. } if index == invalid_index
        ));
    }

    #[test]
    fn should_restore_keyless_platform_node_entry_preserving_state_and_existing_key() {
        let wallet = provider_key_test_wallet();
        let keys = derive_platform_node_public_keys(&wallet, Network::Testnet, 2)
            .expect("platform-node derivation");
        let mut wallet_info = ManagedWalletInfo::from_wallet(&wallet, 0);
        let pool = platform_node_pool(&mut wallet_info).expect("AbsentHardened pool");

        let addr0 = Address::new(
            Network::Testnet,
            Payload::PubkeyHash(PubkeyHash::from_byte_array(keys[0].node_id)),
        );
        let addr1 = Address::new(
            Network::Testnet,
            Payload::PubkeyHash(PubkeyHash::from_byte_array(keys[1].node_id)),
        );
        let mut expected_path0 =
            AccountType::ProviderPlatformKeys.derivation_path(Network::Testnet);
        expected_path0.push(ChildNumber::Hardened(ChildIndex::ZERO));

        // 1. Keyless restore into an empty slot records the hardened path and Reserved state.
        restore_platform_node_entry(
            pool,
            Network::Testnet,
            0,
            addr0.clone(),
            None,
            AddressState::Reserved { at: 42 },
        )
        .expect("restore reserved keyless entry");
        let entry0 = pool.addresses().get(&0).expect("restored keyless entry");
        assert_eq!(entry0.address, addr0);
        assert_eq!(entry0.public_key, None);
        assert_eq!(entry0.path, expected_path0);
        assert_eq!(entry0.state, AddressState::Reserved { at: 42 });

        // 2. Typed restore records EdDSA public key and Available state.
        restore_platform_node_entry(
            pool,
            Network::Testnet,
            1,
            addr1.clone(),
            Some(keys[1].public_key),
            AddressState::Available,
        )
        .expect("restore typed entry");
        let expected_key1 = Some(PublicKeyType::EdDSA(keys[1].public_key.to_vec()));
        assert_eq!(pool.addresses()[&1].public_key, expected_key1);
        assert_eq!(pool.addresses()[&1].state, AddressState::Available);

        // 3. Keyless restore over an existing slot preserves its public key while updating state.
        restore_platform_node_entry(
            pool,
            Network::Testnet,
            1,
            addr1.clone(),
            None,
            AddressState::Used,
        )
        .expect("restore keyless overlay preserving existing key");
        let entry1 = pool.addresses().get(&1).expect("updated entry");
        assert_eq!(entry1.address, addr1);
        assert_eq!(entry1.public_key, expected_key1);
        assert_eq!(entry1.state, AddressState::Used);
        assert_eq!(pool.highest_used(), Some(1));

        // 4. Invalid hardened child index is rejected with InvalidChildIndex.
        let invalid_index = 1 << 31;
        let err = restore_platform_node_entry(
            pool,
            Network::Testnet,
            invalid_index,
            Address::new(
                Network::Testnet,
                Payload::PubkeyHash(PubkeyHash::from_byte_array([0x55; 20])),
            ),
            None,
            AddressState::Available,
        )
        .expect_err("hardened child index >= 2^31 must fail");
        assert!(matches!(
            err,
            PlatformNodePoolError::InvalidChildIndex { index, .. } if index == invalid_index
        ));
    }

    #[test]
    fn should_not_retain_existing_key_when_restoring_keyless_entry_at_different_address() {
        let wallet = provider_key_test_wallet();
        let keys = derive_platform_node_public_keys(&wallet, Network::Testnet, 2)
            .expect("platform-node derivation");
        let mut wallet_info = ManagedWalletInfo::from_wallet(&wallet, 0);
        let pool = platform_node_pool(&mut wallet_info).expect("AbsentHardened pool");

        let addr0 = Address::new(
            Network::Testnet,
            Payload::PubkeyHash(PubkeyHash::from_byte_array(keys[0].node_id)),
        );
        let addr1 = Address::new(
            Network::Testnet,
            Payload::PubkeyHash(PubkeyHash::from_byte_array(keys[1].node_id)),
        );

        restore_platform_node_entry(
            pool,
            Network::Testnet,
            0,
            addr0,
            Some(keys[0].public_key),
            AddressState::Available,
        )
        .expect("seed typed entry at index 0");

        restore_platform_node_entry(
            pool,
            Network::Testnet,
            0,
            addr1.clone(),
            None,
            AddressState::Reserved { at: 99 },
        )
        .expect("overwrite index 0 with keyless entry at a different address");

        let entry = pool.addresses().get(&0).expect("entry at index 0");
        assert_eq!(entry.address, addr1);
        assert_eq!(entry.public_key, None);
        assert_eq!(entry.state, AddressState::Reserved { at: 99 });
    }
}
