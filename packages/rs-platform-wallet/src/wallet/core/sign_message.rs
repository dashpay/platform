//! Classic Dash **signed message** production.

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

const RECOVERY_IDS: [i32; 4] = [0, 1, 2, 3];

/// Whether a funds account can be *signed for* by the local mnemonic.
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

        let dash_public_key = DashPublicKey {
            inner: public_key,
            compressed: true,
        };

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
