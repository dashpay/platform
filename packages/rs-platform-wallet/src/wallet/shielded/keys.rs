//! Orchard key management for the shielded wallet.
//!
//! Provides [`OrchardKeySet`] which derives the full ZIP-32 key hierarchy
//! from a wallet seed. The derivation path follows the Zcash Orchard spec:
//!
//!   `m / 32' / coin_type' / account'`
//!
//! where `coin_type` is 5 for Dash mainnet and 1 for testnet (BIP-44).
//!
//! All key types are re-exported from `grovedb_commitment_tree` which
//! wraps the upstream `orchard` crate.

use dashcore::Network;
use grovedb_commitment_tree::{
    FullViewingKey, IncomingViewingKey, OutgoingViewingKey, PaymentAddress,
    PreparedIncomingViewingKey, Scope, SpendAuthorizingKey, SpendingKey,
};
use platform_encryption::{
    is_shielded_contact_index, shielded_contact_index, shielded_contact_index_key,
    SHIELDED_DIVERSIFIER_INDEX_LEN,
};
use zip32::{AccountId, DiversifierIndex};

use crate::error::PlatformWalletError;

/// Dash coin types per BIP-44.
const DASH_COIN_TYPE_MAINNET: u32 = 5;
const DASH_COIN_TYPE_TESTNET: u32 = 1;

/// ZIP-32 derived Orchard key hierarchy.
///
/// Contains the key material needed for shielded sync and address
/// generation. The master `SpendingKey` is intentionally not retained:
/// it is derived inside [`Self::from_seed`] only long enough to extract
/// the FVK / ASK / IVK / OVK and is dropped before this struct is
/// returned. Spend authorization for an actual transaction re-derives
/// the SK transiently from the wallet seed via the host signer.
///
/// - `full_viewing_key` — derived from SK, can view all transactions
/// - `spend_auth_key` — signs individual spend authorizations
/// - `incoming_viewing_key` — detects incoming notes (trial decryption)
/// - `outgoing_viewing_key` — recovers sent notes (wallet recovery)
/// - `default_address` — the default payment address at index 0
pub struct OrchardKeySet {
    /// Full viewing key derived from the spending key.
    pub full_viewing_key: FullViewingKey,
    /// Spend authorization key for signing spends. Crate-private.
    pub(crate) spend_auth_key: SpendAuthorizingKey,
    /// Incoming viewing key for trial decryption.
    pub incoming_viewing_key: IncomingViewingKey,
    /// Outgoing viewing key for wallet recovery.
    pub outgoing_viewing_key: OutgoingViewingKey,
    /// Default payment address (index 0, external scope).
    pub default_address: PaymentAddress,
}

impl OrchardKeySet {
    /// Derive the full Orchard key set from a wallet seed.
    ///
    /// The `seed` should be the BIP-39 seed bytes (typically 64 bytes).
    /// ZIP-32 requires master seeds of 32-252 bytes; the underlying
    /// `SpendingKey::from_zip32_seed` does not enforce that bound
    /// itself, so it is checked here.
    ///
    /// # Errors
    ///
    /// Returns an error if the seed length is out of range or the
    /// ZIP-32 derivation fails (e.g. the derived key is the zero
    /// scalar).
    pub fn from_seed(
        seed: &[u8],
        network: Network,
        account: u32,
    ) -> Result<Self, PlatformWalletError> {
        if seed.len() < 32 || seed.len() > 252 {
            return Err(PlatformWalletError::ShieldedKeyDerivation(format!(
                "seed must be 32..=252 bytes per ZIP-32, got {}",
                seed.len()
            )));
        }

        let coin_type = match network {
            Network::Mainnet => DASH_COIN_TYPE_MAINNET,
            _ => DASH_COIN_TYPE_TESTNET,
        };

        let account_id = AccountId::try_from(account).map_err(|_| {
            PlatformWalletError::ShieldedKeyDerivation(format!(
                "invalid account index: {}",
                account
            ))
        })?;

        let sk = SpendingKey::from_zip32_seed(seed, coin_type, account_id).map_err(|e| {
            PlatformWalletError::ShieldedKeyDerivation(format!("ZIP-32 derivation failed: {}", e))
        })?;

        let fvk = FullViewingKey::from(&sk);
        let ask = SpendAuthorizingKey::from(&sk);
        let ivk = fvk.to_ivk(Scope::External);
        let ovk = fvk.to_ovk(Scope::External);
        let default_address = fvk.address_at(0u32, Scope::External);
        // `sk` falls out of scope here. The FVK / ASK / IVK / OVK
        // already capture every quantity the wallet needs; spend
        // authorization is re-derived transiently from the wallet
        // seed via the host signer at sign time. (Orchard
        // `SpendingKey` is `Copy`, so explicit zeroization of this
        // local would require wrapping in `Zeroizing`; revisit when
        // the spend signer lands.)

        Ok(Self {
            full_viewing_key: fvk,
            spend_auth_key: ask,
            incoming_viewing_key: ivk,
            outgoing_viewing_key: ovk,
            default_address,
        })
    }

    /// Derive a payment address at the given diversifier index.
    pub fn address_at(&self, index: u32) -> PaymentAddress {
        self.full_viewing_key.address_at(index, Scope::External)
    }

    /// Prepare the incoming viewing key for efficient trial decryption.
    ///
    /// `PreparedIncomingViewingKey` pre-computes values that are reused
    /// across many trial decryption attempts, making batch scanning faster.
    pub fn prepared_ivk(&self) -> PreparedIncomingViewingKey {
        PreparedIncomingViewingKey::new(&self.incoming_viewing_key)
    }

    /// Strip the spend-authorizing key and return only the
    /// viewing-grade material. Used to populate the
    /// network-scoped shielded coordinator's account registry —
    /// the coordinator runs sync (trial-decrypt + tree append +
    /// nullifier scan), none of which needs spend authority, so
    /// keeping the ASK on the per-wallet side preserves the
    /// privilege separation. Spend operations re-attach the ASK
    /// by passing the full [`OrchardKeySet`] back into the
    /// coordinator's spend methods at call time.
    pub fn viewing_keys(&self) -> AccountViewingKeys {
        AccountViewingKeys {
            full_viewing_key: self.full_viewing_key.clone(),
            incoming_viewing_key: self.incoming_viewing_key.clone(),
            prepared_ivk: self.prepared_ivk(),
            outgoing_viewing_key: self.outgoing_viewing_key.clone(),
            default_address: self.default_address,
        }
    }
}

/// Viewing-grade subset of an [`OrchardKeySet`] — the material
/// needed to detect, decrypt, and recover Orchard notes, with no
/// ability to authorize a spend.
///
/// The network-scoped shielded coordinator holds these for every
/// bound `(walletId, accountIndex)`; it never sees a
/// `SpendAuthorizingKey`. Spend operations re-derive the full
/// [`OrchardKeySet`] (ASK included) from the wallet seed for the
/// duration of that call only.
///
/// The whole struct is a pure function of the 96-byte raw FVK
/// encoding ([`Self::to_fvk_bytes`] / [`Self::from_fvk_bytes`]),
/// which is what hosts persist so a later launch can rebind the
/// shielded sub-wallet without touching the wallet seed.
#[derive(Clone)]
pub struct AccountViewingKeys {
    pub full_viewing_key: FullViewingKey,
    pub incoming_viewing_key: IncomingViewingKey,
    /// Pre-computed for fast trial-decrypt across many notes per
    /// sync pass. Cached at registration time so the sync loop
    /// doesn't pay [`PreparedIncomingViewingKey::new`] per pass.
    pub prepared_ivk: PreparedIncomingViewingKey,
    pub outgoing_viewing_key: OutgoingViewingKey,
    pub default_address: PaymentAddress,
}

impl AccountViewingKeys {
    /// Derive the full viewing-grade set from an Orchard
    /// `FullViewingKey`. IVK / OVK / default address are all pure
    /// functions of the FVK (external scope, diversifier index 0 —
    /// the same choices [`OrchardKeySet::from_seed`] makes), so a
    /// persisted FVK alone reconstructs everything sync needs.
    pub fn from_full_viewing_key(fvk: FullViewingKey) -> Self {
        let ivk = fvk.to_ivk(Scope::External);
        let ovk = fvk.to_ovk(Scope::External);
        let default_address = fvk.address_at(0u32, Scope::External);
        let prepared_ivk = PreparedIncomingViewingKey::new(&ivk);
        Self {
            full_viewing_key: fvk,
            incoming_viewing_key: ivk,
            prepared_ivk,
            outgoing_viewing_key: ovk,
            default_address,
        }
    }

    /// The raw 96-byte FVK encoding (`ak ‖ nk ‖ rivk`) — the only
    /// bytes a host has to persist to reconstruct this struct.
    pub fn to_fvk_bytes(&self) -> [u8; 96] {
        self.full_viewing_key.to_bytes()
    }

    /// Reconstruct from a persisted raw 96-byte FVK encoding.
    ///
    /// # Errors
    ///
    /// Returns an error when the bytes are not a canonical FVK
    /// encoding (any component fails its curve / field check).
    pub fn from_fvk_bytes(bytes: &[u8; 96]) -> Result<Self, PlatformWalletError> {
        let fvk = FullViewingKey::from_bytes(bytes).ok_or_else(|| {
            PlatformWalletError::ShieldedKeyDerivation(
                "persisted Orchard full viewing key bytes are not a canonical encoding".to_string(),
            )
        })?;
        Ok(Self::from_full_viewing_key(fvk))
    }

    /// An external-scope payment address at a uniformly random diversifier
    /// index below 2^87, drawn from the OS CSPRNG. Index 0 (the default
    /// address) and every index of 2^87 or above (reserved for
    /// [`Self::contact_address`]) are redrawn, so the result is never the
    /// default address or a contact address.
    /// Every 11-byte Orchard diversifier index yields a valid address, so
    /// no other retry is needed. Writes no state: the scan finds notes to
    /// the returned address through the IVK, whatever its index.
    ///
    /// # Errors
    ///
    /// Returns an error when the OS CSPRNG fails.
    pub fn fresh_address(&self) -> Result<PaymentAddress, PlatformWalletError> {
        self.fresh_address_from(&mut dpp::dashcore::key::rand::rngs::OsRng)
    }

    /// [`Self::fresh_address`] with the index drawn from `rng`, so tests can
    /// script the redraws and a randomness failure.
    fn fresh_address_from<R: dpp::dashcore::key::rand::TryRngCore>(
        &self,
        rng: &mut R,
    ) -> Result<PaymentAddress, PlatformWalletError> {
        let mut index = [0u8; 11];
        while index == [0u8; 11] || is_shielded_contact_index(&index) {
            rng.try_fill_bytes(&mut index).map_err(|_| {
                PlatformWalletError::ShieldedKeyDerivation(
                    "shielded fresh address: randomness unavailable".to_string(),
                )
            })?;
        }
        Ok(self
            .full_viewing_key
            .address_at(zip32::DiversifierIndex::from(index), Scope::External))
    }

    /// Whether a 43-byte raw Orchard `recipient` is one of this account's
    /// own addresses, at any diversifier index. Orchard addresses are
    /// diversified, so this can't be a fixed-address comparison; it tests
    /// the recipient against the IVK via `diversifier_index`. A malformed
    /// recipient (wrong length / off-curve) returns `false` (treated as
    /// external) so a corrupt row can't silently mask a real send.
    pub(crate) fn is_own_recipient(&self, recipient: &[u8]) -> bool {
        let raw: [u8; 43] = match recipient.try_into() {
            Ok(b) => b,
            Err(_) => return false,
        };
        let Some(addr) =
            Option::<PaymentAddress>::from(PaymentAddress::from_raw_address_bytes(&raw))
        else {
            return false;
        };
        self.incoming_viewing_key.diversifier_index(&addr).is_some()
    }

    /// The shielded payment address this account gives the contact of one DashPay
    /// contact request: the external address at the diversifier index that the
    /// request's unique key (`owner_id`, `to_user_id`, `account_reference`) hashes to
    /// under this account's full viewing key ([`shielded_contact_index`]).
    ///
    /// The same request always gives the same address on every device holding the
    /// seed, with no allocation stored. Two requests share an address only if their
    /// 87-bit indices collide, which is negligible but not impossible: before sending
    /// a request the caller compares its index with those already given to other
    /// contacts and, on a match, sends it under another `account_reference` (see
    /// [`shielded_contact_index`]). `owner_id` is the identity that sends the request
    /// and owns this account, and `account_reference` the value the request publishes.
    pub fn contact_address(
        &self,
        owner_id: &[u8; 32],
        to_user_id: &[u8; 32],
        account_reference: u64,
    ) -> PaymentAddress {
        let index = self.contact_index(owner_id, to_user_id, account_reference);
        self.full_viewing_key
            .address_at(DiversifierIndex::from(index), Scope::External)
    }

    /// The diversifier index of [`Self::contact_address`] for the same request. Two
    /// requests get the same address exactly when they get the same index, so a wallet
    /// compares indices, which cost a hash, to check a new request against earlier ones.
    pub fn contact_index(
        &self,
        owner_id: &[u8; 32],
        to_user_id: &[u8; 32],
        account_reference: u64,
    ) -> [u8; SHIELDED_DIVERSIFIER_INDEX_LEN] {
        let index_key = shielded_contact_index_key(&self.to_fvk_bytes());
        shielded_contact_index(&index_key, owner_id, to_user_id, account_reference)
    }

    /// The diversifier index a payment address sits at in this account, when it lies
    /// in the range per-contact addresses use: `None` for an address of another
    /// account and for one below that range, such as the profile address.
    ///
    /// The index belongs to a contact only if [`Self::contact_address`] gives it for
    /// one of this account's contact requests; [`Self::fresh_address`] never returns
    /// an address in the range. A payment on a matching address is attributed to
    /// that contact, which is not proof of who paid: anyone who has learned the
    /// address can pay it.
    pub fn contact_index_of(
        &self,
        address: &PaymentAddress,
    ) -> Option<[u8; SHIELDED_DIVERSIFIER_INDEX_LEN]> {
        self.incoming_viewing_key
            .diversifier_index(address)
            .map(|index| *index.as_bytes())
            .filter(is_shielded_contact_index)
    }
}

#[cfg(test)]
mod tests;
