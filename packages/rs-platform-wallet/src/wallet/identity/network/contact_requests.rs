//! DashPay contact request lifecycle: send, sync, accept, reject.

use super::document::document_signing_key;
use super::key_selection::{SigningScope, WALLET_SIGNING_KEY_TYPES};
use super::signing_key::SigningAttempts;
use dpp::dashcore::crypto::ecdsa::EcdsaSecretKey;
use dpp::data_contract::document_type::accessors::DocumentTypeV0Getters;
use dpp::data_contract::document_type::DocumentTypeRef;
use dpp::document::DocumentV0Getters;
use dpp::identity::accessors::IdentityGettersV0;
use dpp::identity::identity_public_key::accessors::v0::IdentityPublicKeyGettersV0;
use dpp::identity::identity_public_key::Purpose;
use dpp::identity::signer::Signer;
use dpp::identity::Identity;
use dpp::identity::IdentityPublicKey;
use dpp::identity::KeyType;
use dpp::platform_value::Value;
use dpp::prelude::Identifier;

use super::contacts::{ExternalAccountRegistration, RegisterExternalError};
use super::sdk_writer::SendContactRequestParams;
use super::*;
use crate::broadcaster::TransactionBroadcaster;
use crate::changeset::{ContactChangeSet, SentContactRequestKey};
use crate::error::PlatformWalletError;
use crate::wallet::core::WalletGeneration;
pub(super) use crate::wallet::identity::state::managed_identity::predates;
use crate::wallet::identity::state::managed_identity::{freshness, SentContactRequestOutcome};
use crate::wallet::identity::types::dashpay::contact_request::ContactRequest;
use crate::wallet::identity::types::dashpay::established_contact::EstablishedContact;
use crate::wallet::identity::types::dashpay::profile::validated_shielded_address;
use crate::wallet::identity::ManagedIdentity;
use crate::wallet::persister::WalletPersister;
use crate::wallet::platform_wallet::{PlatformWalletInfo, WalletId};
use key_wallet_manager::WalletManager;
use std::sync::Arc;
use tokio::sync::RwLock;

use super::private_contact_requests::{apply_detached, generation_info_mut, with_journaled_marker};
use crate::broadcast_outcome::{
    broadcast_tracking_delivery, carries_consensus_rejection, BroadcastDelivery,
};
use dash_sdk::drive::query::{WhereClause, WhereOperator};
use dash_sdk::platform::dashpay::{PrivateContactRequest, SignedContactRequest};
use dash_sdk::platform::emergency_switches::StoppedKeyTypes;
use dash_sdk::platform::private_document_entries::PrivateDocumentEntries;
use dash_sdk::platform::private_document_scan::PrivateDocumentScan;
#[cfg(test)]
use dash_sdk::platform::private_document_seal::seal_private_document;
use dash_sdk::platform::private_document_seal::PrivateDocumentEntryRequest;
use dash_sdk::platform::transition::outcome::{OutcomeEvidence, TransitionOutcome};
use dash_sdk::platform::transition::waitable::Waitable;
use dash_sdk::platform::{DocumentQuery, FetchMany};
use dpp::document::Document;
use dpp::identity::KeyID;
use dpp::platform_value::BinaryData;
use dpp::state_transition::StateTransition;
use key_wallet::bip32::{ChildIndex, ExtendedPubKey};
use std::collections::BTreeMap;

const ENCRYPTED_SHIELDED_ADDRESS: &str = "encryptedShieldedAddress";

/// Supplies the wallet-HD key material the seedless contact-crypto paths need (the deferred-crypto
/// drain AND the live send/accept flow), without platform-wallet naming the concrete Keychain
/// signer (`MnemonicResolverCoreSigner` lives in `rs-sdk-ffi`, which platform-wallet does not
/// depend on). The glue crate implements this over the resolver-backed signer; tests implement it
/// with canned values. All methods take a **Rust-built** derivation path — path provenance stays in
/// Rust (the host derives at exactly the path it is handed), and no private scalar ever crosses
/// back into platform-wallet.
#[async_trait::async_trait]
pub trait ContactCryptoProvider {
    /// Extended public key at `path` (a generic derive-at-path): the DashPay
    /// receiving (friendship) xpub, and also the seed-binding self-check's
    /// BIP44 account-0 xpub ([`crate::PlatformWallet::verify_seed_binds`]).
    async fn receiving_xpub(
        &self,
        path: &key_wallet::bip32::DerivationPath,
    ) -> Result<key_wallet::bip32::ExtendedPubKey, PlatformWalletError>;

    /// Extended public keys at each of `paths`, in their order: what
    /// [`Self::receiving_xpub`] derives, for several paths at once. A provider
    /// backed by a seed it must resolve resolves it once for all of them.
    async fn extended_public_keys(
        &self,
        paths: &[key_wallet::bip32::DerivationPath],
    ) -> Result<Vec<key_wallet::bip32::ExtendedPubKey>, PlatformWalletError> {
        let mut keys = Vec::with_capacity(paths.len());
        for path in paths {
            keys.push(self.receiving_xpub(path).await?);
        }
        Ok(keys)
    }

    /// ECDH shared secret between our key at `path` and the contact's `peer`
    /// pubkey. Returned in [`zeroize::Zeroizing`] so the DIP-15 friendship AES
    /// key is scrubbed on drop — it stays wrapped through the send / accept /
    /// drain flows and is only dereferenced at the final crypto boundary.
    async fn ecdh_shared_secret(
        &self,
        path: &key_wallet::bip32::DerivationPath,
        peer: &secp256k1::PublicKey,
    ) -> Result<zeroize::Zeroizing<[u8; 32]>, PlatformWalletError>;

    /// Export the raw **auto-accept private key** at `path` (DIP-15 QR auto-accept) — the **one
    /// deliberate exception** to "the signer never returns a raw scalar." The auto-accept key is a
    /// shareable, expiry-bounded bearer credential the owner embeds in a QR (`dapk`), so it must
    /// leave the signer. `path` MUST be an auto-accept path (`m/9'/coin'/16'/expiry'`); the only
    /// caller is [`IdentityWallet::build_auto_accept_qr`], which builds it via
    /// `auto_accept_derivation_path`. The key authorizes only contact auto-acceptance — never
    /// payments or identity control.
    async fn export_auto_accept_private_key(
        &self,
        path: &key_wallet::bip32::DerivationPath,
    ) -> Result<EcdsaSecretKey, PlatformWalletError>;

    /// Export the raw **invitation-funding private key** at `path` (DIP-13 sub-feature `3'`) — the
    /// second deliberate raw-key export (alongside [`Self::export_auto_accept_private_key`]). The
    /// invitation hands this one-time voucher key to the invitee so they can register their own
    /// identity from the funded asset lock, so it must leave the signer. `path` MUST be an
    /// invitation path (`m/9'/coin'/5'/3'/funding_index'`); the signer gates on the full shape
    /// (feature `5'` is shared with the user's own identity keys — see
    /// `export_invitation_private_key` on the resolver signer). The only caller is
    /// [`IdentityWallet::create_invitation`].
    ///
    /// Defaulted to an "unsupported" error so adding this method is not a source-breaking change
    /// for existing provider implementations: providers that never create invitations need no
    /// override, and a create attempted through one fails loudly (the invitation cannot be packaged
    /// without the exported key) rather than at compile time. Invitation-capable providers override
    /// with the path-gated export.
    async fn export_invitation_private_key(
        &self,
        _path: &key_wallet::bip32::DerivationPath,
    ) -> Result<EcdsaSecretKey, PlatformWalletError> {
        Err(PlatformWalletError::InvalidIdentityData(
            "invitation private-key export is not supported by this crypto provider".to_string(),
        ))
    }

    /// DIP-15 `accountReference` for a send: the scalar at `path` (the sender's
    /// encryption key) keys the HMAC+mask over `compact_xpub`. Computed in the
    /// signer so the raw scalar never returns to platform-wallet.
    async fn account_reference(
        &self,
        path: &key_wallet::bip32::DerivationPath,
        compact_xpub: &[u8],
        account_index: u32,
        version: u32,
    ) -> Result<u32, PlatformWalletError>;

    /// Inverse of [`Self::account_reference`] — recover `(version, account_index)`
    /// from a masked reference using the same in-signer scalar at `path`. Used
    /// on re-send to read the previous rotation version.
    async fn unmask_account_reference(
        &self,
        path: &key_wallet::bip32::DerivationPath,
        compact_xpub: &[u8],
        account_reference: u32,
    ) -> Result<(u32, u32), PlatformWalletError>;

    /// DIP-15 contactInfo **seal** — encrypt the contact id (`encToUserId`, AES-256-ECB) and the
    /// private-data plaintext (`privateData`, AES-256-CBC with `private_data_iv`) under the two
    /// hardened-child keys derived from `root_path` (the identity-auth path; the signer extends it
    /// internally with the DIP-15 `65536'`/`65537'` feature children + `derivation_index'`). The
    /// AES keys + scalars stay in the signer; only ciphertext returns.
    ///
    /// `root_path` MUST be built in Rust via `identity_auth_derivation_path_for_type` (never
    /// assembled by the host) — a wrong root silently produces contactInfo no client can decrypt.
    async fn contact_info_seal(
        &self,
        root_path: &key_wallet::bip32::DerivationPath,
        derivation_index: u32,
        contact_id: &[u8; 32],
        private_data_plaintext: &[u8],
        private_data_iv: &[u8; 16],
    ) -> Result<ContactInfoSealed, PlatformWalletError>;

    /// Inverse of [`Self::contact_info_seal`] — recover the contact id + private-data plaintext
    /// from the on-chain ciphertexts at `root_path` / `derivation_index`.
    async fn contact_info_open(
        &self,
        root_path: &key_wallet::bip32::DerivationPath,
        derivation_index: u32,
        enc_to_user_id: &[u8; 32],
        private_data_blob: &[u8],
    ) -> Result<ContactInfoOpened, PlatformWalletError>;

    /// Sorts `page`, read from `start_position` of the store of the private document type
    /// `document_type_name` of `data_contract_id`, with the keys at `keys`: the entries the
    /// wallet's identities received, those they sent, and those refused
    /// ([`dash_sdk::platform::private_document_scan::PrivateDocumentScanKeys::scan_page`]).
    /// The keys stay in the signer.
    ///
    /// Defaulted to an "unsupported" error so adding this method is not a source-breaking
    /// change: a provider that never reads private contact requests needs no override.
    async fn scan_private_document_page(
        &self,
        _keys: &PrivateDocumentKeyPaths,
        _data_contract_id: Identifier,
        _document_type_name: &str,
        _start_position: u64,
        _page: &PrivateDocumentEntries,
    ) -> Result<PrivateDocumentScan, PlatformWalletError> {
        Err(private_documents_unsupported())
    }

    /// Sorts each of `pages`, each read from its start position of the same store, as
    /// [`Self::scan_private_document_page`] sorts one: one scan per page, in their order.
    async fn scan_private_document_pages(
        &self,
        keys: &PrivateDocumentKeyPaths,
        data_contract_id: Identifier,
        document_type_name: &str,
        pages: &[(u64, &PrivateDocumentEntries)],
    ) -> Result<Vec<PrivateDocumentScan>, PlatformWalletError> {
        let mut scans = Vec::with_capacity(pages.len());
        for (start_position, page) in pages {
            scans.push(
                self.scan_private_document_page(
                    keys,
                    data_contract_id,
                    document_type_name,
                    *start_position,
                    page,
                )
                .await?,
            );
        }
        Ok(scans)
    }

    /// Seals `request` from `sender`, whose encryption key is the one at
    /// `sender_encryption_key_path`, to the key `recipient_key_id` of `recipient`, with
    /// `signature`, the signature of the request by the sender's key `signing_key_id`
    /// ([`dash_sdk::platform::dashpay::seal_private_contact_request`]). The encryption key's
    /// secret key, which the outgoing viewing key is derived from, stays in the signer; the
    /// signature comes from the identity signer, as a transition's does. `esk_seed` is 32
    /// fresh random bytes, never reused.
    #[allow(clippy::too_many_arguments)]
    async fn seal_private_contact_request(
        &self,
        _sender_encryption_key_path: &key_wallet::bip32::DerivationPath,
        _dashpay_contract: &dpp::prelude::DataContract,
        _sender: &Identity,
        _sender_encryption_key_id: KeyID,
        _signing_key_id: KeyID,
        _signature: &[u8; 65],
        _recipient: &Identity,
        _recipient_key_id: KeyID,
        _request: &PrivateContactRequest,
        _esk_seed: &[u8; 32],
        _platform_version: &dpp::version::PlatformVersion,
    ) -> Result<BinaryData, PlatformWalletError> {
        Err(private_documents_unsupported())
    }

    /// Seals `request`, an entry of any private document type, with the sender's encryption key,
    /// the one at `sender_encryption_key_path`
    /// ([`dash_sdk::platform::private_document_seal::seal_private_document`]): the entry is
    /// sealed with that key's outgoing viewing key, and a deniable MAC is keyed with it. Its
    /// secret key stays in the signer; only the sealed entry returns. `esk_seed` is 32 fresh
    /// random bytes, never reused.
    async fn seal_private_document_entry(
        &self,
        _sender_encryption_key_path: &key_wallet::bip32::DerivationPath,
        _request: &PrivateDocumentEntryRequest<'_>,
        _esk_seed: &[u8; 32],
        _platform_version: &dpp::version::PlatformVersion,
    ) -> Result<BinaryData, PlatformWalletError> {
        Err(PlatformWalletError::InvalidIdentityData(
            "sealing private document entries is not supported by this crypto provider".to_string(),
        ))
    }
}

fn private_documents_unsupported() -> PlatformWalletError {
    PlatformWalletError::InvalidIdentityData(
        "private contact requests are not supported by this crypto provider".to_string(),
    )
}

/// Result of [`ContactCryptoProvider::contact_info_seal`] — the two DIP-15
/// contactInfo ciphertexts to publish on chain.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ContactInfoSealed {
    /// `encToUserId` ciphertext (AES-256-ECB of the 32-byte contact id).
    pub enc_to_user_id: [u8; 32],
    /// `privateData` ciphertext (`iv ‖ AES-256-CBC`).
    pub private_data: Vec<u8>,
}

/// Result of [`ContactCryptoProvider::contact_info_open`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ContactInfoOpened {
    /// The recovered 32-byte contact id (the `toUserId` this doc is about).
    pub contact_id: [u8; 32],
    /// The recovered `privateData` plaintext (DIP-15 codec applied by the caller).
    pub private_data: Vec<u8>,
}

/// Test [`ContactCryptoProvider`] that derives from a resident test seed via
/// `key_wallet` — the seedless-test stand-in for the production Keychain signer.
/// It derives at exactly the Rust-built paths the production glue feeds, so a
/// test wired through this provider exercises the same key material the resident
/// seed would have produced, with no resident seed on the wallet under test —
/// faithful, unlike the canned/stub providers used by the queue-mechanics
/// drain tests.
#[cfg(test)]
pub(crate) struct SeedCryptoProvider {
    wallet: key_wallet::wallet::Wallet,
    /// How many times the private document scan keys were derived: once per scan call, a
    /// page's or a batch's.
    pub(crate) scan_key_derivations: std::sync::atomic::AtomicUsize,
    /// How many `extended_public_keys` calls it answered, each for all its paths at once.
    pub(crate) public_key_batches: std::sync::atomic::AtomicUsize,
}

#[cfg(test)]
impl SeedCryptoProvider {
    pub(crate) fn from_seed(seed: [u8; 64], network: key_wallet::Network) -> Self {
        use key_wallet::wallet::initialization::WalletAccountCreationOptions;
        use key_wallet::wallet::Wallet;
        Self {
            wallet: Wallet::from_seed_bytes(seed, network, WalletAccountCreationOptions::None)
                .expect("test seed wallet"),
            scan_key_derivations: std::sync::atomic::AtomicUsize::new(0),
            public_key_batches: std::sync::atomic::AtomicUsize::new(0),
        }
    }
}

#[cfg(test)]
#[async_trait::async_trait]
impl ContactCryptoProvider for SeedCryptoProvider {
    async fn receiving_xpub(
        &self,
        path: &key_wallet::bip32::DerivationPath,
    ) -> Result<key_wallet::bip32::ExtendedPubKey, PlatformWalletError> {
        self.wallet.derive_extended_public_key(path).map_err(|e| {
            PlatformWalletError::InvalidIdentityData(format!("test receiving_xpub: {e}"))
        })
    }

    async fn extended_public_keys(
        &self,
        paths: &[key_wallet::bip32::DerivationPath],
    ) -> Result<Vec<key_wallet::bip32::ExtendedPubKey>, PlatformWalletError> {
        // Once for the batch, as a signer-backed provider resolves its seed once.
        self.public_key_batches
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        paths
            .iter()
            .map(|path| {
                self.wallet.derive_extended_public_key(path).map_err(|e| {
                    PlatformWalletError::InvalidIdentityData(format!(
                        "test extended_public_keys: {e}"
                    ))
                })
            })
            .collect()
    }

    async fn ecdh_shared_secret(
        &self,
        path: &key_wallet::bip32::DerivationPath,
        peer: &secp256k1::PublicKey,
    ) -> Result<zeroize::Zeroizing<[u8; 32]>, PlatformWalletError> {
        let xprv = self.wallet.derive_extended_private_key(path).map_err(|e| {
            PlatformWalletError::InvalidIdentityData(format!("test ecdh derive: {e}"))
        })?;
        Ok(zeroize::Zeroizing::new(
            platform_encryption::derive_shared_key_ecdh(
                &secp256k1::SecretKey::from_secret_bytes(*xprv.private_key.to_bytes())
                    .map_err(|e| PlatformWalletError::KeyDerivation(e.to_string()))?,
                peer,
            ),
        ))
    }

    async fn export_auto_accept_private_key(
        &self,
        path: &key_wallet::bip32::DerivationPath,
    ) -> Result<EcdsaSecretKey, PlatformWalletError> {
        let xprv = self.wallet.derive_extended_private_key(path).map_err(|e| {
            PlatformWalletError::InvalidIdentityData(format!("test export auto-accept: {e}"))
        })?;
        EcdsaSecretKey::from_bytes(&xprv.private_key.to_bytes())
            .map_err(|e| PlatformWalletError::KeyDerivation(e.to_string()))
    }

    async fn export_invitation_private_key(
        &self,
        path: &key_wallet::bip32::DerivationPath,
    ) -> Result<EcdsaSecretKey, PlatformWalletError> {
        let xprv = self.wallet.derive_extended_private_key(path).map_err(|e| {
            PlatformWalletError::InvalidIdentityData(format!("test export invitation: {e}"))
        })?;
        EcdsaSecretKey::from_bytes(&xprv.private_key.to_bytes())
            .map_err(|e| PlatformWalletError::KeyDerivation(e.to_string()))
    }

    async fn account_reference(
        &self,
        path: &key_wallet::bip32::DerivationPath,
        compact_xpub: &[u8],
        account_index: u32,
        version: u32,
    ) -> Result<u32, PlatformWalletError> {
        let xprv = self.wallet.derive_extended_private_key(path).map_err(|e| {
            PlatformWalletError::InvalidIdentityData(format!("test accountRef derive: {e}"))
        })?;
        Ok(platform_encryption::calculate_account_reference(
            &xprv.private_key.to_bytes(),
            compact_xpub,
            account_index,
            version,
        ))
    }

    async fn unmask_account_reference(
        &self,
        path: &key_wallet::bip32::DerivationPath,
        compact_xpub: &[u8],
        account_reference: u32,
    ) -> Result<(u32, u32), PlatformWalletError> {
        let xprv = self.wallet.derive_extended_private_key(path).map_err(|e| {
            PlatformWalletError::InvalidIdentityData(format!("test unmask derive: {e}"))
        })?;
        Ok(platform_encryption::unmask_account_reference(
            account_reference,
            &xprv.private_key.to_bytes(),
            compact_xpub,
        ))
    }

    async fn contact_info_seal(
        &self,
        root_path: &key_wallet::bip32::DerivationPath,
        derivation_index: u32,
        contact_id: &[u8; 32],
        private_data_plaintext: &[u8],
        private_data_iv: &[u8; 16],
    ) -> Result<ContactInfoSealed, PlatformWalletError> {
        let enc_key = self.contact_info_child(root_path, derivation_index, true)?;
        let priv_key = self.contact_info_child(root_path, derivation_index, false)?;
        Ok(ContactInfoSealed {
            enc_to_user_id: platform_encryption::encrypt_enc_to_user_id(&enc_key, contact_id),
            private_data: platform_encryption::encrypt_private_data(
                &priv_key,
                private_data_iv,
                private_data_plaintext,
            ),
        })
    }

    async fn contact_info_open(
        &self,
        root_path: &key_wallet::bip32::DerivationPath,
        derivation_index: u32,
        enc_to_user_id: &[u8; 32],
        private_data_blob: &[u8],
    ) -> Result<ContactInfoOpened, PlatformWalletError> {
        let enc_key = self.contact_info_child(root_path, derivation_index, true)?;
        let priv_key = self.contact_info_child(root_path, derivation_index, false)?;
        let private_data = platform_encryption::decrypt_private_data(&priv_key, private_data_blob)
            .map_err(|e| {
                PlatformWalletError::InvalidIdentityData(format!("test contactInfo decrypt: {e}"))
            })?;
        Ok(ContactInfoOpened {
            contact_id: platform_encryption::decrypt_enc_to_user_id(&enc_key, enc_to_user_id),
            private_data,
        })
    }

    async fn scan_private_document_page(
        &self,
        keys: &PrivateDocumentKeyPaths,
        data_contract_id: Identifier,
        document_type_name: &str,
        start_position: u64,
        page: &PrivateDocumentEntries,
    ) -> Result<PrivateDocumentScan, PlatformWalletError> {
        self.scan_private_document_pages(
            keys,
            data_contract_id,
            document_type_name,
            &[(start_position, page)],
        )
        .await?
        .pop()
        .ok_or_else(|| PlatformWalletError::InvalidIdentityData("no scan".to_string()))
    }

    async fn scan_private_document_pages(
        &self,
        keys: &PrivateDocumentKeyPaths,
        data_contract_id: Identifier,
        document_type_name: &str,
        pages: &[(u64, &PrivateDocumentEntries)],
    ) -> Result<Vec<PrivateDocumentScan>, PlatformWalletError> {
        // Once for the batch, as a signer-backed provider resolves its seed once.
        self.scan_key_derivations
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        let keys = keys.scan_keys(|path| self.secret_key_at(path))?;
        let target = platform_encryption::PrivateDocumentTarget {
            contract_id: data_contract_id.to_buffer(),
            document_type_name,
        };
        Ok(pages
            .iter()
            .map(|(start_position, page)| keys.scan_page(&target, *start_position, page))
            .collect())
    }

    async fn seal_private_contact_request(
        &self,
        sender_encryption_key_path: &key_wallet::bip32::DerivationPath,
        dashpay_contract: &dpp::prelude::DataContract,
        sender: &Identity,
        sender_encryption_key_id: KeyID,
        signing_key_id: KeyID,
        signature: &[u8; 65],
        recipient: &Identity,
        recipient_key_id: KeyID,
        request: &PrivateContactRequest,
        esk_seed: &[u8; 32],
        platform_version: &dpp::version::PlatformVersion,
    ) -> Result<BinaryData, PlatformWalletError> {
        let mut encryption_secret_key = self.secret_key_at(sender_encryption_key_path)?;
        let sealed = dash_sdk::platform::dashpay::seal_private_contact_request(
            dashpay_contract,
            &dash_sdk::platform::dashpay::PrivateContactRequestSender {
                identity: sender,
                encryption_key_id: sender_encryption_key_id,
                encryption_secret_key: &encryption_secret_key,
                signing_key_id,
                signature,
            },
            recipient,
            recipient_key_id,
            request,
            esk_seed,
            platform_version,
        );
        encryption_secret_key.non_secure_erase();
        Ok(sealed?)
    }

    async fn seal_private_document_entry(
        &self,
        sender_encryption_key_path: &key_wallet::bip32::DerivationPath,
        request: &PrivateDocumentEntryRequest<'_>,
        esk_seed: &[u8; 32],
        platform_version: &dpp::version::PlatformVersion,
    ) -> Result<BinaryData, PlatformWalletError> {
        let mut encryption_secret_key = self.secret_key_at(sender_encryption_key_path)?;
        let sealed =
            seal_private_document(request, &encryption_secret_key, esk_seed, platform_version);
        encryption_secret_key.non_secure_erase();
        Ok(sealed?)
    }
}

#[cfg(test)]
impl SeedCryptoProvider {
    /// The secret key at `path` of the test seed.
    fn secret_key_at(
        &self,
        path: &key_wallet::bip32::DerivationPath,
    ) -> Result<secp256k1::SecretKey, PlatformWalletError> {
        let xprv = self
            .wallet
            .derive_extended_private_key(path)
            .map_err(|e| PlatformWalletError::InvalidIdentityData(format!("test derive: {e}")))?;
        secp256k1::SecretKey::from_secret_bytes(*xprv.private_key.to_bytes())
            .map_err(|e| PlatformWalletError::KeyDerivation(e.to_string()))
    }
}

#[cfg(test)]
impl SeedCryptoProvider {
    /// Derive one DIP-15 contactInfo hardened-child AES key (`encToUserId` =
    /// `enc=true`, `privateData` = `enc=false`) at
    /// `root_path / feature' / derivation_index'` — mirrors the resident
    /// `derive_contact_info_keys` so the test provider produces byte-identical
    /// keys to the production wallet derivation.
    fn contact_info_child(
        &self,
        root_path: &key_wallet::bip32::DerivationPath,
        derivation_index: u32,
        enc: bool,
    ) -> Result<[u8; 32], PlatformWalletError> {
        use crate::wallet::identity::crypto::contact_info::{
            ENC_TO_USER_ID_CHILD, PRIVATE_DATA_CHILD,
        };
        use key_wallet::bip32::ChildNumber;
        let feature = if enc {
            ENC_TO_USER_ID_CHILD
        } else {
            PRIVATE_DATA_CHILD
        };
        let path = root_path.clone().extend([
            ChildIndex::new(feature)
                .map(ChildNumber::Hardened)
                .map_err(|e| {
                    PlatformWalletError::InvalidIdentityData(format!(
                        "test contactInfo feature: {e}"
                    ))
                })?,
            ChildIndex::new(derivation_index)
                .map(ChildNumber::Hardened)
                .map_err(|e| {
                    PlatformWalletError::InvalidIdentityData(format!("test contactInfo index: {e}"))
                })?,
        ]);
        let xprv = self
            .wallet
            .derive_extended_private_key(&path)
            .map_err(|e| {
                PlatformWalletError::InvalidIdentityData(format!("test contactInfo derive: {e}"))
            })?;
        Ok(*xprv.private_key.to_bytes())
    }
}

/// How the optional DIP-15 `autoAcceptProof` is supplied to a contact-request
/// send.
pub enum AutoAcceptProofSource {
    /// No proof (the normal manual flow).
    None,
    /// A pre-built proof blob.
    Provided(Vec<u8>),
    /// Sign the proof in-send with the auto-accept key decoded from a scanned
    /// QR (`dapk`), binding it to the accountReference this send computes.
    SignWithKey {
        /// The auto-accept private key handed out in the QR.
        secret_key: EcdsaSecretKey,
        /// The proof's expiry (the key blob's timestamp / derivation index).
        expiry: u32,
    },
}

/// What sending a reply to a contact request came to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum ReplyOutcome {
    /// The reply was sent.
    Sent,
    /// A reply to the request's sender was already tracked by the time the
    /// pair was claimed or reserved: nothing was sent, and it is adopted.
    AlreadyReplied,
}

pub(super) fn sent_contact_request_query(
    sender: &Identifier,
    recipient: &Identifier,
    account_reference: u32,
) -> Result<DocumentQuery, PlatformWalletError> {
    let mut query = DocumentQuery::new(dashpay_contract()?, "contactRequest").map_err(|e| {
        PlatformWalletError::InvalidIdentityData(format!(
            "Failed to build the contact request query: {e}"
        ))
    })?;
    query.where_clauses = vec![
        WhereClause {
            field: "$ownerId".to_string(),
            operator: WhereOperator::Equal,
            value: Value::Identifier(sender.to_buffer()),
        },
        WhereClause {
            field: "toUserId".to_string(),
            operator: WhereOperator::Equal,
            value: Value::Identifier(recipient.to_buffer()),
        },
        WhereClause {
            field: "accountReference".to_string(),
            operator: WhereOperator::Equal,
            value: Value::U32(account_reference),
        },
    ];
    query.limit = 1;
    Ok(query)
}

fn unconfirmed(error: dash_sdk::Error) -> dash_sdk::Error {
    if error.is_state_transition_result_unconfirmed() {
        error
    } else {
        dash_sdk::Error::StateTransitionResultUnconfirmed(Box::new(error))
    }
}

/// The claim a public request holds on its pair from before its channel is
/// decided until it is submitted and recorded
/// (`DashPayView::claim_public_pair`): while it is held no private request to
/// the recipient is reserved. Released by [`Self::release`] or on drop.
pub(super) struct PublicContactClaim {
    wallet_manager: Arc<RwLock<WalletManager<PlatformWalletInfo>>>,
    wallet_id: WalletId,
    /// The wallet generation the claim was taken on: its release acts only
    /// on that generation, so a wallet removed and re-created under its id
    /// since is left alone.
    generation: Arc<WalletGeneration>,
    sender: Identifier,
    recipient: Identifier,
    /// The attempt the claim was taken under: only it releases the claim.
    attempt: u64,
    held: bool,
}

impl PublicContactClaim {
    /// Release the claim now. Dropped while it waits for the wallet lock,
    /// the guard releases it.
    pub(super) async fn release(mut self) {
        let mut wm = self.wallet_manager.write().await;
        release_public_claim(
            &mut wm,
            &self.wallet_id,
            &self.generation,
            &self.sender,
            &self.recipient,
            self.attempt,
        );
        self.held = false;
    }
}

impl Drop for PublicContactClaim {
    fn drop(&mut self) {
        if !self.held {
            return;
        }
        let (wallet_id, sender, recipient, attempt) =
            (self.wallet_id, self.sender, self.recipient, self.attempt);
        let generation = Arc::clone(&self.generation);
        apply_detached(
            &self.wallet_manager,
            "a dropped public contact request's claim",
            move |wm| {
                release_public_claim(wm, &wallet_id, &generation, &sender, &recipient, attempt)
            },
        );
    }
}

/// Release the claim `attempt` holds on `sender`'s pair with `recipient`, on
/// the wallet generation `generation` only.
fn release_public_claim(
    wm: &mut WalletManager<PlatformWalletInfo>,
    wallet_id: &WalletId,
    generation: &Arc<WalletGeneration>,
    sender: &Identifier,
    recipient: &Identifier,
    attempt: u64,
) {
    if let Some(managed) = generation_info_mut(wm, wallet_id, generation)
        .and_then(|info| info.identity_manager.managed_identity_mut(sender))
    {
        managed.release_public_contact_request(recipient, attempt);
    }
}

fn track_sent_contact_request(
    managed: &mut ManagedIdentity,
    request: &ContactRequest,
    persister: &WalletPersister,
) -> Result<SentContactRequestOutcome, PlatformWalletError> {
    managed
        .track_sent_contact_request(request.clone(), persister)
        .map_err(|e| {
            PlatformWalletError::Persistence(format!("sent contact request not persisted: {e}"))
        })
}

fn private_pair_refusal(
    managed: &ManagedIdentity,
    persister: &WalletPersister,
    sender: &Identifier,
    recipient: &Identifier,
) -> Result<(), PlatformWalletError> {
    if managed.dashpay().private_reply_pending(recipient)
        || persister.private_pair_journaled(sender, recipient)
    {
        return Err(PlatformWalletError::PrivateContactRequestPending(
            *recipient,
        ));
    }
    if managed.dashpay().private_contact(recipient).is_some() {
        return Err(PlatformWalletError::PrivateContactRequestNeedsPrivateReply(
            *recipient,
        ));
    }
    Ok(())
}

/// What a contact request to send is built from, whether it is published as a `contactRequest`
/// document or sealed privately: see `DashPayView::prepare_contact_request`.
pub(super) struct PreparedContactRequest {
    pub(super) sender_identity: Identity,
    pub(super) sender_key_index: u32,
    pub(super) sender_enc_path: key_wallet::bip32::DerivationPath,
    pub(super) recipient_identity: Identity,
    pub(super) recipient_key_index: u32,
    pub(super) recipient_enc_pubkey: secp256k1::PublicKey,
    pub(super) account_index: u32,
    pub(super) contact_xpub_ext: key_wallet::bip32::ExtendedPubKey,
    pub(super) xpub_bytes: Vec<u8>,
    pub(super) account_reference: u32,
    pub(super) auto_accept_proof: Option<Vec<u8>>,
}

impl AutoAcceptProofSource {
    /// Map a pre-built optional proof (the FFI / legacy shape) into a source.
    pub fn from_option(proof: Option<Vec<u8>>) -> Self {
        match proof {
            Some(p) => Self::Provided(p),
            None => Self::None,
        }
    }
}

impl<B: TransactionBroadcaster + ?Sized> DashPayView<'_, B> {
    /// Send a public contact request or adopt an equivalent request already proved on Platform.
    /// `signer` signs the document transition. `crypto` provides the friendship xpub, ECDH secret
    /// and masked DIP-15 account reference without exporting a private scalar. The wallet resolves
    /// the sender's index and encryption key and the recipient's decryption key (falling back to
    /// encryption) for account zero.
    ///
    /// Only one public request may be in flight per pair. Ambiguous delivery reports
    /// `StateTransitionResultUnconfirmed` and retains the signed transition. Cancellation during
    /// broadcast keeps the same hold. Further sends return
    /// [`PlatformWalletError::PublicContactRequestUnconfirmed`] until a proved read settles it.
    /// Finding it on Platform returns the original request without signing again.
    ///
    /// Private relationships require a private reply. On networks with private documents the wallet
    /// must finish reading the private store before claiming an unchecked pair. An incomplete read
    /// or unresolved private payment blocks public submission. Binding to the shielded coordinator
    /// restores outstanding payment holds after restart. A pending payment remains held until
    /// definitive failure or read-back.
    #[allow(clippy::type_complexity)]
    pub async fn send_contact_request_with_external_signer<S, C>(
        &self,
        sender_identity_id: &Identifier,
        recipient_identity_id: &Identifier,
        account_label: Option<String>,
        auto_accept_proof: AutoAcceptProofSource,
        signer: &S,
        crypto: &C,
    ) -> Result<ContactRequest, PlatformWalletError>
    where
        S: Signer<IdentityPublicKey> + Send + Sync,
        C: ContactCryptoProvider + Sync,
    {
        self.send_public_contact_request(
            sender_identity_id,
            recipient_identity_id,
            account_label,
            auto_accept_proof,
            signer,
            crypto,
            false,
        )
        .await?
        .ok_or_else(|| {
            PlatformWalletError::InvalidParameter(
                "no contact request was sent: only a reply adopts one already sent".to_string(),
            )
        })
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) async fn send_public_contact_request<S, C>(
        &self,
        sender_identity_id: &Identifier,
        recipient_identity_id: &Identifier,
        account_label: Option<String>,
        auto_accept_proof: AutoAcceptProofSource,
        signer: &S,
        crypto: &C,
        adopt_reply: bool,
    ) -> Result<Option<ContactRequest>, PlatformWalletError>
    where
        S: Signer<IdentityPublicKey> + Send + Sync,
        C: ContactCryptoProvider + Sync,
    {
        let read =
            Box::pin(self.read_private_store_before_deciding(sender_identity_id, crypto)).await;
        let settled = Box::pin(self.settle_unconfirmed_public_request_logged(
            sender_identity_id,
            recipient_identity_id,
            read.is_ok(),
        ))
        .await;
        if let Some(request) = settled {
            return Ok((!adopt_reply).then_some(request));
        }
        let claim = {
            let _lifecycle = self.generation.payment_guard().await;
            if !self.is_current_generation().await {
                return Err(PlatformWalletError::WalletRemovedBeforeSend(hex::encode(
                    self.wallet_id,
                )));
            }
            let store_read = read?;
            self.release_discharged_private_requests().await?;
            match self
                .claim_public_pair(
                    sender_identity_id,
                    recipient_identity_id,
                    adopt_reply,
                    store_read,
                )
                .await?
            {
                Some(claim) => claim,
                None => return Ok(None),
            }
        };
        let sent = Box::pin(self.send_claimed_contact_request(
            sender_identity_id,
            recipient_identity_id,
            account_label,
            auto_accept_proof,
            signer,
            crypto,
        ))
        .await;
        claim.release().await;
        sent.map(Some)
    }

    /// Whether this handle's wallet generation is the one the manager holds:
    /// not removed, nor re-created under its id since the handle was taken.
    async fn is_current_generation(&self) -> bool {
        self.wallet_manager
            .read()
            .await
            .get_wallet_info(&self.wallet_id)
            .is_some_and(|info| Arc::ptr_eq(&info.generation, &self.generation))
    }

    /// Claim the pair `sender`, `recipient` for a public request: refused, in the same lock, while
    /// a private request to the recipient is reserved, or a private payment the shielded store's
    /// journal keeps unresolved holds the pair, whether or not the sender identity was removed and
    /// added again since (`WalletPersister::private_pair_journaled`), or once their requests came
    /// or went privately, as a `contactRequest` document would publish the relationship (replies
    /// and rotations go privately instead) ([`private_pair_refusal`]). Refused too while a public
    /// request to the recipient is unconfirmed, or another is being sent
    /// ([`PlatformWalletError::PublicContactRequestUnconfirmed`]): one public send holds the pair
    /// at a time. The refusal reads what the wallet tracks, which the store read before the send
    /// brought up to date (`DashPayView::read_private_store_before_deciding`). When that read
    /// applied (`store_read`), the sender's read must still be to the store's end here, in the same
    /// lock: a rewind since (keys that changed, a sender unignored) refuses with
    /// [`PlatformWalletError::PrivateContactStoreNotRead`].
    pub(super) async fn claim_public_pair(
        &self,
        sender: &Identifier,
        recipient: &Identifier,
        adopt_reply: bool,
        store_read: bool,
    ) -> Result<Option<PublicContactClaim>, PlatformWalletError> {
        let mut wm = self.wallet_manager.write().await;
        // A handle whose wallet was removed, or re-created under its id, since
        // claims nothing on the replacement.
        let managed = generation_info_mut(&mut wm, &self.wallet_id, &self.generation)
            .ok_or_else(|| {
                PlatformWalletError::WalletRemovedBeforeSend(hex::encode(self.wallet_id))
            })?
            .identity_manager
            .managed_identity_mut(sender)
            .ok_or(PlatformWalletError::IdentityNotFound(*sender))?;
        if adopt_reply && managed.dashpay().outgoing_request(recipient).is_some() {
            return Ok(None);
        }
        if store_read && !managed.dashpay().private_contact_requests_read() {
            return Err(PlatformWalletError::PrivateContactStoreNotRead(*sender));
        }
        if managed
            .dashpay()
            .public_contact_request_unconfirmed(recipient)
        {
            return Err(
                PlatformWalletError::PublicContactRequestUnconfirmed(*recipient).before_dispatch(),
            );
        }
        private_pair_refusal(managed, &self.persister, sender, recipient)?;
        let attempt = managed
            .claim_public_contact_request(*recipient)
            .ok_or_else(|| {
                PlatformWalletError::PublicContactRequestUnconfirmed(*recipient).before_dispatch()
            })?;
        Ok(Some(PublicContactClaim {
            wallet_manager: Arc::clone(&self.wallet_manager),
            wallet_id: self.wallet_id,
            generation: Arc::clone(&self.generation),
            sender: *sender,
            recipient: *recipient,
            attempt,
            held: true,
        }))
    }

    pub(super) async fn sender_identity_now(
        &self,
        identity_id: &Identifier,
    ) -> Result<Identity, PlatformWalletError> {
        let wm = self.wallet_manager.read().await;
        self.current_wallet_info(&wm)
            .map_err(|_| PlatformWalletError::WalletRemovedBeforeSend(hex::encode(self.wallet_id)))?
            .identity_manager
            .managed_identity(identity_id)
            .map(|managed| managed.identity.clone())
            .ok_or(PlatformWalletError::IdentityNotFound(*identity_id))
    }

    async fn send_claimed_contact_request<S, C>(
        &self,
        sender_identity_id: &Identifier,
        recipient_identity_id: &Identifier,
        account_label: Option<String>,
        auto_accept_proof: AutoAcceptProofSource,
        signer: &S,
        crypto: &C,
    ) -> Result<ContactRequest, PlatformWalletError>
    where
        S: Signer<IdentityPublicKey> + Send + Sync,
        C: ContactCryptoProvider + Sync,
    {
        let PreparedContactRequest {
            sender_identity,
            sender_key_index,
            sender_enc_path,
            recipient_identity,
            recipient_key_index,
            recipient_enc_pubkey,
            account_index,
            contact_xpub_ext,
            xpub_bytes,
            account_reference,
            auto_accept_proof,
        } = self
            .prepare_contact_request(
                sender_identity_id,
                recipient_identity_id,
                auto_accept_proof,
                crypto,
            )
            .await?;

        match self
            .find_sent_contact_request(sender_identity_id, recipient_identity_id, account_reference)
            .await
        {
            Ok((Some(request), _)) => {
                let _lifecycle = self.generation.payment_guard().await;
                if !self.is_current_generation().await {
                    return Err(PlatformWalletError::WalletRemovedBeforeSend(hex::encode(
                        self.wallet_id,
                    )));
                }
                tracing::info!(
                    sender = %sender_identity_id,
                    recipient = %recipient_identity_id,
                    account_reference,
                    "contact request already on Platform; adopting it instead of sending another"
                );
                return self
                    .record_sent_contact_request(
                        sender_identity_id,
                        recipient_identity_id,
                        request,
                        account_index,
                        contact_xpub_ext,
                    )
                    .await;
            }
            Ok((None, _)) => {}
            Err(error) => tracing::warn!(
                sender = %sender_identity_id,
                recipient = %recipient_identity_id,
                %error,
                "could not read whether the contact request is on Platform already; sending it"
            ),
        }

        // 4e. The sender's shielded payment address for this contact, when
        //     `crypto` proves the identity's slot (the identity carries the master
        //     key the seed derives there), the slot's shielded account is bound
        //     and the network's contact requests carry one; the request goes
        //     without it otherwise.
        let shielded_address = self
            .contact_shielded_address(
                sender_identity_id,
                recipient_identity_id,
                account_reference,
                crypto,
            )
            .await?;

        let prepared = self
            .sdk
            .prepare_contact_request(shielded_address.as_ref().map(|derived| derived.address))
            .await
            .map_err(|e| PlatformWalletError::Sdk(e).before_dispatch())?;
        let attempts = SigningAttempts::new(signer);
        let select_signing_key = || async {
            let identity = self.sender_identity_now(sender_identity_id).await?;
            contact_request_signing_key(
                &identity,
                &attempts,
                prepared.contact_request_document_type(),
                &self.sdk.stopped_key_types(),
            )?
            .cloned()
            .ok_or_else(|| PlatformWalletError::NoUsableSigningKey {
                identity_id: *sender_identity_id,
                purposes: vec![Purpose::AUTHENTICATION],
                security_levels: prepared
                    .signing_security_level_requirement()
                    .document_signing_levels(),
                key_types: WALLET_SIGNING_KEY_TYPES.to_vec(),
                transition: "a contactRequest document transition".to_string(),
            })
        };
        let first_signing_key = select_signing_key().await?;

        let shared_secret = crypto
            .ecdh_shared_secret(&sender_enc_path, &recipient_enc_pubkey)
            .await?;

        let gated = GatedSigner::new(&attempts, self);
        let signed = attempts
            .sign_with_a_usable_key_after(
                first_signing_key,
                select_signing_key,
                |signing_public_key| {
                    let params = SendContactRequestParams {
                        prepared: prepared.clone(),
                        sender_identity: sender_identity.clone(),
                        recipient_identity: recipient_identity.clone(),
                        sender_key_index,
                        recipient_key_index,
                        account_reference,
                        account_label: account_label.clone(),
                        auto_accept_proof: auto_accept_proof.clone(),
                        shared_secret: shared_secret.clone(),
                        expected_recipient_pubkey: recipient_enc_pubkey,
                        xpub_bytes: xpub_bytes.clone(),
                        signing_public_key,
                        signer: &gated as &(dyn Signer<IdentityPublicKey> + Send + Sync),
                    };
                    let gated = &gated;
                    async move {
                        self.sdk_writer
                            .sign_contact_request(params)
                            .await
                            .map_err(|error| match gated.removed() {
                                true => PlatformWalletError::WalletRemovedBeforeSend(hex::encode(
                                    self.wallet_id,
                                )),
                                false => error,
                            })
                    }
                },
            )
            .await?;

        let SignedContactRequest {
            state_transition, ..
        } = signed;
        if let Some(shielded_address) = &shielded_address {
            self.check_contact_shielded_address(shielded_address)
                .await?;
        }
        let delivery = Box::pin(broadcast_tracking_delivery(
            &self.sdk,
            &state_transition,
            None,
        ))
        .await;
        let confirmed = match delivery {
            BroadcastDelivery::NeverDelivered(error) => {
                return Err(PlatformWalletError::Sdk(error).before_dispatch())
            }
            BroadcastDelivery::MaybeDelivered(error) if carries_consensus_rejection(&error) => {
                Err(error)
            }
            BroadcastDelivery::Admitted | BroadcastDelivery::MaybeDelivered(_) => {
                Box::pin(<Document as Waitable>::wait_for_response(
                    &self.sdk,
                    state_transition.clone(),
                    None,
                ))
                .await
            }
        };
        let document = match confirmed {
            Ok(document) => document,
            Err(error) => {
                self.hold_unconfirmed_public_request(
                    sender_identity_id,
                    recipient_identity_id,
                    state_transition,
                    account_reference,
                    account_index,
                    contact_xpub_ext,
                )
                .await;
                return Err(PlatformWalletError::Sdk(unconfirmed(error)));
            }
        };

        let encrypted_public_key = document
            .properties()
            .get("encryptedPublicKey")
            .and_then(|v: &Value| v.to_binary_bytes().ok())
            .ok_or_else(|| {
                PlatformWalletError::InvalidIdentityData(
                    "broadcast contactRequest lacks a readable encryptedPublicKey; \
                     the on-chain doc will reconcile on the next sync"
                        .to_string(),
                )
            })?;
        let mut contact_request = ContactRequest::new(
            *sender_identity_id,
            *recipient_identity_id,
            sender_key_index,
            recipient_key_index,
            account_reference,
            encrypted_public_key,
            document.created_at_core_block_height().unwrap_or(0),
            document.created_at().unwrap_or(0),
        );
        // Mirror the broadcast doc's optional `encryptedAccountLabel` onto the
        // local outgoing row so it matches what landed on Platform (same reason
        // the 96-byte ciphertext is read off the doc above). Without this the
        // sender's own row never reflects the label it just sent.
        contact_request.encrypted_account_label = document
            .properties()
            .get("encryptedAccountLabel")
            .and_then(|v: &Value| v.to_binary_bytes().ok());
        contact_request.encrypted_shielded_address = document
            .properties()
            .get(ENCRYPTED_SHIELDED_ADDRESS)
            .and_then(|v: &Value| v.to_binary_bytes().ok());

        // Register our receiving (friendship) account from the xpub the signer
        // already derived above: same friendship key, no second derivation and
        // no resident seed.
        self.record_sent_contact_request(
            sender_identity_id,
            recipient_identity_id,
            contact_request,
            account_index,
            contact_xpub_ext,
        )
        .await
    }

    pub(super) async fn record_sent_contact_request(
        &self,
        sender: &Identifier,
        recipient: &Identifier,
        request: ContactRequest,
        account_index: u32,
        contact_xpub: ExtendedPubKey,
    ) -> Result<ContactRequest, PlatformWalletError> {
        {
            let mut wm = self.wallet_manager.write().await;
            let managed = self
                .current_wallet_info_mut(&mut wm)?
                .identity_manager
                .managed_identity_mut(sender)
                .ok_or(PlatformWalletError::IdentityNotFound(*sender))?;
            let outcome = track_sent_contact_request(managed, &request, &self.persister)?;
            let newer = (outcome == SentContactRequestOutcome::Superseded)
                .then(|| managed.dashpay().outgoing_request(recipient).cloned())
                .flatten();
            if let Some(newer) = newer {
                tracing::info!(
                    sender = %sender,
                    recipient = %recipient,
                    account_reference = request.account_reference,
                    tracked_reference = newer.account_reference,
                    "a newer contact request is tracked for the pair; the older one is not \
                     recorded over it"
                );
                return Ok(newer);
            }
        }
        self.register_sent_request_account(sender, recipient, account_index, contact_xpub)
            .await;
        Ok(request)
    }

    pub(super) async fn record_settled_public_request(
        &self,
        sender: &Identifier,
        recipient: &Identifier,
        request: ContactRequest,
        attempt: u64,
        account_index: u32,
        contact_xpub: ExtendedPubKey,
    ) -> Result<Option<ContactRequest>, PlatformWalletError> {
        {
            let mut wm = self.wallet_manager.write().await;
            let managed = self
                .current_wallet_info_mut(&mut wm)?
                .identity_manager
                .managed_identity_mut(sender)
                .ok_or(PlatformWalletError::IdentityNotFound(*sender))?;
            let dashpay = managed.dashpay();
            if !dashpay
                .unconfirmed_public_request(recipient)
                .is_some_and(|held| held.attempt == attempt)
            {
                let tracked = dashpay
                    .outgoing_request(recipient)
                    .is_some_and(|tracked| tracked.account_reference == request.account_reference);
                return Ok(tracked.then_some(request));
            }
            let outcome = track_sent_contact_request(managed, &request, &self.persister)?;
            managed.settle_unconfirmed_public_request(recipient, attempt);
            if outcome == SentContactRequestOutcome::Superseded {
                return Ok(None);
            }
        }
        self.register_sent_request_account(sender, recipient, account_index, contact_xpub)
            .await;
        Ok(Some(request))
    }

    async fn register_sent_request_account(
        &self,
        sender: &Identifier,
        recipient: &Identifier,
        account_index: u32,
        contact_xpub: ExtendedPubKey,
    ) {
        if let Err(error) = self
            .register_contact_account(sender, recipient, account_index, contact_xpub)
            .await
        {
            tracing::warn!(
                sender = %sender,
                recipient = %recipient,
                %error,
                "contact request recorded as sent; its receiving account is not registered yet, \
                 the next sync registers it"
            );
        }
    }

    /// Hold the pair `sender`, `recipient` for the public request
    /// `transition` signs, whose broadcast may have been delivered
    /// (`ManagedIdentity::hold_unconfirmed_public_request`). Only on this
    /// handle's wallet generation: a wallet removed, or re-created under its
    /// id, since is left alone.
    #[allow(clippy::too_many_arguments)]
    async fn hold_unconfirmed_public_request(
        &self,
        sender: &Identifier,
        recipient: &Identifier,
        transition: StateTransition,
        account_reference: u32,
        account_index: u32,
        contact_xpub: ExtendedPubKey,
    ) {
        let mut wm = self.wallet_manager.write().await;
        if let Some(managed) = generation_info_mut(&mut wm, &self.wallet_id, &self.generation)
            .and_then(|info| info.identity_manager.managed_identity_mut(sender))
        {
            managed.hold_unconfirmed_public_request(
                *recipient,
                transition,
                account_reference,
                account_index,
                contact_xpub,
            );
        }
    }

    pub(super) async fn find_sent_contact_request(
        &self,
        sender: &Identifier,
        recipient: &Identifier,
        account_reference: u32,
    ) -> Result<(Option<ContactRequest>, u64), PlatformWalletError> {
        let query = sent_contact_request_query(sender, recipient, account_reference)?;
        let (documents, metadata) = Document::fetch_many_with_metadata(&self.sdk, query, None)
            .await
            .map_err(PlatformWalletError::Sdk)?;
        let request = documents
            .values()
            .flatten()
            .filter(|document| {
                document.owner_id() == *sender
                    && document
                        .properties()
                        .get("toUserId")
                        .and_then(|value: &Value| value.to_identifier().ok())
                        == Some(*recipient)
            })
            .find_map(|document| {
                Self::parse_sent_contact_request_doc(document, *sender, *recipient)
            })
            .filter(|request| request.account_reference == account_reference);
        Ok((request, metadata.height))
    }

    /// Whether a public contact request from `sender` to `recipient` was broadcast and may have
    /// been delivered, with no proof settling its outcome yet: until one does, no other contact
    /// request to the recipient is sent, public or private
    /// ([`PlatformWalletError::PublicContactRequestUnconfirmed`]). A public contact request sync
    /// settles it. The per-contact read a host shows next to `DashPayView::private_pair_held`, so
    /// it tells a public request awaiting its outcome from a private one pending. A public request
    /// still being sent is not reported, though a second public send is refused with the same error
    /// while it is.
    pub async fn public_contact_request_unconfirmed(
        &self,
        sender: &Identifier,
        recipient: &Identifier,
    ) -> Result<bool, PlatformWalletError> {
        let wm = self.wallet_manager.read().await;
        Ok(wm
            .get_wallet_info(&self.wallet_id)
            .ok_or_else(|| PlatformWalletError::WalletNotFound(hex::encode(self.wallet_id)))?
            .identity_manager
            .managed_identity(sender)
            .ok_or(PlatformWalletError::IdentityNotFound(*sender))?
            .dashpay()
            .public_contact_request_unconfirmed(recipient))
    }

    /// Settle a held public request by proved sender, recipient and account reference. Record and
    /// return a found document. Release a missing one only if execution is impossible or a proved
    /// used nonce precedes the absence proof: read the nonce first, then the document at least as
    /// high.
    ///
    /// Otherwise keep the hold regardless of rebroadcast outcome. Only rebroadcast identical
    /// bytes when permitted and still eligible. Private sends never request it; public sends
    /// require a successful store read.
    pub(super) async fn settle_unconfirmed_public_request(
        &self,
        sender: &Identifier,
        recipient: &Identifier,
        broadcast_again: bool,
    ) -> Result<Option<ContactRequest>, PlatformWalletError> {
        let held = {
            let wm = self.wallet_manager.read().await;
            wm.get_wallet_info(&self.wallet_id)
                .filter(|info| Arc::ptr_eq(&info.generation, &self.generation))
                .and_then(|info| info.identity_manager.managed_identity(sender))
                .and_then(|managed| {
                    managed
                        .dashpay()
                        .unconfirmed_public_request(recipient)
                        .cloned()
                })
        };
        let Some(held) = held else {
            return Ok(None);
        };
        let outcome = self
            .sdk
            .state_transition_outcome(&held.transition, OutcomeEvidence::default())
            .await
            .map_err(PlatformWalletError::Sdk)?;
        let (found, read_at) = self
            .find_sent_contact_request(sender, recipient, held.account_reference)
            .await?;
        let settled = match outcome {
            TransitionOutcome::CannotExecute(_) => true,
            TransitionOutcome::ExecutedOrSuperseded { consumed_by_height } => {
                read_at >= consumed_by_height
            }
            TransitionOutcome::StillPossible { .. } => false,
        };
        if found.is_none() && !settled {
            if broadcast_again && matches!(outcome, TransitionOutcome::StillPossible { .. }) {
                // The lifecycle gate, from the check through the dispatch: a
                // wallet removed in between has none of its requests pushed
                // to the network after it is gone.
                let _lifecycle = self.generation.payment_guard().await;
                let _dispatching = self.persister.held_request_dispatch().await;
                if self
                    .may_broadcast_held_public_request(sender, recipient, held.attempt)
                    .await
                {
                    let delivery =
                        broadcast_tracking_delivery(&self.sdk, &held.transition, None).await;
                    tracing::debug!(
                        sender = %sender,
                        recipient = %recipient,
                        ?delivery,
                        "unconfirmed public contact request broadcast again"
                    );
                }
            }
            return Ok(None);
        }
        let _lifecycle = self.generation.payment_guard().await;
        if !self.is_current_generation().await {
            return Ok(None);
        }
        match found {
            Some(request) => {
                self.record_settled_public_request(
                    sender,
                    recipient,
                    request,
                    held.attempt,
                    held.account_index,
                    held.contact_xpub,
                )
                .await
            }
            None => {
                let mut wm = self.wallet_manager.write().await;
                if let Some(managed) =
                    generation_info_mut(&mut wm, &self.wallet_id, &self.generation)
                        .and_then(|info| info.identity_manager.managed_identity_mut(sender))
                {
                    managed.settle_unconfirmed_public_request(recipient, held.attempt);
                }
                Ok(None)
            }
        }
    }

    async fn may_broadcast_held_public_request(
        &self,
        sender: &Identifier,
        recipient: &Identifier,
        attempt: u64,
    ) -> bool {
        let wm = self.wallet_manager.read().await;
        if self.persister.private_payments_unrestored() {
            return false;
        }
        wm.get_wallet_info(&self.wallet_id)
            .filter(|info| Arc::ptr_eq(&info.generation, &self.generation))
            .and_then(|info| info.identity_manager.managed_identity(sender))
            .is_some_and(|managed| {
                let dashpay = managed.dashpay();
                dashpay
                    .unconfirmed_public_request(recipient)
                    .is_some_and(|held| held.attempt == attempt)
                    && !dashpay.private_payments_unrestored()
                    && !dashpay.private_store_read_rewound()
                    && private_pair_refusal(managed, &self.persister, sender, recipient).is_ok()
            })
    }

    pub(super) async fn settle_unconfirmed_public_request_logged(
        &self,
        sender: &Identifier,
        recipient: &Identifier,
        broadcast_again: bool,
    ) -> Option<ContactRequest> {
        match Box::pin(self.settle_unconfirmed_public_request(sender, recipient, broadcast_again))
            .await
        {
            Ok(recorded) => recorded,
            Err(error) => {
                tracing::warn!(
                    sender = %sender,
                    recipient = %recipient,
                    %error,
                    "an unconfirmed public contact request could not be settled; it stays held"
                );
                None
            }
        }
    }

    async fn settle_unconfirmed_public_requests(&self) {
        let pairs: Vec<(Identifier, Identifier)> = {
            let wm = self.wallet_manager.read().await;
            wm.get_wallet_info(&self.wallet_id)
                .filter(|info| Arc::ptr_eq(&info.generation, &self.generation))
                .map(|info| {
                    info.identity_manager
                        .all_identities()
                        .iter()
                        .filter_map(|identity| {
                            info.identity_manager.managed_identity(&identity.id())
                        })
                        .flat_map(|managed| {
                            let sender = managed.identity.id();
                            managed
                                .dashpay()
                                .unconfirmed_public_request_recipients()
                                .into_iter()
                                .map(move |recipient| (sender, recipient))
                        })
                        .collect()
                })
                .unwrap_or_default()
        };
        for (sender, recipient) in pairs {
            self.settle_unconfirmed_public_request_logged(&sender, &recipient, true)
                .await;
        }
    }

    pub(super) async fn prepare_contact_request<C>(
        &self,
        sender_identity_id: &Identifier,
        recipient_identity_id: &Identifier,
        auto_accept_proof: AutoAcceptProofSource,
        crypto: &C,
    ) -> Result<PreparedContactRequest, PlatformWalletError>
    where
        C: ContactCryptoProvider + Sync,
    {
        let (sender_identity, identity_index) = {
            let wm = self.wallet_manager.read().await;
            let info = wm
                .get_wallet_info(&self.wallet_id)
                .ok_or_else(|| PlatformWalletError::WalletNotFound(hex::encode(self.wallet_id)))?;
            let managed = info
                .identity_manager
                .managed_identity(sender_identity_id)
                .ok_or(PlatformWalletError::IdentityNotFound(*sender_identity_id))?;
            let index = managed
                .identity_index
                .ok_or(PlatformWalletError::IdentityIndexNotSet(
                    *sender_identity_id,
                ))?;
            (managed.identity.clone(), index)
        };

        let recipient_identity = {
            use dash_sdk::platform::Fetch;
            Identity::fetch(&self.sdk, *recipient_identity_id)
                .await
                .map_err(|e| {
                    PlatformWalletError::InvalidIdentityData(format!(
                        "Failed to fetch recipient identity: {}",
                        e
                    ))
                })?
                .ok_or_else(|| PlatformWalletError::IdentityNotFound(*recipient_identity_id))?
        };

        let sender_encryption_key = select_own_encryption_key(&sender_identity)?.clone();
        let sender_key_index = sender_encryption_key.id();

        let recipient_key_index = select_recipient_key_index(&recipient_identity)?;

        let validation = crate::wallet::identity::crypto::validation::validate_contact_request(
            &sender_identity,
            sender_key_index,
            &recipient_identity,
            recipient_key_index,
        );
        if !validation.is_valid {
            return Err(PlatformWalletError::InvalidIdentityData(format!(
                "Contact request failed pre-send validation: {}",
                validation.errors.join("; ")
            )));
        }
        for warning in &validation.warnings {
            tracing::warn!(
                sender = %sender_identity_id,
                recipient = %recipient_identity_id,
                warning,
                "Contact request pre-send validation warning"
            );
        }

        // 4. Derive the DashPay receiving (friendship) xpub via the signer —
        //    no resident seed. The signer derives at exactly the Rust-built
        //    path and returns only the (public) xpub.
        //
        // CONSISTENCY INVARIANT (do not break without re-checking
        // `account_reference`): the friendship xpub path
        // (`DashpayReceivingFunds`) is pinned to account 0, but the
        // accountReference masks THIS `account_index` into its low 28 bits. A
        // same-seed cross-wallet recovery un-masks the reference to learn which
        // of our accounts the xpub belongs to — so if a future change threads a
        // non-zero index here while the path stays at account 0, the recipient
        // would look for the wrong account (silent, no oracle). Make the path
        // account-aware AND add a round-trip test before relaxing this.
        let account_index: u32 = 0;
        let contact_xpub_ext = self
            .receiving_xpub_for(
                sender_identity_id,
                recipient_identity_id,
                account_index,
                crypto,
            )
            .await?;
        // DIP-15 *compact* 69-byte plaintext (parentFingerprint ‖ chainCode ‖
        // pubKey) — NOT `ExtendedPubKey::encode()`. The DashPay receiving path
        // ends in a Normal256 child, so `encode()` is the 107-byte DIP-14
        // serialization → 128-byte ciphertext → fails the contract's
        // `maxItems: 96` and both reference clients' hard `len == 69` checks.
        let xpub_bytes = platform_encryption::CompactXpub {
            parent_fingerprint: contact_xpub_ext.parent_fingerprint.to_bytes(),
            chain_code: contact_xpub_ext.chain_code.to_bytes(),
            public_key: contact_xpub_ext.public_key.to_compressed(),
        }
        .to_bytes()
        .to_vec();

        let sender_enc_path = IdentityWallet::<B>::identity_auth_derivation_path(
            self.sdk.network,
            key_wallet::bip32::KeyDerivationType::ECDSA,
            identity_index,
            sender_encryption_key.id(),
        )?;

        // 4b. Mask the accountReference per DIP-15: the low 28
        //     bits are the account index XOR'd with a PRF of the
        //     compact xpub keyed by our ECDH private key; the top 4
        //     bits carry the rotation version. The version starts at 0
        //     and bumps past the previous sent request's version when
        //     re-sending to the same recipient — the contract's unique
        //     index `($ownerId, toUserId, accountReference)` rejects an
        //     identical resend, so the bump is what makes a superseding
        //     (rotation) request broadcastable. The HMAC+mask runs in the
        //     signer (keyed by the raw scalar at `sender_enc_path`).
        let prior_reference = {
            let wm = self.wallet_manager.read().await;
            wm.get_wallet_info(&self.wallet_id)
                .and_then(|info| info.identity_manager.managed_identity(sender_identity_id))
                .and_then(|managed| managed.prior_sent_account_reference(recipient_identity_id))
        };
        let account_reference = {
            let previous_version = match prior_reference {
                Some(prior) => Some(
                    crypto
                        .unmask_account_reference(&sender_enc_path, &xpub_bytes, prior)
                        .await?
                        .0,
                ),
                None => None,
            };
            let version = match previous_version {
                Some(v) if v >= 15 => {
                    tracing::warn!(
                        recipient = %recipient_identity_id,
                        "accountReference rotation version saturated at 15"
                    );
                    15
                }
                Some(v) => v + 1,
                None => 0,
            };
            crypto
                .account_reference(&sender_enc_path, &xpub_bytes, account_index, version)
                .await?
        };
        if prior_reference == Some(account_reference) {
            return Err(PlatformWalletError::InvalidParameter(format!(
                "no account reference version is left for another contact request to \
                 {recipient_identity_id}: version 15 is used, and this request would repeat the \
                 one already sent"
            )));
        }

        let auto_accept_proof: Option<Vec<u8>> = match auto_accept_proof {
            AutoAcceptProofSource::None => None,
            AutoAcceptProofSource::Provided(p) => Some(p),
            AutoAcceptProofSource::SignWithKey { secret_key, expiry } => Some(
                crate::wallet::identity::crypto::auto_accept::sign_auto_accept_proof(
                    &secret_key,
                    sender_identity_id,
                    recipient_identity_id,
                    account_reference,
                    expiry,
                ),
            ),
        };

        let recipient_enc_pubkey = {
            use dpp::identity::identity_public_key::accessors::v0::IdentityPublicKeyGettersV0;
            let key = recipient_identity
                .public_keys()
                .get(&recipient_key_index)
                .ok_or_else(|| {
                    PlatformWalletError::InvalidIdentityData(format!(
                        "Recipient identity has no key at index {recipient_key_index}"
                    ))
                })?;
            secp256k1::PublicKey::from_slice(key.data().as_slice()).map_err(|e| {
                PlatformWalletError::InvalidIdentityData(format!(
                    "Recipient encryption public key is invalid: {e}"
                ))
            })?
        };
        Ok(PreparedContactRequest {
            sender_identity,
            sender_key_index,
            sender_enc_path,
            recipient_identity,
            recipient_key_index,
            recipient_enc_pubkey,
            account_index,
            contact_xpub_ext,
            xpub_bytes,
            account_reference,
            auto_accept_proof,
        })
    }
}

impl DashPayView<'_> {
    /// Send a contact request from a scanned DIP-15 auto-accept QR
    /// (`dash:?du=<username>&dapk=<key_blob>`).
    pub async fn send_contact_request_from_qr<S, C>(
        &self,
        sender_identity_id: &Identifier,
        uri: &str,
        signer: &S,
        crypto: &C,
    ) -> Result<ContactRequest, PlatformWalletError>
    where
        S: Signer<IdentityPublicKey> + Send + Sync,
        C: ContactCryptoProvider + Sync,
    {
        use crate::wallet::identity::crypto::auto_accept::{
            decode_auto_accept_key_blob, parse_dashpay_contact_uri,
        };

        let (username, key_blob) = parse_dashpay_contact_uri(uri)?;
        let recipient_id = self.resolve_name(&username).await?.ok_or_else(|| {
            PlatformWalletError::InvalidIdentityData(format!(
                "auto-accept QR username '{username}' did not resolve to an identity"
            ))
        })?;
        let (secret_key, expiry) = decode_auto_accept_key_blob(&key_blob)?;

        self.send_contact_request_with_external_signer(
            sender_identity_id,
            &recipient_id,
            None,
            AutoAcceptProofSource::SignWithKey { secret_key, expiry },
            signer,
            crypto,
        )
        .await
    }
}

const SYNC_OVERLAP_MS: u64 = 10 * 60_000;

fn query_lower_bound(high_water: Option<u64>) -> Option<u64> {
    high_water.map(|hw| hw.saturating_sub(SYNC_OVERLAP_MS))
}

/// Collapse a stream of parsed received contact requests to the single
/// newest request per sender, keyed by `sender_id`.
///
/// "Newest" is the lexicographic max of the account reference's version,
/// `created_at`, then `account_reference` ([`freshness`]): a rotation bumps
/// the version and is broadcast later, and a replay of an older request
/// appended again later keeps its older version. The reference is a
/// deterministic tiebreak for the degenerate same-timestamp case.
///
/// This is the idempotency keystone of the recurring sync: on-chain
/// `contactRequest` docs are immutable and never deleted, so a sender who
/// rotated leaves both their old and bumped-reference docs returning on
/// every sweep. Feeding both into the ingest loop makes the stale one look
/// like a "rotation" away from the tracked state, thrashing it back and
/// forth each pass. Collapsing to the newest first makes the sweep a
/// fixpoint.
///
/// Collapsing per sender is also why a contact has one payment channel even
/// though DIP-15 lets a sender expose several accounts at once. Supporting
/// several was deferred on purpose, and the collapse cannot simply be keyed
/// by `(sender, account_reference)`:
/// - The recipient cannot tell a rotation from a new account. The low 28 bits
///   of `accountReference` are masked with an HMAC of the new xpub under a
///   key only the sender knows, so a rotated channel and a brand-new account
///   look unrelated. Which
///   channel a request belongs to would have to come from the user.
/// - Keying by reference brings back the sweep thrash described above: a
///   rotated sender's old and new docs would both survive and flip the stored
///   channel on every pass.
/// - The receiving account index is a hardened derivation path component, so
///   a locally invented channel index would desync the addresses we advertise
///   from the ones we watch.
/// - Each new reference would become a pending prompt, turning a request
///   flood into queue exhaustion, and "add account" from an established
///   contact can redirect payments, so it needs the same care as accepting a
///   new contact.
///
/// DIP-15 section 8.4 allows ignoring additional requests, which is what the
/// collapse does.
pub(super) fn newest_received_per_sender(
    requests: impl IntoIterator<Item = ContactRequest>,
) -> std::collections::BTreeMap<Identifier, ContactRequest> {
    let mut newest: std::collections::BTreeMap<Identifier, ContactRequest> =
        std::collections::BTreeMap::new();
    for req in requests {
        let sender = req.sender_id;
        let replace = newest
            .get(&sender)
            .map(|cur| freshness(&req) > freshness(cur))
            .unwrap_or(true);
        if replace {
            newest.insert(sender, req);
        }
    }
    newest
}

/// Sent-side analog of [`newest_received_per_sender`], keyed by
/// **recipient**. Immutable `contactRequest` docs are never deleted
/// on-chain, so a rotation (re-key) re-send leaves MULTIPLE of our own sent
/// docs to the same recipient — the old reference plus the bumped one — and
/// the sweep re-fetches them all. `fetch_sent_contact_requests` orders them
/// `$createdAt`-ASC, so a restore-from-seed ingesting them raw would
/// auto-establish against the OLDEST doc (frozen at the first send) and drop
/// the newer ones on the same-reference / already-established guard. Collapse
/// to the single newest doc per recipient (newest by `$createdAt`, tiebreak
/// on `account_reference`) so the sent-side establishes / rotation-supersedes
/// with the freshest outgoing reference — otherwise the next rotation
/// collides on the contract's `($ownerId, toUserId, accountReference)` unique
/// index.
pub(super) fn newest_sent_per_recipient(
    requests: impl IntoIterator<Item = ContactRequest>,
) -> std::collections::BTreeMap<Identifier, ContactRequest> {
    let mut newest: std::collections::BTreeMap<Identifier, ContactRequest> =
        std::collections::BTreeMap::new();
    for req in requests {
        let recipient = req.recipient_id;
        let replace = newest
            .get(&recipient)
            .map(|cur| freshness(&req) > freshness(cur))
            .unwrap_or(true);
        if replace {
            newest.insert(recipient, req);
        }
    }
    newest
}

/// Run the sweep's sent-side pipeline over one identity's fetched sent docs:
/// record earliest heights, collapse to the newest doc per recipient, ingest,
/// and mark the sent sweep completed. Returns whether every ingest reached
/// disk, with the same contract as [`ingest_sent_requests`].
///
/// The sweep counts as completed only when `fetch_ok` (the sent fetch
/// returned without error) and every ingest persisted.
pub(super) fn ingest_sent_sweep(
    managed: &mut ManagedIdentity,
    persister: &WalletPersister,
    identity_id: Identifier,
    requests: impl IntoIterator<Item = ContactRequest>,
    fetch_ok: bool,
) -> bool {
    let newest_by_recipient = record_and_collapse_sent_requests(managed, requests);
    let persisted = ingest_sent_requests(
        managed,
        persister,
        identity_id,
        newest_by_recipient,
        &mut Vec::new(),
    );
    if fetch_ok && persisted {
        managed.mark_sent_sweep_completed();
    }
    persisted
}

/// Record the earliest `$createdAtCoreBlockHeight` per recipient over ALL of
/// our fetched sent docs, then collapse them to the newest per recipient.
///
/// The collapse keeps only the newest request, but the receiving scan
/// checkpoint needs the OLDEST publication of our receiving xpub (see
/// `receiving_scan_checkpoint`), so it must be read before the older docs are
/// dropped.
///
/// Heights are recorded for every fetched doc BEFORE ingest, including docs a
/// later persist failure leaves un-ingested. That is the safe direction: each
/// height is a Platform-assigned fact about a document that exists on-chain,
/// whatever happens to our local copy, and it can only lower the checkpoint
/// (a deeper scan, never a missed payment). The order is load-bearing too:
/// `note_sent_request_core_height` compares against the checkpoint the
/// currently tracked request produced, which ingest may replace with a newer
/// (possibly rotated) request and so hide an older publication.
fn record_and_collapse_sent_requests(
    managed: &mut ManagedIdentity,
    requests: impl IntoIterator<Item = ContactRequest>,
) -> BTreeMap<Identifier, ContactRequest> {
    let requests: Vec<ContactRequest> = requests.into_iter().collect();
    for request in &requests {
        managed.note_sent_request_core_height(request.recipient_id, request.core_height_created_at);
    }
    newest_sent_per_recipient(requests)
}

/// Whether `tracked`, a request between one pair, is an unconfirmed request
/// carrying `account_reference` or supersedes it in the order [`predates`]
/// reads: the same reference, or a later version. The unconfirmed request is
/// not in the store yet, so it has no creation time; appended, it would be
/// the newest of its version.
pub(super) fn records_or_supersedes(tracked: &ContactRequest, account_reference: u32) -> bool {
    tracked.account_reference == account_reference
        || platform_encryption::account_reference_version(account_reference)
            < platform_encryption::account_reference_version(tracked.account_reference)
}

/// Ingest one identity's collapsed **received** contact requests into local
/// state, returning whether every write reached disk.
///
/// A `false` return means a persist failed and the loop stopped there, so an
/// unknown number of the requests handed in were never ingested and their
/// account builds were never enqueued. Two things must follow from it, and
/// they are the caller's to do: leave the received high-water cursor
/// unadvanced (so the next sweep re-fetches this range) and mark the identity
/// in the [`ContactSyncReport`] (so the pass cannot report itself complete).
/// Stopping rather than continuing past the failure is deliberate — ingesting
/// later requests would let the cursor's max cover a request that never
/// persisted if the caller ever advanced it.
///
/// Split out of the sweep so the persist-failure branches are reachable in a
/// test without standing up a Platform that answers document queries.
pub(super) fn ingest_received_requests(
    managed: &mut crate::wallet::identity::ManagedIdentity,
    persister: &crate::wallet::persister::WalletPersister,
    identity_id: Identifier,
    newest_by_sender: std::collections::BTreeMap<Identifier, ContactRequest>,
    rotated_contacts: &mut Vec<Identifier>,
    all_requests: &mut Vec<ContactRequest>,
) -> bool {
    for (sender_id, contact_request) in newest_by_sender {
        // Ignore (per-sender mute, local-only): an ignored sender's requests
        // are ALL suppressed from the main pending list — including rotated
        // (bumped accountReference) ones. Checked FIRST and per-sender, unlike
        // the old per-(sender, accountReference) reject: if you ignored the
        // person you ignored them. `unignore_sender` rewinds the cursor so
        // this skip stops firing on the next sweep.
        if managed.is_sender_ignored(&sender_id) {
            tracing::debug!(
                sender = %sender_id,
                recipient = %identity_id,
                account_reference = contact_request.account_reference,
                "Skipping ignored sender's contact request"
            );
            continue;
        }
        // Do NOT skip just because the sender is in `sent_contact_requests` —
        // that is the reciprocal we need to let through to auto-establish.
        // True dedup is (sender, accountReference): the SAME reference as the
        // tracked incoming/established state is a re-ingest of a known doc; a
        // DIFFERENT reference from a known sender is a rotation request
        // (receive side) and must get through.
        let tracked = managed.dashpay().incoming_request(&sender_id);
        let tracked_reference = tracked.map(|r| r.account_reference);
        if tracked_reference == Some(contact_request.account_reference) {
            continue;
        }
        // An older request than the tracked one is no rotation: one channel's
        // sweep can replay a request the other channel already superseded (a
        // cold start scans the private store from its start), and taking it
        // would roll the contact back to a retired xpub.
        if tracked.is_some_and(|tracked| predates(&contact_request, tracked)) {
            continue;
        }

        if tracked_reference.is_some() {
            // Rotation: supersede the tracked request. When an established
            // contact was re-keyed, queue the stale external account for
            // teardown so the build sweep re-registers from the new xpub.
            match managed.apply_rotated_incoming_request(contact_request.clone(), persister) {
                Ok(true) => rotated_contacts.push(sender_id),
                Ok(false) => {}
                Err(e) => {
                    tracing::error!(
                        recipient = %identity_id, error = %e,
                        "received-request rotation persist failed; leaving received cursor for retry"
                    );
                    return false;
                }
            }
            all_requests.push(contact_request);
            continue;
        }

        if let Err(e) = managed.add_incoming_contact_request(contact_request.clone(), persister) {
            tracing::error!(
                recipient = %identity_id, error = %e,
                "received-request ingest persist failed; leaving received cursor for retry"
            );
            return false;
        }
        all_requests.push(contact_request);
    }
    true
}

/// Ingest one identity's collapsed **sent** contact requests into local state,
/// returning whether every write reached disk. The sent-side counterpart of
/// [`ingest_received_requests`], with the same contract on a `false` return:
/// the sent cursor stays unadvanced and the identity is marked in the report.
///
/// `add_sent_contact_request` carries its own duplicate / metadata-loss guard,
/// so re-ingesting the same range on the next sweep is safe.
///
/// `recorded` gets each request this recorded: not one already tracked with
/// the same account reference, a replay, or one whose store failed.
pub(super) fn ingest_sent_requests(
    managed: &mut ManagedIdentity,
    persister: &WalletPersister,
    identity_id: Identifier,
    newest_by_recipient: std::collections::BTreeMap<Identifier, ContactRequest>,
    recorded: &mut Vec<ContactRequest>,
) -> bool {
    for contact_request in newest_by_recipient.into_values() {
        // An older request than the tracked one is a replay, as on the
        // received side, and the identity passes it over: superseding with it
        // would re-derive the next rotation from a retired reference.
        match managed.track_sent_contact_request(contact_request.clone(), persister) {
            Ok(SentContactRequestOutcome::Recorded) => recorded.push(contact_request),
            Ok(
                SentContactRequestOutcome::AlreadyTracked | SentContactRequestOutcome::Superseded,
            ) => {}
            Err(e) => {
                tracing::error!(
                    owner = %identity_id, error = %e,
                    "sent-request ingest persist failed; leaving sent cursor for retry"
                );
                return false;
            }
        }
    }
    true
}

/// Snapshot-aware removal of drained queue entries. Removes from `queue`
/// only those entries still **value-equal** to a snapshot in `drained` —
/// the full entries snapshotted before the lock-free drain. An entry a
/// concurrent `upsert_pending_contact_crypto` refreshed mid-drain is LEFT
/// queued (its live value no longer equals the stale snapshot's), so a
/// payload changed under the drain survives to the next drain instead of
/// being clobbered by a key-only removal. Whole-value equality rather than
/// an `enqueued_at_ms` freshness token: the timestamp is wall-clock
/// milliseconds (documented as observability/ordering only), so a same-ms
/// upsert or a clock rollback could alias a token that a changed payload
/// can never alias. A refresh that reproduces the identical payload
/// compares equal and is removed — fine, since the drain just processed
/// exactly those bytes. Returns the keys actually removed, so the caller
/// emits exactly those to the persisted `pending_contact_crypto_cleared`
/// delta (never a key whose fresher entry is still queued).
fn retain_drained_by_snapshot(
    queue: &mut Vec<crate::changeset::PendingContactCrypto>,
    drained: &[crate::changeset::PendingContactCrypto],
) -> Vec<crate::changeset::PendingContactCryptoKey> {
    let mut removed = Vec::new();
    queue.retain(|e| {
        let stale_match = drained.contains(e);
        if stale_match {
            removed.push(e.key());
        }
        !stale_match
    });
    removed
}

async fn bounded<F: std::future::Future>(
    deadline: Option<std::time::Instant>,
    future: F,
) -> Option<F::Output> {
    let Some(deadline) = deadline else {
        return Some(future.await);
    };
    let remaining = deadline.saturating_duration_since(std::time::Instant::now());
    if remaining.is_zero() {
        return None;
    }
    tokio::time::timeout(remaining, future).await.ok()
}

/// Whether `deadline` has passed. Checked at the top of each drain iteration so
/// a spent budget ends the loop between entries, never inside one.
pub(crate) fn budget_spent(deadline: Option<std::time::Instant>) -> bool {
    deadline.is_some_and(|d| std::time::Instant::now() >= d)
}

/// Tears down the external (sending) accounts of `identity_id`'s contacts that must be rebuilt:
/// those `rotated` this pass, re-keyed by a rotation request, and any registered account not built
/// from its contact's current incoming request. Removes both the immutable `Account` (old xpub,
/// `send_payment`'s derivation source) and the managed wrapper (old address pool); the account
/// build sweep then re-queues them and re-registers from the current xpub, and the persisted
/// account row is upserted (same unique key) when that round lands.
pub(super) fn tear_down_stale_external_accounts(
    wallet: &mut key_wallet::wallet::Wallet,
    info: &mut PlatformWalletInfo,
    identity_id: &Identifier,
    mut rotated: Vec<Identifier>,
) {
    use key_wallet::account::account_collection::DashpayAccountKey;
    let key_for = |contact_id: &Identifier| DashpayAccountKey {
        index: ChildIndex::ZERO,
        user_identity_id: identity_id.to_buffer(),
        friend_identity_id: contact_id.to_buffer(),
    };
    if let Some(managed) = info.identity_manager.managed_identity(identity_id) {
        for (contact_id, contact) in managed.dashpay().established_contacts().iter() {
            let has_external = info
                .core_wallet
                .accounts
                .dashpay_external_accounts
                .contains_key(&key_for(contact_id));
            if external_account_needs_rebuild(contact, has_external)
                && !rotated.contains(contact_id)
            {
                rotated.push(*contact_id);
            }
        }
    }
    for contact_id in &rotated {
        let key = key_for(contact_id);
        wallet.accounts.dashpay_external_accounts.remove(&key);
        info.core_wallet
            .accounts
            .dashpay_external_accounts
            .remove(&key);
    }
}

/// Whether a registered outbound `DashpayExternalAccount` for `contact` must be torn down + rebuilt
/// because it was NOT built from the contact's current `incoming_request.account_reference`.
pub(super) fn external_account_needs_rebuild(
    contact: &EstablishedContact,
    has_external: bool,
) -> bool {
    has_external
        && !contact.payment_channel_broken
        && contact.external_account_reference != Some(contact.incoming_request.account_reference)
}

/// Select the recipient identity's key id to reference in
/// `recipientKeyIndex` for an outgoing contact request.
///
/// Verified testnet reality: the newest cohort uses a
/// recipient **DECRYPTION** key (our original convention), but the dominant
/// 126-owner mobile population has **no DECRYPTION key at all** and references
/// its **ENCRYPTION** key for `recipientKeyIndex`. To send to either cohort:
///
/// 1. Prefer the recipient's first `ECDSA_SECP256K1` **DECRYPTION** key.
/// 2. Fall back to the recipient's first `ECDSA_SECP256K1` **ENCRYPTION** key.
/// 3. Error only if the recipient has neither.
///
/// No AUTHENTICATION or TRANSFER fallback: reusing a signing or
/// fund-authorizing key for ECDH is poor key separation, and nothing forces us
/// to when we are the one choosing. `ECDSA_SECP256K1` is required either way
/// (every observed key is that type, and ECDH needs the full key).
///
/// That mainnet's legacy Android/dashj population *does* reference
/// AUTHENTICATION/TRANSFER keys is a fact about immutable history, handled by
/// the wider receive-side policy
/// ([`dash_sdk::platform::dashpay::recipient_key_purpose_is_acceptable_on_receive`]).
/// It must not relax what we mint: this selector calls
/// [`dash_sdk::platform::dashpay::recipient_key_purpose_is_valid`] for
/// membership, so the cohort cannot drift from the SDK's request-creation
/// gate. Only the preference ORDER below (DECRYPTION first, ENCRYPTION second)
/// is local to the selector.
fn select_recipient_key_index(recipient_identity: &Identity) -> Result<u32, PlatformWalletError> {
    // Membership comes from the shared mint predicate, never from a purpose
    // list repeated here — a local copy is exactly how the SDK's
    // request-creation gate and this selector would drift apart on the next
    // policy change.
    //
    // Skip disabled (revoked) keys: encrypting the DIP-15 compact xpub to a
    // key whose private half may be compromised would hand the contact's
    // payment xpub to whoever holds the revoked key. `disabled_at().is_none()`
    // mirrors the validator's disabled-key gate.
    let mut eligible: Vec<(&u32, &dpp::identity::IdentityPublicKey)> = recipient_identity
        .public_keys()
        .iter()
        .filter(|(_, k)| {
            dash_sdk::platform::dashpay::recipient_key_purpose_is_valid(k.purpose())
                && k.key_type() == KeyType::ECDSA_SECP256K1
                && k.disabled_at().is_none()
        })
        .collect();
    eligible.sort_by_key(|(_, k)| k.purpose() != Purpose::DECRYPTION);
    eligible.first().map(|(id, _)| **id).ok_or_else(|| {
        PlatformWalletError::InvalidIdentityData(
            "Recipient identity has no enabled ECDSA_SECP256K1 DECRYPTION or ENCRYPTION key"
                .to_string(),
        )
    })
}

fn contact_request_signing_key<'a>(
    identity: &'a Identity,
    signer: &impl Signer<IdentityPublicKey>,
    contact_request: DocumentTypeRef<'_>,
    stopped: &StoppedKeyTypes,
) -> Result<Option<&'a IdentityPublicKey>, dash_sdk::Error> {
    document_signing_key(
        identity,
        signer,
        contact_request.security_level_requirement(),
        SigningScope::DocumentCreate {
            document_type: contact_request,
        },
        stopped,
    )
}

/// Select our OWN ECDH root key: the first **enabled** `ECDSA_SECP256K1`
/// ENCRYPTION key on the identity (`BTreeMap` order → lowest key id).
///
/// The single selection policy shared by the contact-request send path and
/// the contactInfo publish path, so the two DashPay surfaces always agree
/// on which key is the ECDH root. Skipping disabled keys mirrors
/// [`select_recipient_key_index`] and the validator's disabled-key gate:
/// after a disable-and-replace key rotation, selecting the disabled
/// lowest-id key would hard-fail pre-send validation on every new outgoing
/// request even though an enabled replacement exists.
pub(crate) fn select_own_encryption_key(
    identity: &Identity,
) -> Result<&IdentityPublicKey, PlatformWalletError> {
    identity
        .public_keys()
        .iter()
        .find(|(_, k)| {
            k.purpose() == Purpose::ENCRYPTION
                && k.key_type() == KeyType::ECDSA_SECP256K1
                && k.disabled_at().is_none()
        })
        .map(|(_, k)| k)
        .ok_or_else(|| {
            PlatformWalletError::InvalidIdentityData(
                "Identity has no enabled ECDSA_SECP256K1 encryption key".to_string(),
            )
        })
}

const MAX_AUTO_ACCEPT_QUEUED_PER_OWNER: usize = 64;

fn count_account_build_ops(queue: &[crate::changeset::PendingContactCrypto]) -> usize {
    use crate::changeset::PendingContactCryptoOp;
    queue
        .iter()
        .filter(|e| {
            matches!(
                e.op,
                PendingContactCryptoOp::RegisterReceiving
                    | PendingContactCryptoOp::RegisterExternal { .. }
                    | PendingContactCryptoOp::AutoAccept
            )
        })
        .count()
}

/// What one contact-request pass actually reached, as opposed to what it
/// returned.
///
/// The sweep is deliberately log-and-continue per identity: one identity's transient DAPI error
/// must not stall DashPay sync for every other identity on the wallet. That is right for a
/// recurring background sweep and wrong for anything that treats the pass as a precondition,
/// because the two endings it collapses are opposites — "Platform answered, and there is nothing
/// new" and "Platform answered nobody, so we do not know". Both arrive as `Ok(vec![])`.
#[derive(Debug, Default, Clone)]
pub struct ContactSyncReport {
    /// Newly discovered incoming contact requests. Real whatever else failed:
    /// they were fetched, ingested and persisted.
    pub requests: Vec<ContactRequest>,
    /// Identities the pass tried to fetch for.
    pub identities_attempted: usize,
    /// Identities whose **received-side fetch** did not come back.
    pub failed_identities: Vec<Identifier>,
    /// Identities whose received side ingested but whose **sent**-side fetch
    /// failed.
    pub degraded_identities: Vec<Identifier>,
    /// Identities whose fetches were answered but whose **local ingest** did not land: a persister
    /// `store()` failure part-way through either direction, or the wallet / managed identity being
    /// gone by the time the write guard was taken.
    ///
    /// Kept apart from the two remote lists on purpose. The failure is real and definitionally
    /// leaves the pass incomplete — the ingest loop `break`s, abandoning every remaining fetched
    /// request of that direction, and holds that direction's cursor back for retry — so it must
    /// stop the pass being recorded as a completed sync. But it says nothing about Platform's
    /// reachability, so it must not be able to turn a pass that reached everybody into
    /// [`Self::is_fully_degraded`] and, through [`DashPayView::sync_contact_requests`], a
    /// [`PlatformWalletError::ContactSyncUnreachable`].
    pub unpersisted_identities: Vec<Identifier>,
}

impl ContactSyncReport {
    /// Every identity's fetches, both directions, were answered **and**
    /// everything they returned reached local state.
    pub fn is_complete(&self) -> bool {
        self.failed_identities.is_empty()
            && self.degraded_identities.is_empty()
            && self.unpersisted_identities.is_empty()
    }

    /// Not one identity's contact documents could be **read from Platform**.
    ///
    /// The signature of an unreachable Platform rather than of an empty wallet, and the ending that
    /// must never be mistaken for a clean pass. A wallet with no identities is NOT fully degraded:
    /// nothing was attempted, so nothing failed. Neither is a wallet whose fetches all succeeded
    /// and whose local writes all failed — that is a local fault, and reporting it as an outage
    /// would send a host retrying the network for a disk it cannot write.
    pub fn is_fully_degraded(&self) -> bool {
        self.identities_attempted > 0 && self.failed_identities.len() == self.identities_attempted
    }
}

impl<B: TransactionBroadcaster + ?Sized> DashPayView<'_, B> {
    /// Fetch and process contact requests from the platform for all local identities.
    ///
    /// For every identity in the local manager this method, per sweep:
    /// 1. Fetches both **received** and **own sent** contact-request
    ///    documents from Platform.
    /// 2. Ingests received requests via `add_incoming_contact_request` —
    ///    including reciprocal requests from senders we already sent to (so
    ///    contacts establish via sync). Dedup is preserved for requests
    ///    already tracked as incoming or established, and every request from
    ///    an ignored sender is suppressed (per-sender — all of their requests,
    ///    rotations included).
    /// 3. Ingests own sent requests via `add_sent_contact_request`, which
    ///    carries its own sent-side guard so a recurring re-ingest
    ///    creates no phantom pending rows and preserves contact metadata.
    /// 4. Queue missing receiving accounts for sent-only and established
    ///    contacts, including broken outbound channels. Established contacts
    ///    also queue missing external accounts unless permanently broken,
    ///    repairing restore-from-seed and best-effort-accept gaps.
    ///
    /// **Lock ordering (critical).** The account-building registrations
    /// (`register_contact_account`, `register_external_contact_account`)
    /// re-acquire the wallet-manager lock, which is a **non-reentrant**
    /// tokio `RwLock`. Candidates are therefore collected while the write
    /// guard is held, the guard is **dropped**, and only then are the
    /// register functions called — mirroring the accept path. Calling
    /// them inline under the guard would deadlock on first execution.
    ///
    /// Returns all newly discovered incoming contact requests.
    ///
    /// # Errors
    ///
    /// [`PlatformWalletError::ContactSyncUnreachable`] when the pass had
    /// identities to fetch for and not one of them could be read. That ending
    /// is indistinguishable from a clean empty result in the return value
    /// alone, and reporting it as success is what let a startup sequence
    /// record an unreachable Platform as a completed contact pass. Callers
    /// that need to tell a partial pass from a complete one — rather than only
    /// a total failure from everything else — should call
    /// [`Self::sync_contact_requests_reporting`] instead.
    pub async fn sync_contact_requests(&self) -> Result<Vec<ContactRequest>, PlatformWalletError> {
        let report = self.sync_contact_requests_reporting().await?;
        if report.is_fully_degraded() {
            return Err(PlatformWalletError::ContactSyncUnreachable {
                identities: report.identities_attempted,
            });
        }
        Ok(report.requests)
    }

    /// [`Self::sync_contact_requests`], reporting what the pass reached.
    ///
    /// Same work, same side effects; the difference is only that the caller
    /// gets the failure set rather than a `Vec` that cannot express it. Use
    /// this wherever a *complete* pass is a precondition — a partial one is
    /// still `Ok`, and still leaves some contacts' account builds unenqueued.
    pub async fn sync_contact_requests_reporting(
        &self,
    ) -> Result<ContactSyncReport, PlatformWalletError> {
        self.settle_unconfirmed_public_requests().await;
        let identities: Vec<(Identifier, Option<u64>, Option<u64>)> = {
            let wm = self.wallet_manager.read().await;
            let info = wm
                .get_wallet_info(&self.wallet_id)
                .ok_or_else(|| PlatformWalletError::WalletNotFound(hex::encode(self.wallet_id)))?;
            info.identity_manager
                .all_identities()
                .into_iter()
                .map(|i| {
                    let id = i.id();
                    let (hwr, hws) = info
                        .identity_manager
                        .managed_identity(&id)
                        .map(|m| {
                            (
                                m.dashpay().high_water_received_ms(),
                                m.dashpay().high_water_sent_ms(),
                            )
                        })
                        .unwrap_or((None, None));
                    (id, hwr, hws)
                })
                .collect()
        };

        let mut report = ContactSyncReport {
            identities_attempted: identities.len(),
            ..Default::default()
        };
        let mut all_requests = Vec::new();

        for (identity_id, hw_received, hw_sent) in identities {
            // --- Fetch (no guard held during the awaits). ---
            //
            // Log-and-continue per identity: a fetch failure for one
            // identity must NOT abort the sweep across the others. This
            // is load-bearing for the recurring loop — a single
            // identity's transient DAPI error shouldn't stall DashPay
            // sync for every other identity on the wallet.
            let received_docs = match self
                .sdk
                .fetch_received_contact_requests(identity_id, query_lower_bound(hw_received))
                .await
            {
                Ok(docs) => docs,
                Err(e) => {
                    tracing::warn!(
                        identity = %identity_id,
                        error = %e,
                        "Failed to fetch received contact requests; skipping this identity"
                    );
                    report.failed_identities.push(identity_id);
                    continue;
                }
            };
            let mut sent_ok = true;
            let sent_docs = match self
                .sdk
                .fetch_sent_contact_requests(identity_id, query_lower_bound(hw_sent))
                .await
            {
                Ok(docs) => docs,
                Err(e) => {
                    tracing::warn!(
                        identity = %identity_id,
                        error = %e,
                        "Failed to fetch sent contact requests; reconciling received side only"
                    );
                    sent_ok = false;
                    report.degraded_identities.push(identity_id);
                    Default::default()
                }
            };

            let max_received = received_docs
                .values()
                .filter_map(|d| d.as_ref())
                .filter_map(|d| d.created_at())
                .max();
            let max_sent = sent_docs
                .values()
                .filter_map(|d| d.as_ref())
                .filter_map(|d| d.created_at())
                .max();

            let candidates = {
                let mut wm = self.wallet_manager.write().await;
                let Some((wallet, info)) = wm.get_wallet_mut_and_info_mut(&self.wallet_id) else {
                    report.unpersisted_identities.push(identity_id);
                    continue;
                };
                let managed = match info.identity_manager.managed_identity_mut(&identity_id) {
                    Some(m) => m,
                    None => {
                        report.unpersisted_identities.push(identity_id);
                        continue;
                    }
                };
                let mut rotated_contacts: Vec<Identifier> = Vec::new();

                // (1) Ingest received requests.
                //
                // Immutable contactRequest docs are never deleted on-chain,
                // so a sender who rotated leaves MULTIPLE docs — the old
                // reference plus the bumped one — that ALL return on every
                // sweep. Collapse to the single newest doc per sender BEFORE
                // ingest (see `newest_received_per_sender`). Without this, a
                // stale older doc is mis-read as a "rotation" away from the
                // tracked state on every sweep, flipping the stored reference
                // back and forth, tearing down + rebuilding the external
                // account, and writing a changeset each pass forever.
                let parsed_received = received_docs.iter().filter_map(|(_doc_id, maybe_doc)| {
                    let doc = maybe_doc.as_ref()?;
                    Self::parse_contact_request_doc(doc, doc.owner_id(), identity_id)
                });
                let newest_by_sender = newest_received_per_sender(parsed_received);

                let received_persist_ok = ingest_received_requests(
                    managed,
                    &self.persister,
                    identity_id,
                    newest_by_sender,
                    &mut rotated_contacts,
                    &mut all_requests,
                );

                let parsed_sent = sent_docs.iter().filter_map(|(_doc_id, maybe_doc)| {
                    let doc = maybe_doc.as_ref()?;
                    let recipient_id = doc
                        .properties()
                        .get("toUserId")
                        .and_then(|v: &Value| v.to_identifier().ok())?;
                    Self::parse_sent_contact_request_doc(doc, identity_id, recipient_id)
                });
                let sent_persist_ok =
                    ingest_sent_sweep(managed, &self.persister, identity_id, parsed_sent, sent_ok);

                // Advance the high-water cursors to the max `$createdAt`
                // fetched this sweep, never below the current value. Advance a
                // direction's cursor only when BOTH its fetch succeeded AND
                // every ingest reached disk — a mid-sweep fetch error or a
                // persist failure leaves that cursor intact so the next sweep
                // re-fetches and retries (no burying, no skip past an
                // unpersisted request). The compare-and-advance itself (a
                // concurrent `unignore_sender` rewind must not be clobbered by
                // this sweep's stale max) lives in the state layer.
                if received_persist_ok {
                    managed.advance_high_water_received(hw_received, max_received);
                }
                if sent_ok && sent_persist_ok {
                    managed.advance_high_water_sent(hw_sent, max_sent);
                }

                // A held-back cursor and a report that says "complete" cannot
                // both be right. Either `break` above abandoned the rest of
                // that direction's fetched requests un-ingested — their
                // account builds never enqueued — so the pass is incomplete by
                // the same rule the cursor logic already applies to itself.
                // Left unrecorded, `is_complete()` stayed true, startup called
                // `record_sync_ran()`, and the launch could reach `Ready`
                // promising DIP-15 addresses that were never registered: the
                // headline defect of this change, reached through the local
                // door instead of the fetch door.
                if !received_persist_ok || !sent_persist_ok {
                    report.unpersisted_identities.push(identity_id);
                }

                tear_down_stale_external_accounts(wallet, info, &identity_id, rotated_contacts);

                Self::collect_account_build_candidates(info, &identity_id)
            };

            for candidate in candidates {
                self.build_contact_accounts(&identity_id, candidate).await;
            }

            // (3a) Once per launch, give each contact whose channel is marked
            //      broken one more external-account build. Heals channels a
            //      dashj-encrypted request broke before the dashj-legacy ECDH
            //      key fallback existed.
            self.enqueue_broken_channel_rechecks(&identity_id).await;

            // (4) Enqueue DIP-15 auto-accept for inbound requests carrying a
            //     proof. Signerless: verify + accept happen later in
            //     `drain_auto_accepts` at a signer-present moment.
            self.enqueue_pending_auto_accepts(&identity_id).await;
        }

        report.requests = all_requests;
        Ok(report)
    }

    fn parse_contact_request_doc(
        doc: &dpp::document::Document,
        sender_id: Identifier,
        recipient_id: Identifier,
    ) -> Option<ContactRequest> {
        let props = doc.properties();
        let sender_key_index = props
            .get("senderKeyIndex")
            .and_then(|v: &Value| v.to_integer::<u32>().ok());
        let recipient_key_index = props
            .get("recipientKeyIndex")
            .and_then(|v: &Value| v.to_integer::<u32>().ok());
        let account_reference = props
            .get("accountReference")
            .and_then(|v: &Value| v.to_integer::<u32>().ok());
        let encrypted_public_key = props
            .get("encryptedPublicKey")
            .and_then(|v: &Value| v.to_binary_bytes().ok());
        // Optional DIP-15 auto-accept proof — read so the sweep can enqueue an
        // `AutoAccept` drain. Without this it would be dropped (the proof can't
        // be acted on if it never reaches the request), so the contact would only
        // ever be addable manually.
        let auto_accept_proof = props
            .get("autoAcceptProof")
            .and_then(|v: &Value| v.to_binary_bytes().ok());
        // Optional DIP-15 `encryptedAccountLabel` — the contact's label for the
        // account they shared. Read so the receive-side surfacing (decrypt +
        // "Their account" row) has something to decrypt; without this the sweep
        // silently drops the label and it never reaches the recipient.
        let encrypted_account_label = props
            .get("encryptedAccountLabel")
            .and_then(|v: &Value| v.to_binary_bytes().ok());
        let encrypted_shielded_address = props
            .get(ENCRYPTED_SHIELDED_ADDRESS)
            .and_then(|v: &Value| v.to_binary_bytes().ok());

        match (
            sender_key_index,
            recipient_key_index,
            account_reference,
            encrypted_public_key,
        ) {
            (Some(ski), Some(rki), Some(ar), Some(epk)) => {
                let mut request = ContactRequest::new(
                    sender_id,
                    recipient_id,
                    ski,
                    rki,
                    ar,
                    epk,
                    doc.created_at_core_block_height().unwrap_or(0),
                    doc.created_at().unwrap_or(0),
                );
                request.auto_accept_proof = auto_accept_proof;
                request.encrypted_account_label = encrypted_account_label;
                request.encrypted_shielded_address = encrypted_shielded_address;
                Some(request)
            }
            _ => {
                tracing::warn!(
                    sender = %sender_id,
                    recipient = %recipient_id,
                    "Skipping contact request document: missing required field"
                );
                None
            }
        }
    }

    fn parse_sent_contact_request_doc(
        doc: &dpp::document::Document,
        owner_id: Identifier,
        recipient_id: Identifier,
    ) -> Option<ContactRequest> {
        Self::parse_contact_request_doc(doc, owner_id, recipient_id)
    }

    fn parse_own_sent_contact_request_doc(doc: &dpp::document::Document) -> Option<ContactRequest> {
        let recipient_id = doc
            .properties()
            .get("toUserId")
            .and_then(|v: &Value| v.to_identifier().ok())?;
        Self::parse_sent_contact_request_doc(doc, doc.owner_id(), recipient_id)
    }

    async fn enqueue_pending_auto_accepts(&self, identity_id: &Identifier) {
        use crate::changeset::{
            upsert_pending_contact_crypto, PendingContactCrypto, PendingContactCryptoOp,
            PlatformWalletChangeSet,
        };

        let to_enqueue: Vec<Identifier> = {
            let wm = self.wallet_manager.read().await;
            let Some(info) = wm.get_wallet_info(&self.wallet_id) else {
                return;
            };
            let Some(managed) = info.identity_manager.managed_identity(identity_id) else {
                return;
            };
            let mut already = managed
                .dashpay()
                .pending_contact_crypto
                .iter()
                .filter(|e| matches!(e.op, PendingContactCryptoOp::AutoAccept))
                .count();
            let mut picked = Vec::new();
            for (sender, request) in managed.dashpay().incoming_contact_requests() {
                if already >= MAX_AUTO_ACCEPT_QUEUED_PER_OWNER {
                    tracing::warn!(
                        owner = %identity_id,
                        "auto-accept enqueue cap reached; leaving further requests manually acceptable"
                    );
                    break;
                }
                if managed.should_enqueue_auto_accept(sender, request) {
                    picked.push(*sender);
                    already += 1;
                }
            }
            picked
        };
        if to_enqueue.is_empty() {
            return;
        }

        let enqueued_at_ms = crate::util::now_ms();
        let entries: Vec<PendingContactCrypto> = to_enqueue
            .into_iter()
            .map(|sender| PendingContactCrypto {
                owner_identity_id: *identity_id,
                contact_id: sender,
                op: PendingContactCryptoOp::AutoAccept,
                enqueued_at_ms,
            })
            .collect();

        // Serialize the queue write with identity removal under the same guard,
        // and fence it to this handle's generation.
        let mut wm = self.wallet_manager.write().await;
        let Ok(info) = self.current_wallet_info_mut(&mut wm) else {
            return;
        };
        let Some(managed) = info.identity_manager.managed_identity_mut(identity_id) else {
            tracing::warn!(
                owner = %identity_id,
                "auto-accept enqueue for a non-resident identity; dropping"
            );
            return;
        };
        for entry in &entries {
            upsert_pending_contact_crypto(
                managed.dashpay_pending_contact_crypto_mut(),
                entry.clone(),
            );
        }
        let changeset = PlatformWalletChangeSet {
            pending_contact_crypto_added: entries,
            ..Default::default()
        };
        if let Err(e) = self.persister.store(changeset) {
            tracing::warn!(
                owner = %identity_id, error = %e,
                "failed to persist auto-accept enqueue; will re-enqueue next sweep"
            );
        }
    }

    pub(super) fn collect_account_build_candidates(
        info: &crate::wallet::platform_wallet::PlatformWalletInfo,
        identity_id: &Identifier,
    ) -> Vec<AccountBuildCandidate> {
        use key_wallet::account::account_collection::DashpayAccountKey;

        let Some(managed) = info.identity_manager.managed_identity(identity_id) else {
            return Vec::new();
        };

        let mut out = Vec::new();
        for contact_id in managed.dashpay().sent_contact_requests().keys() {
            let key = DashpayAccountKey {
                index: ChildIndex::ZERO,
                user_identity_id: identity_id.to_buffer(),
                friend_identity_id: contact_id.to_buffer(),
            };
            if !info
                .core_wallet
                .accounts
                .dashpay_receival_accounts
                .contains_key(&key)
            {
                out.push(AccountBuildCandidate {
                    contact_id: *contact_id,
                    external: None,
                });
            }
        }
        for (contact_id, contact) in managed.dashpay().established_contacts() {
            let key = DashpayAccountKey {
                index: ChildIndex::ZERO,
                user_identity_id: identity_id.to_buffer(),
                friend_identity_id: contact_id.to_buffer(),
            };
            let has_receiving = info
                .core_wallet
                .accounts
                .dashpay_receival_accounts
                .contains_key(&key);
            let has_external = info
                .core_wallet
                .accounts
                .dashpay_external_accounts
                .contains_key(&key);
            // A broken outbound channel must not prevent receiving recovery.
            // Its external account is not retried here; the one exception is
            // the once-per-launch re-check in `enqueue_broken_channel_rechecks`.
            let external = if has_external || contact.payment_channel_broken {
                None
            } else {
                let incoming = &contact.incoming_request;
                Some(ExternalAccountBuild {
                    encrypted_public_key: incoming.encrypted_public_key.clone(),
                    our_decryption_key_index: incoming.recipient_key_index,
                    contact_encryption_key_index: incoming.sender_key_index,
                })
            };
            if !has_receiving || external.is_some() {
                out.push(AccountBuildCandidate {
                    contact_id: *contact_id,
                    external,
                });
            }
        }
        out
    }

    /// Collect the established contacts (for `identity_id`) whose payment
    /// channel is marked broken, that have no `DashpayExternalAccount`, and
    /// that have not been re-checked yet this process — the candidates for
    /// [`Self::enqueue_broken_channel_rechecks`]. Runs under the caller's
    /// guard; performs no awaits and no lock re-acquisition.
    pub(super) fn collect_broken_channel_recheck_candidates(
        info: &crate::wallet::platform_wallet::PlatformWalletInfo,
        identity_id: &Identifier,
    ) -> Vec<(Identifier, ExternalAccountBuild)> {
        use key_wallet::account::account_collection::DashpayAccountKey;

        let Some(managed) = info.identity_manager.managed_identity(identity_id) else {
            return Vec::new();
        };
        if managed.identity_index.is_none() {
            return Vec::new();
        }
        let dashpay = managed.dashpay();
        dashpay
            .established_contacts()
            .iter()
            .filter(|(contact_id, contact)| {
                if !contact.payment_channel_broken
                    || dashpay.broken_channel_rechecked.contains(*contact_id)
                {
                    return false;
                }
                let key = DashpayAccountKey {
                    index: ChildIndex::ZERO,
                    user_identity_id: identity_id.to_buffer(),
                    friend_identity_id: contact_id.to_buffer(),
                };
                !info
                    .core_wallet
                    .accounts
                    .dashpay_external_accounts
                    .contains_key(&key)
            })
            .map(|(contact_id, contact)| {
                let incoming = &contact.incoming_request;
                (
                    *contact_id,
                    ExternalAccountBuild {
                        encrypted_public_key: incoming.encrypted_public_key.clone(),
                        our_decryption_key_index: incoming.recipient_key_index,
                        contact_encryption_key_index: incoming.sender_key_index,
                    },
                )
            })
            .collect()
    }

    /// Queue one `RegisterExternal` re-check for each contact of `identity_id`
    /// whose payment channel is marked broken — once per contact per launch.
    ///
    /// Why: until the dashj-legacy ECDH key fallback, a request dashj
    /// encrypted for an affected pair (~1 in 512, see
    /// `platform_encryption::dashj_legacy_shared_key`) failed to decrypt and
    /// the drain marked the channel broken. The broken flag has no cause
    /// attached, and [`Self::collect_account_build_candidates`] never builds
    /// the external account of a broken contact, so those channels would
    /// never be tried again.
    ///
    /// How it heals: the drain runs the queued entry like any other build. If
    /// the xpub now decrypts (with either key), the account is built and
    /// `note_external_account_registered` clears the flag and persists it, so
    /// the contact is no longer a candidate on any later launch. If it still
    /// fails, the drain clears the entry and the flag stays set (marking it
    /// broken again is a no-op).
    ///
    /// Bound: the contact is added to the in-memory
    /// [`DashPayState::broken_channel_rechecked`] set when it is queued, so
    /// each broken contact costs at most one contact fetch + one ECDH per
    /// launch. A persisted "re-checked" marker would make it once ever, but
    /// it would need a new column in every host's contact table; the per-launch
    /// cost only applies to contacts that are still broken, which are few.
    ///
    /// [`DashPayState::broken_channel_rechecked`]: crate::wallet::identity::DashPayState::broken_channel_rechecked
    pub(super) async fn enqueue_broken_channel_rechecks(&self, identity_id: &Identifier) {
        use crate::changeset::{
            upsert_pending_contact_crypto, PendingContactCrypto, PendingContactCryptoOp,
            PlatformWalletChangeSet,
        };

        let mut wm = self.wallet_manager.write().await;
        let Some(info) = wm.get_wallet_info_mut(&self.wallet_id) else {
            return;
        };
        let candidates = Self::collect_broken_channel_recheck_candidates(info, identity_id);
        if candidates.is_empty() {
            return;
        }
        let Some(managed) = info.identity_manager.managed_identity_mut(identity_id) else {
            return;
        };

        let enqueued_at_ms = crate::util::now_ms();
        let entries: Vec<PendingContactCrypto> = candidates
            .into_iter()
            .map(|(contact_id, external)| PendingContactCrypto {
                owner_identity_id: *identity_id,
                contact_id,
                op: PendingContactCryptoOp::RegisterExternal {
                    encrypted_public_key: external.encrypted_public_key,
                    our_decryption_key_index: external.our_decryption_key_index,
                    contact_encryption_key_index: external.contact_encryption_key_index,
                },
                enqueued_at_ms,
            })
            .collect();
        for entry in &entries {
            managed
                .dashpay_broken_channel_rechecked_mut()
                .insert(entry.contact_id);
            upsert_pending_contact_crypto(
                managed.dashpay_pending_contact_crypto_mut(),
                entry.clone(),
            );
        }

        tracing::info!(
            identity = %identity_id,
            contacts = entries.len(),
            "Re-checking contacts whose payment channel is marked broken (once this launch; \
             heals channels broken by the dashj-legacy ECDH key)"
        );

        // Best-effort, as in `enqueue_deferred_contact_crypto`; the in-memory
        // queue above already covers this session.
        let changeset = PlatformWalletChangeSet {
            pending_contact_crypto_added: entries,
            ..Default::default()
        };
        if let Err(e) = self.persister.store(changeset) {
            tracing::warn!(
                identity = %identity_id, error = %e,
                "failed to persist broken-channel re-check enqueue"
            );
        }
    }

    pub(super) async fn build_contact_accounts(
        &self,
        identity_id: &Identifier,
        candidate: AccountBuildCandidate,
    ) {
        let contact_id = candidate.contact_id;

        let is_ours = {
            let wm = self.wallet_manager.read().await;
            wm.get_wallet_info(&self.wallet_id)
                .and_then(|info| info.identity_manager.managed_identity(identity_id))
                .map(|managed| managed.identity_index.is_some())
                .unwrap_or(false)
        };
        if !is_ours {
            tracing::info!(
                identity = %identity_id,
                contact = %contact_id,
                "Skipping DashPay account build for unmanaged/out-of-wallet identity"
            );
            return;
        }

        self.enqueue_deferred_contact_crypto(identity_id, &candidate)
            .await;
        tracing::info!(
            identity = %identity_id,
            contact = %contact_id,
            "Deferred DashPay account build: enqueued for the signer-backed drain"
        );
    }

    /// Enqueue the deferred contact-crypto ops for a contact discovered by the signerless sweep.
    /// The sweep never derives, so this is its only account-build action; the signer-backed drain
    /// completes the ops when a signer is available. Idempotent per `(owner, contact, kind)` —
    /// re-enqueuing each sweep updates the entry in place. Stores only the on-chain ciphertext +
    /// public key indices, never a secret.
    async fn enqueue_deferred_contact_crypto(
        &self,
        identity_id: &Identifier,
        candidate: &AccountBuildCandidate,
    ) {
        use crate::changeset::{
            upsert_pending_contact_crypto, PendingContactCrypto, PendingContactCryptoOp,
            PlatformWalletChangeSet,
        };
        let enqueued_at_ms = crate::util::now_ms();

        let mut entries = vec![PendingContactCrypto {
            owner_identity_id: *identity_id,
            contact_id: candidate.contact_id,
            op: PendingContactCryptoOp::RegisterReceiving,
            enqueued_at_ms,
        }];
        if let Some(external) = &candidate.external {
            entries.push(PendingContactCrypto {
                owner_identity_id: *identity_id,
                contact_id: candidate.contact_id,
                op: PendingContactCryptoOp::RegisterExternal {
                    encrypted_public_key: external.encrypted_public_key.clone(),
                    our_decryption_key_index: external.our_decryption_key_index,
                    contact_encryption_key_index: external.contact_encryption_key_index,
                },
                enqueued_at_ms,
            });
        }

        // Serialize the queue write with identity removal under the same guard,
        // and fence it to this handle's generation.
        let mut wm = self.wallet_manager.write().await;
        let Ok(info) = self.current_wallet_info_mut(&mut wm) else {
            return;
        };
        let Some(managed) = info.identity_manager.managed_identity_mut(identity_id) else {
            tracing::warn!(
                identity = %identity_id, contact = %candidate.contact_id,
                "deferred contact-crypto enqueue for a non-resident identity; dropping"
            );
            return;
        };
        for entry in &entries {
            upsert_pending_contact_crypto(
                managed.dashpay_pending_contact_crypto_mut(),
                entry.clone(),
            );
        }

        let changeset = PlatformWalletChangeSet {
            pending_contact_crypto_added: entries,
            ..Default::default()
        };
        if let Err(e) = self.persister.store(changeset) {
            tracing::warn!(
                identity = %identity_id, contact = %candidate.contact_id, error = %e,
                "failed to persist deferred contact-crypto enqueue; will re-enqueue next sweep"
            );
        }
    }

    /// Number of deferred **account-build** contact-crypto ops queued for this
    /// wallet (in-memory): the `RegisterReceiving` / `RegisterExternal` ops that
    /// build a contact's payment account and need a signer unlock to complete.
    pub async fn pending_contact_crypto_count(&self) -> usize {
        let wm = self.wallet_manager.read().await;
        wm.get_wallet_info(&self.wallet_id)
            .map(|info| {
                info.identity_manager
                    .managed_identities()
                    .map(|m| count_account_build_ops(&m.dashpay().pending_contact_crypto))
                    .sum::<usize>()
            })
            .unwrap_or(0)
    }

    /// Total number of queued contact-crypto entries for this wallet — every op kind, **including**
    /// the `ContactInfoDecrypt` refreshes that [`Self::pending_contact_crypto_count`] deliberately
    /// excludes. This is the "does a signer-present drain have any work at all" probe: unlike the
    /// banner count (which reports an actionable *backlog* to a user), a scheduler should run the
    /// drain whenever anything is queued, or ContactInfoDecrypt-only queues would never be applied.
    /// Signerless / public read; no persistence.
    pub async fn drainable_contact_crypto_count(&self) -> usize {
        let wm = self.wallet_manager.read().await;
        wm.get_wallet_info(&self.wallet_id)
            .map(|info| {
                info.identity_manager
                    .managed_identities()
                    .map(|m| m.dashpay().pending_contact_crypto.len())
                    .sum::<usize>()
            })
            .unwrap_or(0)
    }

    pub(crate) async fn drain_pending_contact_crypto_until<P: ContactCryptoProvider + Sync>(
        &self,
        provider: &P,
        deadline: Option<std::time::Instant>,
    ) -> usize {
        use crate::changeset::{PendingContactCryptoKey, PendingContactCryptoOp};

        let entries: Vec<crate::changeset::PendingContactCrypto> = {
            let wm = self.wallet_manager.read().await;
            wm.get_wallet_info(&self.wallet_id)
                .map(|info| {
                    info.identity_manager
                        .managed_identities()
                        .flat_map(|m| m.dashpay().pending_contact_crypto.iter().cloned())
                        .collect()
                })
                .unwrap_or_default()
        };
        if entries.is_empty() {
            return 0;
        }

        if tracing::enabled!(tracing::Level::INFO) {
            use dpp::identity::accessors::IdentityGettersV0;
            use dpp::identity::identity_public_key::accessors::v0::IdentityPublicKeyGettersV0;
            let owners: std::collections::BTreeSet<Identifier> = entries
                .iter()
                .filter(|e| matches!(e.op, PendingContactCryptoOp::RegisterExternal { .. }))
                .map(|e| e.owner_identity_id)
                .collect();
            if !owners.is_empty() {
                let wm = self.wallet_manager.read().await;
                if let Some(info) = wm.get_wallet_info(&self.wallet_id) {
                    for owner in owners {
                        let Some(managed) = info.identity_manager.managed_identity(&owner) else {
                            continue;
                        };
                        let keys: Vec<String> = managed
                            .identity
                            .public_keys()
                            .iter()
                            .map(|(id, k)| {
                                format!(
                                    "{id}:{:?}/{:?}{}",
                                    k.purpose(),
                                    k.key_type(),
                                    if k.disabled_at().is_some() {
                                        "/DISABLED"
                                    } else {
                                        ""
                                    }
                                )
                            })
                            .collect();
                        tracing::info!(
                            owner = %owner,
                            identity_index = ?managed.identity_index,
                            keys = %keys.join(" "),
                            "drain: our identity key inventory (id:purpose/type)"
                        );
                    }
                }
            }
        }

        let mut cleared: Vec<PendingContactCryptoKey> = Vec::new();
        let mut policy_blocked: std::collections::BTreeMap<String, usize> =
            std::collections::BTreeMap::new();
        let mut flushed: usize = 0;
        let mut drained_total: usize = 0;
        for entry in &entries {
            if cleared.len() > flushed {
                drained_total += self
                    .flush_drained_contact_crypto(&entries, &cleared[flushed..])
                    .await;
                flushed = cleared.len();
            }
            if budget_spent(deadline) {
                tracing::info!(
                    processed = cleared.len(),
                    total = entries.len(),
                    "drain: budget spent; leaving the rest queued"
                );
                break;
            }
            match &entry.op {
                PendingContactCryptoOp::RegisterReceiving => {
                    let account_type = key_wallet::account::AccountType::DashpayReceivingFunds {
                        index: ChildIndex::ZERO,
                        user_identity_id: entry.owner_identity_id.to_buffer(),
                        friend_identity_id: entry.contact_id.to_buffer(),
                    };
                    let path = account_type.derivation_path(self.sdk.network);
                    let Some(xpub) = bounded(deadline, provider.receiving_xpub(&path)).await else {
                        tracing::info!(
                            owner = %entry.owner_identity_id, contact = %entry.contact_id,
                            "drain: budget spent deriving the receiving xpub; leaving queued"
                        );
                        continue;
                    };
                    match xpub {
                        Ok(xpub) => match self
                            .register_contact_account(
                                &entry.owner_identity_id,
                                &entry.contact_id,
                                0,
                                xpub,
                            )
                            .await
                        {
                            Ok(()) => cleared.push(entry.key()),
                            Err(e) => tracing::warn!(
                                owner = %entry.owner_identity_id, contact = %entry.contact_id,
                                error = %e, "drain: register receiving account failed; leaving queued"
                            ),
                        },
                        Err(e) => tracing::warn!(
                            owner = %entry.owner_identity_id, contact = %entry.contact_id,
                            error = %e, "drain: receiving-xpub provider failed; leaving queued"
                        ),
                    }
                }
                PendingContactCryptoOp::RegisterExternal {
                    encrypted_public_key,
                    our_decryption_key_index,
                    contact_encryption_key_index,
                } => {
                    // `already_broken`: the contact's channel was marked broken before this
                    // attempt, so this entry is the once-per-launch re-check from
                    // `enqueue_broken_channel_rechecks`. For it, the "leave queued" policy
                    // outcomes below clear the entry instead: the channel stays broken as it
                    // was, and the entry does not sit in the queue (and the "waiting to finish
                    // setup" count) for the rest of the session.
                    let (identity_index, already_broken) = {
                        let wm = self.wallet_manager.read().await;
                        let managed = wm.get_wallet_info(&self.wallet_id).and_then(|info| {
                            info.identity_manager
                                .managed_identity(&entry.owner_identity_id)
                        });
                        (
                            managed.and_then(|m| m.identity_index),
                            managed
                                .and_then(|m| {
                                    m.dashpay().established_contacts().get(&entry.contact_id)
                                })
                                .is_some_and(|c| c.payment_channel_broken),
                        )
                    };
                    let Some(identity_index) = identity_index else {
                        tracing::warn!(
                            owner = %entry.owner_identity_id, contact = %entry.contact_id,
                            "drain: owner not wallet-owned; leaving queued"
                        );
                        continue;
                    };

                    let path = match IdentityWallet::<B>::identity_auth_derivation_path(
                        self.sdk.network,
                        key_wallet::bip32::KeyDerivationType::ECDSA,
                        identity_index,
                        *our_decryption_key_index,
                    ) {
                        Ok(p) => p,
                        Err(e) => {
                            tracing::warn!(
                                owner = %entry.owner_identity_id, contact = %entry.contact_id,
                                error = %e, "drain: ECDH path build failed; leaving queued"
                            );
                            continue;
                        }
                    };

                    let our_identity = {
                        let wm = self.wallet_manager.read().await;
                        wm.get_wallet_info(&self.wallet_id)
                            .and_then(|info| {
                                info.identity_manager
                                    .managed_identity(&entry.owner_identity_id)
                            })
                            .map(|m| m.identity.clone())
                    };
                    let Some(our_identity) = our_identity else {
                        tracing::warn!(
                            owner = %entry.owner_identity_id, contact = %entry.contact_id,
                            "drain: our identity vanished mid-drain; leaving queued"
                        );
                        continue;
                    };
                    let recipient_widened = our_identity
                        .get_public_key_by_id(*our_decryption_key_index)
                        .map(|k| {
                            !dash_sdk::platform::dashpay::recipient_key_purpose_is_valid(
                                k.purpose(),
                            )
                        })
                        .unwrap_or(false);
                    let recipient_validation =
                        crate::wallet::identity::crypto::validation::validate_recipient_key(
                            &our_identity,
                            *our_decryption_key_index,
                        );
                    if !recipient_validation.is_valid {
                        if self
                            .apply_drain_validation_failure(
                                entry,
                                recipient_validation,
                                &mut policy_blocked,
                            )
                            .await
                            || already_broken
                        {
                            cleared.push(entry.key());
                        }
                        continue;
                    }

                    let contact_identity = {
                        use dash_sdk::platform::Fetch;
                        let fetched =
                            bounded(deadline, Identity::fetch(&self.sdk, entry.contact_id)).await;
                        let Some(fetched) = fetched else {
                            tracing::info!(
                                owner = %entry.owner_identity_id, contact = %entry.contact_id,
                                "drain: budget spent fetching the contact identity; leaving queued"
                            );
                            continue;
                        };
                        match fetched {
                            Ok(Some(id)) => id,
                            Ok(None) => {
                                tracing::warn!(
                                    owner = %entry.owner_identity_id, contact = %entry.contact_id,
                                    "drain: contact identity not on Platform; leaving queued"
                                );
                                continue;
                            }
                            Err(e) => {
                                tracing::warn!(
                                    owner = %entry.owner_identity_id, contact = %entry.contact_id,
                                    error = %e, "drain: contact fetch failed; leaving queued"
                                );
                                continue;
                            }
                        }
                    };

                    let accepted_by_legacy_widening = recipient_widened
                        || contact_identity
                            .get_public_key_by_id(*contact_encryption_key_index)
                            .map(|k| k.purpose() != Purpose::ENCRYPTION)
                            .unwrap_or(false);

                    let validation =
                        crate::wallet::identity::crypto::validation::validate_sender_key(
                            &contact_identity,
                            *contact_encryption_key_index,
                        );
                    if !validation.is_valid {
                        if self
                            .apply_drain_validation_failure(entry, validation, &mut policy_blocked)
                            .await
                            || already_broken
                        {
                            cleared.push(entry.key());
                        }
                        continue;
                    }

                    let peer = match contact_identity
                        .public_keys()
                        .get(contact_encryption_key_index)
                    {
                        Some(k) => match secp256k1::PublicKey::from_slice(k.data().as_slice()) {
                            Ok(pk) => pk,
                            Err(e) => {
                                tracing::warn!(
                                    owner = %entry.owner_identity_id, contact = %entry.contact_id,
                                    error = %e,
                                    "drain: contact encryption key invalid; marking channel broken"
                                );
                                self.mark_contact_channel_broken(
                                    &entry.owner_identity_id,
                                    &entry.contact_id,
                                )
                                .await;
                                cleared.push(entry.key());
                                continue;
                            }
                        },
                        None => {
                            tracing::warn!(
                                owner = %entry.owner_identity_id, contact = %entry.contact_id,
                                key_index = *contact_encryption_key_index,
                                "drain: contact has no key at the referenced index yet; \
                                 leaving queued (not marking broken)"
                            );
                            continue;
                        }
                    };

                    // Everything the external build is about to depend on, in
                    // one line, BEFORE it can fail. Recorded at INFO because
                    // the legacy cohort's viability is an open question that
                    // only real mainnet wallets can answer, and an exported log
                    // is the only channel we get: without this, a failure below
                    // says what broke but not what it was working from.
                    //
                    // Public metadata only — key ids, purposes, types and
                    // lengths. Never the shared secret, and never the
                    // decrypted xpub.
                    {
                        use dpp::identity::identity_public_key::accessors::v0::IdentityPublicKeyGettersV0;
                        let our_key = our_identity.get_public_key_by_id(*our_decryption_key_index);
                        let their_key =
                            contact_identity.get_public_key_by_id(*contact_encryption_key_index);
                        tracing::info!(
                            owner = %entry.owner_identity_id,
                            contact = %entry.contact_id,
                            identity_index,
                            our_key_id = *our_decryption_key_index,
                            our_key_purpose = ?our_key.map(|k| k.purpose()),
                            our_key_type = ?our_key.map(|k| k.key_type()),
                            their_key_id = *contact_encryption_key_index,
                            their_key_purpose = ?their_key.map(|k| k.purpose()),
                            their_key_type = ?their_key.map(|k| k.key_type()),
                            ciphertext_len = encrypted_public_key.len(),
                            legacy_widened = accepted_by_legacy_widening,
                            ecdh_path = %path,
                            "drain: building external account"
                        );
                    }

                    let Some(shared) =
                        bounded(deadline, provider.ecdh_shared_secret(&path, &peer)).await
                    else {
                        tracing::info!(
                            owner = %entry.owner_identity_id, contact = %entry.contact_id,
                            "drain: budget spent on ECDH; leaving queued"
                        );
                        continue;
                    };
                    let shared = match shared {
                        Ok(s) => s,
                        Err(e) => {
                            tracing::warn!(
                                owner = %entry.owner_identity_id, contact = %entry.contact_id,
                                error = %e, "drain: ECDH provider failed; leaving queued"
                            );
                            continue;
                        }
                    };

                    match self
                        .register_external_contact_account(
                            &entry.owner_identity_id,
                            &contact_identity,
                            encrypted_public_key,
                            shared.clone(),
                        )
                        .await
                    {
                        Ok(registration) => {
                            if registration == ExternalAccountRegistration::Built {
                                self.note_external_account_registered(
                                    &entry.owner_identity_id,
                                    &entry.contact_id,
                                    encrypted_public_key,
                                )
                                .await;
                                self.store_contact_shielded_address(
                                    &entry.owner_identity_id,
                                    &entry.contact_id,
                                    encrypted_public_key,
                                    &shared,
                                )
                                .await;
                            }
                            self.store_contact_account_label(
                                &entry.owner_identity_id,
                                &entry.contact_id,
                                &shared,
                            )
                            .await;
                            cleared.push(entry.key());
                        }
                        Err(e) if e.is_permanent() && accepted_by_legacy_widening => {
                            if already_broken {
                                // Re-check of an already-broken channel: done
                                // for this launch; the flag is left as it was.
                                tracing::warn!(
                                    owner = %entry.owner_identity_id, contact = %entry.contact_id,
                                    error = %e.into_inner(),
                                    "drain: re-check of a broken legacy-cohort channel failed; \
                                     it stays broken"
                                );
                                cleared.push(entry.key());
                                continue;
                            }
                            tracing::warn!(
                                owner = %entry.owner_identity_id, contact = %entry.contact_id,
                                error = %e.into_inner(),
                                "drain: legacy-cohort external register failed; leaving queued \
                                 (not marking broken — may be our own convention gap)"
                            );
                            continue;
                        }
                        Err(e) if e.is_permanent() => {
                            tracing::warn!(
                                owner = %entry.owner_identity_id, contact = %entry.contact_id,
                                error = %e.into_inner(),
                                "drain: external register permanent fault; marking channel broken"
                            );
                            self.mark_contact_channel_broken(
                                &entry.owner_identity_id,
                                &entry.contact_id,
                            )
                            .await;
                            cleared.push(entry.key());
                        }
                        Err(e) => tracing::warn!(
                            owner = %entry.owner_identity_id, contact = %entry.contact_id,
                            error = %e.into_inner(),
                            "drain: external register transient/unavailable; leaving queued"
                        ),
                    }
                }
                PendingContactCryptoOp::ContactInfoDecrypt => {
                    let decrypted = bounded(
                        deadline,
                        self.drain_contact_info_decrypt(&entry.owner_identity_id, provider),
                    )
                    .await;
                    let Some(decrypted) = decrypted else {
                        tracing::info!(
                            owner = %entry.owner_identity_id,
                            "drain: budget spent decrypting contactInfo; leaving queued"
                        );
                        continue;
                    };
                    match decrypted {
                        Ok(applied) => {
                            tracing::debug!(
                                owner = %entry.owner_identity_id, applied,
                                "drain: contactInfo decrypted + applied"
                            );
                            cleared.push(entry.key());
                        }
                        Err(e) => tracing::warn!(
                            owner = %entry.owner_identity_id, error = %e,
                            "drain: contactInfo decrypt failed; leaving queued"
                        ),
                    }
                }
                PendingContactCryptoOp::AutoAccept => {
                    // Verifying the proof and sending the reciprocal both need the
                    // identity signer, which this provider-only drain doesn't
                    // carry. Handled by `drain_auto_accepts` at a signer-present
                    // moment; skip here so the entry stays queued (the inbound
                    // request remains manually acceptable meanwhile).
                }
            }
        }

        drained_total += self
            .flush_drained_contact_crypto(&entries, &cleared[flushed..])
            .await;

        if !policy_blocked.is_empty() {
            let blocked: usize = policy_blocked.values().sum();
            tracing::warn!(
                entries = blocked,
                reasons = ?policy_blocked,
                "drain: contact requests left queued by the key-purpose policy \
                 (not marking broken; they retry when the policy changes)"
            );
        }
        tracing::info!(
            entries = entries.len(),
            drained = drained_total,
            still_queued = entries.len().saturating_sub(drained_total),
            "drain: pass complete"
        );

        drained_total
    }

    async fn apply_drain_validation_failure(
        &self,
        entry: &crate::changeset::PendingContactCrypto,
        validation: crate::wallet::identity::crypto::validation::ContactRequestValidation,
        policy_blocked: &mut std::collections::BTreeMap<String, usize>,
    ) -> bool {
        if !validation.is_permanent() {
            tracing::debug!(
                owner = %entry.owner_identity_id, contact = %entry.contact_id,
                errors = ?validation.errors,
                "drain: contact request key-purpose mismatch; leaving queued (not marking broken)"
            );
            for reason in validation.errors {
                *policy_blocked.entry(reason).or_default() += 1;
            }
            return false;
        }
        tracing::warn!(
            owner = %entry.owner_identity_id, contact = %entry.contact_id,
            errors = ?validation.errors,
            "drain: contact request failed key-index validation; marking channel broken"
        );
        self.mark_contact_channel_broken(&entry.owner_identity_id, &entry.contact_id)
            .await;
        true
    }

    async fn flush_drained_contact_crypto(
        &self,
        entries: &[crate::changeset::PendingContactCrypto],
        cleared: &[crate::changeset::PendingContactCryptoKey],
    ) -> usize {
        if cleared.is_empty() {
            return 0;
        }

        let cleared_snapshots: Vec<crate::changeset::PendingContactCrypto> = cleared
            .iter()
            .filter_map(|k| entries.iter().find(|e| e.key() == *k).cloned())
            .collect();

        let removed: Vec<crate::changeset::PendingContactCryptoKey> = {
            let mut wm = self.wallet_manager.write().await;
            match wm.get_wallet_info_mut(&self.wallet_id) {
                Some(info) => {
                    let mut removed = Vec::new();
                    for snap in &cleared_snapshots {
                        if let Some(managed) = info
                            .identity_manager
                            .managed_identity_mut(&snap.owner_identity_id)
                        {
                            removed.extend(retain_drained_by_snapshot(
                                managed.dashpay_pending_contact_crypto_mut(),
                                std::slice::from_ref(snap),
                            ));
                        }
                    }
                    removed
                }
                None => Vec::new(),
            }
        };
        if removed.is_empty() {
            return 0;
        }
        let removed_count = removed.len();
        let changeset = crate::changeset::PlatformWalletChangeSet {
            pending_contact_crypto_cleared: removed,
            ..Default::default()
        };
        if let Err(e) = self.persister.store(changeset) {
            tracing::warn!(
                error = %e,
                "drain: failed to persist cleared queue entries (in-memory already updated)"
            );
        }

        removed_count
    }

    pub(crate) async fn drain_auto_accepts_until<S, P>(
        &self,
        signer: &S,
        provider: &P,
        deadline: Option<std::time::Instant>,
    ) -> usize
    where
        S: Signer<IdentityPublicKey> + Send + Sync,
        P: ContactCryptoProvider + Sync,
    {
        use crate::changeset::{PendingContactCryptoKey, PendingContactCryptoOp};
        use crate::wallet::identity::crypto::auto_accept::{
            auto_accept_derivation_path, auto_accept_proof_expiry,
            verify_auto_accept_proof_with_pubkey,
        };

        let entries: Vec<crate::changeset::PendingContactCrypto> = {
            let wm = self.wallet_manager.read().await;
            wm.get_wallet_info(&self.wallet_id)
                .map(|info| {
                    info.identity_manager
                        .managed_identities()
                        .flat_map(|m| m.dashpay().pending_contact_crypto.iter())
                        .filter(|e| matches!(e.op, PendingContactCryptoOp::AutoAccept))
                        .cloned()
                        .collect()
                })
                .unwrap_or_default()
        };
        if entries.is_empty() {
            return 0;
        }

        let now_secs = crate::util::now_secs();

        let mut cleared: Vec<PendingContactCryptoKey> = Vec::new();
        let mut verify_failed: Vec<(Identifier, Identifier, Vec<u8>)> = Vec::new();
        let mut accepted: usize = 0;
        let mut flushed: usize = 0;
        let mut verify_flushed: usize = 0;

        for entry in &entries {
            if cleared.len() > flushed || verify_failed.len() > verify_flushed {
                self.flush_cleared_auto_accepts(
                    &cleared[flushed..],
                    &verify_failed[verify_flushed..],
                )
                .await;
                flushed = cleared.len();
                verify_flushed = verify_failed.len();
            }
            if budget_spent(deadline) {
                tracing::info!(
                    processed = cleared.len(),
                    total = entries.len(),
                    "auto-accept: budget spent; leaving the rest queued"
                );
                break;
            }
            let owner = entry.owner_identity_id; // us (the QR owner / recipient)
            let sender = entry.contact_id; // the scanner (request $ownerId)

            let request = {
                let wm = self.wallet_manager.read().await;
                wm.get_wallet_info(&self.wallet_id)
                    .and_then(|info| info.identity_manager.managed_identity(&owner))
                    .and_then(|mi| {
                        mi.dashpay()
                            .incoming_contact_requests()
                            .get(&sender)
                            .cloned()
                    })
            };
            let Some(request) = request else {
                cleared.push(entry.key());
                continue;
            };
            let Some(proof) = request.auto_accept_proof.as_deref() else {
                cleared.push(entry.key()); // no proof (shouldn't happen) — permanent
                continue;
            };

            let Some(expiry) = auto_accept_proof_expiry(proof) else {
                cleared.push(entry.key()); // malformed — permanent
                verify_failed.push((owner, sender, proof.to_vec()));
                continue;
            };
            if now_secs > expiry as u64 {
                tracing::info!(
                    owner = %owner, sender = %sender, expiry,
                    "auto-accept: proof expired; clearing (request stays manually acceptable)"
                );
                cleared.push(entry.key()); // expired — permanent
                verify_failed.push((owner, sender, proof.to_vec()));
                continue;
            }

            // Derive OUR auto-accept public key at the proof's expiry, via the
            // provider (seedless — no resident wallet). Local ECDSA verify runs
            // before any network/accept (anti-DoS). Bind the sender to the
            // consensus-authenticated request `$ownerId` (request.sender_id).
            let path = match auto_accept_derivation_path(self.sdk.network, expiry) {
                Ok(p) => p,
                Err(e) => {
                    tracing::warn!(owner = %owner, sender = %sender, error = %e,
                        "auto-accept: bad expiry index; clearing");
                    cleared.push(entry.key()); // bad index — permanent
                    verify_failed.push((owner, sender, proof.to_vec()));
                    continue;
                }
            };
            let Some(derived) = bounded(deadline, provider.receiving_xpub(&path)).await else {
                tracing::info!(owner = %owner, sender = %sender,
                    "auto-accept: budget spent deriving our proof key; leaving queued");
                continue;
            };
            let pubkey = match derived {
                Ok(xpub) => xpub.public_key,
                Err(e) => {
                    tracing::warn!(owner = %owner, sender = %sender, error = %e,
                        "auto-accept: provider unavailable; leaving queued");
                    continue; // transient — leave queued
                }
            };
            let valid = verify_auto_accept_proof_with_pubkey(
                &pubkey,
                proof,
                &request.sender_id,
                &owner,
                request.account_reference,
            );
            if !valid {
                tracing::warn!(owner = %owner, sender = %sender,
                    "auto-accept: proof did not verify; clearing");
                cleared.push(entry.key()); // invalid — permanent
                verify_failed.push((owner, sender, proof.to_vec()));
                continue;
            }

            match self
                .accept_contact_request_with_external_signer(&request, signer, provider)
                .await
            {
                Ok(_) => {
                    tracing::info!(owner = %owner, sender = %sender,
                        "auto-accept: proof verified; contact auto-accepted");
                    accepted += 1;
                    cleared.push(entry.key());
                }
                Err(e) => tracing::warn!(owner = %owner, sender = %sender, error = %e,
                    "auto-accept: reciprocal send failed; leaving queued"),
            }
        }

        self.flush_cleared_auto_accepts(&cleared[flushed..], &verify_failed[verify_flushed..])
            .await;

        accepted
    }

    /// Dequeue the `AutoAccept` entries a drain just resolved and record the
    /// permanent verify failures among them. Called after each resolved entry,
    /// for the same reason as [`Self::flush_drained_contact_crypto`]: a
    /// reciprocal that has already been broadcast must not be able to end up
    /// still queued because the drain stopped before its bookkeeping ran.
    async fn flush_cleared_auto_accepts(
        &self,
        cleared: &[crate::changeset::PendingContactCryptoKey],
        verify_failed: &[(Identifier, Identifier, Vec<u8>)],
    ) {
        if cleared.is_empty() && verify_failed.is_empty() {
            return;
        }

        {
            let mut wm = self.wallet_manager.write().await;
            if let Some(info) = wm.get_wallet_info_mut(&self.wallet_id) {
                if !cleared.is_empty() {
                    // Remove the cleared entries from their owners' queues. Each
                    // cleared key names its owner, and only that owner's queue can
                    // hold it, so retain each affected owner's queue against the
                    // full cleared set. A plain key-`retain` is sufficient here
                    // (unlike the value-aware `retain_drained_by_snapshot` the main
                    // drain uses): `AutoAccept` is a payload-less unit variant, so a
                    // concurrent mid-drain upsert can't change an entry's value —
                    // key-equality is total.
                    let mut cleared_owners: Vec<Identifier> =
                        cleared.iter().map(|k| k.owner_identity_id).collect();
                    cleared_owners.sort();
                    cleared_owners.dedup();
                    for owner in &cleared_owners {
                        if let Some(managed) = info.identity_manager.managed_identity_mut(owner) {
                            managed
                                .dashpay_pending_contact_crypto_mut()
                                .retain(|e| !cleared.iter().any(|k| *k == e.key()));
                        }
                    }
                }
                // Record permanent verify failures so the next sweep's
                // enqueue gate skips the same bad proof (in-memory only —
                // retried once per launch; the request stays manually
                // acceptable).
                for (owner, sender, proof) in verify_failed {
                    if let Some(managed) = info.identity_manager.managed_identity_mut(owner) {
                        managed.mark_auto_accept_verify_failed(sender, proof);
                    }
                }
            }
        }

        if cleared.is_empty() {
            return;
        }
        let changeset = crate::changeset::PlatformWalletChangeSet {
            pending_contact_crypto_cleared: cleared.to_vec(),
            ..Default::default()
        };
        if let Err(e) = self.persister.store(changeset) {
            tracing::warn!(error = %e,
                "auto-accept: failed to persist cleared entries (in-memory already updated)");
        }
    }

    /// Build a DIP-15 auto-accept QR URI (`dash:?du=<username>&dapk=<key_blob>`),
    /// valid for [`AUTO_ACCEPT_TTL_SECS`](crate::wallet::identity::crypto::auto_accept::AUTO_ACCEPT_TTL_SECS).
    pub async fn build_auto_accept_qr<P: ContactCryptoProvider + Sync>(
        &self,
        owner_identity_id: &Identifier,
        username: &str,
        provider: &P,
    ) -> Result<String, PlatformWalletError> {
        use crate::wallet::identity::crypto::auto_accept::{
            auto_accept_derivation_path, encode_auto_accept_key_blob, encode_dashpay_contact_uri,
            AUTO_ACCEPT_TTL_SECS,
        };
        let resolved_name;
        let username = if username.is_empty() {
            let names = self
                .sdk
                .get_dpns_usernames_by_identity(*owner_identity_id, None)
                .await
                .map_err(|e| {
                    PlatformWalletError::InvalidIdentityData(format!(
                        "auto-accept QR: failed to resolve a DPNS name on-chain for \
                         {owner_identity_id}: {e}"
                    ))
                })?;
            resolved_name = names.into_iter().map(|n| n.label).min().ok_or_else(|| {
                PlatformWalletError::InvalidIdentityData(
                    "auto-accept QR requires a DPNS username; none is registered for this identity"
                        .to_string(),
                )
            })?;
            resolved_name.as_str()
        } else {
            username
        };
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs() as u32)
            .unwrap_or(0);
        let expiry = now.saturating_add(AUTO_ACCEPT_TTL_SECS);
        let path = auto_accept_derivation_path(self.sdk.network, expiry)?;
        let secret_key = provider.export_auto_accept_private_key(&path).await?;
        let blob = encode_auto_accept_key_blob(&secret_key, expiry);
        Ok(encode_dashpay_contact_uri(username, &blob))
    }

    /// Mark an established contact's payment channel as permanently broken
    /// and persist the transition through the changeset pipeline so
    /// it survives restarts and is FFI/UI-visible. Idempotent.
    pub(super) async fn mark_contact_channel_broken(
        &self,
        identity_id: &Identifier,
        contact_id: &Identifier,
    ) {
        let mut wm = self.wallet_manager.write().await;
        let Ok(info) = self.current_wallet_info_mut(&mut wm) else {
            return;
        };
        let Some(managed) = info.identity_manager.managed_identity_mut(identity_id) else {
            return;
        };
        let Some(contact) = managed.established_contact_mut(contact_id) else {
            return;
        };
        if contact.payment_channel_broken {
            return;
        }
        contact.payment_channel_broken = true;
        let snapshot = contact.clone();

        let mut cs = crate::changeset::ContactChangeSet::default();
        cs.established.insert(
            crate::changeset::SentContactRequestKey {
                owner_id: *identity_id,
                recipient_id: *contact_id,
            },
            snapshot,
        );
        if let Err(e) = self.persister.store(cs.into()) {
            tracing::error!("Failed to persist broken-channel changeset: {}", e);
        }
    }

    pub(crate) async fn note_external_account_registered(
        &self,
        identity_id: &Identifier,
        contact_id: &Identifier,
        built_from_ciphertext: &[u8],
    ) {
        let mut wm = self.wallet_manager.write().await;
        let Ok(info) = self.current_wallet_info_mut(&mut wm) else {
            return;
        };
        let Some(managed) = info.identity_manager.managed_identity_mut(identity_id) else {
            return;
        };
        let Some(contact) = managed.established_contact_mut(contact_id) else {
            return;
        };
        if contact.incoming_request.encrypted_public_key != built_from_ciphertext {
            tracing::warn!(
                owner = %identity_id, contact = %contact_id,
                "external account registered from a superseded payload (rotation raced \
                 the registration); leaving the self-heal marker stale so the sweep rebuilds"
            );
            return;
        }
        let current_reference = contact.incoming_request.account_reference;
        let already_current = contact.external_account_reference == Some(current_reference);
        // Where markers are kept on disk, registration is their only writer:
        // it binds the marker in the account's own round, to the request the
        // account was built from. A completion arriving late — after the
        // account was torn down and rebuilt, or from a request that reused
        // the same ciphertext under another reference — could otherwise
        // stamp the live reference beside an obsolete durable account, and a
        // restart would trust the pairing. So it only heals the broken flag,
        // and only while the marker registration bound is still the live one
        // (dashpay/platform#4302 review).
        if self.persister.persists_outbound_account_markers() && !already_current {
            return;
        }
        if already_current && !contact.payment_channel_broken {
            return;
        }
        let mut updated = contact.clone();
        updated.external_account_reference = Some(current_reference);
        updated.payment_channel_broken = false;

        let mut cs = crate::changeset::ContactChangeSet::default();
        cs.established.insert(
            crate::changeset::SentContactRequestKey {
                owner_id: *identity_id,
                recipient_id: *contact_id,
            },
            updated.clone(),
        );
        if let Err(e) = self.persister.store(cs.into()) {
            tracing::error!(
                "Failed to persist external-account-registered changeset: {}",
                e
            );
            return;
        }
        *contact = updated;
    }

    /// Decrypt the contact's incoming `encryptedAccountLabel` with the ECDH shared key and store
    /// the printable plaintext on the established contact's `contact_account_label`. Best-effort
    /// and cosmetic: a missing label, a decrypt/UTF-8 failure, or non-printable garbage leaves or
    /// sets `None` — it never breaks the payment channel or fails the caller.
    pub(crate) async fn store_contact_account_label(
        &self,
        identity_id: &Identifier,
        contact_id: &Identifier,
        shared_key: &[u8; 32],
    ) {
        let mut wm = self.wallet_manager.write().await;
        let Ok(info) = self.current_wallet_info_mut(&mut wm) else {
            return;
        };
        let Some(managed) = info.identity_manager.managed_identity_mut(identity_id) else {
            return;
        };
        let Some(contact) = managed.established_contact_mut(contact_id) else {
            return;
        };

        let ciphertext = match &contact.incoming_request.encrypted_account_label {
            Some(ct) => ct.clone(),
            None => return,
        };

        // Standard ECDH key first, then the dashj-legacy key (see
        // `platform_encryption::dashj_legacy_shared_key`). A plaintext that is
        // not a printable label counts as a failure so the second key gets its
        // turn — a wrong key clears PKCS7 ~1 time in 256.
        let open = |key: &[u8; 32]| -> Result<String, Option<platform_encryption::CryptoError>> {
            let s = platform_encryption::decrypt_account_label(key, &ciphertext).map_err(Some)?;
            let trimmed = s.trim();
            if trimmed.is_empty() || trimmed.chars().any(char::is_control) {
                Err(None)
            } else {
                Ok(trimmed.to_string())
            }
        };
        let decrypted = match platform_encryption::decrypt_with_dashj_fallback(shared_key, open) {
            Ok((label, variant)) => {
                if variant == platform_encryption::SharedKeyVariant::DashjLegacy {
                    tracing::info!(
                        owner = %identity_id, contact = %contact_id,
                        "Contact account label decrypted with the dashj-legacy ECDH key"
                    );
                }
                Some(label)
            }
            // Decrypted, but not printable text: store nothing rather than garbage.
            Err(None) => None,
            Err(Some(e)) => {
                tracing::debug!(
                    owner = %identity_id, contact = %contact_id, error = %e,
                    "Could not decrypt the contact's account label; leaving it unset"
                );
                return;
            }
        };

        if contact.contact_account_label == decrypted {
            return;
        }
        contact.contact_account_label = decrypted;
        let snapshot = contact.clone();

        let mut cs = crate::changeset::ContactChangeSet::default();
        cs.established.insert(
            crate::changeset::SentContactRequestKey {
                owner_id: *identity_id,
                recipient_id: *contact_id,
            },
            snapshot,
        );
        if let Err(e) = self.persister.store(cs.into()) {
            tracing::error!("Failed to persist account-label changeset: {}", e);
        }
    }

    pub(crate) async fn store_contact_shielded_address(
        &self,
        identity_id: &Identifier,
        contact_id: &Identifier,
        built_from_ciphertext: &[u8],
        shared_key: &[u8; 32],
    ) {
        let Some(ContactShieldedAddressRead {
            field: ciphertext,
            address,
        }) = self
            .read_contact_shielded_address(
                identity_id,
                contact_id,
                built_from_ciphertext,
                shared_key,
            )
            .await
        else {
            return;
        };

        let mut wm = self.wallet_manager.write().await;
        let Ok(info) = self.current_wallet_info_mut(&mut wm) else {
            return;
        };
        let Some(managed) = info.identity_manager.managed_identity_mut(identity_id) else {
            return;
        };
        let Some(contact) = managed.established_contact_mut(contact_id) else {
            return;
        };
        if contact.incoming_request.encrypted_public_key != built_from_ciphertext
            || contact.incoming_request.encrypted_shielded_address != ciphertext
        {
            return;
        }
        if contact.contact_shielded_address == address {
            return;
        }
        let mut updated = contact.clone();
        updated.contact_shielded_address = address;

        let mut cs = ContactChangeSet::default();
        cs.established.insert(
            SentContactRequestKey {
                owner_id: *identity_id,
                recipient_id: *contact_id,
            },
            updated.clone(),
        );
        if let Err(e) = self.persister.store(cs.into()) {
            tracing::error!(
                "Failed to persist contact shielded-address changeset: {}",
                e
            );
            return;
        }
        *contact = updated;
    }

    pub(crate) async fn read_contact_shielded_address(
        &self,
        identity_id: &Identifier,
        contact_id: &Identifier,
        built_from_ciphertext: &[u8],
        shared_key: &[u8; 32],
    ) -> Option<ContactShieldedAddressRead> {
        let (ciphertext, profile_address) = {
            let wm = self.wallet_manager.read().await;
            let Ok(info) = self.current_wallet_info(&wm) else {
                return None;
            };
            let managed = info.identity_manager.managed_identity(identity_id)?;
            let contact = managed.dashpay().established_contacts().get(contact_id)?;
            if contact.incoming_request.encrypted_public_key != built_from_ciphertext {
                return None;
            }
            let profile_address = info
                .identity_manager
                .managed_identity(contact_id)
                .and_then(|sender| sender.dashpay().profile.as_ref())
                .or_else(|| {
                    managed
                        .dashpay()
                        .contact_profiles
                        .get(contact_id)
                        .and_then(|entry| entry.profile.as_ref())
                })
                .and_then(|profile| profile.shielded_address.clone());
            (
                contact.incoming_request.encrypted_shielded_address.clone(),
                profile_address,
            )
        };

        let mut address = ciphertext.as_deref().and_then(|field| {
            contact_request_shielded_address(shared_key, field, profile_address.as_deref())
        });
        if let Some(candidate) = address {
            if self.is_own_shielded_address(&candidate).await {
                tracing::debug!(
                    owner = %identity_id, contact = %contact_id,
                    "The contact request's shielded address is this wallet's own; leaving it unset"
                );
                address = None;
            }
        }

        Some(ContactShieldedAddressRead {
            field: ciphertext,
            address,
        })
    }

    async fn is_own_shielded_address(&self, address: &[u8; 43]) -> bool {
        #[cfg(feature = "shielded")]
        {
            self.contact_shielded_addresses
                .is_own_address(address)
                .await
        }
        #[cfg(not(feature = "shielded"))]
        {
            let _ = address;
            false
        }
    }
}

/// What [`DashPayView::read_contact_shielded_address`] read from a
/// contact's live incoming request.
pub(crate) struct ContactShieldedAddressRead {
    pub(crate) field: Option<Vec<u8>>,
    pub(crate) address: Option<[u8; 43]>,
}

fn contact_request_shielded_address(
    shared_key: &[u8; 32],
    field: &[u8],
    sender_profile_address: Option<&[u8]>,
) -> Option<[u8; 43]> {
    let decrypted = match platform_encryption::decrypt_shielded_address(shared_key, field) {
        Ok(decrypted) => decrypted,
        Err(e) => {
            tracing::debug!(error = %e, "Could not read a contact request's shielded address");
            return None;
        }
    };
    let address = validated_shielded_address(&decrypted)?;
    if sender_profile_address == Some(address.as_slice()) {
        tracing::debug!("A contact request carries its sender's profile shielded address");
        return None;
    }
    Some(address)
}

/// Contact accounts to build after releasing the sync sweep's write guard.
pub(super) struct AccountBuildCandidate {
    contact_id: Identifier,
    external: Option<ExternalAccountBuild>,
}

#[cfg(test)]
impl AccountBuildCandidate {
    /// Whether this candidate would build the contact's external (sending)
    /// account, not only our receiving one.
    pub(super) fn builds_external(&self) -> bool {
        self.external.is_some()
    }
}

/// Public request material needed to build an external sending account.
pub(super) struct ExternalAccountBuild {
    encrypted_public_key: Vec<u8>,
    our_decryption_key_index: u32,
    contact_encryption_key_index: u32,
}

impl<B: TransactionBroadcaster + ?Sized> DashPayView<'_, B> {
    /// Accept an incoming contact request using an externally-supplied
    /// signer.
    pub async fn accept_contact_request_with_external_signer<S, C>(
        &self,
        request: &ContactRequest,
        signer: &S,
        crypto: &C,
    ) -> Result<EstablishedContact, PlatformWalletError>
    where
        S: Signer<IdentityPublicKey> + Send + Sync,
        C: ContactCryptoProvider + Sync,
    {
        Box::pin(self.read_private_store_before_deciding(&request.recipient_id, crypto)).await?;
        if self.needs_private_reply(request).await {
            return Err(PlatformWalletError::PrivateContactRequestNeedsPrivateReply(
                request.sender_id,
            ));
        }
        self.accept_contact_request_replying_with(request, crypto, || async {
            Ok(
                match self
                    .send_public_contact_request(
                        &request.recipient_id,
                        &request.sender_id,
                        None,
                        AutoAcceptProofSource::None,
                        signer,
                        crypto,
                        true,
                    )
                    .await?
                {
                    Some(_) => ReplyOutcome::Sent,
                    None => ReplyOutcome::AlreadyReplied,
                },
            )
        })
        .await
    }

    pub(super) async fn needs_private_reply(&self, request: &ContactRequest) -> bool {
        let wm = self.wallet_manager.read().await;
        wm.get_wallet_info(&self.wallet_id)
            .and_then(|info| {
                info.identity_manager
                    .managed_identity(&request.recipient_id)
            })
            .is_some_and(|managed| {
                let dashpay = managed.dashpay();
                (request.came_privately()
                    || dashpay
                        .incoming_request(&request.sender_id)
                        .is_some_and(ContactRequest::came_privately))
                    && dashpay.outgoing_request(&request.sender_id).is_none()
            })
    }

    pub(super) async fn accept_contact_request_replying_with<C, R, Fut>(
        &self,
        request: &ContactRequest,
        crypto: &C,
        send_reply: R,
    ) -> Result<EstablishedContact, PlatformWalletError>
    where
        C: ContactCryptoProvider + Sync,
        R: FnOnce() -> Fut,
        Fut: std::future::Future<Output = Result<ReplyOutcome, PlatformWalletError>>,
    {
        let our_identity_id = request.recipient_id;
        let sender_id = request.sender_id;

        let (_, already_reciprocated) = {
            let wm = self.wallet_manager.read().await;
            let info = wm
                .get_wallet_info(&self.wallet_id)
                .ok_or_else(|| PlatformWalletError::WalletNotFound(hex::encode(self.wallet_id)))?;
            let managed = info
                .identity_manager
                .managed_identity(&our_identity_id)
                .ok_or(PlatformWalletError::IdentityNotFound(our_identity_id))?;
            let established = managed
                .dashpay()
                .established_contacts()
                .contains_key(&sender_id);
            let sent_exists = managed
                .dashpay()
                .sent_contact_requests()
                .contains_key(&sender_id);
            if !established
                && !sent_exists
                && !managed
                    .dashpay()
                    .incoming_contact_requests()
                    .contains_key(&sender_id)
            {
                return Err(PlatformWalletError::ContactRequestNotFound(sender_id));
            }
            (established, established || sent_exists)
        };

        let contact_encrypted_xpub = request.encrypted_public_key.clone();
        let our_decryption_key_index = request.recipient_key_index;
        let contact_encryption_key_index = request.sender_key_index;

        let adopt =
            already_reciprocated || matches!(send_reply().await?, ReplyOutcome::AlreadyReplied);
        if adopt {
            tracing::info!(
                our_identity = %our_identity_id,
                contact = %sender_id,
                "Accept: reciprocal already on Platform — adopting instead of re-broadcasting"
            );
            {
                let mut wm = self.wallet_manager.write().await;
                let managed = self
                    .current_wallet_info_mut(&mut wm)?
                    .identity_manager
                    .managed_identity_mut(&our_identity_id)
                    .ok_or(PlatformWalletError::IdentityNotFound(our_identity_id))?;
                if !managed
                    .dashpay()
                    .established_contacts()
                    .contains_key(&sender_id)
                {
                    managed
                        .add_incoming_contact_request(request.clone(), &self.persister)
                        .map_err(|e| {
                            PlatformWalletError::Persistence(format!(
                                "accept-adopt: incoming request not persisted: {e}"
                            ))
                        })?;
                }
            }
            match self
                .receiving_xpub_for(&our_identity_id, &sender_id, 0, crypto)
                .await
            {
                Ok(xpub) => {
                    if let Err(e) = self
                        .register_contact_account(&our_identity_id, &sender_id, 0, xpub)
                        .await
                    {
                        tracing::warn!(
                            our_identity = %our_identity_id,
                            contact = %sender_id,
                            error = %e,
                            "Accept-adopt: failed to register receiving account; will retry on next sweep"
                        );
                    }
                }
                Err(e) => tracing::warn!(
                    our_identity = %our_identity_id,
                    contact = %sender_id,
                    error = %e,
                    "Accept-adopt: failed to derive receiving xpub via signer; will retry on next sweep"
                ),
            }
        }

        if let Err(e) = self
            .accept_register_external_validated(
                &our_identity_id,
                &sender_id,
                &contact_encrypted_xpub,
                our_decryption_key_index,
                contact_encryption_key_index,
                crypto,
            )
            .await
        {
            tracing::warn!(
                our_identity = %our_identity_id,
                contact = %sender_id,
                error = %e,
                "Failed to register external contact account after accept (external signer) — \
                 re-run sync to retry"
            );
        }

        // 5. Retrieve the auto-established contact, on this handle's wallet
        //    generation: the steps above ran without the lock, and a wallet
        //    re-created under this id since answers for its own contacts,
        //    not for this accept.
        let wm = self.wallet_manager.read().await;
        let info = self.current_wallet_info(&wm)?;
        let managed = info
            .identity_manager
            .managed_identity(&our_identity_id)
            .ok_or(PlatformWalletError::IdentityNotFound(our_identity_id))?;

        managed
            .dashpay()
            .established_contacts()
            .get(&sender_id)
            .cloned()
            .ok_or(PlatformWalletError::ContactRequestNotFound(sender_id))
    }

    async fn accept_register_external_validated<C: ContactCryptoProvider + Sync>(
        &self,
        our_identity_id: &Identifier,
        contact_id: &Identifier,
        contact_encrypted_xpub: &[u8],
        our_decryption_key_index: u32,
        contact_encryption_key_index: u32,
        crypto: &C,
    ) -> Result<(), PlatformWalletError> {
        use dash_sdk::platform::Fetch;

        // Fetch counterparty + our identity for validation.
        let contact_identity = Identity::fetch(&self.sdk, *contact_id)
            .await
            .map_err(|e| {
                PlatformWalletError::InvalidIdentityData(format!(
                    "Failed to fetch contact identity {contact_id} for validation: {e}"
                ))
            })?
            .ok_or(PlatformWalletError::IdentityNotFound(*contact_id))?;

        let (our_identity, identity_index) = {
            let wm = self.wallet_manager.read().await;
            let managed = wm
                .get_wallet_info(&self.wallet_id)
                .and_then(|info| info.identity_manager.managed_identity(our_identity_id))
                .ok_or(PlatformWalletError::IdentityNotFound(*our_identity_id))?;
            let index = managed
                .identity_index
                .ok_or(PlatformWalletError::IdentityIndexNotSet(*our_identity_id))?;
            (managed.identity.clone(), index)
        };

        let validation = crate::wallet::identity::crypto::validation::validate_contact_request(
            &contact_identity,
            contact_encryption_key_index,
            &our_identity,
            our_decryption_key_index,
        );
        if !validation.is_valid {
            return Err(PlatformWalletError::InvalidIdentityData(format!(
                "Contact request failed key-index validation: {:?}",
                validation.errors
            )));
        }

        let our_dec_path = IdentityWallet::<B>::identity_auth_derivation_path(
            self.sdk.network,
            key_wallet::bip32::KeyDerivationType::ECDSA,
            identity_index,
            our_decryption_key_index,
        )?;
        let contact_pubkey = {
            use dpp::identity::identity_public_key::accessors::v0::IdentityPublicKeyGettersV0;
            let key = contact_identity
                .public_keys()
                .get(&contact_encryption_key_index)
                .ok_or_else(|| {
                    PlatformWalletError::InvalidIdentityData(format!(
                        "Contact identity has no key at index {contact_encryption_key_index}"
                    ))
                })?;
            secp256k1::PublicKey::from_slice(key.data().as_slice()).map_err(|e| {
                PlatformWalletError::InvalidIdentityData(format!(
                    "Contact encryption public key is invalid: {e}"
                ))
            })?
        };
        let shared = crypto
            .ecdh_shared_secret(&our_dec_path, &contact_pubkey)
            .await?;

        let registration = self
            .register_external_contact_account(
                our_identity_id,
                &contact_identity,
                contact_encrypted_xpub,
                shared.clone(),
            )
            .await
            .map_err(RegisterExternalError::into_inner)?;

        if registration == ExternalAccountRegistration::Built {
            self.note_external_account_registered(
                our_identity_id,
                contact_id,
                contact_encrypted_xpub,
            )
            .await;
            self.store_contact_shielded_address(
                our_identity_id,
                contact_id,
                contact_encrypted_xpub,
                &shared,
            )
            .await;
        }

        self.store_contact_account_label(our_identity_id, contact_id, &shared)
            .await;
        Ok(())
    }

    async fn receiving_xpub_for<C: ContactCryptoProvider + Sync>(
        &self,
        our_identity_id: &Identifier,
        contact_id: &Identifier,
        account_index: u32,
        crypto: &C,
    ) -> Result<key_wallet::bip32::ExtendedPubKey, PlatformWalletError> {
        let account_index = ChildIndex::new(account_index).map_err(|e| {
            PlatformWalletError::InvalidIdentityData(format!(
                "Failed to build DashPay derivation path: {e}"
            ))
        })?;
        let account_type = key_wallet::account::AccountType::DashpayReceivingFunds {
            index: account_index,
            user_identity_id: our_identity_id.to_buffer(),
            friend_identity_id: contact_id.to_buffer(),
        };
        let path = account_type.derivation_path(self.sdk.network);
        crypto.receiving_xpub(&path).await
    }
}

impl<B: TransactionBroadcaster + ?Sized> DashPayView<'_, B> {
    /// Fetch sent contact requests for a specific identity from Platform.
    ///
    /// Queries the DashPay contract for `contactRequest` documents where
    /// `$ownerId == identity_id`, ordered by `$createdAt`.
    ///
    /// # Arguments
    ///
    /// * `identity_id` - The identity whose sent requests to fetch.
    ///
    /// # Returns
    ///
    /// A list of [`ContactRequest`] structs representing the sent requests.
    pub async fn sent_contact_requests(
        &self,
        identity_id: &Identifier,
    ) -> Result<Vec<ContactRequest>, PlatformWalletError> {
        let sent_docs = self
            .sdk
            .fetch_sent_contact_requests(*identity_id, None)
            .await
            .map_err(|e| {
                PlatformWalletError::InvalidIdentityData(format!(
                    "Failed to fetch sent contact requests: {e}"
                ))
            })?;

        let mut requests = Vec::new();

        for doc in sent_docs
            .iter()
            .filter_map(|(_doc_id, maybe_doc)| maybe_doc.as_ref())
        {
            if let Some(request) = Self::parse_own_sent_contact_request_doc(doc) {
                requests.push(request);
            }
        }

        requests.sort_by_key(|r| r.created_at);

        Ok(requests)
    }
}

impl<B: TransactionBroadcaster + ?Sized> DashPayView<'_, B> {
    /// Ignore a contact sender (per-sender mute, = block, reversible).
    ///
    /// Drops the sender's pending incoming request from local state AND records the sender in
    /// `ignored_senders` so the recurring sync ingest path won't resurrect *any* of that sender's
    /// still-on-platform immutable `contactRequest` documents — including rotated, bumped-
    /// `accountReference` ones. Suppression is per-sender by design: if you ignored the person you
    /// ignored them; [`Self::unignore_contact_sender`] is the "changed my mind" affordance.
    ///
    /// Ignore is **local-only** — there is no on-chain artifact (syncing it would leak who you
    /// ignored via the public contact-request indices). If ignore ever syncs across devices, it
    /// must be a single list the owner encrypts to themselves, not a `contactInfo` per ignored
    /// sender: a `contactInfo` about a non-contact exists publicly and its `$createdAt` lines up
    /// with the incoming request, which reveals who was ignored. Ignore also saves no fetch cost:
    /// the query has no "sender not in" axis, so an ignored sender's requests are still fetched and
    /// verified, then dropped here. The ignore is persisted through the existing changeset → apply
    /// → SQLite pipeline so it survives a relaunch.
    ///
    /// Unlike the old reject, this does NOT require a pending incoming
    /// request to exist: you can ignore a sender whose request the sweep
    /// hasn't surfaced yet (the per-sender set still suppresses it).
    ///
    /// # Arguments
    ///
    /// * `identity_id`         - Our identity.
    /// * `contact_identity_id` - The sender to ignore.
    pub async fn ignore_contact_sender(
        &self,
        identity_id: &Identifier,
        contact_identity_id: &Identifier,
    ) -> Result<(), PlatformWalletError> {
        let mut wm = self.wallet_manager.write().await;
        let info = wm
            .get_wallet_info_mut(&self.wallet_id)
            .ok_or_else(|| PlatformWalletError::WalletNotFound(hex::encode(self.wallet_id)))?;
        let managed = info
            .identity_manager
            .managed_identity_mut(identity_id)
            .ok_or(PlatformWalletError::IdentityNotFound(*identity_id))?;

        let cs = managed.ignore_sender(contact_identity_id);
        self.persister
            .store(cs.into())
            .map_err(|e| PlatformWalletError::Persistence(format!("ignore not persisted: {e}")))?;

        tracing::info!(
            identity = %identity_id,
            ignored_sender = %contact_identity_id,
            "Contact sender ignored (local-only; suppressed from the main pending list, won't resurrect on sync)"
        );

        Ok(())
    }

    /// Un-ignore a contact sender (reverse [`Self::ignore_contact_sender`]).
    ///
    /// Removes the sender from `ignored_senders`, **rewinds the received high-water cursor to
    /// `None`** (so the next sweep re-fetches the sender's on-chain requests — otherwise the cursor
    /// has already passed them and they'd never reappear), and persists the un-ignore through the
    /// changeset pipeline.
    ///
    /// A no-op (returns `Ok(())`) when the sender wasn't ignored.
    ///
    /// # Arguments
    ///
    /// * `identity_id`         - Our identity.
    /// * `contact_identity_id` - The sender to un-ignore.
    pub async fn unignore_contact_sender(
        &self,
        identity_id: &Identifier,
        contact_identity_id: &Identifier,
    ) -> Result<(), PlatformWalletError> {
        let mut wm = self.wallet_manager.write().await;
        let info = wm
            .get_wallet_info_mut(&self.wallet_id)
            .ok_or_else(|| PlatformWalletError::WalletNotFound(hex::encode(self.wallet_id)))?;
        let managed = info
            .identity_manager
            .managed_identity_mut(identity_id)
            .ok_or(PlatformWalletError::IdentityNotFound(*identity_id))?;

        let mut cs = managed.unignore_sender(contact_identity_id);
        if <crate::changeset::ContactChangeSet as crate::changeset::Merge>::is_empty(&cs) {
            return Ok(());
        }
        if self.persister.persists_private_contact_scan_state() {
            cs.private_contact_requests_positions.insert(
                *identity_id,
                with_journaled_marker(
                    &self.persister,
                    *identity_id,
                    managed.private_contact_requests_position_record(),
                ),
            );
        }
        self.persister.store(cs.into()).map_err(|e| {
            PlatformWalletError::Persistence(format!("un-ignore not persisted: {e}"))
        })?;

        tracing::info!(
            identity = %identity_id,
            unignored_sender = %contact_identity_id,
            "Contact sender un-ignored (cursor rewound; requests will re-fetch on next sweep)"
        );

        Ok(())
    }
}

#[cfg(test)]
mod cursor_tests {
    use super::{query_lower_bound, SYNC_OVERLAP_MS};

    #[test]
    fn lower_bound_none_is_full_fetch() {
        assert_eq!(query_lower_bound(None), None);
    }

    #[test]
    fn lower_bound_subtracts_overlap() {
        assert_eq!(
            query_lower_bound(Some(20 * 60_000)),
            Some(20 * 60_000 - SYNC_OVERLAP_MS)
        );
        assert_eq!(query_lower_bound(Some(5 * 60_000)), Some(0));
        const { assert!(SYNC_OVERLAP_MS > 0, "overlap must be > 0 for correctness") };

        assert_eq!(query_lower_bound(Some(0)), Some(0));
    }
}

#[cfg(test)]
mod contact_sync_report_tests {
    use super::ContactSyncReport;
    use dpp::prelude::Identifier;

    fn id(b: u8) -> Identifier {
        Identifier::from([b; 32])
    }

    #[test]
    fn an_answered_pass_with_no_new_requests_is_complete() {
        let report = ContactSyncReport {
            identities_attempted: 2,
            ..Default::default()
        };

        assert!(report.is_complete());
        assert!(!report.is_fully_degraded());
    }

    #[test]
    fn a_wallet_with_no_identities_is_complete_and_not_degraded() {
        let report = ContactSyncReport::default();

        assert!(report.is_complete());
        assert!(
            !report.is_fully_degraded(),
            "nothing was attempted, so nothing failed"
        );
    }

    #[test]
    fn a_pass_that_read_no_identity_is_fully_degraded() {
        let report = ContactSyncReport {
            identities_attempted: 2,
            failed_identities: vec![id(1), id(2)],
            ..Default::default()
        };

        assert!(!report.is_complete());
        assert!(report.is_fully_degraded());
    }

    #[test]
    fn a_partial_pass_is_neither_complete_nor_fully_degraded() {
        let report = ContactSyncReport {
            identities_attempted: 3,
            failed_identities: vec![id(1)],
            ..Default::default()
        };

        assert!(!report.is_complete());
        assert!(!report.is_fully_degraded());
    }

    #[test]
    fn a_sent_side_failure_alone_still_degrades_the_pass() {
        let report = ContactSyncReport {
            identities_attempted: 1,
            degraded_identities: vec![id(1)],
            ..Default::default()
        };

        assert!(!report.is_complete());
        assert!(
            !report.is_fully_degraded(),
            "the received side was read; this is not a total failure"
        );
    }

    #[test]
    fn a_local_persist_failure_makes_the_pass_incomplete() {
        let report = ContactSyncReport {
            identities_attempted: 2,
            unpersisted_identities: vec![id(1)],
            ..Default::default()
        };

        assert!(
            !report.is_complete(),
            "a direction whose ingest did not reach disk is not a completed sync"
        );
    }

    #[test]
    fn a_local_persist_failure_is_not_an_outage() {
        let report = ContactSyncReport {
            identities_attempted: 2,
            unpersisted_identities: vec![id(1), id(2)],
            ..Default::default()
        };

        assert!(
            !report.is_fully_degraded(),
            "every received fetch was answered; this is a local fault, not an outage"
        );
        assert!(!report.is_complete());
    }
}

#[cfg(test)]
mod sweep_tests;

#[cfg(test)]
mod recipient_key_selection_tests;

#[cfg(test)]
mod contact_info_provider_tests;

#[cfg(test)]
mod stamp_race_tests {
    //! The rotation self-heal stamp must be payload-bound, not live-state
    //! bound: registration (drain / accept) and the stamp run under separate
    //! guards, so a rotation sweep can advance `incoming_request` in between.
    //! Stamping the live reference onto an account built from the superseded
    //! payload would silence `external_account_needs_rebuild` forever.

    use super::*;
    use crate::events::{EventHandler, PlatformEventHandler};
    use crate::wallet::identity::EstablishedContact;
    use crate::wallet::persister::{NoPlatformPersistence, WalletPersister};
    use dpp::identity::v0::IdentityV0;
    use dpp::identity::Identity;
    use key_wallet::mnemonic::Mnemonic;
    use key_wallet::wallet::initialization::WalletAccountCreationOptions;
    use key_wallet::Network;
    use std::collections::BTreeMap;
    use std::sync::Arc;

    const TEST_MNEMONIC: &str = "abandon abandon abandon abandon abandon abandon \
         abandon abandon abandon abandon abandon about";

    struct NoopEventHandler;
    impl EventHandler for NoopEventHandler {}
    impl PlatformEventHandler for NoopEventHandler {}

    fn bare_identity(id: [u8; 32]) -> Identity {
        Identity::V0(IdentityV0 {
            id: Identifier::from(id),
            public_keys: BTreeMap::new(),
            balance: 0,
            revision: 0,
        })
    }

    #[tokio::test]
    async fn stamp_skips_when_registration_raced_a_rotation() {
        let sdk = Arc::new(dash_sdk::SdkBuilder::new_mock().build().expect("mock sdk"));
        let persister = Arc::new(NoPlatformPersistence);
        let handler: Arc<dyn PlatformEventHandler> = Arc::new(NoopEventHandler);
        let manager = Arc::new(crate::PlatformWalletManager::new(
            sdk,
            Arc::clone(&persister),
            handler,
        ));
        let mnemonic = Mnemonic::from_phrase(TEST_MNEMONIC).expect("valid mnemonic");
        let seed = mnemonic.to_seed("");
        let wallet = manager
            .create_wallet_from_seed_bytes(
                Network::Testnet,
                &seed,
                WalletAccountCreationOptions::None,
                Some(0),
            )
            .await
            .expect("wallet creation");
        let wallet_id = wallet.wallet_id();
        let iw = wallet.identity();
        let p = WalletPersister::new(wallet_id, Arc::clone(&persister) as _);

        let owner = Identifier::from([0xAA; 32]);
        let contact = Identifier::from([0xBB; 32]);
        let fresh_cipher = vec![7u8; 96];
        let stale_cipher = vec![9u8; 96];
        {
            let mut wm = iw.wallet_manager.write().await;
            let info = wm.get_wallet_info_mut(&wallet_id).expect("info");
            info.identity_manager
                .add_identity(bare_identity([0xAA; 32]), 0, wallet_id, &p)
                .expect("add owner");
            let outgoing = ContactRequest::new(owner, contact, 0, 0, 0, vec![0u8; 96], 100, 0);
            let incoming =
                ContactRequest::new(contact, owner, 0, 0, 7, fresh_cipher.clone(), 100, 0);
            info.identity_manager
                .managed_identity_mut(&owner)
                .expect("managed")
                .apply_established_contact(EstablishedContact::new(contact, outgoing, incoming));
        }

        let marker = |iw: &IdentityWallet<crate::broadcaster::SpvBroadcaster>| {
            let iw = iw.clone();
            async move {
                let wm = iw.wallet_manager.read().await;
                wm.get_wallet_info(&wallet_id)
                    .and_then(|info| info.identity_manager.managed_identity(&owner))
                    .and_then(|m| m.dashpay().established_contacts().get(&contact).cloned())
                    .expect("established contact")
                    .external_account_reference
            }
        };

        iw.dashpay()
            .note_external_account_registered(&owner, &contact, &stale_cipher)
            .await;
        assert_eq!(
            marker(iw).await,
            None,
            "a stamp from a superseded payload must NOT mark the account current"
        );

        iw.dashpay()
            .note_external_account_registered(&owner, &contact, &fresh_cipher)
            .await;
        assert_eq!(
            marker(iw).await,
            Some(7),
            "a stamp from the live payload records the tracked reference"
        );
    }
}

/// Where a contact request send's signing stands, for [`GatedSigner`].
pub(super) enum SigningGate {
    /// The host has not signed yet: no gate is held.
    Unsigned,
    /// Signed, and the wallet generation's lifecycle gate is held from then
    /// on, until the send ends: kept for its drop.
    Gated {
        _gate: tokio::sync::OwnedRwLockReadGuard<()>,
    },
    /// Signed after the wallet was removed or replaced: nothing goes out.
    Removed,
}

/// The host's signer for a contact request send (and a key limits update, and the
/// DPNS name writes),
/// taking the wallet generation's lifecycle gate once a signature returns and
/// before it can leave: the SDK broadcasts right after signing, so the
/// broadcast and the send's bookkeeping run under the gate, while the host's
/// signing prompt does not. A signature made after the wallet was removed, or
/// re-created under its id, is refused, so nothing is published.
pub(super) struct GatedSigner<'a, S: ?Sized, B: TransactionBroadcaster + ?Sized> {
    pub(super) signer: &'a S,
    pub(super) wallet: &'a IdentityWallet<B>,
    pub(super) gate: std::sync::Mutex<SigningGate>,
}

impl<'a, S: ?Sized, B: TransactionBroadcaster + ?Sized> GatedSigner<'a, S, B> {
    /// `signer`, gated on `wallet`'s generation: nothing is held until a signature returns.
    pub(super) fn new(signer: &'a S, wallet: &'a IdentityWallet<B>) -> Self {
        Self {
            signer,
            wallet,
            gate: std::sync::Mutex::new(SigningGate::Unsigned),
        }
    }

    fn gate(&self) -> std::sync::MutexGuard<'_, SigningGate> {
        self.gate
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// Whether a signature was refused because the wallet was removed or
    /// replaced while the host signed.
    pub(super) fn removed(&self) -> bool {
        matches!(*self.gate(), SigningGate::Removed)
    }

    /// Take the lifecycle gate after a signature, unless held already, and
    /// check the wallet is still current under it. The gate is taken before
    /// the wallet manager's lock, as the lock ordering requires.
    async fn hold_gate_after_signing(&self) -> Result<(), dpp::ProtocolError> {
        if matches!(*self.gate(), SigningGate::Gated { .. }) {
            return Ok(());
        }
        let guard = self.wallet.generation.payment_guard_owned().await;
        let current = self
            .wallet
            .wallet_manager
            .read()
            .await
            .get_wallet_info(&self.wallet.wallet_id)
            .is_some_and(|info| Arc::ptr_eq(&info.generation, &self.wallet.generation));
        if current {
            *self.gate() = SigningGate::Gated { _gate: guard };
            Ok(())
        } else {
            *self.gate() = SigningGate::Removed;
            Err(dpp::ProtocolError::Generic(
                "the wallet was removed while the host signed: nothing is sent".to_string(),
            ))
        }
    }
}

impl<S: ?Sized, B: TransactionBroadcaster + ?Sized> std::fmt::Debug for GatedSigner<'_, S, B> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("GatedSigner")
    }
}

#[async_trait::async_trait]
impl<S, B> Signer<IdentityPublicKey> for GatedSigner<'_, S, B>
where
    S: Signer<IdentityPublicKey> + ?Sized + Send + Sync,
    B: TransactionBroadcaster + ?Sized + Send + Sync,
{
    async fn sign(
        &self,
        key: &IdentityPublicKey,
        data: &[u8],
    ) -> Result<BinaryData, dpp::ProtocolError> {
        let signature = self.signer.sign(key, data).await?;
        self.hold_gate_after_signing().await?;
        Ok(signature)
    }

    async fn sign_create_witness(
        &self,
        key: &IdentityPublicKey,
        data: &[u8],
    ) -> Result<dpp::address_funds::AddressWitness, dpp::ProtocolError> {
        let witness = self.signer.sign_create_witness(key, data).await?;
        self.hold_gate_after_signing().await?;
        Ok(witness)
    }

    fn can_sign_with(&self, key: &IdentityPublicKey) -> bool {
        self.signer.can_sign_with(key)
    }
}

#[cfg(test)]
mod drain_budget_tests {
    use super::{bounded, budget_spent};
    use std::time::{Duration, Instant};

    #[tokio::test]
    async fn no_deadline_always_runs_the_future_to_completion() {
        // The shape every pre-existing caller relies on: an unbounded drain
        // must not acquire an early-exit path just because one caller wanted
        // a budget.
        assert!(!budget_spent(None));
        assert_eq!(bounded(None, async { 7 }).await, Some(7));
    }

    #[tokio::test]
    async fn a_spent_deadline_refuses_before_polling_the_future() {
        // Not merely "returns None": the future must never start, because in
        // the drains it is the step that precedes a commit.
        let past = Instant::now() - Duration::from_secs(1);
        assert!(budget_spent(Some(past)));

        let mut polled = false;
        let result = bounded(Some(past), async {
            polled = true;
            7
        })
        .await;
        assert_eq!(result, None);
        assert!(!polled, "a spent budget must not start the work");
    }

    #[tokio::test]
    async fn a_live_deadline_lets_a_finished_future_through() {
        let future = Instant::now() + Duration::from_secs(30);
        assert!(!budget_spent(Some(future)));
        assert_eq!(bounded(Some(future), async { 7 }).await, Some(7));
    }

    #[tokio::test(start_paused = true)]
    async fn a_deadline_that_passes_mid_await_abandons_the_step() {
        let deadline = Instant::now() + Duration::from_millis(50);
        let result = bounded(deadline.into(), async {
            tokio::time::sleep(Duration::from_secs(5)).await;
            7
        })
        .await;
        assert_eq!(result, None, "the step outlasted the budget");
    }
}

#[cfg(test)]
mod receiving_restore_tests;

#[cfg(test)]
mod pending_enqueue_tests {
    use super::*;
    use std::sync::atomic::Ordering;

    #[tokio::test]
    async fn should_serialize_deferred_enqueue_with_identity_removal() {
        let (iw, owner, backend) = super::super::pending_crypto_tests::fixture().await;
        let candidate = AccountBuildCandidate {
            contact_id: Identifier::from([0xBB; 32]),
            external: Some(ExternalAccountBuild {
                encrypted_public_key: vec![0; 96],
                our_decryption_key_index: 0,
                contact_encryption_key_index: 1,
            }),
        };
        iw.dashpay()
            .enqueue_deferred_contact_crypto(&owner, &candidate)
            .await;
        assert_eq!(backend.writes.load(Ordering::SeqCst), 2);
        super::super::pending_crypto_tests::remove_owner(&iw, &owner).await;
        iw.dashpay()
            .enqueue_deferred_contact_crypto(&owner, &candidate)
            .await;
        assert_eq!(backend.writes.load(Ordering::SeqCst), 2);
    }

    #[tokio::test]
    async fn should_serialize_auto_accept_enqueue_with_identity_removal() {
        let (iw, owner, backend) = super::super::pending_crypto_tests::fixture().await;
        let sender = Identifier::from([0xBB; 32]);
        let mut request = ContactRequest::new(sender, owner, 0, 0, 0, vec![0; 96], 100, 0);
        request.auto_accept_proof = Some(vec![0; 70]);
        {
            let mut wm = iw.wallet_manager.write().await;
            wm.get_wallet_info_mut(&iw.wallet_id)
                .unwrap()
                .identity_manager
                .managed_identity_mut(&owner)
                .unwrap()
                .add_incoming_contact_request(request, &iw.persister)
                .unwrap();
        }
        iw.dashpay().enqueue_pending_auto_accepts(&owner).await;
        assert_eq!(backend.writes.load(Ordering::SeqCst), 1);
        super::super::pending_crypto_tests::remove_owner(&iw, &owner).await;
        iw.dashpay().enqueue_pending_auto_accepts(&owner).await;
        assert_eq!(backend.writes.load(Ordering::SeqCst), 1);
    }
}

#[cfg(test)]
mod contact_request_key_tests {
    use super::super::key_selection::tests::{bound_key, identity, key};
    use super::super::signing_key::tests::KeyFilter;
    use super::*;
    use dpp::data_contract::accessors::v0::DataContractV0Getters;
    use dpp::data_contracts::SystemDataContract;
    use dpp::identity::identity_public_key::contract_bounds::ContractBounds;
    use dpp::identity::SecurityLevel;
    use dpp::system_data_contracts::load_system_data_contract;

    #[test]
    fn should_sign_a_contact_request_with_a_key_bound_to_contact_requests_or_unbound() {
        let dashpay = SystemDataContract::Dashpay.id();
        let bound_to = |id, document_type_name: &str| {
            bound_key(
                id,
                SecurityLevel::CRITICAL,
                Some(ContractBounds::SingleContractDocumentType {
                    id: dashpay,
                    document_type_name: document_type_name.to_string(),
                }),
            )
        };
        let contract = load_system_data_contract(
            SystemDataContract::Dashpay,
            dpp::version::PlatformVersion::latest(),
        )
        .expect("bundled DashPay contract");
        let contact_request = contract
            .document_type_for_name("contactRequest")
            .expect("the contactRequest type");
        let pick = |identity: &Identity| {
            contact_request_signing_key(
                identity,
                &KeyFilter(|_| true),
                contact_request,
                &StoppedKeyTypes::none(),
            )
            .unwrap()
            .map(|key| key.id())
        };
        assert_eq!(
            pick(&identity(vec![
                bound_to(1, "contactInfo"),
                key(2, SecurityLevel::HIGH)
            ])),
            Some(2),
            "a key bound to contactInfo cannot sign a contact request"
        );
        assert_eq!(
            pick(&identity(vec![bound_to(1, "contactRequest")])),
            Some(1)
        );
    }
}
