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

use dashcore::bls_sig_utils::BlsScheme;
use dashcore::eddsa::{EddsaPkBytes, EddsaPkHash, EddsaSecretKey};
use key_wallet::account::derivation::AccountDerivation;
use key_wallet::account::{AccountType, BLSAccount, EdDSAAccount};
use key_wallet::bip32::{ChildIndex, ChildNumber, ExtendedPrivKey};
use key_wallet::managed_account::address_pool::AddressPoolType;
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

/// Insert a pre-derived platform-node (Ed25519) key batch into the
/// managed `ProviderPlatformKeys` pool of a `ManagedWalletInfo` so those
/// keys flow out as ordinary typed [`PublicKeyType::EdDSA`] address rows.
///
/// Called at registration (`PlatformWalletManager::register_wallet`),
/// AFTER `ManagedWalletInfo::from_wallet` has created the (empty)
/// platform-node account but BEFORE the address-pool snapshot is taken,
/// so the EdDSA keys ride the normal address-persistence pipeline (they
/// are persisted as typed core-address rows, restored by
/// `restore_core_address_pools`) and the in-memory pool matches what a
/// restore reconstructs. SLIP-10 Ed25519 is hardened-only, so this pool
/// can never be extended later from the account xpub — this one-time
/// registration-side population is the only source of these keys.
///
/// Each entry becomes a pool address keyed by its hardened index: the
/// address is the P2PKH payload of the entry's 20-byte platform node id
/// (`SHA256(pubkey)[..20]`, rust-dashcore #884), the path is the
/// `ProviderPlatformKeys` account path plus the hardened index, and the
/// typed key is `PublicKeyType::EdDSA(pubkey)`. The `node_id` field is
/// trusted here — it was just computed by
/// [`derive_platform_node_public_keys`] from the same pubkey. Mirrors the
/// `AddressInfo` shape key-wallet's own EdDSA pool derivation produces, so
/// a freshly-registered wallet and a restored one carry byte-identical
/// pool entries.
///
/// A no-op when the wallet has no managed platform-node account or no
/// `AbsentHardened` pool on it.
///
/// # Errors
/// [`PlatformWalletError::KeyDerivation`] if the `ProviderPlatformKeys`
/// account derivation path or a hardened child index cannot be built, or
/// the pool refuses a key whose address it already holds at another index.
#[cfg(feature = "eddsa")]
pub fn populate_platform_node_pool(
    wallet_info: &mut key_wallet::wallet::managed_wallet_info::ManagedWalletInfo,
    keys: &[ProviderPlatformNodePubKey],
    network: key_wallet::Network,
) -> Result<(), PlatformWalletError> {
    use key_wallet::managed_account::address_pool::{AddressPoolType, AddressState, PublicKeyType};
    use key_wallet::managed_account::managed_account_trait::ManagedAccountTrait;
    use key_wallet::AddressInfo;

    if keys.is_empty() {
        return Ok(());
    }
    let Some(account) = wallet_info.accounts.provider_platform_keys.as_mut() else {
        return Ok(());
    };

    let account_path = AccountType::ProviderPlatformKeys.derivation_path(network);
    let base_children: Vec<key_wallet::bip32::ChildNumber> = account_path.as_ref().to_vec();

    let mut infos: Vec<AddressInfo> = Vec::with_capacity(keys.len());
    for key in keys {
        // Trust the entry's node id — it was just derived from `public_key`.
        let payload = dashcore::address::Payload::PubkeyHash(
            dashcore::PubkeyHash::from_byte_array(key.node_id),
        );
        let address = dashcore::Address::new(network, payload);
        let child = ChildIndex::new(key.index)
            .map(ChildNumber::Hardened)
            .map_err(|e| {
                PlatformWalletError::KeyDerivation(format!(
                    "failed to build hardened child index {}: {e:?}",
                    key.index
                ))
            })?;
        let mut children = base_children.clone();
        children.push(child);
        let path = key_wallet::bip32::DerivationPath::from(children);
        infos.push(AddressInfo {
            address,
            public_key: Some(PublicKeyType::EdDSA(key.public_key.to_vec())),
            index: key.index,
            path,
            state: AddressState::Available,
        });
    }

    // The platform-node pool is `AbsentHardened` (SLIP-10 hardened-only).
    if let Some(pool) = account
        .managed_account_type_mut()
        .address_pools_mut()
        .into_iter()
        .find(|p| p.pool_type() == AddressPoolType::AbsentHardened)
    {
        // Insert into a copy and keep it only once every key landed, so a
        // refused key leaves the pool untouched.
        let mut staged = pool.clone();
        for info in infos {
            let index = info.index;
            staged.insert(info).map_err(|e| {
                PlatformWalletError::KeyDerivation(format!(
                    "failed to store platform node key {index} in its pool: {e}"
                ))
            })?;
        }
        *pool = staged;
    }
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
mod tests;
