//! Classic Dash **signed message** production.
//!
//! [`CoreWallet::sign_message`] signs an arbitrary short string with the
//! private key behind one of the wallet's own P2PKH addresses and returns the
//! base64 signature. Same semantics as dashj's `ECKey.signMessage` and Dash
//! Core's `signmessage` RPC, so a signature produced here verifies with
//! `verifymessage` and with any dashj-based verifier.
//!
//! ## The format
//!
//! The digest is `SHA256d(DASH_SIGNED_MSG_PREFIX ‖ varint(len(msg)) ‖ msg)`,
//! where the prefix is the historical `"\x19DarkCoin Signed Message:\n"` —
//! **not** `"Dash"`. Dash inherited the string from its pre-rename days and it
//! is consensus-visible in every existing verifier, so it can never be updated.
//! [`dashcore::sign_message::signed_msg_hash`] owns that construction; nothing
//! here re-implements it.
//!
//! The signature is the 65-byte BIP-137-style recoverable form —
//! `header ‖ r ‖ s`, with `header = 27 + recovery_id + 4` (the `+ 4` marking a
//! compressed public key) — base64-encoded. Verification recovers the public
//! key from the digest and compares its `PubkeyHash` to the address, which is
//! why the recovery id has to be right and why only P2PKH addresses are
//! signable: no other payload has a defined recovery comparison.
//!
//! ## Why the recovery id is found by trial
//!
//! [`Signer`] is a *plain*-ECDSA interface: `sign_ecdsa` hands back a
//! non-recoverable [`EcdsaSignature`] plus the compressed public key, which is
//! all a P2PKH `scriptSig` needs. The recovery id is not recoverable from that
//! pair analytically, so it is found by trying all four candidates and keeping
//! the one that recovers the signer's own public key — exactly what dashj's
//! `ECKey.findRecoveryId` does. Keeping the trial here means every signer
//! backend (Keystore, Keychain, hardware) gets signed-message support without
//! growing a recoverable-signing method it would have to implement.
//!
//! ## Consumer
//!
//! The Android wallet's CrowdNode integration signs short strings — withdrawal
//! amounts, the account email — which CrowdNode verifies server-side against
//! the address that funded the account. That is a *proof of address ownership*,
//! not a spend: nothing is selected, reserved, broadcast, or persisted, and the
//! wallet-manager lock is held only long enough to resolve a derivation path.

use std::str::FromStr;

use dashcore::address::Payload;
use dashcore::crypto::ecdsa::{EcdsaPublicKey, EcdsaRecSignature};
use dashcore::sign_message::{self, signed_msg_hash};
use dashcore::{Address as DashAddress, AddressType, PublicKey as DashPublicKey};
use key_wallet::managed_account::managed_account_trait::ManagedAccountTrait;
use key_wallet::signer::{Signer, SignerMethod};
use key_wallet::ManagedAccountType;

use crate::broadcaster::TransactionBroadcaster;
use crate::error::{PlatformWalletError, SIGNER_KEY_UNAVAILABLE_PREFIX};
use crate::wallet::core::CoreWallet;

/// Every recovery id a compact ECDSA signature can carry. Ids 2 and 3 encode an
/// overflowing `r` (x-coordinate ≥ the curve order), astronomically improbable
/// but valid, so all four are tried rather than just 0 and 1.
const RECOVERY_IDS: [i32; 4] = [0, 1, 2, 3];

/// Whether a funds account can be *signed for* by the local mnemonic.
///
/// Only `DashpayExternalAccount`s are watch-only: they hold a **contact's**
/// receiving addresses (we keep the contact's xpub to build payments *to* them
/// and to watch that side), so no private key of ours derives their addresses
/// and signing for them would fail. Every other funds account
/// (BIP44 / BIP32 / CoinJoin / DashPay-receiving) comes from our own seed.
///
/// This is a **signability** filter and nothing more. A watch-only account must
/// be refused even when a caller names its address explicitly.
///
/// Deliberately a private local helper rather than a shared one: the
/// funding-privacy work introduces `wallet::funding_privacy::
/// is_signable_funding_account` with this exact body and semantics, but that
/// module does not exist on this branch. Keeping the predicate here — same
/// name, same body — means the two converge to a single call site by deleting
/// this function when that module lands, with no behavior change to review.
/// Funding accounts whose keys this wallet can sign for: everything except
/// the DashPay external (watch-only, contact-owned) accounts. Shared with the
/// masternode payout-key lookup.
pub(crate) fn is_signable_funding_account(managed_type: &ManagedAccountType) -> bool {
    !matches!(
        managed_type,
        ManagedAccountType::DashpayExternalAccount { .. }
    )
}

impl<B: TransactionBroadcaster + ?Sized> CoreWallet<B> {
    /// Sign `message` with the private key behind `address` and return the
    /// base64 signature — a classic Dash signed message, verifiable by Dash
    /// Core's `verifymessage` RPC, dashj's `ECKey.verifyMessage`, and
    /// CrowdNode's server-side check.
    ///
    /// `address` must be a P2PKH address of THIS wallet, on this wallet's
    /// network, belonging to a *signable* funds account (BIP44 / BIP32 /
    /// CoinJoin / DashPay-receiving). A watch-only DashPay **external** account
    /// holds a contact's addresses whose keys we never had, so it is refused
    /// like any other unowned address —
    /// [`MessageSigningKeyUnavailable`](PlatformWalletError::MessageSigningKeyUnavailable),
    /// which the FFI surfaces as `ErrorSigningKeyUnavailable`.
    ///
    /// Not a spend: no UTXO is selected, reserved, or spent, and the accounts
    /// are visited only to look ONE address up.
    ///
    /// # Arguments
    ///
    /// * `address` — the P2PKH address whose key signs. Must be one of this
    ///   wallet's own, already present in an account's address pool (i.e.
    ///   generated — a gap-limit address the wallet has never derived is not
    ///   findable and is refused).
    /// * `message` — the string to sign, verbatim. It is length-prefixed into
    ///   the digest, so trailing whitespace and newlines are significant; the
    ///   verifier must be handed the identical bytes.
    /// * `signer` — the ECDSA signer that holds the key material (the
    ///   Keystore/Keychain-backed `MnemonicResolverCoreSigner` in production).
    ///   No private key crosses the boundary. It must advertise
    ///   [`SignerMethod::Digest`]; a `Transaction`-only backend cannot sign a
    ///   message and is refused with
    ///   [`MessageSigningFailed`](PlatformWalletError::MessageSigningFailed)
    ///   before it is invoked. A signer that reports its key missing — the
    ///   reserved key-unavailable marker at position 0 of its error rendering,
    ///   as `MnemonicResolverCoreSigner::NotFound` does when the keychain holds
    ///   no mnemonic — surfaces as
    ///   [`MessageSigningKeyUnavailable`](PlatformWalletError::MessageSigningKeyUnavailable),
    ///   the same typed condition as an unowned address.
    ///
    /// # Determinism
    ///
    /// key-wallet's signers produce RFC6979 deterministic, low-s normalized
    /// signatures, so the same `(address, message)` pair on the same seed always
    /// yields the same base64 — which is what lets the roundtrip test pin a
    /// golden vector.
    pub async fn sign_message<S: Signer>(
        &self,
        address: &str,
        message: &str,
        signer: &S,
    ) -> Result<String, PlatformWalletError> {
        // Resolve the address to a leaf derivation path under a READ lock, then
        // release it: the signer round-trip below can be a Keystore/Keychain
        // call (or a hardware round-trip) and must not hold the wallet-manager
        // lock, which every balance read and send path also needs. Nothing is
        // mutated here, so there is no validate-then-mutate window to protect.
        let (target, path) = {
            let wm = self.wallet_manager.read().await;
            let (_, info) = wm
                .get_wallet_and_info(&self.wallet_id)
                .ok_or_else(|| PlatformWalletError::WalletNotFound(hex::encode(self.wallet_id)))?;

            // The wallet's own network, not `self.network()` (the SDK's): the
            // address must be checked against the keys it could belong to.
            let network = info.core_wallet.network();

            let parsed = DashAddress::from_str(address).map_err(|e| {
                PlatformWalletError::MessageSigningAddressInvalid {
                    address: address.to_string(),
                    reason: format!("not a valid Dash address: {e}"),
                }
            })?;
            let target = parsed.require_network(network).map_err(|e| {
                PlatformWalletError::MessageSigningAddressInvalid {
                    address: address.to_string(),
                    reason: format!("encoded for another network than {network:?}: {e}"),
                }
            })?;
            if target.address_type() != Some(AddressType::P2pkh) {
                return Err(PlatformWalletError::MessageSigningAddressInvalid {
                    address: address.to_string(),
                    reason: format!(
                        "signed messages verify by recovering a public key and comparing its \
                         PubkeyHash, so only P2PKH addresses can sign; this is {:?}",
                        target.address_type()
                    ),
                });
            }

            // PRIVACY-DOMAIN-OK: this iterates funds accounts to LOOK ONE
            // ADDRESS UP and stops at the first pool that owns it. No UTXO is
            // selected, no value moves, and no transaction is built, so there is
            // no on-chain link to create and nothing is accumulated across
            // accounts. Watch-only accounts are skipped because their keys are a
            // contact's, not ours.
            let path = info
                .core_wallet
                .accounts
                .all_funding_accounts()
                .into_iter()
                .filter(|acc| is_signable_funding_account(acc.managed_account_type()))
                .find_map(|acc| acc.address_derivation_path(&target))
                .ok_or_else(|| PlatformWalletError::MessageSigningKeyUnavailable {
                    address: target.to_string(),
                })?;

            (target, path)
        };

        // `Signer` advertises the methods it can perform and assigns dispatch to
        // the CALLER: `sign_ecdsa` is documented as valid only when the backend
        // supports `SignerMethod::Digest`. A classic signed message is
        // inherently a host-computed-digest operation — there is no transaction
        // for a device to re-hash and display — so a `Transaction`-only backend
        // (a hardware wallet whose whole policy is to never blind-sign) cannot
        // serve this call, and asking it to would defeat that policy.
        //
        // Refused here rather than left to the backend because an unadvertised
        // method has no defined behavior: an implementation may reject it, panic
        // because it believed the method unreachable, or — worst — blind-sign
        // anyway. Mirrors the identical pre-check key-wallet performs before its
        // own `sign_ecdsa` dispatch in `TransactionSigner::sig_and_pubkey`.
        if !signer.supports(SignerMethod::Digest) {
            return Err(PlatformWalletError::MessageSigningFailed {
                address: target.to_string(),
                reason: format!(
                    "signer backend cannot sign message digests: it advertises {:?}, but a \
                     classic signed message requires {:?}",
                    signer.supported_methods(),
                    SignerMethod::Digest,
                ),
            });
        }

        let hash = signed_msg_hash(message);
        // `sign_ecdsa`'s error is the associated type `S::Error`, bounded only
        // by `Display + Send + Sync + 'static` — there is no enum to match, so
        // `preserve_signer_key_unavailable_or` (which takes a `dash_sdk::Error`
        // and serves the state-transition signing paths) does not apply here.
        // The one typed signal a `Display`-only surface can carry is the
        // reserved machine marker a signer stamps at POSITION 0 of its own
        // rendering (`MnemonicResolverCoreSigner::NotFound` in production), so
        // key unavailability is recognized by that position-0 check — never a
        // substring sniff — and it must happen BEFORE the
        // "signer rejected the digest at {path}: " context is prepended, which
        // would push the marker mid-string where no permitted check can see it.
        let (signature, public_key) = signer
            .sign_ecdsa(&path, hash.to_byte_array())
            .await
            .map_err(|e| {
                let rendered = e.to_string();
                if rendered.starts_with(SIGNER_KEY_UNAVAILABLE_PREFIX) {
                    PlatformWalletError::MessageSigningKeyUnavailable {
                        address: target.to_string(),
                    }
                } else {
                    PlatformWalletError::MessageSigningFailed {
                        address: target.to_string(),
                        reason: format!("signer rejected the digest at {path}: {rendered}"),
                    }
                }
            })?;

        // Signers return compressed public keys, so the address the signed
        // message will verify against is `P2PKH(compressed(pubkey))`.
        let dash_public_key = DashPublicKey {
            inner: public_key,
            compressed: true,
        };

        // The address a verifier will derive must be the address the caller
        // asked for. If path resolution ever hands back the wrong leaf, this is
        // the difference between a clear failure and silently vouching for an
        // address with someone else's key. Compared on the payload so the check
        // is network-independent.
        if *target.payload() != Payload::p2pkh(&dash_public_key) {
            return Err(PlatformWalletError::MessageSigningFailed {
                address: target.to_string(),
                reason: format!(
                    "the key at {path} does not own this address — its public key hashes to a \
                     different P2PKH payload"
                ),
            });
        }

        let recoverable = RECOVERY_IDS
            .into_iter()
            .filter_map(|id| EcdsaRecSignature::from_parts(signature, id as u8, true).ok())
            .find(|candidate| {
                EcdsaPublicKey::recover(hash.as_byte_array(), candidate)
                    .is_ok_and(|recovered| recovered == public_key)
            })
            .ok_or_else(|| PlatformWalletError::MessageSigningFailed {
                address: target.to_string(),
                reason: "no recovery id in 0..=3 recovers the signing public key".to_string(),
            })?;

        Ok(sign_message::to_base64(recoverable))
    }
}

#[cfg(test)]
mod tests;
