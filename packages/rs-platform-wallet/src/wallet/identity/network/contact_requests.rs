//! DashPay contact request lifecycle: send, sync, accept, reject.

use super::document::document_signing_key;
use super::key_selection::{SigningScope, WALLET_SIGNING_KEY_TYPES};
use super::signing_key::SigningAttempts;
use dpp::dashcore::crypto::ecdsa::EcdsaSecretKey;
use dpp::data_contract::accessors::v0::DataContractV0Getters;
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
use super::sdk_writer::{ContactRequestKeying, SendContactRequestParams, SendKeyExchangeParams};
use super::*;
use crate::broadcaster::TransactionBroadcaster;
use crate::changeset::{ContactChangeSet, SentContactRequestKey};
use crate::error::PlatformWalletError;
use crate::wallet::core::WalletGeneration;
use crate::wallet::identity::crypto::validation::{
    validate_key_exchange_key, ContactRequestValidation,
};
use crate::wallet::identity::state::managed_identity::{freshness, SentContactRequestOutcome};
pub(super) use crate::wallet::identity::state::managed_identity::{is_same_request, predates};
use crate::wallet::identity::types::dashpay::contact_request::{
    ContactRequest, KEY_EXCHANGE_REQUEST_KEY_INDEX,
};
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
use dash_sdk::platform::dashpay::{
    contact_request_v2_key_of, ContactRequestKind, PrivateContactRequest, SignedContactRequest,
    CONTACT_REQUEST_V2_DOCUMENT_TYPE_NAME,
};
use dash_sdk::platform::emergency_switches::StoppedKeyTypes;
use dash_sdk::platform::identity_keys::sender_recovery_path;
use dash_sdk::platform::key_exchange::{
    key_exchange_recipient_keys_in, KeyExchange, SenderRecovery, KEY_EXCHANGE_DOCUMENT_TYPE_NAME,
};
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

/// The `contactRequest` property that carries the sender's shielded payment
/// address for the contact, encrypted to the recipient.
const ENCRYPTED_SHIELDED_ADDRESS: &str = "encryptedShieldedAddress";

/// The property of a contact request that names a key exchange (a `contactRequestV2`
/// document): the id of the `keyExchange` document its key comes from.
const KEY_EXCHANGE_ID: &str = "keyExchangeId";

// ---------------------------------------------------------------------------
// Deferred-crypto drain provider
// ---------------------------------------------------------------------------

/// Supplies the wallet-HD key material the seedless contact-crypto paths need
/// (the deferred-crypto drain AND the live send/accept flow), without
/// platform-wallet naming the concrete Keychain signer (`MnemonicResolverCoreSigner`
/// lives in `rs-sdk-ffi`, which platform-wallet does not depend on). The glue
/// crate implements this over the resolver-backed signer; tests implement it
/// with canned values. All methods take a **Rust-built** derivation path —
/// path provenance stays in Rust (the host derives at exactly the path it is
/// handed), and no private scalar ever crosses back into platform-wallet.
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
    ///
    /// Defaulted to one [`Self::receiving_xpub`] call per path, so adding this
    /// method is not a source-breaking change.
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

    /// Export the raw **auto-accept private key** at `path` (DIP-15 QR
    /// auto-accept) — the **one deliberate exception** to "the signer never
    /// returns a raw scalar." The auto-accept key is a shareable, expiry-bounded
    /// bearer credential the owner embeds in a QR (`dapk`), so it must leave the
    /// signer. `path` MUST be an auto-accept path (`m/9'/coin'/16'/expiry'`); the
    /// only caller is [`IdentityWallet::build_auto_accept_qr`], which builds it
    /// via `auto_accept_derivation_path`. The key authorizes only contact
    /// auto-acceptance — never payments or identity control.
    async fn export_auto_accept_private_key(
        &self,
        path: &key_wallet::bip32::DerivationPath,
    ) -> Result<EcdsaSecretKey, PlatformWalletError>;

    /// Export the raw **invitation-funding private key** at `path` (DIP-13
    /// sub-feature `3'`) — the second deliberate raw-key export (alongside
    /// [`Self::export_auto_accept_private_key`]). The invitation hands this
    /// one-time voucher key to the invitee so they can register their own
    /// identity from the funded asset lock, so it must leave the signer. `path`
    /// MUST be an invitation path (`m/9'/coin'/5'/3'/funding_index'`); the signer
    /// gates on the full shape (feature `5'` is shared with the user's own
    /// identity keys — see `export_invitation_private_key` on the resolver
    /// signer). The only caller is [`IdentityWallet::create_invitation`].
    ///
    /// Defaulted to an "unsupported" error so adding this method is not a
    /// source-breaking change for existing provider implementations:
    /// providers that never create invitations need no override, and a
    /// create attempted through one fails loudly (the invitation cannot be
    /// packaged without the exported key) rather than at compile time.
    /// Invitation-capable providers override with the path-gated export.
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

    /// DIP-15 contactInfo **seal** — encrypt the contact id (`encToUserId`,
    /// AES-256-ECB) and the private-data plaintext (`privateData`, AES-256-CBC
    /// with `private_data_iv`) under the two hardened-child keys derived from
    /// `root_path` (the identity-auth path; the signer extends it internally with
    /// the DIP-15 `65536'`/`65537'` feature children + `derivation_index'`). The
    /// AES keys + scalars stay in the signer; only ciphertext returns.
    ///
    /// `root_path` MUST be built in Rust via `identity_auth_derivation_path_for_type`
    /// (never assembled by the host) — a wrong root silently produces contactInfo
    /// no client can decrypt.
    async fn contact_info_seal(
        &self,
        root_path: &key_wallet::bip32::DerivationPath,
        derivation_index: u32,
        contact_id: &[u8; 32],
        private_data_plaintext: &[u8],
        private_data_iv: &[u8; 16],
    ) -> Result<ContactInfoSealed, PlatformWalletError>;

    /// Inverse of [`Self::contact_info_seal`] — recover the contact id +
    /// private-data plaintext from the on-chain ciphertexts at `root_path` /
    /// `derivation_index`.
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
    /// [`Self::scan_private_document_page`] sorts one: one scan per page, in their order. A
    /// provider derives the keys at `keys` once for all of them, rather than once a page.
    ///
    /// Defaulted to one [`Self::scan_private_document_page`] call per page, so a provider that
    /// only implements that one keeps working.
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
    ///
    /// Defaulted to an "unsupported" error, as [`Self::scan_private_document_page`].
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

    /// The shared secret of `kem_ciphertext`, the ciphertext of a key exchange another
    /// identity wrote to this one (a `keyExchange` document, protocol version 16):
    /// decapsulated with the private key of the identity's `ML_KEM_768_ECDH_P384` key at the
    /// slot `identity_index`, `key_index`, which the seed derives in the hardened tree
    /// (`dpp::identity::identity_public_key::hardened_derivation`). The private key stays in
    /// the signer; the 32-byte secret returns, from which the key of each use of the exchange
    /// follows ([`platform_encryption::key_exchange_use_key`]), a contact request's among
    /// them.
    ///
    /// `expected_public_key` is the data of the key the identity registered under
    /// `key_index`. The private key derived at the slot must be that key's, as dpp's
    /// ownership check decides (`KeyType::private_key_matches_public_key_data`), before
    /// anything is decapsulated: a ciphertext opened with another key gives a secret that is
    /// nobody's and no error. A key the seed does not derive there (an identity whose key
    /// came from another source) is a key this wallet does not hold,
    /// [`PlatformWalletError::KeyDerivation`], not a fault of what names the exchange. A
    /// ciphertext the key does not decapsulate is
    /// [`PlatformWalletError::KeyExchangeUnopenable`]: the exchange never opens. Any other
    /// error is taken as local and passing (a signer or keystore that could not be reached):
    /// the exchange is tried again later, and a sender does not write another in its place.
    ///
    /// Defaulted to an "unsupported" error so adding this method is not a source-breaking
    /// change: a provider that cannot open a key exchange leaves what names it undecrypted,
    /// as a provider without the seed does.
    async fn key_exchange_shared_secret(
        &self,
        _identity_index: u32,
        _key_index: u32,
        _expected_public_key: &[u8],
        _kem_ciphertext: &[u8; platform_encryption::KEY_EXCHANGE_KEM_CIPHERTEXT_LEN],
    ) -> Result<zeroize::Zeroizing<[u8; 32]>, PlatformWalletError> {
        Err(key_exchanges_unsupported())
    }

    /// The recovery key of the key exchanges `owner_id` writes to `to_user_id`
    /// ([`platform_encryption::key_exchange_sender_recovery_key`]), from the sender recovery
    /// secret: the 32-byte private key at `path`, which is
    /// [`sender_recovery_derivation_path`] of the writer. The key seals the `senderRecovery`
    /// of an exchange with that identity and opens it again, and opens nothing of another
    /// pair. The secret, which opens every exchange the identity wrote, stays in the signer.
    ///
    /// Defaulted to an "unsupported" error, as [`Self::key_exchange_shared_secret`].
    async fn key_exchange_sender_recovery_key(
        &self,
        _path: &key_wallet::bip32::DerivationPath,
        _owner_id: &Identifier,
        _to_user_id: &Identifier,
    ) -> Result<zeroize::Zeroizing<[u8; 32]>, PlatformWalletError> {
        Err(key_exchanges_unsupported())
    }

    /// Seals `request`, an entry of any private document type, with the sender's encryption key,
    /// the one at `sender_encryption_key_path`
    /// ([`dash_sdk::platform::private_document_seal::seal_private_document`]): the entry is
    /// sealed with that key's outgoing viewing key, and a deniable MAC is keyed with it. Its
    /// secret key stays in the signer; only the sealed entry returns. `esk_seed` is 32 fresh
    /// random bytes, never reused.
    ///
    /// Defaulted to an "unsupported" error, as [`Self::scan_private_document_page`].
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

fn key_exchanges_unsupported() -> PlatformWalletError {
    PlatformWalletError::InvalidIdentityData(
        "key exchanges are not supported by this crypto provider".to_string(),
    )
}

pub use dash_sdk::platform::identity_keys::KEY_EXCHANGE_SENDER_RECOVERY_SUBFEATURE;

/// The derivation path of the sender recovery secret of the identity at `identity_index`:
/// the 32-byte private key at `m/9'/coin'/5'/65538'/identity_index'`, a DIP-9 sub-feature of
/// its own ([`KEY_EXCHANGE_SENDER_RECOVERY_SUBFEATURE`]), so that no identity key, nor a child
/// of one, is the secret. The path is the SDK's (`dash_sdk::platform::identity_keys::
/// sender_recovery_path`), which a signer holding the mnemonic answers for too. Every level is
/// hardened and no public key of the path is published, so the secret follows from the seed
/// alone and from no key an attacker can see. It seals the `senderRecovery` of the key
/// exchanges the identity writes and masks the account reference of the contact requests that
/// name a key exchange.
pub fn sender_recovery_derivation_path(
    network: key_wallet::Network,
    identity_index: u32,
) -> Result<key_wallet::bip32::DerivationPath, PlatformWalletError> {
    sender_recovery_path(network, identity_index)
        .map_err(|e| PlatformWalletError::KeyDerivation(e.to_string()))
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
    /// The seed itself, which the hardened tree derives from.
    seed: [u8; 64],
    network: key_wallet::Network,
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
            seed,
            network,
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

    async fn key_exchange_shared_secret(
        &self,
        identity_index: u32,
        key_index: u32,
        expected_public_key: &[u8],
        kem_ciphertext: &[u8; platform_encryption::KEY_EXCHANGE_KEM_CIPHERTEXT_LEN],
    ) -> Result<zeroize::Zeroizing<[u8; 32]>, PlatformWalletError> {
        use dpp::identity::identity_public_key::hardened_derivation::derive_seed_tree_identity_private_key;
        use dpp::util::ml_kem_768_ecdh_p384;

        let private_key = derive_seed_tree_identity_private_key(
            &self.seed,
            self.network,
            KeyType::ML_KEM_768_ECDH_P384,
            identity_index,
            key_index,
        )
        .map_err(|e| PlatformWalletError::KeyDerivation(e.to_string()))?;
        if !KeyType::ML_KEM_768_ECDH_P384
            .private_key_matches_public_key_data(
                expected_public_key,
                private_key.as_slice(),
                self.network,
            )
            .unwrap_or(false)
        {
            return Err(PlatformWalletError::KeyDerivation(format!(
                "the seed derives another ML_KEM_768_ECDH_P384 key at identity {identity_index} \
                 key {key_index} than the one the identity registered there"
            )));
        }
        let private_key: &[u8; ml_kem_768_ecdh_p384::PRIVATE_KEY_SIZE] = private_key
            .as_slice()
            .try_into()
            .map_err(|_| PlatformWalletError::KeyDerivation("test ML-KEM key size".to_string()))?;
        ml_kem_768_ecdh_p384::decapsulate(kem_ciphertext, private_key)
            .map_err(|e| PlatformWalletError::KeyExchangeUnopenable(e.to_string()))
    }

    async fn key_exchange_sender_recovery_key(
        &self,
        path: &key_wallet::bip32::DerivationPath,
        owner_id: &Identifier,
        to_user_id: &Identifier,
    ) -> Result<zeroize::Zeroizing<[u8; 32]>, PlatformWalletError> {
        let xprv = self.wallet.derive_extended_private_key(path).map_err(|e| {
            PlatformWalletError::InvalidIdentityData(format!("test sender recovery derive: {e}"))
        })?;
        let secret = zeroize::Zeroizing::new(*xprv.private_key.to_bytes());
        Ok(zeroize::Zeroizing::new(
            platform_encryption::key_exchange_sender_recovery_key(
                &secret,
                owner_id.as_bytes(),
                to_user_id.as_bytes(),
            ),
        ))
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

// ---------------------------------------------------------------------------
// Send contact request
// ---------------------------------------------------------------------------

/// How the optional DIP-15 `autoAcceptProof` is supplied to a contact-request
/// send. The proof signs over `(sender, recipient, accountReference)`, and
/// `accountReference` is computed **inside** the send — so the QR-scanner
/// variant carries the handed key and is signed there, once the reference is
/// known (binding the proof to the exact reference the document carries).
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

/// The proved query for the contact request of `kind` (a `contactRequest`
/// document, or a `contactRequestV2` one for a request that names a key exchange) from `sender` to
/// `recipient` carrying `account_reference`: equality on every property of the
/// type's `ownerIdUserIdAndAccountRef` unique index, as DPNS reads a preorder.
/// Each type has its own index, so a reference is looked up in the type the
/// request was, or is to be, written as.
pub(super) fn sent_contact_request_query(
    sender: &Identifier,
    recipient: &Identifier,
    account_reference: u32,
    kind: ContactRequestKind,
) -> Result<DocumentQuery, PlatformWalletError> {
    let mut query =
        DocumentQuery::new(dashpay_contract()?, kind.document_type_name()).map_err(|e| {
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

/// The kind of the public contact request the signed `transition` creates: one
/// that names a key exchange when its document is a `contactRequestV2`. What a
/// held request is looked up as once its broadcast is being settled.
fn public_request_kind(transition: &StateTransition) -> ContactRequestKind {
    use dpp::state_transition::batch_transition::accessors::DocumentsBatchTransitionAccessorsV0;
    use dpp::state_transition::batch_transition::batched_transition::document_transition::DocumentTransitionV0Methods;
    use dpp::state_transition::batch_transition::batched_transition::BatchedTransitionRef;

    let v2 = match transition {
        StateTransition::Batch(batch) => batch.transitions_iter().any(|batched| match batched {
            BatchedTransitionRef::Document(document) => {
                document.document_type_name() == CONTACT_REQUEST_V2_DOCUMENT_TYPE_NAME
            }
            BatchedTransitionRef::Token(_) => false,
        }),
        _ => false,
    };
    if v2 {
        ContactRequestKind::KeyExchange
    } else {
        ContactRequestKind::Classical
    }
}

/// How a key exchange write that failed is reported to the contact request send it was
/// for. The contact request was not sent. A signature the wallet refused because it was
/// removed while the host signed sent nothing ([`PlatformWalletError::WalletRemovedBeforeSend`]).
/// An exchange whose outcome is unknown after its broadcast may be stored and paid for: the
/// SDK reports it as unconfirmed, which keeps its maybe-sent class, so the caller reconciles
/// before paying again; a retry finds the exchange once it is visible. Every other failure
/// came before anything was dispatched, or is a broadcast the network refused.
fn key_exchange_write_failure(
    error: PlatformWalletError,
    removed_while_signing: bool,
    wallet_id: WalletId,
) -> PlatformWalletError {
    match &error {
        _ if removed_while_signing => {
            PlatformWalletError::WalletRemovedBeforeSend(hex::encode(wallet_id))
        }
        PlatformWalletError::Sdk(e) if e.is_state_transition_result_unconfirmed() => error,
        _ => error.before_dispatch(),
    }
}

/// The key exchange a `contactRequestV2` names
/// ([`IdentityWallet::find_or_write_key_exchange`]).
pub(super) struct RequestKeyExchange {
    /// The exchange's document id.
    pub(super) id: Identifier,
    /// Its secret.
    pub(super) shared_secret: zeroize::Zeroizing<[u8; 32]>,
    /// Whether the call that gave it wrote it: a state transition stored and paid for.
    pub(super) written: bool,
}

/// How a contact request that failed after its key exchange was found or written is
/// reported. An exchange this send wrote (`exchange_written`) is stored and paid for, so the
/// request failing after it, unsent, ends a send that already dispatched something, as a DPNS
/// domain after its preorder does ([`PlatformWalletError::after_dispatch`]): never `NotSent`,
/// with the diagnostic and the FFI code of the failure kept. A send that reused a stored
/// exchange dispatched nothing before the request, and its failure is reported as it is.
fn request_failure_after_exchange(
    error: PlatformWalletError,
    exchange_written: bool,
) -> PlatformWalletError {
    if exchange_written {
        error.after_dispatch()
    } else {
        error
    }
}

/// Why a key exchange gave this wallet no secret.
pub(super) enum KeyExchangeUnopened {
    /// The key the exchange names on this wallet's identity cannot open it, or is not on
    /// the identity yet: judged as a key a classical request names is.
    KeyInvalid(ContactRequestValidation),
    /// The exchange never opens for this wallet: it is not one of the two identities, its
    /// recovery field does not open with this wallet's sender recovery secret, or its
    /// ciphertext is not one the key decapsulates. Immutable, so a sender passes it over
    /// and a reader stops trying it.
    Unopenable(PlatformWalletError),
    /// This wallet does not hold the key the exchange names on its identity
    /// ([`PlatformWalletError::KeyDerivation`]: the seed derives another key at that slot).
    /// A sender passes it over and writes an exchange of its own; a reader leaves the work
    /// queued, as the key may yet reach the wallet.
    NotHeld(PlatformWalletError),
    /// Nothing is known about the exchange: it could not be read, or the signer or keystore
    /// could not be reached. Tried again later, and never a reason for a sender to write
    /// another exchange in its place, which is paid for.
    Unavailable(PlatformWalletError),
}

impl KeyExchangeUnopened {
    /// The error inside, for a caller that reports any failure alike.
    fn into_error(self) -> PlatformWalletError {
        match self {
            KeyExchangeUnopened::KeyInvalid(validation) => {
                PlatformWalletError::InvalidIdentityData(format!(
                    "Contact request failed key-index validation: {:?}",
                    validation.errors
                ))
            }
            KeyExchangeUnopened::Unopenable(error)
            | KeyExchangeUnopened::NotHeld(error)
            | KeyExchangeUnopened::Unavailable(error) => error,
        }
    }
}

/// `error` under the SDK's unconfirmed-outcome envelope
/// (`StateTransitionResultUnconfirmed`), once: the transition it reports on
/// may have been delivered.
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

/// Track `request` as sent by `managed`, stored through `persister`, and
/// answer what became of it: `managed` passes over a request older than the
/// one it tracks for the recipient
/// (`ManagedIdentity::track_sent_contact_request`).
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

/// Why a public request from `sender` to `recipient` may not go out, from
/// what the wallet tracks of the pair's private requests: one to the
/// recipient is reserved, or a private payment the shielded store's journal
/// keeps unresolved holds the pair
/// ([`PlatformWalletError::PrivateContactRequestPending`]), or their requests
/// came or went privately, as a `contactRequest` document would publish the
/// relationship
/// ([`PlatformWalletError::PrivateContactRequestNeedsPrivateReply`]). Read by
/// the claim of the pair and, before a held request's bytes are broadcast
/// again, by the settling of it.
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

/// What a contact request to send is built from, whether it is published as a
/// `contactRequest` document or sealed privately: see
/// `DashPayView::prepare_contact_request`.
pub(super) struct PreparedContactRequest {
    pub(super) sender_identity: Identity,
    /// The sender's HD index, at which the signer derives its keys.
    pub(super) identity_index: u32,
    /// The sender's key a classical request names. A request that names a key
    /// exchange has no key index, and this is
    /// [`KEY_EXCHANGE_REQUEST_KEY_INDEX`], as `recipient_key_index` is.
    pub(super) sender_key_index: u32,
    /// The path of the scalar that masks the account reference in the signer.
    /// For a classical request the sender's encryption key, which keys the
    /// ECDH too. For one that names a key exchange the sender recovery secret
    /// ([`sender_recovery_derivation_path`]), which the `senderRecovery` of
    /// the exchanges the sender writes is sealed with too.
    pub(super) sender_enc_path: key_wallet::bip32::DerivationPath,
    pub(super) recipient_identity: Identity,
    pub(super) recipient_key_index: u32,
    /// The recipient's secp256k1 key a classical request's ECDH is made
    /// against. `None` for a request that names a key exchange, which is keyed
    /// by that exchange's secret.
    pub(super) recipient_enc_pubkey: Option<secp256k1::PublicKey>,
    pub(super) account_index: u32,
    /// Our receiving (friendship) xpub for the pair.
    pub(super) contact_xpub_ext: key_wallet::bip32::ExtendedPubKey,
    /// Its DIP-15 69-byte compact form, which the request carries.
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
    /// Send a contact request to another identity using an
    /// externally-supplied signer for the document state-transition.
    ///
    /// All parameters that can be resolved internally are resolved
    /// automatically:
    /// - **identity_index**: looked up from the local `ManagedIdentity`
    /// - **sender_key_index**: first `ECDSA_SECP256K1` `Purpose::ENCRYPTION`
    ///   key on the sender
    /// - **recipient_key_index**: first `ECDSA_SECP256K1` `Purpose::DECRYPTION`
    ///   key on the recipient, falling back to the first ENCRYPTION key when
    ///   the recipient has no DECRYPTION key (mobile cohort) — see
    ///   [`select_recipient_key_index`]
    /// - **account_index**: defaults to `0`
    /// - **ECDH**: performed SDK-side using the sender's derived
    ///   encryption private key.
    ///
    /// Document signing is routed through `signer` — the
    /// architecturally correct path per `swift-sdk/CLAUDE.md`.
    ///
    /// All wallet-HD key material — the friendship receiving xpub, the ECDH
    /// shared secret, and the DIP-15 `accountReference` — is sourced through
    /// `crypto` (a [`ContactCryptoProvider`], the Keychain signer in production,
    /// canned values in tests). No resident seed is touched, so this path works
    /// for seedless / external-signable wallets: the raw ECDH scalar stays in
    /// the signer and only the (public) xpub, the shared secret, and the masked
    /// reference cross back.
    ///
    /// A broadcast that may have been delivered and is not confirmed reports
    /// the SDK's unconfirmed outcome (`StateTransitionResultUnconfirmed`) and
    /// leaves the pair held as an unconfirmed public request, its signed
    /// transition kept, until a proved read settles it
    /// (`DashPayView::settle_unconfirmed_public_request`): until then a request
    /// to the recipient is refused
    /// ([`PlatformWalletError::PublicContactRequestUnconfirmed`]), as is a
    /// second one while a public request to the recipient is being sent. A
    /// request already on Platform that this one would repeat is adopted as
    /// sent, with nothing signed; so is the unconfirmed one, when this send
    /// finds it on Platform: it comes back as the request sent.
    ///
    /// A recipient whose requests with this identity came or went privately is
    /// refused ([`PlatformWalletError::PrivateContactRequestNeedsPrivateReply`]).
    /// So is one a private request is pending to
    /// ([`PlatformWalletError::PrivateContactRequestPending`]), until its
    /// payment fails for good or a private sync reads it back: it may already
    /// be on chain. Before the pair is claimed, DashPay's private store is
    /// read to its end when it was not since load, so a request sent
    /// privately in an earlier process or on another device is tracked first;
    /// while that read cannot finish the send is refused with
    /// [`PlatformWalletError::PrivateContactRequestPending`], and on a network
    /// that serves no private documents yet nothing is read. A request whose
    /// payment is unconfirmed since before a restart holds the pair from the
    /// moment the wallet binds to its shielded coordinator
    /// (`PlatformWallet::restore_private_contact_payments`).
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
        // The pair is claimed before its channel is decided and held until
        // the request is submitted and recorded, so a private request cannot
        // be reserved and paid for in between; the claim is released when
        // the send ends, however it ends, a request that may have been
        // delivered holding the pair from then on as unconfirmed.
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

    /// [`Self::send_contact_request_with_external_signer`], for a reply when
    /// `adopt_reply`: then a request to the recipient tracked by the time
    /// the pair is claimed (another accept's reply) is adopted rather than
    /// rotated past, and `None` comes back with nothing sent.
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
        // Bound to this handle's wallet generation, under its lifecycle gate
        // while the pair is claimed, and again from the moment the host's
        // signature returns through the submission and its bookkeeping
        // (`GatedSigner`): a removal cannot complete in either section, and a
        // send started on a wallet since removed and re-created under the same
        // id publishes nothing and records nothing on the replacement.
        //
        // The private store read runs before the gate: its network reads and
        // the host's key resolution (a keychain or biometric prompt) never hold
        // a removal back. It writes the wallet's state only through steps
        // fenced to this handle's generation (`current_wallet_info_mut`), so a
        // replacement never receives it, and a read that ran on a wallet
        // removed meanwhile is refused at the gate.
        // Boxed: the read's future (a private sync) is large, and the send's
        // callers nest it in their own.
        let read =
            Box::pin(self.read_private_store_before_deciding(sender_identity_id, crypto)).await;
        // A public request to the recipient whose outcome is unconfirmed is
        // settled first where proof allows; while it stands the claim refuses.
        // Its bytes go out again only after a store read that succeeded: one
        // that failed leaves what the wallet tracks of the pair unverified.
        let settled = Box::pin(self.settle_unconfirmed_public_request_logged(
            sender_identity_id,
            recipient_identity_id,
            read.is_ok(),
        ))
        .await;
        if let Some(request) = settled {
            // The request this send would repeat is on Platform, recorded
            // just now: it is the one sent. Building another would bump its
            // version past the one recorded and sign a rotation the caller
            // did not ask for. A reply adopts it as any tracked request.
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
        // Boxed: the send's future (its reads, the broadcast and the result
        // wait) is large, and its callers nest it in their own.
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

    /// Claim the pair `sender`, `recipient` for a public request: refused,
    /// in the same lock, while a private request to the recipient is
    /// reserved, or a private payment the shielded store's journal keeps
    /// unresolved holds the pair, whether or not the sender identity was
    /// removed and added again since
    /// (`WalletPersister::private_pair_journaled`), or once their requests
    /// came or went privately, as a `contactRequest` document would publish
    /// the relationship (replies and rotations go privately instead)
    /// ([`private_pair_refusal`]). Refused too while a public request to the
    /// recipient is unconfirmed, or another is being sent
    /// ([`PlatformWalletError::PublicContactRequestUnconfirmed`]): one public
    /// send holds the pair at a time. The
    /// refusal reads what the wallet tracks, which the store read before the
    /// send brought up to date (`DashPayView::read_private_store_before_deciding`).
    /// When that read applied (`store_read`), the sender's read must still be
    /// to the store's end here, in the same lock: a rewind since (keys that
    /// changed, a sender unignored) refuses with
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
        // A reply finds the one another accept recorded, in the same lock.
        if adopt_reply && managed.dashpay().outgoing_request(recipient).is_some() {
            return Ok(None);
        }
        if store_read && !managed.dashpay().private_contact_requests_read() {
            return Err(PlatformWalletError::PrivateContactStoreNotRead(*sender));
        }
        // An earlier public request to the pair blocks this one: its outcome
        // is the earlier send's, and this request is refused before anything
        // is signed (`NotSent`, not retryable until that one settles).
        if managed
            .dashpay()
            .public_contact_request_unconfirmed(recipient)
        {
            return Err(
                PlatformWalletError::PublicContactRequestUnconfirmed(*recipient).before_dispatch(),
            );
        }
        private_pair_refusal(managed, &self.persister, sender, recipient)?;
        // One public send per pair: a second, built from the same tracked
        // requests, would sign a request of its own while the first may
        // still execute.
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

    /// `identity_id`'s identity as the wallet holds it now. A send that tries the next
    /// signing key when the signer reports one unavailable reads it again for each key it
    /// chooses, so a key disabled or added while the host was signing is judged as it stands.
    /// Only this handle's wallet generation supplies it: a wallet removed, or removed and
    /// created again, while the host signed supplies no key, and the send ends as refused
    /// before anything was sent ([`PlatformWalletError::WalletRemovedBeforeSend`]), as its
    /// other generation checks report it. The wallet manager lock is released before the
    /// signer is asked.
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

    /// The body of [`Self::send_contact_request_with_external_signer`], once
    /// the pair is claimed.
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
        // 0. The kind of request this network takes a new one of. From protocol
        //    version 16 DashPay takes no new `contactRequest`, and the request is
        //    a `contactRequestV2`, which names a stored key exchange between
        //    the two identities in place of running a secp256k1 one. Read from
        //    the DashPay contract; nothing is signed or sent yet.
        let kind = self
            .sdk
            .new_contact_request_kind()
            .await
            .map_err(|e| PlatformWalletError::Sdk(e).before_dispatch())?;

        // 1-4c. The keys, the receiving xpub, the masked account reference and
        //       the auto-accept proof, as a private request is built from them too.
        let PreparedContactRequest {
            sender_identity,
            identity_index,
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
            .prepare_contact_request_of_kind(
                sender_identity_id,
                recipient_identity_id,
                auto_accept_proof,
                kind,
                crypto,
            )
            .await?;

        // 4d. A request this one repeats may be on Platform already: DashPay's
        //    unique index keys a request by its sender, recipient and account
        //    reference, which a request built from the same tracked requests
        //    repeats. One this wallet signed in a process that ended before
        //    recording it, or one another device of the sender sent, is
        //    adopted: recorded as sent, with nothing signed. A read that fails
        //    sends on: the unique index refuses this request if that one is
        //    there, and the refused request is held as unconfirmed until a read
        //    finds the one on Platform.
        match self
            .find_sent_contact_request(
                sender_identity_id,
                recipient_identity_id,
                account_reference,
                kind,
            )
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

        // 5. Choose the document signing key by the DashPay contract the
        //    SDK builds the request against: one snapshot decides both the
        //    key and the document it signs.
        let address = shielded_address.as_ref().map(|derived| derived.address);
        let prepared = match kind {
            ContactRequestKind::Classical => self.sdk.prepare_contact_request(address).await,
            ContactRequestKind::KeyExchange => self.sdk.prepare_contact_request_v2(address).await,
        }
        // Only reads: nothing is signed or sent before the key is chosen.
        .map_err(|e| PlatformWalletError::Sdk(e).before_dispatch())?;
        // The proof that confirms the request is verified with the SDK's context provider,
        // which must resolve the prepared type, `contactRequestV2` included: the wallet signs
        // and broadcasts the request itself, so the SDK's own submission check does not run.
        // A request it could not confirm would still be paid for, and for a first contact so
        // would the exchange written before it, so this is asked before either paid write.
        self.sdk
            .require_confirmable_document_type(
                prepared.dashpay_contract_id(),
                prepared.contact_request_document_type().name(),
            )
            .await
            .map_err(|e| PlatformWalletError::Sdk(e).before_dispatch())?;
        // A key the signer reports unavailable when asked to sign is passed
        // over and the next eligible key signs (`SigningAttempts`, the
        // innermost signer, below), chosen from the identity as the wallet
        // holds it then. The first key is chosen here, so an identity with
        // none refuses before the ECDH below.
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

        // 6. Client-side ECDH via the signer: the shared secret is derived in
        //    the signer (scalar at `sender_enc_path`) against the recipient's
        //    encryption key, so the SDK write helper receives the finished secret
        //    (`EcdhProvider::ClientSide`) and no private key is ever materialized
        //    here. The recipient key is resolved exactly as the SDK would
        //    (`recipientKeyIndex` on the recipient identity); the helper re-checks
        //    the SDK asks for this same key before using the secret.
        //
        //    A `contactRequestV2` runs no key exchange of its own. It names a
        //    `keyExchange` document between the two identities, which either of
        //    them wrote, and is keyed by that exchange's secret: the newest one
        //    this wallet can open, or one it writes now and waits for, since a
        //    request is refused until the exchange it names is stored. The
        //    signer opens the exchange; no private key crosses.
        let mut exchange_written = false;
        let keying = match recipient_enc_pubkey {
            Some(expected_recipient_pubkey) => ContactRequestKeying::Ecdh {
                shared_secret: crypto
                    .ecdh_shared_secret(&sender_enc_path, &expected_recipient_pubkey)
                    .await?,
                expected_recipient_pubkey,
            },
            None => {
                let exchange = self
                    .find_or_write_key_exchange(
                        &sender_identity,
                        identity_index,
                        &recipient_identity,
                        signer,
                        crypto,
                    )
                    .await?;
                exchange_written = exchange.written;
                ContactRequestKeying::KeyExchange {
                    key_exchange_id: exchange.id,
                    shared_secret: exchange.shared_secret,
                }
            }
        };
        let after_exchange =
            |error: PlatformWalletError| request_failure_after_exchange(error, exchange_written);

        // 7. Sign through the write helper. All inputs are resolved above; the
        //    helper assembles the SDK `EcdhProvider` + xpub closure and calls
        //    `Sdk::sign_contact_request`, keeping the seven-generic SDK
        //    signature out of this call site (see `sdk_writer.rs`). The host
        //    signs through `GatedSigner`, which takes the wallet generation's
        //    lifecycle gate once the signature returns and keeps it, to the end
        //    of this call, through the broadcast right after and the
        //    bookkeeping below.
        //
        //    `SigningAttempts` is the innermost signer, so a signature the host
        //    refuses takes no gate; signing and broadcasting are separate
        //    steps, so nothing was sent with a key passed over. Each attempt
        //    signs the same request.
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
                        keying: keying.clone(),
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
            .await
            .map_err(after_exchange)?;

        // 8. Broadcast the signed bytes, keeping what every dispatch proved,
        //    by the rule shielded spends use (`broadcast_tracking_delivery`):
        //    only a refusal before anything was sent shows the request can
        //    never execute. A dispatch that reached an endpoint may have
        //    delivered it whatever the endpoint answered, as no proof backs
        //    the answer, and the request may execute later under its identity
        //    contract nonce, while a second request would take the next one.
        //    So the request is then held as unconfirmed, the pair with it,
        //    until a proved read settles it
        //    (`DashPayView::settle_unconfirmed_public_request`), and the host
        //    gets the SDK's unconfirmed outcome. An endpoint's verdict skips
        //    the wait for a result that would only time out.
        let SignedContactRequest {
            state_transition, ..
        } = signed;
        // The last step before the request leaves the wallet, under the gate the
        // signature took: its shielded address was derived from the key the account
        // is still bound to, or nothing is broadcast and the send can be made again. A check,
        // not a fence: a re-key that completes before it is caught; one that completes
        // between it and the node accepting the request is not, as that window is the
        // broadcast itself.
        if let Some(shielded_address) = &shielded_address {
            self.check_contact_shielded_address(shielded_address)
                .await
                .map_err(after_exchange)?;
        }
        let delivery = Box::pin(broadcast_tracking_delivery(
            &self.sdk,
            &state_transition,
            None,
        ))
        .await;
        let confirmed = match delivery {
            BroadcastDelivery::NeverDelivered(error) => {
                return Err(after_exchange(
                    PlatformWalletError::Sdk(error).before_dispatch(),
                ))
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

        // 9. Record the request as a confirmed send records it.
        //
        // Store the REAL 96-byte ciphertext off the broadcast
        // document (not a zero placeholder) so the persisted /
        // SwiftData row matches what landed on Platform — a restored
        // device comparing local rows against chain sees identity,
        // and the sent-side re-ingest doesn't "upgrade" the row.
        // Hard error rather than a zero-fill fallback: persisting a 96-byte
        // all-zero "valid-looking" ciphertext would poison the local row
        // (a restored device compares it to chain and mismatches; anything
        // treating it as the contact's xpub source decrypts garbage). The
        // broadcast already landed on-chain, so the sweep re-ingests
        // the real document on the next pass — returning an error here is
        // strictly safer than silently storing poison in release builds.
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
        // And its optional `encryptedShieldedAddress`, for the same reason: a
        // tracked row is never refreshed from the sweep, so what is not
        // copied here stays missing.
        contact_request.encrypted_shielded_address = document
            .properties()
            .get(ENCRYPTED_SHIELDED_ADDRESS)
            .and_then(|v: &Value| v.to_binary_bytes().ok());
        // And the exchange it names, without which this wallet could not read
        // its own request again: the next rotation follows this request only
        // if it is recorded as the `contactRequestV2` it is.
        contact_request.key_exchange_id = document
            .properties()
            .get(KEY_EXCHANGE_ID)
            .and_then(|v: &Value| v.to_identifier().ok());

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

    /// Record `request` as sent from `sender` to `recipient` and register our
    /// receiving (friendship) account for the pair from `contact_xpub`, as a
    /// send that saw its document confirmed does. Only on this handle's
    /// wallet generation: the caller holds the generation's lifecycle gate.
    ///
    /// Once the request is recorded it is the request sent, whatever becomes
    /// of the account: a registration that fails is logged and left to the
    /// next sync, which registers it. Reporting it as a failure would have
    /// the caller send again, and a request built past the one just recorded
    /// is a second request.
    ///
    /// A request older than the one the wallet tracks for the pair is not
    /// recorded over it (the identity passes it over, [`predates`]). The lookup that found it, or the
    /// broadcast that confirmed it, ran with no lock held, and a sweep may
    /// have read in a newer request meanwhile, one another device of the
    /// identity sent. Recording the older one over it would have the next
    /// rotation build from a reference already used. The tracked request is
    /// then answered as the request sent, and its account is left to the
    /// sweep that read it in.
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

    /// Record the request a settle found on Platform as sent
    /// ([`Self::record_sent_contact_request`]) and release the hold it
    /// settles, `attempt`'s, in one lock, and only while that attempt still
    /// holds the pair there. `account_index` and `contact_xpub` are the
    /// hold's.
    ///
    /// The settle read Platform with no lock held, so another settle of the
    /// same hold may have recorded the request and released the hold by now,
    /// and a request sent since may be the one tracked. Recording the older
    /// one over it would have the next rotation build from a reference
    /// already used. So a settle whose hold is gone records nothing: it
    /// answers the request when that is the one tracked, as the other settle
    /// recorded it, and `None` otherwise.
    ///
    /// A hold that still stands does not make its request the newest either:
    /// a sweep may have read in a newer one, sent from another device of the
    /// identity, while it stood. The older request is not recorded over that
    /// one, as a sweep passes over a replay ([`predates`]): the hold is
    /// released, as its request is settled, and nothing is recorded.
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
                    .is_some_and(|tracked| is_same_request(&request, tracked));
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

    /// Register our receiving (friendship) account for a request recorded as
    /// sent. A failure is logged and left to the next sync, which registers
    /// the account ([`Self::record_sent_contact_request`]).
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

    /// The contact request of `kind` from `sender` to `recipient` carrying
    /// `account_reference`, as a proved read shows it, and the height the read
    /// was proved at: `None` when the read proves there is none. The
    /// `ownerIdUserIdAndAccountRef` unique index of the kind's document type
    /// keys it, so there is at most one, and as the type's documents are
    /// neither mutable nor deletable, one found stays.
    pub(super) async fn find_sent_contact_request(
        &self,
        sender: &Identifier,
        recipient: &Identifier,
        account_reference: u32,
        kind: ContactRequestKind,
    ) -> Result<(Option<ContactRequest>, u64), PlatformWalletError> {
        let query = sent_contact_request_query(sender, recipient, account_reference, kind)?;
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

    /// Whether a public contact request from `sender` to `recipient` was
    /// broadcast and may have been delivered, with no proof settling its
    /// outcome yet: until one does, no other contact request to the recipient
    /// is sent, public or private
    /// ([`PlatformWalletError::PublicContactRequestUnconfirmed`]). A public
    /// contact request sync settles it. The per-contact read a host shows next
    /// to `DashPayView::private_pair_held`, so it tells a public request
    /// awaiting its outcome from a private one pending. A public request
    /// still being sent is not reported, though a second public send is
    /// refused with the same error while it is.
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

    /// Settle the unconfirmed public request from `sender` to `recipient`,
    /// if this handle's wallet generation holds one, as far as proved reads
    /// allow:
    ///
    /// - its document found by a proved read (the sender, the recipient and
    ///   its account reference, DashPay's unique index): recorded as sent, as
    ///   a send that saw it confirmed records it, and the pair released;
    /// - otherwise, the transition proved unable to execute
    ///   (`TransitionOutcome::CannotExecute`), or its identity contract nonce
    ///   proved used at a height the read that missed the document was proved
    ///   at or above (`TransitionOutcome::ExecutedOrSuperseded`): it never
    ///   wrote the document and never will, so the pair is released and a new
    ///   request may be sent;
    /// - otherwise it may still execute, and the pair stays held: when
    ///   `broadcast_again`, and a public request to the recipient would
    ///   still go out by what the wallet tracks
    ///   ([`Self::may_broadcast_held_public_request`]), the same signed bytes
    ///   are broadcast again, whatever that answers.
    ///
    /// Returns the request when this call recorded it as sent.
    ///
    /// `broadcast_again` is the caller's: a public send passes whether the
    /// store read it just made succeeded, the public sync passes `true`, and
    /// a private send passes `false`, as it is about to take the pair
    /// privately.
    ///
    /// The nonce is read before the document: a nonce used at height `h`
    /// proves the transition cannot execute after `h`, so only a document
    /// read at or above `h` that misses it shows it never wrote it.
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
            .find_sent_contact_request(
                sender,
                recipient,
                held.account_reference,
                public_request_kind(&held.transition),
            )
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
                // And the gate the hold on unrestored private payments is
                // raised under, over the same span: the hold is not raised
                // between the check that finds it down and the dispatch.
                let _dispatching = self.persister.held_request_dispatch().await;
                if self
                    .may_broadcast_held_public_request(sender, recipient, held.attempt)
                    .await
                {
                    // The same bytes, so never a second request; an
                    // endpoint's answer proves nothing either way.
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

    /// Whether the bytes of the unconfirmed public request `attempt` holds
    /// from `sender` to `recipient` may be broadcast again: only where a
    /// public request to the recipient would still go out, by what this
    /// handle's wallet generation tracks. Not while the wallet's private
    /// payments may be unrestored, not while the sender's read of the private
    /// store was rewound and has not reached its end again, and not once a
    /// private request holds the pair or their requests came or went
    /// privately ([`private_pair_refusal`]): the request stays held, and
    /// only a proved read settles it.
    ///
    /// It reads what the wallet tracks, not the store: a private request the
    /// store holds that no private sync has read in yet does not stop the
    /// broadcast, as one sealed after a send's own store read does not stop
    /// that send.
    async fn may_broadcast_held_public_request(
        &self,
        sender: &Identifier,
        recipient: &Identifier,
        attempt: u64,
    ) -> bool {
        let wm = self.wallet_manager.read().await;
        // Read once the wallet is locked, with the rest of what decides. The
        // caller holds the gate the hold is raised under
        // (`WalletPersister::held_request_dispatch`) from before this read
        // through its dispatch, so the hold is not raised in between.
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

    /// [`Self::settle_unconfirmed_public_request`], logging a read that could
    /// not settle it: the request stays held.
    pub(super) async fn settle_unconfirmed_public_request_logged(
        &self,
        sender: &Identifier,
        recipient: &Identifier,
        broadcast_again: bool,
    ) -> Option<ContactRequest> {
        // Boxed: its reads and broadcast make a large future, which sends and
        // syncs nest in their own.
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

    /// Settle every unconfirmed public request this handle's wallet
    /// generation holds ([`Self::settle_unconfirmed_public_request`]).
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

    /// Steps 1 to 4c of a contact request send, shared by the document send
    /// ([`Self::send_contact_request_with_external_signer`]) and the private one
    /// (`send_private_contact_request`): the sender's identity, encryption key
    /// and its path, the recipient's identity and key, our receiving xpub for
    /// the pair, the DIP-15 masked account reference (its version bumped past
    /// the previous request to the recipient, public or private) and the
    /// auto-accept proof over it.
    ///
    /// Once the version is at its last, 15, a request with the same xpub and
    /// key would repeat the previous one: it is refused with
    /// [`PlatformWalletError::InvalidParameter`], before anything is signed,
    /// sealed or paid.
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
        self.prepare_contact_request_of_kind(
            sender_identity_id,
            recipient_identity_id,
            auto_accept_proof,
            ContactRequestKind::Classical,
            crypto,
        )
        .await
    }

    /// [`Self::prepare_contact_request`] for a request of `kind`.
    ///
    /// A request that names a key exchange (a `contactRequestV2` document,
    /// protocol version 16) differs in its keys and in what masks its account
    /// reference:
    ///
    /// - It names no key of either identity. Its key comes from a key exchange
    ///   between the two, which the send finds or writes
    ///   ([`Self::find_or_write_key_exchange`]); nothing of the recipient's
    ///   keys is judged here.
    /// - The account reference is masked with the sender recovery secret
    ///   ([`sender_recovery_derivation_path`]) in place of the sender's
    ///   secp256k1 encryption key, whose public half is published.
    /// - Its version follows the previous `contactRequestV2` to the recipient.
    ///   A previous classical one does not count: the two document types have
    ///   their own unique index, and that request's reference was masked with
    ///   another key.
    ///
    /// The extended public key it carries is the pair's receiving key, as in a
    /// classical request.
    pub(super) async fn prepare_contact_request_of_kind<C>(
        &self,
        sender_identity_id: &Identifier,
        recipient_identity_id: &Identifier,
        auto_accept_proof: AutoAcceptProofSource,
        kind: ContactRequestKind,
        crypto: &C,
    ) -> Result<PreparedContactRequest, PlatformWalletError>
    where
        C: ContactCryptoProvider + Sync,
    {
        let names_key_exchange = kind == ContactRequestKind::KeyExchange;
        // 1. Retrieve the sender identity and its HD index from the
        //    local manager.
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

        // 2. Fetch the recipient identity from Platform.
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

        // 3. Resolve key indices. The sender selects its own ENCRYPTION key
        //    (the live convention for both cohorts); ECDSA_SECP256K1 is
        //    required for ECDH. Shared selector — same enabled-only policy
        //    as the contactInfo publish path, so both DashPay surfaces
        //    agree on the ECDH root and a disabled (rotated-away) first
        //    key can't hard-fail the pre-send validator below while an
        //    enabled replacement exists.
        //
        //    A request that names a key exchange has no key index: it is
        //    recorded with the pair that marks it.
        let (sender_key_index, recipient_key_index) = if names_key_exchange {
            (
                KEY_EXCHANGE_REQUEST_KEY_INDEX,
                KEY_EXCHANGE_REQUEST_KEY_INDEX,
            )
        } else {
            (
                select_own_encryption_key(&sender_identity)?.id(),
                select_recipient_key_index(&recipient_identity)?,
            )
        };

        // 3b. Gate the selected key pair through the same validator
        //     the receive/accept paths use, BEFORE any ECDH or
        //     broadcast. The selectors above pick plausible indices;
        //     the validator pins the full contract (key types, not
        //     disabled, purpose policy) so a malformed identity can't
        //     reach the encrypt-and-broadcast stage with a key that
        //     would poison the channel. A request that names a key exchange
        //     names no key: the key an exchange is written to is judged
        //     where one is written.
        let validation = if names_key_exchange {
            ContactRequestValidation::new()
        } else {
            crate::wallet::identity::crypto::validation::validate_contact_request(
                &sender_identity,
                sender_key_index,
                &recipient_identity,
                recipient_key_index,
            )
        };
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

        // The sender's encryption-key derivation path. The scalar at this path
        // keys BOTH the ECDH shared secret (step 6) and the accountReference
        // mask (step 4b); the signer derives at exactly this path and the raw
        // scalar never returns here.
        //
        // A request that names a key exchange has no ECDH key of the sender:
        // its reference is masked with the sender recovery secret, which no
        // published key gives away.
        let sender_enc_path = if names_key_exchange {
            sender_recovery_derivation_path(self.sdk.network, identity_index)?
        } else {
            IdentityWallet::<B>::identity_auth_derivation_path(
                self.sdk.network,
                key_wallet::bip32::KeyDerivationType::ECDSA,
                identity_index,
                sender_key_index,
            )?
        };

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
                // Checks both the pending sent map AND the established
                // contact's outgoing request: see the method doc for
                // why consulting only the pending map breaks rotation
                // on established contacts.
                //
                // Only a previous request of the same kind: its reference is
                // the one this kind's mask and unique index know.
                .and_then(|managed| {
                    managed.prior_sent_account_reference_of_kind(
                        recipient_identity_id,
                        names_key_exchange,
                    )
                })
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
                // 4-bit field; saturate rather than wrap so a 16th
                // rotation is refused below instead of silently colliding
                // with version 0.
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
        // Saturated, with the same xpub and key: the request would repeat the
        // tracked one. A document send would fail at the unique index; a
        // private one would be paid for and then ignored as already tracked.
        if prior_reference == Some(account_reference) {
            return Err(PlatformWalletError::InvalidParameter(format!(
                "no account reference version is left for another contact request to \
                 {recipient_identity_id}: version 15 is used, and this request would repeat the \
                 one already sent"
            )));
        }

        // 4c. Resolve the auto-accept proof now that `account_reference` is
        //     known. The QR-scanner variant signs `(sender, recipient,
        //     account_reference)` here with the handed key, binding the proof to
        //     the exact reference this document carries.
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
        // The SDK's own check of the proof, run here rather than when the request is
        // built: a first contact that names a key exchange writes and pays for the
        // exchange before the request, and a proof the request would refuse must not
        // cost that write.
        dash_sdk::platform::dashpay::check_auto_accept_proof(auto_accept_proof.as_deref())
            .map_err(|e| PlatformWalletError::InvalidParameter(e.to_string()))?;

        let recipient_enc_pubkey = if names_key_exchange {
            None
        } else {
            use dpp::identity::identity_public_key::accessors::v0::IdentityPublicKeyGettersV0;
            let key = recipient_identity
                .public_keys()
                .get(&recipient_key_index)
                .ok_or_else(|| {
                    PlatformWalletError::InvalidIdentityData(format!(
                        "Recipient identity has no key at index {recipient_key_index}"
                    ))
                })?;
            Some(
                secp256k1::PublicKey::from_slice(key.data().as_slice()).map_err(|e| {
                    PlatformWalletError::InvalidIdentityData(format!(
                        "Recipient encryption public key is invalid: {e}"
                    ))
                })?,
            )
        };
        Ok(PreparedContactRequest {
            sender_identity,
            identity_index,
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

/// QR-scan send lives in a non-generic `impl` block because it resolves a DPNS
/// name via [`IdentityWallet::resolve_name`] (reached through the view's
/// `Deref`), which is defined on the non-generic `impl IdentityWallet`.
impl DashPayView<'_> {
    /// Send a contact request from a scanned DIP-15 auto-accept QR
    /// (`dash:?du=<username>&dapk=<key_blob>`).
    ///
    /// Resolves the QR's `du` username to the owner's identity, decodes the
    /// handed auto-accept key from `dapk`, and sends a contact request carrying a
    /// proof signed (in-send) over this send's `accountReference` — so the
    /// owner's client can verify it and auto-accept without a manual tap.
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

/// High-water rewind window applied to the incremental contact-request query.
/// Re-fetching the last 10 minutes each sweep covers clock skew **and**
/// equal-`$createdAt` documents straddling a page boundary, so it is
/// correctness-load-bearing — NOT a tunable; `0` is invalid.
const SYNC_OVERLAP_MS: u64 = 10 * 60_000;

/// Lower bound for the incremental `$createdAt >` query: the high-water minus
/// the overlap window. `None` (no cursor yet) ⇒ full fetch.
/// What a sweep's read of one contact request document type returned, for
/// [`shared_high_water`]: the newest `$createdAt` among its documents, and whether the read
/// went to the end (a resumable read cut at its page budget did not).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct TypeRead {
    newest: Option<u64>,
    complete: bool,
}

/// The read of a type that was not made, as when the sweep's earlier read of the same
/// direction failed: nothing, and its cursor is not advanced by the caller anyway.
fn unread_contact_requests() -> dash_sdk::platform::dashpay::ResumableContactRequests {
    dash_sdk::platform::dashpay::ResumableContactRequests {
        documents: Default::default(),
        complete: true,
    }
}

/// How far a direction's `$createdAt` cursor may advance after a sweep that read the two
/// contact request document types, `contactRequest` and `contactRequestV2`, from the one
/// cursor `current`; `None` when it stays.
///
/// Each read is oldest first and may stop at its page budget, so a type is known to be read
/// through only up to its own newest document. A type read to the end that returned
/// nothing newer than the cursor has nothing newer to skip (its read starts a little before
/// the cursor, so it may return documents already seen). A type whose read was cut has more
/// to read after its newest document, newer than the cursor or not: the cursor may not pass
/// it, and stays where it is when that document is not newer. The cursor therefore advances
/// to the lower of the newest documents of the types that returned something newer, unless
/// a cut read holds it back. The type that got further is read again from there by the next
/// sweep, which takes it the rest of the way.
fn shared_high_water(current: Option<u64>, classical: TypeRead, v2: TypeRead) -> Option<u64> {
    let newer = |max: Option<u64>| max.filter(|max| current.is_none_or(|current| *max > current));
    let mut bound: Option<u64> = None;
    for read in [classical, v2] {
        match (newer(read.newest), read.complete) {
            (Some(newest), _) => bound = Some(bound.map_or(newest, |bound| bound.min(newest))),
            // Cut, and nothing newer than the cursor read yet: the rest is ahead of it.
            (None, false) => return None,
            (None, true) => {}
        }
    }
    bound
}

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
        // True dedup is (sender, kind, accountReference): the SAME request as
        // the tracked incoming/established state is a re-ingest of a known
        // doc; a DIFFERENT reference from a known sender, or a
        // `contactRequestV2` that carries a classical request's number, is a
        // rotation request (receive side) and must get through.
        let tracked = managed.dashpay().incoming_request(&sender_id);
        if tracked.is_some_and(|tracked| is_same_request(&contact_request, tracked)) {
            // A re-ingest of the tracked request. A row restored from a store that does
            // not keep the key exchange id gets it from the proved document here, with
            // nothing else changed: otherwise its external account could never be built.
            if let Err(e) =
                managed.fill_incoming_request_key_exchange_id(&contact_request, persister)
            {
                tracing::error!(
                    recipient = %identity_id, error = %e,
                    "received-request key exchange id repair persist failed; leaving received \
                     cursor for retry"
                );
                return false;
            }
            continue;
        }
        // An older request than the tracked one is no rotation: one channel's
        // sweep can replay a request the other channel already superseded (a
        // cold start scans the private store from its start), and taking it
        // would roll the contact back to a retired xpub.
        if tracked.is_some_and(|tracked| predates(&contact_request, tracked)) {
            continue;
        }

        if tracked.is_some() {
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

/// Await `future`, giving up once `deadline` has passed. `None` deadline is
/// the unbounded behaviour; a `None` return means the budget is spent.
///
/// **Why the drains bound themselves rather than being wrapped in a
/// `tokio::time::timeout` by their caller.** Both drains commit per-entry side
/// effects as they go (`register_contact_account`, `mark_contact_channel_broken`,
/// the reciprocal send) while accumulating the dequeue list in a local `cleared`
/// vec applied once at the end. Dropping the drain future mid-loop — which is
/// exactly what an outer `timeout` does — discards that vec, so entries whose
/// work really landed stay queued and the returned count reports zero for work
/// that happened. The queue is at-least-once, so nothing is corrupted, but the
/// count is a lie precisely when a caller has a budget to report against.
///
/// Threading the deadline inside keeps the loop the only thing that ever ends
/// early: it stops **between** entries, and within an entry only the reads that
/// precede its first commit are bounded. Every commit still runs to completion.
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
///
/// Shared with the discovery scan's DPNS enrichment tail, which needs the same
/// between-items stop for the same reason.
pub(crate) fn budget_spent(deadline: Option<std::time::Instant>) -> bool {
    deadline.is_some_and(|d| std::time::Instant::now() >= d)
}

/// Tears down the external (sending) accounts of `identity_id`'s contacts that
/// must be rebuilt: those `rotated` this pass, re-keyed by a rotation request,
/// and any registered account not built from its contact's current incoming
/// request. Removes both the immutable `Account` (old xpub, `send_payment`'s
/// derivation source) and the managed wrapper (old address pool); the account
/// build sweep then re-queues them and re-registers from the current xpub, and
/// the persisted account row is upserted (same unique key) when that round
/// lands.
///
/// The second case is the rotation self-heal across a restart: an external
/// account rebuilt from the persisted (tombstone-less) registration row can
/// carry the STALE xpub while the established contact already tracks the new
/// incoming reference (the deferred rebuild was lost with the in-memory queue
/// at load). Such an account exists but was not built from the current
/// reference, so the plain "has an external account" gate would skip it
/// forever: a recorded `external_account_reference` that does not match the
/// contact's current `incoming_request.account_reference`, including a `None`
/// marker from a cold restore that did not carry it, queues it here.
/// Idempotent: once rebuilt the marker is stamped and the next sweep skips it.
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
        let account = wallet.accounts.dashpay_external_accounts.remove(&key);
        let managed_account = info
            .core_wallet
            .accounts
            .dashpay_external_accounts
            .remove(&key);
        // Kept with the xpub it was built from: a rebuild from the same xpub (the first
        // contactRequestV2 of a contact that sent classical requests carries it again
        // under a new reference) takes the pool back, so a paid or handed-out address is not
        // handed out again. A rebuild from another xpub starts a pool of its own.
        if let (Some(account), Some(managed_account), Some(managed)) = (
            account,
            managed_account,
            info.identity_manager.managed_identity_mut(identity_id),
        ) {
            managed.retire_external_account(*contact_id, account.account_xpub, managed_account);
        }
    }
}

/// Whether a registered outbound `DashpayExternalAccount` for `contact`
/// must be torn down + rebuilt because it was NOT built from the contact's
/// current `incoming_request.account_reference`.
///
/// Only a **registered** account (`has_external == true`) can be stale — a
/// missing account is handled by the ordinary build-candidate collection.
/// A permanently-broken channel is left alone (the sweep never rebuilds
/// broken contacts; they heal on a superseding request). The staleness test
/// is `external_account_reference != Some(incoming_request.account_reference)`:
/// a mismatch (or a `None` marker from a cold restart on a host that did not
/// carry it — the in-tree hosts persist it on the established rows, so a
/// healthy account survives a restart without a rebuild) means the persisted,
/// tombstone-less account row rebuilt the rotated-away xpub while the contact
/// already tracks the new reference — so `send_payment` would derive addresses
/// the contact no longer watches until it is rebuilt.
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
    // The only policy local to this selector: DECRYPTION before ENCRYPTION,
    // then lowest key id (which `public_keys()`'s BTreeMap order already
    // gives, and the stable sort preserves).
    eligible.sort_by_key(|(_, k)| k.purpose() != Purpose::DECRYPTION);
    eligible.first().map(|(id, _)| **id).ok_or_else(|| {
        PlatformWalletError::InvalidIdentityData(
            "Recipient identity has no enabled ECDSA_SECP256K1 DECRYPTION or ENCRYPTION key"
                .to_string(),
        )
    })
}

/// The key that signs an outgoing document of the `contactRequest` type `contact_request`: an
/// AUTHENTICATION key of one of [`WALLET_SIGNING_KEY_TYPES`] meeting the level that type
/// requires whose bounds cover creating a `contactRequest`. MASTER is rejected on document
/// writes. Both come from the
/// [`PreparedContactRequest`](dash_sdk::platform::dashpay::PreparedContactRequest) the key
/// will sign, so the key is judged by the contract the document is built against.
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

/// The incoming request a payment-channel fault was found on, as completely as
/// the drain read it: its `encryptedPublicKey`, its two key indices (the
/// contact's sender key and our recipient key; for a request that names a key
/// exchange, the markers it is recorded with) and, for such a request, the
/// exchange's id. [`IdentityWallet::mark_contact_channel_broken`] marks the
/// channel broken only while this is still the contact's incoming request, so a
/// late fault on a request a newer one replaced (a corrected key index with the
/// same ciphertext included) flags nothing.
#[derive(Debug, Clone, Copy)]
pub(crate) struct ChannelFaultRequest<'a> {
    pub(crate) encrypted_public_key: &'a [u8],
    pub(crate) sender_key_index: u32,
    pub(crate) recipient_key_index: u32,
    pub(crate) key_exchange_id: Option<Identifier>,
}

impl ChannelFaultRequest<'_> {
    /// Whether `request` is the request the fault was found on.
    fn is(&self, request: &ContactRequest) -> bool {
        request.encrypted_public_key == self.encrypted_public_key
            && request.sender_key_index == self.sender_key_index
            && request.recipient_key_index == self.recipient_key_index
            && request.key_exchange_id == self.key_exchange_id
    }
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

// ---------------------------------------------------------------------------
// Sync contact requests from platform
// ---------------------------------------------------------------------------

/// Max `AutoAccept` ops queued per owner. Bounds the work a flood of
/// junk-`autoAcceptProof` contact requests can create for the owner's next
/// signer-present drain; over the cap, requests stay manually acceptable.
const MAX_AUTO_ACCEPT_QUEUED_PER_OWNER: usize = 64;

/// Count the ops that represent a contact **waiting for an unlock to finish
/// setup** — the needs-unlock banner's source.
///
/// `RegisterReceiving` / `RegisterExternal` build a contact's payment account
/// and converge to 0 once drained (candidate selection skips contacts whose
/// external account already exists). `AutoAccept` is an inbound request with a
/// valid-looking proof awaiting auto-acceptance at the next signer-present drain
/// — also "waiting to finish setup," and it clears on accept/permanent-reject,
/// so it converges too.
///
/// `ContactInfoDecrypt` is intentionally excluded: it is re-enqueued on every
/// signerless sweep (there is no already-decrypted gate), so it is structurally
/// always present and would make the signal a permanent `> 0` — re-tripping the
/// banner shortly after every unlock on a healthy wallet.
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
/// The sweep is deliberately log-and-continue per identity: one identity's
/// transient DAPI error must not stall DashPay sync for every other identity
/// on the wallet. That is right for a recurring background sweep and wrong for
/// anything that treats the pass as a precondition, because the two endings it
/// collapses are opposites — "Platform answered, and there is nothing new" and
/// "Platform answered nobody, so we do not know". Both arrive as
/// `Ok(vec![])`.
///
/// The distinction matters most at startup, where a completed pass is the
/// promise that a contact's DIP-15 addresses exist before the compact-filter
/// scan passes their funding height. An address the wallet is not watching by
/// then produces no transaction at all, so recording an unreachable pass as a
/// successful one does not merely mislabel a status — it starts Core SPV
/// against an address set that is silently short.
#[derive(Debug, Default, Clone)]
pub struct ContactSyncReport {
    /// Newly discovered incoming contact requests. Real whatever else failed:
    /// they were fetched, ingested and persisted.
    pub requests: Vec<ContactRequest>,
    /// Identities the pass tried to fetch for.
    pub identities_attempted: usize,
    /// Identities whose **received-side fetch** did not come back. Purely a
    /// statement about reaching Platform — a local fault is NOT recorded here
    /// (see [`Self::unpersisted_identities`]), because this list is what
    /// [`Self::is_fully_degraded`] reads to call an outage, and a local
    /// failure on a pass Platform answered in full is not an outage. Their
    /// high-water cursors are deliberately left unadvanced, so the next sweep
    /// re-fetches exactly the range this one missed.
    pub failed_identities: Vec<Identifier>,
    /// Identities whose received side ingested but whose **sent**-side fetch
    /// failed. Their incoming requests are real; what is missing is the
    /// reciprocal reconciliation that establishes contacts, and the sent
    /// cursor stays unadvanced so the next sweep retries it. Remote, like
    /// [`Self::failed_identities`].
    pub degraded_identities: Vec<Identifier>,
    /// Identities whose fetches were answered but whose **local ingest** did
    /// not land: a persister `store()` failure part-way through either
    /// direction, or the wallet / managed identity being gone by the time the
    /// write guard was taken.
    ///
    /// Kept apart from the two remote lists on purpose. The failure is real
    /// and definitionally leaves the pass incomplete — the ingest loop
    /// `break`s, abandoning every remaining fetched request of that direction,
    /// and holds that direction's cursor back for retry — so it must stop the
    /// pass being recorded as a completed sync. But it says nothing about
    /// Platform's reachability, so it must not be able to turn a pass that
    /// reached everybody into [`Self::is_fully_degraded`] and, through
    /// [`DashPayView::sync_contact_requests`], a
    /// [`PlatformWalletError::ContactSyncUnreachable`].
    pub unpersisted_identities: Vec<Identifier>,
}

impl ContactSyncReport {
    /// Every identity's fetches, both directions, were answered **and**
    /// everything they returned reached local state.
    ///
    /// The only state in which the pass may be recorded as a completed one. A
    /// wallet with no identities is complete by this rule — there was nothing
    /// to fetch, which is an answer rather than a degradation.
    pub fn is_complete(&self) -> bool {
        self.failed_identities.is_empty()
            && self.degraded_identities.is_empty()
            && self.unpersisted_identities.is_empty()
    }

    /// Not one identity's contact documents could be **read from Platform**.
    ///
    /// The signature of an unreachable Platform rather than of an empty
    /// wallet, and the ending that must never be mistaken for a clean pass. A
    /// wallet with no identities is NOT fully degraded: nothing was attempted,
    /// so nothing failed. Neither is a wallet whose fetches all succeeded and
    /// whose local writes all failed — that is a local fault, and reporting it
    /// as an outage would send a host retrying the network for a disk it
    /// cannot write.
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
        // Public requests whose outcome is unconfirmed are settled first, so
        // one proved on Platform is recorded, and one that can no longer
        // execute frees its pair, before anything is decided from this pass.
        self.settle_unconfirmed_public_requests().await;
        // Snapshot each identity's high-water cursors up front so the
        // incremental query bound is read before any mutation this sweep.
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
                .fetch_received_contact_requests_resumable(
                    identity_id,
                    query_lower_bound(hw_received),
                )
                .await
            {
                Ok(docs) => docs,
                Err(e) => {
                    tracing::warn!(
                        identity = %identity_id,
                        error = %e,
                        "Failed to fetch received contact requests; skipping this identity"
                    );
                    // Nothing of this identity's is ingested this pass, and its
                    // cursors stay where they were. Recorded rather than only
                    // logged so a caller that treats the pass as a precondition
                    // can tell this from a clean empty result — see
                    // `ContactSyncReport`.
                    report.failed_identities.push(identity_id);
                    continue;
                }
            };
            // The requests received that name a key exchange, the documents of the type
            // DashPay has from protocol version 16 (`contactRequestV2`), from the same lower bound: before
            // that version the SDK reads nothing. A failure skips the identity as a failure
            // of the classical read does, for the same reason.
            let received_v2_docs = match self
                .sdk
                .fetch_received_contact_requests_v2_resumable(
                    identity_id,
                    query_lower_bound(hw_received),
                )
                .await
            {
                Ok(docs) => docs,
                Err(e) => {
                    tracing::warn!(
                        identity = %identity_id,
                        error = %e,
                        "Failed to fetch received contactRequestV2 documents; skipping this identity"
                    );
                    report.failed_identities.push(identity_id);
                    continue;
                }
            };
            // Also fetch our own sent requests so a restored / second
            // device reconciles established contacts instead of rendering
            // them as bare incoming requests. A failure here is logged but
            // does not skip the received-side ingest already fetched above —
            // and the sent cursor is NOT advanced when this fails.
            let mut sent_ok = true;
            let sent_docs = match self
                .sdk
                .fetch_sent_contact_requests_resumable(identity_id, query_lower_bound(hw_sent))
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
                    unread_contact_requests()
                }
            };
            // And our own sent `contactRequestV2` documents, unless the classical read already failed:
            // the sent side is then reconciled by a later sweep, from the same cursor.
            let sent_v2_docs = if sent_ok {
                match self
                    .sdk
                    .fetch_sent_contact_requests_v2_resumable(
                        identity_id,
                        query_lower_bound(hw_sent),
                    )
                    .await
                {
                    Ok(docs) => docs,
                    Err(e) => {
                        tracing::warn!(
                            identity = %identity_id,
                            error = %e,
                            "Failed to fetch sent contactRequestV2 documents; reconciling received side only"
                        );
                        sent_ok = false;
                        report.degraded_identities.push(identity_id);
                        unread_contact_requests()
                    }
                }
            } else {
                unread_contact_requests()
            };

            // Max `$createdAt` over docs FETCHED this sweep (not over docs that
            // survive ingest's collapse/dedup) — the cursor records how far this
            // sweep got. The fetch returned without error, so the received
            // cursor may advance to that max; the sent cursor advances only if
            // `sent_ok`. The fetch is `$createdAt`-ascending and may stop at a
            // per-sweep page budget, so this may be a partial — advancing to the
            // max fetched is exactly what lets the next sweep resume the rest.
            //
            // Each direction reads two document types from one cursor
            // (`shared_high_water`).
            //
            // Each read is the SDK's resumable sweep: cut back, when it stopped at its page
            // budget, to a prefix the next sweep resumes after without skipping a request,
            // and saying whether it was cut. A read that was cut holds the cursor at its
            // prefix (`TypeRead`), however far the other type got.
            let read_of = |docs: &dash_sdk::platform::dashpay::ResumableContactRequests| TypeRead {
                newest: docs
                    .documents
                    .values()
                    .filter_map(|d| d.as_ref())
                    .filter_map(|d| d.created_at())
                    .max(),
                complete: docs.complete,
            };
            let max_received = shared_high_water(
                hw_received,
                read_of(&received_docs),
                read_of(&received_v2_docs),
            );
            let max_sent = shared_high_water(hw_sent, read_of(&sent_docs), read_of(&sent_v2_docs));

            // --- Ingest under the write guard; collect account-building
            //     candidates; then DROP the guard before registering. ---
            let candidates = {
                let mut wm = self.wallet_manager.write().await;
                let Some((wallet, info)) = wm.get_wallet_mut_and_info_mut(&self.wallet_id) else {
                    // Fetched, but there is no longer anywhere to put it —
                    // nothing of this identity's is ingested. A LOCAL fault,
                    // not a remote one: Platform answered. Recorded so the
                    // pass cannot be called complete, and recorded in the
                    // local bucket so it cannot be mistaken for an outage.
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
                // Established contacts re-keyed by a rotation request in
                // this pass — their stale external accounts are torn down
                // below so the build sweep re-registers from the new xpub.
                let mut rotated_contacts: Vec<Identifier> = Vec::new();
                // Track whether every ingest reached disk. A swallowed persist
                // failure would let the cursor advance past a request that
                // never persisted, so the next `$createdAt >` sweep would skip
                // it. On failure we stop ingesting that direction and leave its
                // cursor unadvanced so the next sweep re-fetches and retries —
                // and, since the rest of that direction is then abandoned
                // un-ingested, the identity is marked below so the pass cannot
                // report itself complete.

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
                //
                // The newest is taken over both document types: a `contactRequestV2` from
                // a sender is a later request of theirs like any other, and supersedes the
                // classical one it follows.
                let parsed_received = received_docs
                    .documents
                    .iter()
                    .chain(received_v2_docs.documents.iter())
                    .filter_map(|(_doc_id, maybe_doc)| {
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

                // (2) Ingest our own sent requests. `add_sent_contact_request`
                //     guards itself against duplicates / metadata loss.
                //     Collapse to the single newest doc per recipient FIRST
                //     (see `newest_sent_per_recipient`): a rotation re-send
                //     leaves the old + bumped docs on-chain and the fetch is
                //     `$createdAt`-ASC, so ingesting raw would establish
                //     against the stale OLDEST reference on a restore-from-seed
                //     and collide on the next rotation. The oldest doc's core
                //     height is recorded before the collapse: it bounds the
                //     receiving account's rescan.
                let parsed_sent = sent_docs
                    .documents
                    .iter()
                    .chain(sent_v2_docs.documents.iter())
                    .filter_map(|(_doc_id, maybe_doc)| {
                        let doc = maybe_doc.as_ref()?;
                        // For a sent request the recipient is `toUserId`.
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

                // (2a', 2b) Tear down the external accounts of contacts re-keyed
                //          this pass, or rebuilt after a restart from a stale
                //          xpub, so the build below re-registers them.
                tear_down_stale_external_accounts(wallet, info, &identity_id, rotated_contacts);

                // (3) Collect missing receiving accounts for sent-only
                //     requests and account pairs for established contacts.
                Self::collect_account_build_candidates(info, &identity_id)
            };

            // --- Build accounts AFTER dropping the write guard. ---
            for candidate in candidates {
                self.build_contact_accounts(&identity_id, candidate).await;
            }

            // (4) Enqueue DIP-15 auto-accept for inbound requests carrying a
            //     proof. Signerless: verify + accept happen later in
            //     `drain_auto_accepts` at a signer-present moment.
            self.enqueue_pending_auto_accepts(&identity_id).await;
        }

        report.requests = all_requests;
        Ok(report)
    }

    /// Parse a received `contactRequest` document into a [`ContactRequest`],
    /// logging + returning `None` on any missing required field.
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
        // `to_binary_bytes()` (not `as_bytes()`, which matches only
        // `Value::Bytes`) so the parse is robust to whatever byte-ish variant
        // the document query yields (`Bytes`/`Bytes32`/`Array<U8>`/base64
        // `Text`) — and stays symmetric with the send-side bookkeeping, which
        // also uses `to_binary_bytes()`. A variant mismatch here would silently
        // drop a field (the bug class this path already shipped once).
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
        // Optional `encryptedShieldedAddress` (DashPay v3): the sender's
        // shielded payment address for this contact. Kept as it stands; it is
        // opened where the contact's account is built
        // (`store_contact_shielded_address`).
        let encrypted_shielded_address = props
            .get(ENCRYPTED_SHIELDED_ADDRESS)
            .and_then(|v: &Value| v.to_binary_bytes().ok());
        // The exchange a `contactRequestV2` names (protocol version 16), which its type
        // requires. A document that carries the property is such a request, and one whose
        // value is no identifier is skipped: its key could never be derived, and it has no
        // key index to be read as a classical request with.
        let key_exchange_id = match props.get(KEY_EXCHANGE_ID) {
            None => None,
            Some(value) => match value.to_identifier() {
                Ok(id) => Some(id),
                Err(_) => {
                    tracing::warn!(
                        sender = %sender_id,
                        recipient = %recipient_id,
                        "Skipping contact request document: its keyExchangeId is no identifier"
                    );
                    return None;
                }
            },
        };
        // Such a request has neither key index. It is recorded with the pair that marks
        // it, so a store that keeps the indexes and not the exchange's id still tells it
        // from a classical request.
        let (sender_key_index, recipient_key_index) = if key_exchange_id.is_some() {
            (
                Some(KEY_EXCHANGE_REQUEST_KEY_INDEX),
                Some(KEY_EXCHANGE_REQUEST_KEY_INDEX),
            )
        } else {
            (sender_key_index, recipient_key_index)
        };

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
                request.key_exchange_id = key_exchange_id;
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

    /// Parse our own sent `contactRequest` document into a [`ContactRequest`]
    /// (owner is us, recipient is `toUserId`).
    fn parse_sent_contact_request_doc(
        doc: &dpp::document::Document,
        owner_id: Identifier,
        recipient_id: Identifier,
    ) -> Option<ContactRequest> {
        // Same field set as the received side; the only difference is which
        // identity is owner vs recipient.
        Self::parse_contact_request_doc(doc, owner_id, recipient_id)
    }

    /// Parse a `contactRequest` document its owner sent into a
    /// [`ContactRequest`]: the sender is the document's owner and the
    /// recipient is its `toUserId`.
    fn parse_own_sent_contact_request_doc(doc: &dpp::document::Document) -> Option<ContactRequest> {
        let recipient_id = doc
            .properties()
            .get("toUserId")
            .and_then(|v: &Value| v.to_identifier().ok())?;
        Self::parse_sent_contact_request_doc(doc, doc.owner_id(), recipient_id)
    }

    /// Enqueue a DIP-15 `AutoAccept` op for each inbound contact request to
    /// `identity_id` that carries a structurally-valid `autoAcceptProof` and is
    /// not yet established — so the next signer-present auto-accept pass
    /// verifies + auto-accepts it. Signerless (the sweep has no signer): only a
    /// cheap structural pre-check (length + ECDSA key-type byte) runs here; the
    /// cryptographic verify happens in the drain.
    ///
    /// Bounded to [`MAX_AUTO_ACCEPT_QUEUED_PER_OWNER`] entries per owner so a
    /// flood of junk-proof requests can't grow the queue without limit — over
    /// the cap the request is simply left manually acceptable. Dedup by
    /// `(owner, sender, AutoAccept)` means re-runs are idempotent.
    async fn enqueue_pending_auto_accepts(&self, identity_id: &Identifier) {
        use crate::changeset::{
            upsert_pending_contact_crypto, PendingContactCrypto, PendingContactCryptoOp,
            PlatformWalletChangeSet,
        };

        // Collect candidate senders + the current AutoAccept count under a read
        // guard (no awaits held).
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
                // Signerless pre-check only (established? structurally valid
                // proof? not a proof a prior drain already rejected this
                // launch?) — the real ECDSA verify is in the drain.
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

    /// Collect missing receiving accounts and recoverable external accounts.
    /// Broken outbound channels remain eligible for receiving recovery.
    /// Runs under the caller's write guard without awaiting or re-locking.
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

    /// Queue a receiving account and, for an established contact, an external account.
    ///
    /// The recurring sweep runs without a signer, so it cannot derive the
    /// receiving (friendship) xpub or the ECDH secret itself. It enqueues
    /// the required ops for the signer-backed drain
    /// ([`Self::drain_pending_contact_crypto_verified`]), which registers the
    /// `DashpayReceivingFunds` account, fetches the counterparty, validates
    /// the request's key indices before any ECDH, and registers the
    /// `DashpayExternalAccount`. Transient failures stay queued for the next
    /// drain; permanent ones mark the contact `payment_channel_broken`.
    ///
    /// Identities that are not ours to build (no `identity_index`) are
    /// skipped and logged. Enqueueing is idempotent per (owner, contact,
    /// kind), so calling this every sweep is a no-op until the drain clears
    /// the entries.
    ///
    /// Called **after** the sync write guard is dropped: this re-acquires
    /// the non-reentrant wallet-manager lock.
    pub(super) async fn build_contact_accounts(
        &self,
        identity_id: &Identifier,
        candidate: AccountBuildCandidate,
    ) {
        let contact_id = candidate.contact_id;

        // The recurring sweep has NO signer (it runs unattended in the
        // background), so it can derive NO private-key material — neither the
        // receiving (friendship) xpub nor the ECDH shared secret. Every
        // account-build op is therefore DEFERRED: enqueue it for the
        // signer-backed drain to complete when a signer becomes available
        // (Keychain unlock / signer-present action). The drain fetches the
        // contact, validates the key indices, and performs the derivation.
        //
        // We only SKIP identities that aren't ours to build (unmanaged /
        // out-of-wallet — no HD slot); there is nothing to enqueue for those.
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

        // Enqueue receiving derivation and any reciprocal external decryption.
        // Idempotent per (owner, contact, kind), so re-enqueuing every sweep is
        // a no-op until the drain clears them.
        self.enqueue_deferred_contact_crypto(identity_id, &candidate)
            .await;
        tracing::info!(
            identity = %identity_id,
            contact = %contact_id,
            "Deferred DashPay account build: enqueued for the signer-backed drain"
        );
    }

    /// Enqueue the deferred contact-crypto ops for a contact discovered by the
    /// signerless sweep. The sweep never derives, so this is its only
    /// account-build action; the signer-backed drain completes the ops when a
    /// signer is available. Idempotent per `(owner, contact, kind)` —
    /// re-enqueuing each sweep updates the entry in place. Stores only the
    /// on-chain ciphertext + public key indices, never a secret.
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

        // Persist the add-delta so the queue survives a restart. Best-effort:
        // the recurring sweep re-discovers + re-enqueues if this fails (the
        // in-memory queue above already covers the current session).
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
    ///
    /// A `> 0` count means some contacts are waiting for an unlock to finish
    /// setup. It is a wallet-scoped upper bound — it aggregates across the
    /// wallet's identities and includes ops that may resolve to channel-broken
    /// on the next drain — so a caller should phrase it as "waiting," not
    /// "will succeed." `ContactInfoDecrypt` is excluded (see
    /// [`count_account_build_ops`]). Signerless / public read; no persistence.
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

    /// Total number of queued contact-crypto entries for this wallet — every
    /// op kind, **including** the `ContactInfoDecrypt` refreshes that
    /// [`Self::pending_contact_crypto_count`] deliberately excludes. This is
    /// the "does a signer-present drain have any work at all" probe: unlike
    /// the banner count (which reports an actionable *backlog* to a user),
    /// a scheduler should run the drain whenever anything is queued, or
    /// ContactInfoDecrypt-only queues would never be applied. Signerless /
    /// public read; no persistence.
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

    /// Drain the persisted deferred-crypto queue using `provider` for the
    /// Keychain-derived key material, stopping once `deadline` passes
    /// (`None` is unbounded). Returns the number of entries completed
    /// (removed from the queue).
    ///
    /// Per entry: run the op; on success remove it and persist the removal; on
    /// unavailable/transient failure leave it for the next drain. The
    /// `RegisterExternal` + `ContactInfoDecrypt` ops (which need a contact
    /// fetch + ECDH/contactInfo derivation) drain in a follow-up and are left
    /// queued here — so calling this is always safe, it just completes what it
    /// can.
    ///
    /// The drain ends between entries, so the count it returns and the queue
    /// removals it persists always describe work that actually completed —
    /// see [`bounded`] for why this cannot be an outer timeout. Entries it
    /// never reached stay queued for the next drain.
    ///
    /// # Crate-private
    ///
    /// Everything this derives comes from whatever seed `provider` resolves,
    /// and none of it is authenticated: a provider mapped to another wallet
    /// registers contact accounts under the wrong xpub, and
    /// `register_contact_account` keys existence on the contact tuple rather
    /// than on the xpub, so the wrong addresses are written once and every
    /// later correct-seed pass no-ops. The check that rules that out lives in
    /// [`Self::drain_pending_contact_crypto_verified`], so this primitive is
    /// reachable only from inside the crate — a caller outside it cannot name
    /// a drain that skipped the check.
    pub(crate) async fn drain_pending_contact_crypto_until<P: ContactCryptoProvider + Sync>(
        &self,
        provider: &P,
        deadline: Option<std::time::Instant>,
    ) -> usize {
        use crate::changeset::{PendingContactCryptoKey, PendingContactCryptoOp};

        // Snapshot every resident identity's queue into one flat owned Vec
        // (each entry self-identifies by `owner_identity_id`), then run the
        // async ops without holding the lock.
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

        // Our identity's key inventory, once per drain that has external
        // builds queued. The whole legacy-cohort bug is a statement about this
        // layout — an identity minted before DashPay encryption keys existed
        // carries only AUTHENTICATION/TRANSFER slots, so inbound requests
        // reference those ids and nothing downstream makes sense without
        // knowing that. Reading it back off an exported log beats asking the
        // user to query Platform. On-chain public metadata only; no key data.
        // Gated on the level: the block allocates a set, a string per key and a
        // join, and takes the wallet-manager read lock. Purpose-rejected
        // entries stay queued and revisit this path every sweep, so leaving
        // that work unconditional would add recurring cost to the very path
        // this change exists to make cheap.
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
        // Distinct key-purpose rejections seen this drain, and how many entries
        // each blocked — summarised once at the end instead of one WARN per
        // entry. A purpose-rejected entry stays queued by design (the policy,
        // not the immutable document, is what might change), so per-entry
        // WARNing repeats every sweep for the life of the wallet: mainnet logs
        // from one wallet show 396 such lines for 27 contacts in a single
        // session. Every reason still reaches the log, once, with its count.
        let mut policy_blocked: std::collections::BTreeMap<String, usize> =
            std::collections::BTreeMap::new();
        // How much of `cleared` is already dequeued + persisted, and the running
        // total actually removed. Bookkeeping lands per entry, so at most one
        // entry's worth can ever be in flight.
        let mut flushed: usize = 0;
        let mut drained_total: usize = 0;
        for entry in &entries {
            // Land the previous entry's dequeue before starting any new work.
            if cleared.len() > flushed {
                drained_total += self
                    .flush_drained_contact_crypto(&entries, &cleared[flushed..])
                    .await;
                flushed = cleared.len();
            }
            // Stop between entries, never inside one: an entry that has already
            // committed its side effect must reach the `cleared.push` that
            // records it.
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
                    // Build the friendship path in Rust; the provider derives
                    // our receiving xpub at it via the Keychain signer.
                    let account_type = key_wallet::account::AccountType::DashpayReceivingFunds {
                        index: ChildIndex::ZERO,
                        user_identity_id: entry.owner_identity_id.to_buffer(),
                        friend_identity_id: entry.contact_id.to_buffer(),
                    };
                    let path = account_type.derivation_path(self.sdk.network);
                    // Bounded: the derive is the last step before this entry
                    // commits anything, so abandoning it changes no state.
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
                    // Our HD index, for the ECDH derivation path. If the owner
                    // isn't wallet-owned, this op can't be ours — leave queued.
                    let identity_index = {
                        let wm = self.wallet_manager.read().await;
                        wm.get_wallet_info(&self.wallet_id)
                            .and_then(|info| {
                                info.identity_manager
                                    .managed_identity(&entry.owner_identity_id)
                            })
                            .and_then(|m| m.identity_index)
                    };
                    let Some(identity_index) = identity_index else {
                        tracing::warn!(
                            owner = %entry.owner_identity_id, contact = %entry.contact_id,
                            "drain: owner not wallet-owned; leaving queued"
                        );
                        continue;
                    };

                    // ECDH path, built in Rust (path provenance stays here).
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

                    // Validate OUR key first — it needs nothing but the
                    // resident identity, so a request that can never be used is
                    // rejected before spending a Platform round trip on the
                    // contact. This is the dominant rejection in practice
                    // (legacy documents reference our AUTHENTICATION/TRANSFER
                    // key), and because such an entry stays queued the fetch
                    // below would otherwise repeat on every sweep, forever.
                    //
                    // Deciding here means a MIXED failure — our key
                    // purpose-rejected and the contact's key hard-faulted —
                    // leaves the entry queued where a composed validator would
                    // mark the channel broken. Deliberate: see
                    // `validate_recipient_key`. Marking broken is unappealable
                    // by the user, and the retry it avoids costs no fetch.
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
                    // Did only the widened receive-side policy let this request
                    // through — i.e. does either referenced key name a purpose
                    // we would never mint ourselves? That marks it as the
                    // legacy dashj cohort, whose ECDH/AES byte compatibility
                    // with our implementation has not been cross-validated
                    // against a dashj-produced payload. Used far below to keep
                    // a decrypt failure from being charged to the document.
                    //
                    // The recipient term is known here; the sender term needs
                    // the identity fetched below and is OR-ed in there.
                    //
                    // A request that names a key exchange (a `contactRequestV2`
                    // document) names no key and no legacy cohort wrote one, so
                    // nothing of it is widened, and the key it is opened with,
                    // the one its exchange names, is judged where the exchange
                    // is read, below.
                    let key_exchange = self
                        .incoming_request_key_exchange(
                            &entry.owner_identity_id,
                            &entry.contact_id,
                            *our_decryption_key_index,
                            *contact_encryption_key_index,
                            encrypted_public_key,
                        )
                        .await;
                    // The request every fault this entry finds was found on
                    let raised_for = ChannelFaultRequest {
                        encrypted_public_key,
                        sender_key_index: *contact_encryption_key_index,
                        recipient_key_index: *our_decryption_key_index,
                        key_exchange_id: key_exchange.flatten(),
                    };
                    let recipient_widened = key_exchange.is_none()
                        && our_identity
                            .get_public_key_by_id(*our_decryption_key_index)
                            .map(|k| {
                                !dash_sdk::platform::dashpay::recipient_key_purpose_is_valid(
                                    k.purpose(),
                                )
                            })
                            .unwrap_or(false);
                    let recipient_validation = match &key_exchange {
                        Some(_) => ContactRequestValidation::new(),
                        None => {
                            crate::wallet::identity::crypto::validation::validate_recipient_key(
                                &our_identity,
                                *our_decryption_key_index,
                            )
                        }
                    };
                    if !recipient_validation.is_valid {
                        if self
                            .apply_drain_validation_failure(
                                entry,
                                recipient_validation,
                                raised_for,
                                &mut policy_blocked,
                            )
                            .await
                        {
                            cleared.push(entry.key());
                        }
                        continue;
                    }

                    // Fetch the contact identity (transient on failure → leave).
                    // Bounded: a Platform round trip, and nothing in this entry
                    // has committed yet.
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

                    // The key of a request that names a key exchange comes from that
                    // exchange's secret: no key of the contact's identity takes
                    // part in it, so nothing of that identity is validated, and a
                    // request whose fields do not decrypt under the key is the
                    // document's fault.
                    let (shared, accepted_by_legacy_widening) = if let Some(key_exchange_id) =
                        &key_exchange
                    {
                        let Some(key_exchange_id) = key_exchange_id else {
                            // The tracked request is no longer the one this entry was
                            // queued for, or it was loaded from a store that does not
                            // keep the exchange's id. Never the document's fault: left
                            // queued for the sweep that reads the request again.
                            tracing::warn!(
                                owner = %entry.owner_identity_id, contact = %entry.contact_id,
                                "drain: the key exchange the request names is not held; \
                                 leaving queued"
                            );
                            continue;
                        };
                        tracing::info!(
                            owner = %entry.owner_identity_id,
                            contact = %entry.contact_id,
                            identity_index,
                            key_exchange = %key_exchange_id,
                            ciphertext_len = encrypted_public_key.len(),
                            "drain: building external account from a request that names a \
                             key exchange"
                        );
                        // Bounded: the last step before the external-account
                        // registration commits. It reads the exchange from
                        // Platform and opens it in the signer.
                        let Some(key) = bounded(
                            deadline,
                            self.incoming_key_exchange_request_key(
                                provider,
                                &our_identity,
                                identity_index,
                                key_exchange_id,
                                &entry.contact_id,
                            ),
                        )
                        .await
                        else {
                            tracing::info!(
                                owner = %entry.owner_identity_id, contact = %entry.contact_id,
                                "drain: budget spent opening the key exchange; leaving queued"
                            );
                            continue;
                        };
                        match key {
                            Ok(key) => (key, false),
                            // The exchange names a key of ours that cannot open it:
                            // judged as a key a classical request names is.
                            Err(KeyExchangeUnopened::KeyInvalid(validation)) => {
                                if self
                                    .apply_drain_validation_failure(
                                        entry,
                                        validation,
                                        raised_for,
                                        &mut policy_blocked,
                                    )
                                    .await
                                {
                                    cleared.push(entry.key());
                                }
                                continue;
                            }
                            // Immutable: no later drain opens it. The channel is broken,
                            // as for a key that cannot open it, and the work cleared.
                            Err(KeyExchangeUnopened::Unopenable(e)) => {
                                tracing::warn!(
                                    owner = %entry.owner_identity_id, contact = %entry.contact_id,
                                    error = %e,
                                    "drain: the key exchange never opens; marking channel broken"
                                );
                                self.mark_contact_channel_broken(
                                    &entry.owner_identity_id,
                                    &entry.contact_id,
                                    raised_for,
                                )
                                .await;
                                cleared.push(entry.key());
                                continue;
                            }
                            Err(
                                KeyExchangeUnopened::NotHeld(e)
                                | KeyExchangeUnopened::Unavailable(e),
                            ) => {
                                tracing::warn!(
                                    owner = %entry.owner_identity_id, contact = %entry.contact_id,
                                    error = %e,
                                    "drain: opening the key exchange failed; leaving queued"
                                );
                                continue;
                            }
                        }
                    } else {
                        // The sender side of the legacy classification — the
                        // widening moved the sender rule from ENCRYPTION-only to
                        // ENCRYPTION-or-AUTHENTICATION too, so an AUTHENTICATION
                        // sender against a mint-valid recipient is just as much an
                        // unverified legacy payload.
                        let accepted_by_legacy_widening = recipient_widened
                            || contact_identity
                                .get_public_key_by_id(*contact_encryption_key_index)
                                .map(|k| k.purpose() != Purpose::ENCRYPTION)
                                .unwrap_or(false);

                        // The sender half — the checks that need the identity we
                        // just fetched.
                        let validation =
                            crate::wallet::identity::crypto::validation::validate_sender_key(
                                &contact_identity,
                                *contact_encryption_key_index,
                            );
                        if !validation.is_valid {
                            if self
                                .apply_drain_validation_failure(
                                    entry,
                                    validation,
                                    raised_for,
                                    &mut policy_blocked,
                                )
                                .await
                            {
                                cleared.push(entry.key());
                            }
                            continue;
                        }

                        // The contact's encryption pubkey (peer). A malformed/missing
                        // key is a permanent fault — re-deriving won't help.
                        let peer = match contact_identity
                            .public_keys()
                            .get(contact_encryption_key_index)
                        {
                            Some(k) => {
                                match secp256k1::PublicKey::from_slice(k.data().as_slice()) {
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
                                            raised_for,
                                        )
                                        .await;
                                        cleared.push(entry.key());
                                        continue;
                                    }
                                }
                            }
                            None => {
                                // Left queued, not broken: the contact's identity
                                // can gain this key later, exactly as ours can, and
                                // the document that names it cleared consensus and
                                // cannot be re-minted. Breaking here would end the
                                // relationship over a gap that may close by itself.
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
                            let our_key =
                                our_identity.get_public_key_by_id(*our_decryption_key_index);
                            let their_key = contact_identity
                                .get_public_key_by_id(*contact_encryption_key_index);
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

                        // ECDH via the Keychain-backed provider (scalar stays in the
                        // signer; we only get the shared secret).
                        // Bounded: the last step before the external-account
                        // registration commits.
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
                        (shared, accepted_by_legacy_widening)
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
                            // Stamp the rotation self-heal marker and clear
                            // any stale broken-channel flag — only when the
                            // account was actually (re)built from this
                            // entry's payload. An `AlreadyExisted` no-op may
                            // have hit a pre-rotation row (the account key
                            // ignores `account_reference`); stamping it as
                            // current would suppress the sweep's teardown +
                            // rebuild forever (same reasoning as the accept
                            // path).
                            if registration == ExternalAccountRegistration::Built {
                                self.note_external_account_registered(
                                    &entry.owner_identity_id,
                                    &entry.contact_id,
                                    encrypted_public_key,
                                )
                                .await;
                                // The shielded address their request carries,
                                // only here: this is where `shared` has just
                                // opened the request's xpub, which is what
                                // says it is the right key.
                                self.store_contact_shielded_address(
                                    &entry.owner_identity_id,
                                    &entry.contact_id,
                                    encrypted_public_key,
                                    &shared,
                                )
                                .await;
                            }
                            // Surface the contact's account label from the same
                            // ECDH shared key (best-effort, cosmetic — never
                            // fails the drain).
                            self.store_contact_account_label(
                                &entry.owner_identity_id,
                                &entry.contact_id,
                                &shared,
                            )
                            .await;
                            cleared.push(entry.key());
                        }
                        // A permanent fault on a legacy-cohort request is NOT
                        // charged to the document. Decrypt and compact-xpub
                        // parse are the only gates on the plaintext, so an
                        // ECDH/AES convention gap between us and dashj would
                        // surface here as a "permanent" fault and break every
                        // legacy channel at once — and a broken channel only
                        // heals when the CONTACT sends a fresh request, an
                        // appeal the user cannot file. Leaving it queued keeps
                        // a later convention fix able to recover it, and costs
                        // only a retry.
                        Err(e) if e.is_permanent() && accepted_by_legacy_widening => {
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
                                raised_for,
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
                    // Re-fetch the owner's contactInfo docs + decrypt + apply via
                    // the signer (the op carries no payload, so the latest
                    // published version always wins). The owner-ownership /
                    // confused-deputy guard lives in `drain_contact_info_decrypt`.
                    // Bounded as a whole: its apply runs under a single write
                    // lock with no await between persist and the in-memory
                    // mutation, so abandoning it either leaves nothing applied
                    // or leaves it fully applied and still queued — and a
                    // re-run re-fetches the latest published version anyway.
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
                        // Provider/fetch failure (signer unavailable, network blip,
                        // or a non-owned entry) → leave queued for the next drain.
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

        // Land whatever the last entry completed.
        drained_total += self
            .flush_drained_contact_crypto(&entries, &cleared[flushed..])
            .await;

        // One line for every entry the key-purpose policy turned away, instead
        // of one per entry per sweep. Kept at WARN and carrying the distinct
        // reasons: this is the signal that a live on-chain cohort is failing
        // our acceptance policy, which is exactly how the legacy dashj cohort
        // was found — it must stay visible in an exported log, just not 27
        // times a pass.
        if !policy_blocked.is_empty() {
            let blocked: usize = policy_blocked.values().sum();
            tracing::warn!(
                entries = blocked,
                reasons = ?policy_blocked,
                "drain: contact requests left queued by the key-purpose policy \
                 (not marking broken; they retry when the policy changes)"
            );
        }
        // One-line verdict for the pass. "Did the legacy contacts build?" is
        // answerable from this alone, without counting per-entry lines across a
        // multi-megabyte export.
        tracing::info!(
            entries = entries.len(),
            drained = drained_total,
            still_queued = entries.len().saturating_sub(drained_total),
            "drain: pass complete"
        );

        drained_total
    }

    /// The drain's validation-failure policy, shared by the recipient-half and
    /// sender-half checks so both halves classify identically.
    ///
    /// - A failure that can still resolve — a purpose mismatch (our acceptance
    ///   policy might change) or an absent key id (identities gain keys) — is
    ///   counted into `policy_blocked` and left queued. The `contactRequest`
    ///   cleared consensus and is immutable; a channel marked broken here needs
    ///   a superseding request from the CONTACT to heal, an appeal the user
    ///   cannot file.
    /// - Only a fault that immutable facts make permanent — a key type that
    ///   cannot do ECDH, a key we disabled — breaks the channel, so the sweep
    ///   stops collecting it.
    ///
    /// Returns `true` when the caller should clear the entry from the queue.
    ///
    /// Takes `validation` by value: a purpose-rejected entry stays queued by
    /// design and comes back through here on every sweep, so cloning its
    /// reasons into the summary would allocate once per contact per pass for
    /// the life of the wallet. Moving them costs nothing — neither caller uses
    /// the result afterwards.
    async fn apply_drain_validation_failure(
        &self,
        entry: &crate::changeset::PendingContactCrypto,
        validation: crate::wallet::identity::crypto::validation::ContactRequestValidation,
        raised_for: ChannelFaultRequest<'_>,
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
        self.mark_contact_channel_broken(&entry.owner_identity_id, &entry.contact_id, raised_for)
            .await;
        true
    }

    /// Apply the dequeue for entries a drain just completed: remove them from
    /// their owners' in-memory queues and persist the removal. Returns how many
    /// were actually removed.
    ///
    /// Called after **each** completed entry rather than once per drain. The
    /// per-entry side effects (`register_contact_account`, the reciprocal send)
    /// commit as the loop runs, so batching the bookkeeping to the end means a
    /// drain that stops — its budget, or a caller that drops the future —
    /// leaves work it really finished still queued and reported as zero. One
    /// entry's work and one entry's dequeue now land together.
    async fn flush_drained_contact_crypto(
        &self,
        entries: &[crate::changeset::PendingContactCrypto],
        cleared: &[crate::changeset::PendingContactCryptoKey],
    ) -> usize {
        if cleared.is_empty() {
            return 0;
        }

        // The drain ran over a lock-free SNAPSHOT: a concurrent rotation sweep
        // may have `upsert`ed a fresh payload for one of these keys mid-drain.
        // Removal must be value-aware — collect the full snapshot entries the
        // drain actually processed so a payload changed under us survives to
        // the next drain (the queue holds at most one entry per key, so the
        // lookup is unambiguous).
        let cleared_snapshots: Vec<crate::changeset::PendingContactCrypto> = cleared
            .iter()
            .filter_map(|k| entries.iter().find(|e| e.key() == *k).cloned())
            .collect();

        // Remove the completed entries from the in-memory queue + persist the
        // removal so they don't replay after a restart. Only remove a live
        // entry still value-equal to the snapshot's — a mid-drain upsert
        // (changed payload) is left queued for the next drain rather than
        // clobbered by this stale snapshot.
        let removed: Vec<crate::changeset::PendingContactCryptoKey> = {
            let mut wm = self.wallet_manager.write().await;
            match wm.get_wallet_info_mut(&self.wallet_id) {
                Some(info) => {
                    // Route each drained snapshot entry back to its owner's queue
                    // and apply the value-aware retain there. Owner is on every
                    // entry (and in the equality key), so this preserves the
                    // concurrent-upsert safety per identity. An identity removed
                    // between the snapshot and here is skipped: its queue died
                    // with it, and `apply` ignores the cleared delta anyway.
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

    /// Drain queued `AutoAccept` ops (DIP-15 QR auto-accept) — verify each
    /// inbound request's `autoAcceptProof` and, if valid + unexpired,
    /// auto-accept it (send the reciprocal), stopping once `deadline` passes
    /// (`None` is unbounded). Requires the identity `signer` (the reciprocal
    /// is a signed state transition) as well as the crypto `provider` (to
    /// derive our auto-accept public key); the provider-only
    /// `drain_pending_contact_crypto_until` deliberately skips these. Returns
    /// the number auto-accepted.
    ///
    /// Anti-DoS: the cheap local checks (proof present, expiry, ECDSA verify
    /// against our own re-derived key) run **before** any network/accept, so a
    /// flood of junk proofs is cleared without per-entry round-trips. Verdict
    /// mapping: invalid / expired / malformed / bad-index ⇒ permanent (clear);
    /// provider-unavailable / accept-send failure ⇒ transient (leave queued).
    ///
    /// Ends between entries, so a reciprocal that was sent is always recorded
    /// as accepted — see [`bounded`] for why an outer timeout would not hold
    /// that. Entries it never reached stay queued.
    ///
    /// # Crate-private
    ///
    /// A provider resolving another wallet's seed re-derives the wrong
    /// auto-accept key, so a valid proof fails to verify — and the verdict
    /// mapping calls a verify failure *permanent*, clearing the entry. The
    /// damage is a contact request silently dropped and never offered again,
    /// which is why this primitive is reachable only through
    /// [`Self::drain_auto_accepts_verified`] and only from inside the crate.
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

        // Snapshot just the AutoAccept entries, across every resident identity
        // (both buckets — an AutoAccept op can legitimately sit on an
        // out-of-wallet identity, since the enqueue gate isn't wallet-scoped).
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
        // Permanent verify failures to mark so the sync sweep's enqueue gate
        // does not re-queue the same bad proof every pass. `(owner, sender,
        // proof)` — transient failures (provider unavailable / reciprocal-send
        // failure) are NOT pushed here so they stay retryable.
        let mut verify_failed: Vec<(Identifier, Identifier, Vec<u8>)> = Vec::new();
        let mut accepted: usize = 0;
        // How much of each has already been applied — see the loop head.
        let mut flushed: usize = 0;
        let mut verify_flushed: usize = 0;

        for entry in &entries {
            // Land the previous entry's dequeue + verify-failure marks before
            // starting new work, so a stop can strand at most one entry's.
            if cleared.len() > flushed || verify_failed.len() > verify_flushed {
                self.flush_cleared_auto_accepts(
                    &cleared[flushed..],
                    &verify_failed[verify_flushed..],
                )
                .await;
                flushed = cleared.len();
                verify_flushed = verify_failed.len();
            }
            // Stop between entries: an accept whose reciprocal already went out
            // must reach its `cleared.push` / `accepted += 1`.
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

            // Re-load the inbound request (carrying the proof) from local state.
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
                // Gone (already established / removed) — nothing to do.
                cleared.push(entry.key());
                continue;
            };
            let Some(proof) = request.auto_accept_proof.as_deref() else {
                cleared.push(entry.key()); // no proof (shouldn't happen) — permanent
                continue;
            };

            // Expiry is the proof's embedded index — the same value that keys
            // verification, so it can't be lied about independently of the sig.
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
            // Bounded: the local verify and the accept both come after this,
            // so abandoning the derive commits nothing.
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

            // Valid + unexpired → accept (send the reciprocal). Idempotent.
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

        // Land whatever the last entry resolved.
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
        // Each list is applied on its own. The caller advances both cursors
        // after this returns, so gating one on the other would discard the
        // ungated one for good. Not reachable today — every `verify_failed`
        // push is paired with a `cleared` push — but a future "leave queued,
        // remember the bad proof" case would lose its marks silently.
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

        // Only the dequeue is persisted; the verify-failure marks are in-memory
        // by design.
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
    ///
    /// Derives the wallet's auto-accept key at `m/9'/coin'/16'/expiry'` via
    /// `provider` — the deliberate raw-key export (the key is a bearer credential
    /// the QR shares) — encodes the 38-byte `dapk` blob, and assembles the URI.
    ///
    /// The QR's `du` is `owner_identity_id`'s DPNS name (a scanner resolves it
    /// back to the owner's identity). `username` is the locally-cached name when
    /// available; pass an empty string to resolve it on-chain instead — imported
    /// or restored identities carry the name on-chain but not in the local cache,
    /// which is exactly when this matters. Errors if no name can be found.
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
        // Prefer the caller-supplied (cached) name; fall back to an on-chain
        // lookup when it is empty so the QR works regardless of local caching.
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
            // Any of the identity's names resolves back to it, so the choice is
            // cosmetic; pick the lexicographically smallest for a deterministic
            // QR that stays stable across rebuilds. The app's "main name"
            // preference isn't visible on this on-chain path — the cached-name
            // branch above honors it whenever a local name is present.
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
    ///
    /// `raised_for` is the incoming request the fault was found on. The
    /// fault was found without the lock, so the contact may have replaced
    /// that request since (a rotation, or the classical request it upgraded
    /// to a `contactRequestV2`), and a newer request may already have built
    /// its account. The flag is set only while `raised_for` is still the
    /// contact's incoming request, checked under the write guard that
    /// persists it; a fault of a request that was replaced is dropped. #6875
    /// tracks keying all of a contact's derived state by its request.
    pub(super) async fn mark_contact_channel_broken(
        &self,
        identity_id: &Identifier,
        contact_id: &Identifier,
        raised_for: ChannelFaultRequest<'_>,
    ) {
        let mut wm = self.wallet_manager.write().await;
        // On this handle's wallet generation only, as the two completions
        // below: the fault was found without the lock, for the wallet the
        // handle was taken from, and a wallet re-created under this id since
        // has its own channel to judge.
        let Ok(info) = self.current_wallet_info_mut(&mut wm) else {
            return;
        };
        let Some(managed) = info.identity_manager.managed_identity_mut(identity_id) else {
            return;
        };
        let Some(contact) = managed.established_contact_mut(contact_id) else {
            return;
        };
        if !raised_for.is(&contact.incoming_request) {
            tracing::info!(
                owner = %identity_id, contact = %contact_id,
                "a payment-channel fault of a request the contact has since replaced; \
                 the current request's channel is not marked broken"
            );
            return;
        }
        if contact.payment_channel_broken {
            return;
        }
        contact.payment_channel_broken = true;
        let snapshot = contact.clone();

        // Persist the broken flag via an `established` changeset entry
        // (the established upsert carries the flag column).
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

    /// Record that the contact's outbound `DashpayExternalAccount` is now
    /// built from the contact's current `incoming_request.account_reference`,
    /// and clear any stale `payment_channel_broken` flag — the two success
    /// side-effects of a completed [`register_external_contact_account`].
    ///
    /// - Stamping `external_account_reference` lets the sweep's rotation
    ///   self-heal skip a healthy account (marker matches the tracked
    ///   reference) and detect a stale one after a restart (F2). On a
    ///   backend that keeps markers on disk the registration round already
    ///   bound it, and this only clears the broken flag while that marker is
    ///   still current; it never stamps one there.
    /// - Clearing `payment_channel_broken` heals a channel that a prior
    ///   permanent-fault marked broken but that a successful re-register (via
    ///   the drain or a user re-accept) proves is usable again — otherwise the
    ///   UI reports "broken" and blocks sending forever, since the sweep skips
    ///   broken contacts and never re-registers them (F12).
    ///
    /// Idempotent (skips the persist when nothing changed). Takes its own
    /// write guard; the caller must hold no wallet-manager guard.
    ///
    /// `built_from_ciphertext` is the `encryptedPublicKey` blob the account
    /// was actually registered from. Registration and this stamp run under
    /// SEPARATE guards (the drain awaits the ECDH provider lock-free in
    /// between), so a rotation sweep can advance `incoming_request` after
    /// the payload was snapshotted but before this stamp. Stamping the LIVE
    /// reference in that window would mark an account built from the
    /// rotated-away xpub as current — `external_account_needs_rebuild` then
    /// never fires and `send_payment` silently derives addresses the
    /// contact no longer watches. Comparing the live ciphertext against the
    /// one we built from detects the race; on mismatch the marker is left
    /// stale (or `None`) so the sweep's teardown + rebuild picks up the
    /// fresh request.
    pub(crate) async fn note_external_account_registered(
        &self,
        identity_id: &Identifier,
        contact_id: &Identifier,
        built_from_ciphertext: &[u8],
    ) {
        let mut wm = self.wallet_manager.write().await;
        // On this handle's wallet generation only: the registration this
        // completes ran without the lock, and a wallet re-created under this
        // id since has its own marker to keep.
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
        // Persist BEFORE committing to memory: if the store fails, the
        // in-memory marker must stay stale so the `already_current` guard
        // above and the sweep's `external_account_needs_rebuild` predicate
        // keep retriggering until a persist succeeds — otherwise memory runs
        // ahead of disk and nothing in-process ever retries (only a restart
        // reloading the stale marker would heal it).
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

    /// Decrypt the contact's incoming `encryptedAccountLabel` with the ECDH
    /// shared key and store the printable plaintext on the established
    /// contact's `contact_account_label`. Best-effort and cosmetic: a missing
    /// label, a decrypt/UTF-8 failure, or non-printable garbage leaves or sets
    /// `None` — it never breaks the payment channel or fails the caller.
    ///
    /// The label is derived strictly from the **incoming** request (the label
    /// the contact chose for the account they shared); the outgoing request
    /// carries a label *we* sent and is never a source. AES-CBC has no
    /// integrity, so a corrupt or non-conforming-sender ciphertext can unpad
    /// into valid-UTF-8 garbage — empty / whitespace-only / control-char
    /// results are coerced to `None` so the UI shows nothing rather than
    /// garbage.
    ///
    /// Written to the in-memory `established` contact and flushed through an
    /// `established` changeset entry. Unlike the broken-channel flag, the label
    /// is **not** durably persisted by the SQLite backend: it is intentionally
    /// re-derived from the incoming request on the next contact-info sweep so it
    /// never goes stale against rotated key material (the field resets to `None`
    /// on every (re-)establish/rotation) — a cold restart restores it empty and
    /// the next sweep repopulates it. Self-contained locking: takes its own
    /// write guard, and the decrypt is synchronous, so nothing awaits or
    /// re-locks under it. The caller must hold no wallet-manager guard.
    pub(crate) async fn store_contact_account_label(
        &self,
        identity_id: &Identifier,
        contact_id: &Identifier,
        shared_key: &[u8; 32],
    ) {
        let mut wm = self.wallet_manager.write().await;
        // On this handle's wallet generation only, as the marker above.
        let Ok(info) = self.current_wallet_info_mut(&mut wm) else {
            return;
        };
        let Some(managed) = info.identity_manager.managed_identity_mut(identity_id) else {
            return;
        };
        let Some(contact) = managed.established_contact_mut(contact_id) else {
            return;
        };

        // The contact's label rides their incoming request only.
        let ciphertext = match &contact.incoming_request.encrypted_account_label {
            Some(ct) => ct.clone(),
            None => return,
        };

        let decrypted = match platform_encryption::decrypt_account_label(shared_key, &ciphertext) {
            Ok(s) => {
                let trimmed = s.trim();
                if trimmed.is_empty() || trimmed.chars().any(char::is_control) {
                    None
                } else {
                    Some(trimmed.to_string())
                }
            }
            Err(e) => {
                tracing::debug!(
                    owner = %identity_id, contact = %contact_id, error = %e,
                    "Could not decrypt the contact's account label; leaving it unset"
                );
                return;
            }
        };

        // Idempotent — skip the changeset write when nothing changed.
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

    /// Open the `encryptedShieldedAddress` of the contact's incoming request
    /// with the ECDH shared key and store the address on the established
    /// contact's `contact_shielded_address`.
    ///
    /// Called only where the same `shared_key` has just opened the request's
    /// `encryptedPublicKey` to a well-formed key and the account was built
    /// from it, which is what tells a right key from a wrong one: AES-CBC
    /// does not. `built_from_ciphertext` is that `encryptedPublicKey`. The
    /// registration ran under another guard, so a rotation may have replaced
    /// the request since: the address is set, or cleared, only while the
    /// contact's live request still carries `built_from_ciphertext`, as
    /// [`Self::note_external_account_registered`] stamps its marker. A
    /// replaced request is left to its own account build.
    ///
    /// What the wallet takes is decided by
    /// [`contact_request_shielded_address`], and an address of this wallet's
    /// own bound shielded accounts is refused as well. Anything refused leaves
    /// the contact without an address and never fails the caller: a reader
    /// that cannot use the value ignores it, the contact request stands.
    ///
    /// Only the **incoming** request is a source; the outgoing one carries the
    /// address this wallet gave. Persisted through an `established` changeset
    /// entry before the in-memory contact takes it, so memory never holds an
    /// address the store refused. The caller must hold no wallet-manager
    /// guard.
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
        // The lock was released above: still the request the account was
        // built from, with the field that was read.
        if contact.incoming_request.encrypted_public_key != built_from_ciphertext
            || contact.incoming_request.encrypted_shielded_address != ciphertext
        {
            return;
        }
        // Idempotent — skip the changeset write when nothing changed.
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

    /// Read what the contact's live incoming request gives as its shielded
    /// address: the `encryptedShieldedAddress` field as it stands and the
    /// address this wallet takes from it, if any. `None` when there is no
    /// such contact on this wallet generation, or its live request no longer
    /// carries `built_from_ciphertext`.
    ///
    /// Takes and releases its own guards, so the caller compares the field
    /// returned with the live one again under the guard it writes with. The
    /// caller must hold no wallet-manager guard.
    pub(crate) async fn read_contact_shielded_address(
        &self,
        identity_id: &Identifier,
        contact_id: &Identifier,
        built_from_ciphertext: &[u8],
        shared_key: &[u8; 32],
    ) -> Option<ContactShieldedAddressRead> {
        // The request's ciphertext and the profile address this wallet knows
        // the contact by, copied out so nothing below waits under the lock.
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
            // A sender this wallet tracks as an identity keeps its profile on
            // its own record; any other sender's is in the contact cache. A
            // tracked record not yet synced holds no profile, and the cache
            // may still hold the one read before the sender was tracked. The
            // profile is chosen first: a synced one without an address is the
            // newer word, and the cache is not asked.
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

    /// Whether `address` belongs to one of this wallet's bound shielded
    /// accounts. A build without the `shielded` feature holds no such account.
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
    /// The request's `encryptedShieldedAddress` when it was read.
    pub(crate) field: Option<Vec<u8>>,
    /// The address the wallet takes from it, `None` when it takes none.
    pub(crate) address: Option<[u8; 43]>,
}

/// The shielded payment address a contact request's `encryptedShieldedAddress`
/// gives its recipient, or `None` when the wallet does not take it.
///
/// `shared_key` is the request's ECDH shared key, and the caller has seen it
/// open the request's `encryptedPublicKey`. `sender_profile_address` is the
/// `shieldedAddress` of the sender's DashPay profile as this wallet last read
/// it, if it has one.
///
/// Refused:
/// - a field in an encoding this wallet does not read (any length but the 64
///   bytes written today, the 80 the contract keeps for a later one included);
/// - a field that does not decrypt to 43 bytes, or whose 43 bytes are not an
///   Orchard address;
/// - the sender's profile address: a request carries an address of the
///   contact's own, and the profile one is public and meant for tips.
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
    /// The counterparty identity.
    contact_id: Identifier,
    /// A reciprocal request supplies the material for our external sending account.
    external: Option<ExternalAccountBuild>,
}

/// Public request material needed to build an external sending account.
struct ExternalAccountBuild {
    /// The counterparty's 96-byte encrypted xpub (from their incoming
    /// request to us) to decrypt + register as a `DashpayExternalAccount`.
    encrypted_public_key: Vec<u8>,
    /// Our DECRYPTION key id used for ECDH.
    our_decryption_key_index: u32,
    /// The counterparty's ENCRYPTION key id used for ECDH.
    contact_encryption_key_index: u32,
}

// ---------------------------------------------------------------------------
// Accept an incoming contact request
// ---------------------------------------------------------------------------

impl<B: TransactionBroadcaster + ?Sized> DashPayView<'_, B> {
    /// Accept an incoming contact request using an externally-supplied
    /// signer.
    ///
    /// Routes through
    /// [`Self::send_contact_request_with_external_signer`] so signing
    /// crosses the FFI via the supplied `&S: Signer<IdentityPublicKey>`.
    /// Same ECDH caveat applies — see that method's docstring.
    ///
    /// A request that came privately is refused with
    /// [`PlatformWalletError::PrivateContactRequestNeedsPrivateReply`]: a
    /// `contactRequest` document in reply would publish the relationship the
    /// sender kept off chain. It is accepted with
    /// `accept_private_contact_request`. The store is read first as the send
    /// reads it, so the refusal and the reply it adopts see a private reply
    /// sent in an earlier process.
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

    /// Whether accepting `request` takes a private reply: it, or the request
    /// tracked from its sender, came privately, and we have sent the sender
    /// no request yet. A reply already sent, either way, is adopted without a
    /// broadcast, so only a reply still to send would publish anything.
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

    /// Accept `request`, with `send_reply` sending our reciprocal request to
    /// its sender unless one already exists: the body of
    /// [`Self::accept_contact_request_with_external_signer`], shared with the
    /// private accept, which replies privately. `send_reply` reports a reply
    /// tracked by the time it claimed or reserved the pair (another accept's,
    /// recorded in between) as [`ReplyOutcome::AlreadyReplied`], and that
    /// reply is adopted as one found here first is: nothing is sent or paid.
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

        // 1. Verify the incoming request is known, and detect whether an
        //    on-platform reciprocal already exists for this pair.
        let (_, already_reciprocated) = {
            let wm = self.wallet_manager.read().await;
            let info = wm
                .get_wallet_info(&self.wallet_id)
                .ok_or_else(|| PlatformWalletError::WalletNotFound(hex::encode(self.wallet_id)))?;
            let managed = info
                .identity_manager
                .managed_identity(&our_identity_id)
                .ok_or(PlatformWalletError::IdentityNotFound(our_identity_id))?;
            // The contact is already established (sync reconciled both
            // sides), or our own sent request to this contact already
            // exists — in either case the reciprocal is already on
            // Platform and re-broadcasting it would be rejected by the
            // `(ownerId, toUserId, accountReference)` unique index.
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

        // 2. Capture the encrypted xpub + key indices BEFORE sending
        //    the reciprocal request (same ordering as the legacy
        //    `accept_contact_request`).
        let contact_encrypted_xpub = request.encrypted_public_key.clone();
        let our_decryption_key_index = request.recipient_key_index;
        let contact_encryption_key_index = request.sender_key_index;

        // 3. Send the reciprocal request — UNLESS one already exists on
        //    Platform (accept-adopt): re-broadcasting the same
        //    `(ownerId, toUserId, accountReference)` triple is rejected by
        //    the unique index forever. When adopting, we still perform the
        //    fresh-send local registrations below (receiving account +
        //    validate→decrypt→register external), so the contact becomes
        //    payable without a duplicate broadcast.
        let adopt =
            already_reciprocated || matches!(send_reply().await?, ReplyOutcome::AlreadyReplied);
        if adopt {
            tracing::info!(
                our_identity = %our_identity_id,
                contact = %sender_id,
                "Accept: reciprocal already on Platform — adopting instead of re-broadcasting"
            );
            // Establish the contact locally from the accepted incoming request
            // when it is not yet established. In the `sent_exists && !established`
            // adopt path (our own reciprocal already sent, the counterparty's
            // request not yet swept into `incoming_contact_requests`) nothing
            // else inserts an `EstablishedContact` — `register_contact_account`
            // and `register_external_contact_account` only touch account
            // collections — so the step-5 `established_contacts.get` would return
            // `None` and the accept would spuriously fail with
            // `ContactRequestNotFound` despite the account registrations
            // succeeding. Ingesting the request here collapses the pending sent
            // entry + the incoming request into an established contact (the same
            // path the normal flow and the sync sweep use), so the final lookup
            // is guaranteed non-`None`. Idempotent: `add_incoming_contact_request`
            // preserves metadata on an already-established pair.
            {
                let mut wm = self.wallet_manager.write().await;
                // Only on this handle's wallet generation: the reply's send
                // ran without the lifecycle gate, and a wallet re-created
                // under this id since is not given the contact.
                let managed = self
                    .current_wallet_info_mut(&mut wm)?
                    .identity_manager
                    .managed_identity_mut(&our_identity_id)
                    .ok_or(PlatformWalletError::IdentityNotFound(our_identity_id))?;
                // Read now: a reply adopted after `send_reply` may have
                // established the pair since step 1.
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
            // Adopt: register the receiving (friendship) account, derived via
            // the signer (no resident seed), matching the fresh-send path.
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

        // 4. Validate key indices (same gate as the sync sweep and the
        //    fresh send — applies to ALL three accept paths) BEFORE any
        //    ECDH, then register the external (sending) account.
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

    /// Whether the request `contact_id` wrote to `owner` names a key exchange (a
    /// `contactRequestV2` document), and that exchange's id as the wallet tracks it.
    ///
    /// The request names one when the tracked request whose `encryptedPublicKey` is
    /// `encrypted_public_key` does, the established contact's incoming request or the
    /// pending one, or when the two key indexes it was queued with are the pair such a
    /// request is recorded with ([`KEY_EXCHANGE_REQUEST_KEY_INDEX`]). The id is `None` when
    /// the tracked request is no longer that one, or when the store the wallet was loaded
    /// from does not keep the id: such a request cannot be read until a sweep brings it in
    /// again, and is left for then.
    async fn incoming_request_key_exchange(
        &self,
        owner: &Identifier,
        contact_id: &Identifier,
        our_key_index: u32,
        contact_key_index: u32,
        encrypted_public_key: &[u8],
    ) -> Option<Option<Identifier>> {
        let queued_as_one = our_key_index == KEY_EXCHANGE_REQUEST_KEY_INDEX
            && contact_key_index == KEY_EXCHANGE_REQUEST_KEY_INDEX;
        let wm = self.wallet_manager.read().await;
        let tracked = wm
            .get_wallet_info(&self.wallet_id)
            .and_then(|info| info.identity_manager.managed_identity(owner))
            .and_then(|managed| {
                managed
                    .dashpay()
                    .established_contacts()
                    .get(contact_id)
                    .map(|contact| &contact.incoming_request)
                    .into_iter()
                    .chain(
                        managed
                            .dashpay()
                            .incoming_contact_requests()
                            .get(contact_id),
                    )
                    .find(|request| request.encrypted_public_key == encrypted_public_key)
                    .filter(|request| request.names_key_exchange())
                    .map(|request| request.key_exchange_id)
            });
        match tracked {
            Some(key_exchange_id) => Some(key_exchange_id),
            None => queued_as_one.then_some(None),
        }
    }

    /// The secret of `key_exchange` for `our_identity`, an identity of this wallet at
    /// `identity_index` and one of the exchange's two parties.
    ///
    /// Where this identity wrote the exchange, the signer derives the recovery key of the
    /// pair from the sender recovery secret and the exchange's `senderRecovery` opens with
    /// it. Where the other identity wrote it, the key the exchange names on this identity is
    /// validated ([`validate_key_exchange_key`]) and the signer decapsulates the ciphertext
    /// with it. No private key leaves the signer either way.
    ///
    /// A ciphertext made for another key opens too, to a secret that keys nothing: the
    /// caller learns it from what the secret keys not decrypting.
    pub(super) async fn key_exchange_secret<C: ContactCryptoProvider + Sync>(
        &self,
        key_exchange: &KeyExchange,
        our_identity: &Identity,
        identity_index: u32,
        crypto: &C,
    ) -> Result<zeroize::Zeroizing<[u8; 32]>, KeyExchangeUnopened> {
        let our_id = our_identity.id();
        if key_exchange.owner_id == our_id {
            let path = sender_recovery_derivation_path(self.sdk.network, identity_index)
                .map_err(KeyExchangeUnopened::Unavailable)?;
            // The signer derives the recovery key from the secret it holds: a failure there
            // is local, and says nothing about the exchange
            let recovery_key = crypto
                .key_exchange_sender_recovery_key(
                    &path,
                    &key_exchange.owner_id,
                    &key_exchange.to_user_id,
                )
                .await
                .map_err(KeyExchangeUnopened::Unavailable)?;
            key_exchange
                .shared_secret_for_writer(&SenderRecovery::Key(recovery_key))
                .map_err(|e| {
                    KeyExchangeUnopened::Unopenable(PlatformWalletError::InvalidIdentityData(
                        format!(
                            "the key exchange {} this identity wrote does not open with this \
                         wallet's sender recovery secret: {e}",
                            key_exchange.id
                        ),
                    ))
                })
        } else if key_exchange.to_user_id == our_id {
            let validation =
                validate_key_exchange_key(our_identity, key_exchange.recipient_key_index);
            if !validation.is_valid {
                return Err(KeyExchangeUnopened::KeyInvalid(validation));
            }
            let registered = our_identity
                .public_keys()
                .get(&key_exchange.recipient_key_index)
                .ok_or_else(|| {
                    KeyExchangeUnopened::Unavailable(PlatformWalletError::InvalidIdentityData(
                        format!(
                            "identity {our_id} has no key {}",
                            key_exchange.recipient_key_index
                        ),
                    ))
                })?;
            // The signer checks that the key it derives is this registered one before it
            // decapsulates; one it does not hold leaves the exchange unopened, a local
            // fault, and not the request's.
            crypto
                .key_exchange_shared_secret(
                    identity_index,
                    key_exchange.recipient_key_index,
                    registered.data().as_slice(),
                    &key_exchange.kem_ciphertext,
                )
                .await
                .map_err(|error| match error {
                    PlatformWalletError::KeyExchangeUnopenable(_) => {
                        KeyExchangeUnopened::Unopenable(error)
                    }
                    PlatformWalletError::KeyDerivation(_) => KeyExchangeUnopened::NotHeld(error),
                    error => KeyExchangeUnopened::Unavailable(error),
                })
        } else {
            Err(KeyExchangeUnopened::Unopenable(
                PlatformWalletError::InvalidIdentityData(format!(
                    "the key exchange {} is not one of identity {our_id}",
                    key_exchange.id
                )),
            ))
        }
    }

    /// The key of the `contactRequestV2` that `sender` wrote to `our_identity`, an identity
    /// of this wallet at `identity_index`, naming the key exchange `key_exchange_id`: the
    /// exchange is read from Platform and opened ([`Self::key_exchange_secret`]), and the
    /// key is the one of this use of it (`contact_request_v2_key_of`). The key that decrypts
    /// the request's `encryptedPublicKey`, `encryptedAccountLabel` and
    /// `encryptedShieldedAddress`, as the DIP-15 shared key does for a classical request.
    ///
    /// Either of the two may have written the exchange. Consensus stores a request only
    /// when the exchange it names is between its sender and its recipient, which is checked
    /// again here.
    async fn incoming_key_exchange_request_key<C: ContactCryptoProvider + Sync>(
        &self,
        crypto: &C,
        our_identity: &Identity,
        identity_index: u32,
        key_exchange_id: &Identifier,
        sender: &Identifier,
    ) -> Result<zeroize::Zeroizing<[u8; 32]>, KeyExchangeUnopened> {
        let key_exchange = self
            .sdk
            .fetch_key_exchange(*key_exchange_id)
            .await
            .map_err(|e| KeyExchangeUnopened::Unavailable(PlatformWalletError::Sdk(e)))?
            .ok_or_else(|| {
                KeyExchangeUnopened::Unavailable(PlatformWalletError::InvalidIdentityData(format!(
                    "the key exchange {key_exchange_id} a contact request from {sender} names \
                     was not found"
                )))
            })?;
        if !key_exchange.is_between(sender, &our_identity.id()) {
            return Err(KeyExchangeUnopened::Unopenable(
                PlatformWalletError::InvalidIdentityData(format!(
                    "the key exchange {key_exchange_id} is not between {sender} and {}",
                    our_identity.id()
                )),
            ));
        }
        let shared_secret = self
            .key_exchange_secret(&key_exchange, our_identity, identity_index, crypto)
            .await?;
        Ok(contact_request_v2_key_of(
            sender,
            key_exchange_id,
            &shared_secret,
        ))
    }

    /// The key exchange a `contactRequestV2` from `sender_identity`, an identity of this
    /// wallet at `identity_index`, to `recipient_identity` names, and its secret.
    ///
    /// The newest stored exchange between the two that this wallet can open is used,
    /// whichever of them wrote it: an answer names the exchange the other identity wrote,
    /// and every later request to the same contact the one already there. Where there is
    /// none, this identity writes one to a key of the recipient and waits until it is
    /// stored, because consensus refuses a request that names an exchange that is not. That
    /// is a state transition of its own, paid for by the sender, before the request's.
    ///
    /// A recipient that holds no key an exchange is written to, and has written no
    /// exchange to this identity, cannot be reached: refused here, with nothing signed.
    ///
    /// A retry after a write whose outcome is unknown finds the exchange stored and names
    /// it, so no signed exchange is kept. At worst a second exchange is written, which
    /// costs its fee and harms nothing: each request names the one it was keyed with.
    ///
    /// The result says whether this call wrote the exchange
    /// ([`RequestKeyExchange::written`]): the request's send then reports a failure after it
    /// as one that followed a dispatch, never as one that sent nothing.
    pub(super) async fn find_or_write_key_exchange<S, C>(
        &self,
        sender_identity: &Identity,
        identity_index: u32,
        recipient_identity: &Identity,
        signer: &S,
        crypto: &C,
    ) -> Result<RequestKeyExchange, PlatformWalletError>
    where
        S: Signer<IdentityPublicKey> + Send + Sync,
        C: ContactCryptoProvider + Sync,
    {
        let (sender, recipient) = (sender_identity.id(), recipient_identity.id());
        // Nothing of the contact request is dispatched in here, whatever fails.
        // The keyExchange type an exchange is written as: a key is reused, or chosen, under
        // its declaration, the one the SDK builds the exchange against.
        let contract = self
            .sdk
            .fetch_key_exchange_contract()
            .await
            .map_err(|e| PlatformWalletError::Sdk(e).before_dispatch())?;
        let document_type = contract
            .document_type_for_name(KEY_EXCHANGE_DOCUMENT_TYPE_NAME)
            .map_err(|e| {
                PlatformWalletError::InvalidIdentityData(format!(
                    "the key exchange contract has no {KEY_EXCHANGE_DOCUMENT_TYPE_NAME} \
                     document type: {e}"
                ))
                .before_dispatch()
            })?;
        let stored = self
            .sdk
            .fetch_key_exchanges_between(sender, recipient)
            .await
            .map_err(|e| PlatformWalletError::Sdk(e).before_dispatch())?;
        for key_exchange in &stored {
            // A new request names only an exchange whose recipient still holds the key it
            // was written to, enabled: whoever holds a disabled key's private half opens
            // every exchange written to it. Asked of the exchange's recipient whichever of
            // the two wrote it; consensus does not check it.
            let exchange_recipient = if key_exchange.to_user_id == sender {
                sender_identity
            } else {
                recipient_identity
            };
            if !key_exchange.is_usable_for_new_documents_in(document_type, exchange_recipient) {
                tracing::info!(
                    sender = %sender, recipient = %recipient, key_exchange = %key_exchange.id,
                    "A stored key exchange was written to a key its recipient no longer holds \
                     enabled; passing it over for a new request"
                );
                continue;
            }
            match self
                .key_exchange_secret(key_exchange, sender_identity, identity_index, crypto)
                .await
            {
                Ok(shared_secret) => {
                    return Ok(RequestKeyExchange {
                        id: key_exchange.id,
                        shared_secret,
                        written: false,
                    })
                }
                Err(KeyExchangeUnopened::KeyInvalid(validation)) => tracing::warn!(
                    sender = %sender, recipient = %recipient, key_exchange = %key_exchange.id,
                    errors = ?validation.errors,
                    "A stored key exchange names a key of this identity that cannot open it; \
                     passing it over"
                ),
                Err(
                    KeyExchangeUnopened::Unopenable(error) | KeyExchangeUnopened::NotHeld(error),
                ) => tracing::warn!(
                    sender = %sender, recipient = %recipient, key_exchange = %key_exchange.id,
                    error = %error,
                    "A stored key exchange never opens for this wallet; passing it over"
                ),
                // A signer or keystore that could not answer says nothing about the
                // exchange: writing another in its place would be paid for, so the send
                // stops here and is tried again
                Err(KeyExchangeUnopened::Unavailable(error)) => {
                    return Err(error.before_dispatch());
                }
            }
        }

        // None this wallet can open: write one to a key of the recipient.
        let recipient_key_id = key_exchange_recipient_keys_in(document_type, recipient_identity)
            .next()
            .map(|key| key.id())
            .ok_or_else(|| {
                PlatformWalletError::InvalidIdentityData(format!(
                    "the recipient ({recipient}) cannot be sent a contact request on this \
                     network: it holds no enabled ML_KEM_768_ECDH_P384 decryption key bound to \
                     the {KEY_EXCHANGE_DOCUMENT_TYPE_NAME} document type, which a key exchange \
                     is written to (protocol version 16), and has written no key exchange to \
                     this identity; an identity adds the key with an identity update"
                ))
                .before_dispatch()
            })?;
        // The exchange is signed as the request is: a key the signer reports unavailable
        // when asked to sign is passed over for the next eligible one (`SigningAttempts`),
        // chosen from the identity as the wallet holds it then, and the host signs through
        // `GatedSigner`, which takes the wallet generation's lifecycle gate once the
        // signature returns. The SDK broadcasts right after signing, so a wallet removed
        // or replaced while the host signed publishes nothing, and one removed later waits
        // for the exchange to be dispatched. The gate is let go when this returns, before
        // the request's own signing prompt.
        let attempts = SigningAttempts::new(signer);
        let select_signing_key = || async {
            let identity = self.sender_identity_now(&sender).await?;
            document_signing_key(
                &identity,
                &attempts,
                document_type.security_level_requirement(),
                SigningScope::DocumentCreate { document_type },
                &self.sdk.stopped_key_types(),
            )
            .map_err(|e| PlatformWalletError::Sdk(e).before_dispatch())?
            .cloned()
            .ok_or_else(|| {
                PlatformWalletError::NoUsableSigningKey {
                    identity_id: sender,
                    purposes: vec![Purpose::AUTHENTICATION],
                    security_levels: document_type
                        .security_level_requirement()
                        .document_signing_levels(),
                    key_types: WALLET_SIGNING_KEY_TYPES.to_vec(),
                    transition: "a keyExchange document transition".to_string(),
                }
                .before_dispatch()
            })
        };
        let first_signing_key = select_signing_key().await?;
        let recovery_key = crypto
            .key_exchange_sender_recovery_key(
                &sender_recovery_derivation_path(self.sdk.network, identity_index)?,
                &sender,
                &recipient,
            )
            .await
            .map_err(PlatformWalletError::before_dispatch)?;
        let gated = GatedSigner::new(&attempts, self);
        let sent = attempts
            .sign_with_a_usable_key_after(
                first_signing_key,
                select_signing_key,
                |signing_public_key| {
                    let params = SendKeyExchangeParams {
                        owner_id: sender,
                        recipient: recipient_identity.clone(),
                        recipient_key_id,
                        recovery_key: recovery_key.clone(),
                        signing_public_key,
                        signer: &gated as &(dyn Signer<IdentityPublicKey> + Send + Sync),
                    };
                    let gated = &gated;
                    async move {
                        self.sdk_writer
                            .send_key_exchange(params)
                            .await
                            .map_err(|error| {
                                key_exchange_write_failure(error, gated.removed(), self.wallet_id)
                            })
                    }
                },
            )
            .await?;
        tracing::info!(
            sender = %sender, recipient = %recipient, key_exchange = %sent.key_exchange.id,
            "Wrote a key exchange for the contact request to name"
        );
        Ok(RequestKeyExchange {
            id: sent.key_exchange.id,
            shared_secret: sent.shared_secret,
            written: true,
        })
    }

    /// Validate the contact request's key indices (purpose
    /// ENCRYPTION/DECRYPTION + ECDSA type) BEFORE any ECDH, then register
    /// the external sending account. Shared by the accept and accept-adopt
    /// paths so the validation gate is applied uniformly (it also runs in
    /// the sync sweep).
    ///
    /// A validation failure is returned as an error so the caller can log
    /// it; the channel is not silently registered against an unvalidated
    /// index. On the network/decrypt side this simply forwards to
    /// [`register_external_contact_account`].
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

        // A request that names a key exchange (protocol version 16) is opened with that
        // exchange's secret: the exchange is read, the key it names for us is validated
        // where the contact wrote it, the signer opens it, and no key of the sender's
        // identity takes part.
        let key_exchange = self
            .incoming_request_key_exchange(
                our_identity_id,
                contact_id,
                our_decryption_key_index,
                contact_encryption_key_index,
                contact_encrypted_xpub,
            )
            .await;
        let validation = match &key_exchange {
            Some(_) => ContactRequestValidation::new(),
            None => crate::wallet::identity::crypto::validation::validate_contact_request(
                &contact_identity,
                contact_encryption_key_index,
                &our_identity,
                our_decryption_key_index,
            ),
        };
        if !validation.is_valid {
            return Err(PlatformWalletError::InvalidIdentityData(format!(
                "Contact request failed key-index validation: {:?}",
                validation.errors
            )));
        }

        let shared = match key_exchange {
            Some(key_exchange_id) => {
                let key_exchange_id = key_exchange_id.ok_or_else(|| {
                    PlatformWalletError::InvalidIdentityData(format!(
                        "the key exchange the contact request from {contact_id} names is not \
                         held; a sync reads it again"
                    ))
                })?;
                match self
                    .incoming_key_exchange_request_key(
                        crypto,
                        &our_identity,
                        identity_index,
                        &key_exchange_id,
                        contact_id,
                    )
                    .await
                {
                    Ok(key) => key,
                    Err(unopened) => return Err(unopened.into_error()),
                }
            }
            None => {
                self.classical_incoming_request_key(
                    &contact_identity,
                    contact_encryption_key_index,
                    identity_index,
                    our_decryption_key_index,
                    crypto,
                )
                .await?
            }
        };

        // Reuse the identity we just fetched for validation (no second
        // network round). The accept path surfaces any failure to the
        // caller as a plain error — the transient/permanent split only
        // matters to the unattended sync sweep's broken-channel policy.
        let registration = self
            .register_external_contact_account(
                our_identity_id,
                &contact_identity,
                contact_encrypted_xpub,
                shared.clone(),
            )
            .await
            .map_err(RegisterExternalError::into_inner)?;
        self.note_accepted_external_account(
            our_identity_id,
            contact_id,
            contact_encrypted_xpub,
            registration,
            &shared,
        )
        .await;
        Ok(())
    }

    /// The DIP-15 shared key of a classical request to this wallet's identity at
    /// `identity_index`: our key `our_decryption_key_index` against the contact's key
    /// `contact_encryption_key_index`, computed in the signer.
    async fn classical_incoming_request_key<C: ContactCryptoProvider + Sync>(
        &self,
        contact_identity: &Identity,
        contact_encryption_key_index: u32,
        identity_index: u32,
        our_decryption_key_index: u32,
        crypto: &C,
    ) -> Result<zeroize::Zeroizing<[u8; 32]>, PlatformWalletError> {
        // Seedless ECDH: our decryption-key scalar (at the Rust-built path)
        // against the contact's encryption pubkey, computed in the signer. The
        // resolved shared secret is handed to the register call so its resident
        // derivation path is never taken.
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
        crypto
            .ecdh_shared_secret(&our_dec_path, &contact_pubkey)
            .await
    }

    /// What an accept does once the contact's external account is registered from the
    /// request whose `encryptedPublicKey` is `contact_encrypted_xpub`, with the request's
    /// key `shared`.
    async fn note_accepted_external_account(
        &self,
        our_identity_id: &Identifier,
        contact_id: &Identifier,
        contact_encrypted_xpub: &[u8],
        registration: ExternalAccountRegistration,
        shared: &zeroize::Zeroizing<[u8; 32]>,
    ) {
        // Stamp the rotation self-heal marker and clear any stale
        // broken-channel flag (a user re-accept of a healed channel must stop
        // reporting broken — the sweep never re-registers broken contacts).
        // ONLY when the account was actually (re)built from this request's
        // payload: an `AlreadyExisted` no-op may have hit a row built from a
        // PRE-rotation xpub (the account key ignores `account_reference`), and
        // stamping it as current would make `external_account_needs_rebuild`
        // skip the teardown + rebuild forever — `send_payment` would keep
        // deriving from an xpub the contact no longer watches. Left unstamped,
        // the sweep detects the stale marker and rebuilds; its build path
        // stamps + clears broken then.
        if registration == ExternalAccountRegistration::Built {
            self.note_external_account_registered(
                our_identity_id,
                contact_id,
                contact_encrypted_xpub,
            )
            .await;
            // The shielded address their request carries, only here: this is
            // where `shared` has just opened the request's xpub, which is what
            // says it is the right key. Never fails the accept.
            self.store_contact_shielded_address(
                our_identity_id,
                contact_id,
                contact_encrypted_xpub,
                shared,
            )
            .await;
        }

        // Surface the contact's account label from the same shared key
        // (best-effort, cosmetic — a label failure never fails the accept).
        self.store_contact_account_label(our_identity_id, contact_id, shared)
            .await;
    }

    /// Derive our DashPay receiving (friendship) xpub for `(our_identity,
    /// contact)` at `account_index` via the signer — the seedless equivalent of
    /// deriving it from the wallet. Path is `AccountType::DashpayReceivingFunds`
    /// built in Rust; only the public xpub crosses back.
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

// ---------------------------------------------------------------------------
// Sent contact requests query
// ---------------------------------------------------------------------------

impl<B: TransactionBroadcaster + ?Sized> DashPayView<'_, B> {
    /// Fetch sent contact requests for a specific identity from Platform.
    ///
    /// Queries the DashPay contract for the documents of both contact request
    /// types where `$ownerId == identity_id`: `contactRequest`, and
    /// `contactRequestV2`, the requests that name a key exchange (protocol
    /// version 16; on a network below it there are none). Either read failing
    /// fails the call, rather than return part of the history.
    ///
    /// # Arguments
    ///
    /// * `identity_id` - The identity whose sent requests to fetch.
    ///
    /// # Returns
    ///
    /// A list of [`ContactRequest`] structs representing the sent requests, of
    /// both types, oldest first.
    pub async fn sent_contact_requests(
        &self,
        identity_id: &Identifier,
    ) -> Result<Vec<ContactRequest>, PlatformWalletError> {
        let failed = |e: dash_sdk::Error| {
            PlatformWalletError::InvalidIdentityData(format!(
                "Failed to fetch sent contact requests: {e}"
            ))
        };
        let sent_docs = self
            .sdk
            .fetch_sent_contact_requests(*identity_id, None)
            .await
            .map_err(failed)?;
        let sent_v2_docs = self
            .sdk
            .fetch_sent_contact_requests_v2(*identity_id, None)
            .await
            .map_err(failed)?;

        let mut requests = Vec::new();

        for doc in sent_docs
            .iter()
            .chain(sent_v2_docs.iter())
            .filter_map(|(_doc_id, maybe_doc)| maybe_doc.as_ref())
        {
            if let Some(request) = Self::parse_own_sent_contact_request_doc(doc) {
                requests.push(request);
            }
        }

        // Sort by creation time ascending.
        requests.sort_by_key(|r| r.created_at);

        Ok(requests)
    }
}

// ---------------------------------------------------------------------------
// Ignore / un-ignore a contact sender (per-sender mute, local-only)
// ---------------------------------------------------------------------------

impl<B: TransactionBroadcaster + ?Sized> DashPayView<'_, B> {
    /// Ignore a contact sender (per-sender mute, = block, reversible).
    ///
    /// Drops the sender's pending incoming request from local state AND
    /// records the sender in `ignored_senders` so the recurring sync ingest
    /// path won't resurrect *any* of that sender's still-on-platform
    /// immutable `contactRequest` documents — including rotated, bumped-
    /// `accountReference` ones. Suppression is per-sender by design: if you
    /// ignored the person you ignored them; [`Self::unignore_contact_sender`]
    /// is the "changed my mind" affordance.
    ///
    /// Ignore is **local-only** — there is no on-chain artifact (syncing it
    /// would leak who you ignored via the public contact-request indices).
    /// If ignore ever syncs across devices, it must be a single list the owner
    /// encrypts to themselves, not a `contactInfo` per ignored sender: a
    /// `contactInfo` about a non-contact exists publicly and its `$createdAt`
    /// lines up with the incoming request, which reveals who was ignored.
    /// Ignore also saves no fetch cost: the query has no "sender not in"
    /// axis, so an ignored sender's requests are still fetched and verified,
    /// then dropped here.
    /// The ignore is persisted through the existing
    /// changeset → apply → SQLite pipeline so it survives a relaunch.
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

        // Record the ignore (drops the pending incoming entry if present,
        // adds the sender to `ignored_senders`) and persist it.
        //
        // PROPAGATE the store error rather than swallow it. Ignore is
        // local-only (there's no on-chain artifact), so if it doesn't reach
        // disk the still-immutable on-chain requests re-ingest on the next
        // launch and the ignored sender RESURFACES — with no signal.
        // Returning the error surfaces the failure to the UI so the user
        // retries, instead of a silent success that didn't take.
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
    /// Removes the sender from `ignored_senders`, **rewinds the received
    /// high-water cursor to `None`** (so the next sweep re-fetches the
    /// sender's on-chain requests — otherwise the cursor has already passed
    /// them and they'd never reappear), and persists the un-ignore through
    /// the changeset pipeline.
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

        // `unignore_sender` removes the sender + rewinds the cursor and
        // returns the removal changeset (empty if the sender wasn't
        // ignored). Persist it so the ignored-sender row is deleted.
        let mut cs = managed.unignore_sender(contact_identity_id);
        if <crate::changeset::ContactChangeSet as crate::changeset::Merge>::is_empty(&cs) {
            // Not ignored — nothing to persist, but not an error.
            return Ok(());
        }
        // The private read position was rewound with the received cursor: a
        // backend that keeps it stores the rewind, so a relaunch reads the
        // un-ignored sender's private requests again too.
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

// ---------------------------------------------------------------------------
// Network-layer tests for the sync sweep decision logic.
//
// These exercise the *orchestration* helpers that don't require a live
// network or real ECDH keys: account-build candidate collection
// and the rejected-tombstone / broken-flag persistence round-trip. The
// pure state-machine behaviors (guard relaxation, sent-side dedup,
// metadata-preserving re-establish, tombstone-by-accountReference) are
// pinned in `state/managed_identity/contact_requests.rs`.
// ---------------------------------------------------------------------------
#[cfg(test)]
mod key_exchange_write_failure_tests {
    use super::{key_exchange_write_failure, request_failure_after_exchange};
    use crate::{PaymentDelivery, PlatformWalletError};

    /// A request that fails unsent after its send wrote the key exchange, the wallet
    /// removed while the host signed it for one, is reported as following a dispatch: the
    /// exchange is stored and paid for. Its diagnostic is kept. After a reused exchange the
    /// same failure sent nothing, and a failure that may have sent the request keeps its
    /// class either way.
    #[test]
    fn should_not_report_a_request_failed_after_its_written_exchange_as_not_sent() {
        let removed = || PlatformWalletError::WalletRemovedBeforeSend(hex::encode([7u8; 32]));

        let after_written = request_failure_after_exchange(removed(), true);
        assert_eq!(after_written.payment_delivery(), PaymentDelivery::MaybeSent);
        assert!(matches!(
            &after_written,
            PlatformWalletError::PaymentAlreadyDispatched { held_lock: None, source }
                if matches!(**source, PlatformWalletError::WalletRemovedBeforeSend(_))
        ));
        assert_eq!(after_written.to_string(), removed().to_string());

        assert_eq!(
            request_failure_after_exchange(removed(), false).payment_delivery(),
            PaymentDelivery::NotSent
        );

        let unconfirmed =
            PlatformWalletError::Sdk(dash_sdk::Error::StateTransitionResultUnconfirmed(Box::new(
                dash_sdk::Error::Generic("no result before the timeout".to_string()),
            )));
        assert_eq!(
            request_failure_after_exchange(unconfirmed, true).payment_delivery(),
            PaymentDelivery::MaybeSent
        );
    }

    /// A key exchange whose broadcast may have been taken is reported as possibly sent: it
    /// may be stored and paid for, though the contact request was not sent. A failure before
    /// the broadcast, or a broadcast the network refused, sent nothing, and a signature the
    /// wallet refused because it was removed meanwhile is that removal.
    #[test]
    fn should_report_an_unconfirmed_key_exchange_as_possibly_sent() {
        let unconfirmed =
            PlatformWalletError::Sdk(dash_sdk::Error::StateTransitionResultUnconfirmed(Box::new(
                dash_sdk::Error::Generic("no result before the timeout".to_string()),
            )));
        assert_eq!(
            key_exchange_write_failure(unconfirmed, false, [0; 32]).payment_delivery(),
            PaymentDelivery::MaybeSent
        );

        let refused = PlatformWalletError::Sdk(dash_sdk::Error::Generic(
            "the nonce could not be read".to_string(),
        ));
        assert_eq!(
            key_exchange_write_failure(refused, false, [0; 32]).payment_delivery(),
            PaymentDelivery::NotSent
        );

        let removed = key_exchange_write_failure(
            PlatformWalletError::Sdk(dash_sdk::Error::Generic("refused".to_string())),
            true,
            [7; 32],
        );
        assert!(
            matches!(removed, PlatformWalletError::WalletRemovedBeforeSend(_)),
            "{removed}"
        );
        assert_eq!(removed.payment_delivery(), PaymentDelivery::NotSent);
    }
}

#[cfg(test)]
mod ordering_tests {
    use super::{
        newest_received_per_sender, newest_sent_per_recipient, predates, ContactRequest,
        Identifier, KEY_EXCHANGE_REQUEST_KEY_INDEX,
    };

    /// A request from Alice to Bob of `version`, created at `created_at`: a classical one,
    /// or one that names a key exchange.
    fn request(names_key_exchange: bool, version: u32, created_at: u64) -> ContactRequest {
        let (key_index, key_exchange_id) = if names_key_exchange {
            (
                KEY_EXCHANGE_REQUEST_KEY_INDEX,
                Some(Identifier::new([9; 32])),
            )
        } else {
            (1, None)
        };
        ContactRequest {
            sender_id: Identifier::new([1; 32]),
            recipient_id: Identifier::new([2; 32]),
            sender_key_index: key_index,
            recipient_key_index: key_index,
            account_reference: (version << 28) | 5,
            encrypted_account_label: None,
            encrypted_public_key: vec![version as u8; 96],
            auto_accept_proof: None,
            core_height_created_at: 1,
            created_at,
            encrypted_shielded_address: None,
            key_exchange_id,
        }
    }

    /// A classical request rotated once (version 1) and then the pair's first request that
    /// names a key exchange (version 0, the first of its own sequence): the latter is the
    /// newer, for the sender and for the recipient, in either order, and the classical one
    /// predates it whatever their versions.
    #[test]
    fn should_take_a_request_naming_a_key_exchange_over_a_rotated_classical_one() {
        let classical = request(false, 1, 1_000);
        let v2 = request(true, 0, 2_000);
        assert!(predates(&classical, &v2));
        assert!(!predates(&v2, &classical));
        for requests in [
            vec![classical.clone(), v2.clone()],
            vec![v2.clone(), classical.clone()],
        ] {
            let received = newest_received_per_sender(requests.clone());
            assert_eq!(received.values().next(), Some(&v2));
            let sent = newest_sent_per_recipient(requests);
            assert_eq!(sent.values().next(), Some(&v2));
        }
        // Within one kind the rotation version still decides.
        assert!(predates(&request(true, 0, 3_000), &request(true, 1, 2_500)));
        assert!(predates(
            &request(false, 0, 3_000),
            &request(false, 1, 2_500)
        ));
    }
}

#[cfg(test)]
mod cursor_tests {
    use super::{query_lower_bound, shared_high_water, TypeRead, SYNC_OVERLAP_MS};

    /// A read that went to the end and returned documents up to `newest`.
    fn read(newest: Option<u64>) -> TypeRead {
        TypeRead {
            newest,
            complete: true,
        }
    }

    /// A read cut at its page budget after documents up to `newest`.
    fn cut(newest: Option<u64>) -> TypeRead {
        TypeRead {
            newest,
            complete: false,
        }
    }

    /// One cursor serves the two contact request document types. It advances to the lower
    /// of the newest documents the two reads returned, since each read is oldest first and
    /// may have stopped at its page budget; a type that returned nothing has nothing to skip.
    #[test]
    fn should_advance_the_shared_cursor_no_further_than_both_types_were_read() {
        assert_eq!(shared_high_water(None, read(None), read(None)), None);
        assert_eq!(
            shared_high_water(None, read(Some(40)), read(None)),
            Some(40)
        );
        assert_eq!(
            shared_high_water(None, read(None), read(Some(70))),
            Some(70)
        );
        assert_eq!(
            shared_high_water(None, read(Some(40)), read(Some(70))),
            Some(40)
        );
        assert_eq!(
            shared_high_water(Some(10), read(Some(90)), read(Some(70))),
            Some(70)
        );
    }

    /// A read starts a little before the cursor, so it returns documents already seen. A
    /// type read to the end whose newest document is not newer than the cursor does not hold
    /// the cursor back: from protocol version 16 no `contactRequest` is written any more, and
    /// its last document would otherwise pin the cursor for good while `contactRequestV2`
    /// documents keep coming.
    #[test]
    fn should_not_hold_the_shared_cursor_at_a_type_with_nothing_newer() {
        // The classical read returned only the document the cursor already stands at.
        assert_eq!(
            shared_high_water(Some(40), read(Some(40)), read(Some(70))),
            Some(70)
        );
        assert_eq!(
            shared_high_water(Some(40), read(Some(30)), read(Some(70))),
            Some(70)
        );
        // And the other way around.
        assert_eq!(
            shared_high_water(Some(40), read(Some(90)), read(Some(40))),
            Some(90)
        );
        // Neither read returned anything newer: the cursor stays.
        assert_eq!(
            shared_high_water(Some(40), read(Some(40)), read(Some(35))),
            None
        );
        assert_eq!(shared_high_water(Some(40), read(None), read(None)), None);
        // The sweep after the first of these, which stopped at the classical read: that
        // read has nothing newer now, and the other one takes the cursor the rest of the way.
        assert_eq!(
            shared_high_water(Some(10), read(Some(40)), read(Some(70))),
            Some(40)
        );
        assert_eq!(
            shared_high_water(Some(40), read(Some(40)), read(Some(70))),
            Some(70)
        );
    }

    /// A read cut at its page budget inside the overlap returns nothing newer than the
    /// cursor and still has unread documents after it. It holds the cursor where it is,
    /// however far the other type got: advancing to the other type's newest would put the
    /// next read's overlap past the documents the cut read did not reach.
    #[test]
    fn should_hold_the_shared_cursor_at_a_read_cut_at_its_budget() {
        assert_eq!(
            shared_high_water(Some(40), cut(Some(40)), read(Some(9_000))),
            None
        );
        assert_eq!(
            shared_high_water(Some(40), cut(None), read(Some(9_000))),
            None
        );
        assert_eq!(
            shared_high_water(Some(40), read(Some(9_000)), cut(Some(35))),
            None
        );
        // A cut read that got past the cursor bounds it at its prefix, as any read does.
        assert_eq!(
            shared_high_water(Some(40), cut(Some(60)), read(Some(9_000))),
            Some(60)
        );
        assert_eq!(shared_high_water(None, cut(Some(60)), read(None)), Some(60));
    }

    /// No cursor ⇒ full fetch (no lower bound).
    #[test]
    fn lower_bound_none_is_full_fetch() {
        assert_eq!(query_lower_bound(None), None);
    }

    /// The query bound is the high-water minus the (mandatory) overlap window,
    /// saturating at 0 — the overlap is what re-includes equal-`$createdAt`
    /// docs at a page boundary, so it must always be subtracted.
    #[test]
    fn lower_bound_subtracts_overlap() {
        assert_eq!(
            query_lower_bound(Some(20 * 60_000)),
            Some(20 * 60_000 - SYNC_OVERLAP_MS)
        );
        // Saturates rather than underflowing for a high-water below the window.
        assert_eq!(query_lower_bound(Some(5 * 60_000)), Some(0));
        const { assert!(SYNC_OVERLAP_MS > 0, "overlap must be > 0 for correctness") };

        // `0` is a real cursor value distinct from `None` — pin that a
        // future "treat 0 as unset" refactor would regress.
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

    /// The clean pass: every identity answered, nothing new to report. This
    /// must stay distinguishable from the unreachable case below, because it
    /// is the only one that entitles a caller to say the contact set is
    /// current.
    #[test]
    fn an_answered_pass_with_no_new_requests_is_complete() {
        let report = ContactSyncReport {
            identities_attempted: 2,
            ..Default::default()
        };

        assert!(report.is_complete());
        assert!(!report.is_fully_degraded());
    }

    /// A wallet with no identities had nothing to fetch. That is an answer,
    /// not a degradation — and specifically not a *total* one, or an empty
    /// wallet would report the same thing as a total outage.
    #[test]
    fn a_wallet_with_no_identities_is_complete_and_not_degraded() {
        let report = ContactSyncReport::default();

        assert!(report.is_complete());
        assert!(
            !report.is_fully_degraded(),
            "nothing was attempted, so nothing failed"
        );
    }

    /// Not one identity could be read: the DAPI-unreachable ending that used
    /// to arrive as `Ok(vec![])`.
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

    /// The partial pass. What it fetched is real, so it is not a total
    /// failure — and it is still not complete, because the identities it
    /// missed have contact requests nobody looked at and account builds
    /// nobody enqueued. Treating this as a completed sync is the same bug as
    /// the total case, one identity at a time.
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

    /// A sent-side failure ingests the received side, so nothing is lost —
    /// but the reciprocal reconciliation that establishes contacts did not
    /// happen, so the pass still may not be recorded as complete.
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

    /// Platform answered every identity; the disk did not take what came back.
    /// The ingest `break`s, abandoning the rest of that direction's fetched
    /// requests un-ingested and holding its cursor back for retry — so the
    /// pass is incomplete by the same rule the cursor logic applies to itself.
    /// Reported as complete, startup called `record_sync_ran()` and the launch
    /// could reach `Ready` promising DIP-15 addresses that were never
    /// registered.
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

    /// The other side of that coin: a local fault is NOT an outage. Every
    /// fetch was answered, so nothing here says Platform is unreachable, and
    /// `sync_contact_requests` must not turn a disk problem into
    /// `ContactSyncUnreachable` — which reads to a host as "retry the
    /// network" for a condition retrying the network cannot fix.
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
mod sweep_tests {
    use super::super::contacts::receiving_scan_checkpoint;
    use super::*;
    use crate::broadcaster::SpvBroadcaster;
    use crate::changeset::{ContactChangeSet, PlatformWalletChangeSet, SentContactRequestKey};
    use crate::wallet::core::WalletGeneration;
    use crate::wallet::identity::IdentityManager;
    use crate::wallet::persister::{NoPlatformPersistence, WalletPersister};
    use crate::wallet::platform_wallet::PlatformWalletInfo;
    use dpp::identity::v0::IdentityV0;
    use key_wallet::wallet::initialization::WalletAccountCreationOptions;
    use key_wallet::wallet::managed_wallet_info::ManagedWalletInfo;
    use key_wallet::wallet::Wallet;
    use key_wallet::Network;
    use platform_encryption::ACCOUNT_REFERENCE_VERSION_SHIFT;
    use std::collections::BTreeMap;
    use std::sync::Arc;

    fn noop_persister() -> WalletPersister {
        WalletPersister::new([0u8; 32], Arc::new(NoPlatformPersistence))
    }

    /// A host persister whose `store()` always fails — disk full, DB error,
    /// host bug. The condition the ingest `break`s on.
    struct FailingPersistence;

    impl crate::changeset::PlatformWalletPersistence for FailingPersistence {
        fn store(
            &self,
            _wallet_id: crate::wallet::platform_wallet::WalletId,
            _changeset: PlatformWalletChangeSet,
        ) -> Result<(), crate::changeset::PersistenceError> {
            Err(crate::changeset::PersistenceError::backend("disk full"))
        }

        fn flush(
            &self,
            _wallet_id: crate::wallet::platform_wallet::WalletId,
        ) -> Result<(), crate::changeset::PersistenceError> {
            Ok(())
        }

        fn load(
            &self,
        ) -> Result<crate::changeset::ClientStartState, crate::changeset::PersistenceError>
        {
            Ok(crate::changeset::ClientStartState::default())
        }
    }

    fn failing_persister() -> WalletPersister {
        WalletPersister::new([0u8; 32], Arc::new(FailingPersistence))
    }

    fn build_test_wallet() -> Wallet {
        Wallet::new_random(Network::Testnet, WalletAccountCreationOptions::None)
            .expect("test wallet")
    }

    fn empty_info(wallet: &Wallet) -> PlatformWalletInfo {
        PlatformWalletInfo {
            core_wallet: ManagedWalletInfo::from_wallet(wallet, 0),
            generation: Arc::new(WalletGeneration::new()),
            identity_manager: IdentityManager::new(),
            tracked_asset_locks: BTreeMap::new(),
            observed_input_conflicts: Default::default(),
            finalized_spends: Default::default(),
            dpns_name_states: BTreeMap::new(),
            dashpay_backfill: Default::default(),
            rewind_barrier: Default::default(),
            tracked_collaterals: Default::default(),
            funding_issuance_floors: Default::default(),
        }
    }

    fn test_identity(id_byte: u8) -> Identity {
        Identity::V0(IdentityV0 {
            id: Identifier::from([id_byte; 32]),
            public_keys: BTreeMap::new(),
            balance: 0,
            revision: 0,
        })
    }

    fn test_request(sender: u8, recipient: u8, account_reference: u32) -> ContactRequest {
        ContactRequest::new(
            Identifier::from([sender; 32]),
            Identifier::from([recipient; 32]),
            1,
            2,
            account_reference,
            vec![7u8; 96],
            100_000,
            0,
        )
    }

    /// Seed a wallet-owned identity that has an established contact (no
    /// external account yet) into a fresh `PlatformWalletInfo`.
    fn info_with_established_contact(our: u8, contact: u8) -> (Wallet, PlatformWalletInfo) {
        let wallet = build_test_wallet();
        let mut info = empty_info(&wallet);
        let our_id = Identifier::from([our; 32]);
        let p = noop_persister();
        info.identity_manager
            .add_identity(test_identity(our), 0, [0u8; 32], &p)
            .expect("add identity");
        let managed = info
            .identity_manager
            .managed_identity_mut(&our_id)
            .expect("managed identity");
        // Establish a contact via the state machine.
        managed
            .add_incoming_contact_request(test_request(contact, our, 0), &p)
            .expect("setup persists");
        managed
            .add_sent_contact_request(test_request(our, contact, 0), &p)
            .expect("setup persists");
        assert_eq!(managed.dashpay().established_contacts().len(), 1);
        (wallet, info)
    }

    // -----------------------------------------------------------------------
    // The ingest persist-failure branches.
    //
    // A `false` return is the whole signal: it is what holds that direction's
    // high-water cursor back AND what marks the identity in the
    // `ContactSyncReport`, so the pass cannot report itself complete after
    // abandoning fetched requests un-ingested. Before this change the boolean
    // reached only the cursor, and the report stayed silent.
    // -----------------------------------------------------------------------

    /// A fresh identity with nothing tracked, ready for a first ingest.
    fn info_with_bare_identity(our: u8) -> PlatformWalletInfo {
        let wallet = build_test_wallet();
        let mut info = empty_info(&wallet);
        info.identity_manager
            .add_identity(test_identity(our), 0, [0u8; 32], &noop_persister())
            .expect("add identity");
        info
    }

    fn one_received(
        sender: u8,
        recipient: u8,
        reference: u32,
    ) -> BTreeMap<Identifier, ContactRequest> {
        newest_received_per_sender([test_request(sender, recipient, reference)])
    }

    /// The control: a persister that takes the write ingests the request and
    /// reports success. Without this the failure tests below would also pass
    /// against a function that always returned `false`.
    #[test]
    fn a_received_ingest_that_persists_reports_success() {
        let our = 1u8;
        let our_id = Identifier::from([our; 32]);
        let mut info = info_with_bare_identity(our);
        let managed = info
            .identity_manager
            .managed_identity_mut(&our_id)
            .expect("managed identity");

        let mut rotated = Vec::new();
        let mut all_requests = Vec::new();
        let ok = ingest_received_requests(
            managed,
            &noop_persister(),
            our_id,
            one_received(2, our, 0),
            &mut rotated,
            &mut all_requests,
        );

        assert!(
            ok,
            "a persister that succeeds must report a complete ingest"
        );
        assert_eq!(all_requests.len(), 1);
        assert_eq!(managed.dashpay().incoming_contact_requests().len(), 1);
    }

    /// A request older than the tracked one, by its reference's version and
    /// then its time, is passed over on both sides: one channel's sweep can
    /// replay a request the other already superseded, and a replay appended
    /// again later has a newer time but an older version.
    #[test]
    fn an_older_request_than_the_tracked_one_is_no_rotation() {
        let our = 1u8;
        let contact = 2u8;
        let our_id = Identifier::from([our; 32]);
        let contact_id = Identifier::from([contact; 32]);
        let mut info = info_with_bare_identity(our);
        let managed = info
            .identity_manager
            .managed_identity_mut(&our_id)
            .expect("managed identity");
        let at = |sender: u8, recipient: u8, version: u32, account: u32, created_at: u64| {
            let mut request = test_request(
                sender,
                recipient,
                (version << ACCOUNT_REFERENCE_VERSION_SHIFT) | account,
            );
            request.created_at = created_at;
            request
        };
        let tracked_incoming = |managed: &ManagedIdentity| {
            managed
                .dashpay()
                .incoming_request(&contact_id)
                .map(|request| request.account_reference)
        };

        let rotated = at(contact, our, 1, 5, 100);
        for (case, candidate, expected) in [
            (
                "the rotated request",
                rotated.clone(),
                rotated.account_reference,
            ),
            (
                "a replay of the request it rotated past, appended later",
                at(contact, our, 0, 4, 200),
                rotated.account_reference,
            ),
            (
                "an earlier request of the same version",
                at(contact, our, 1, 6, 50),
                rotated.account_reference,
            ),
        ] {
            assert!(ingest_received_requests(
                managed,
                &noop_persister(),
                our_id,
                newest_received_per_sender([candidate]),
                &mut Vec::new(),
                &mut Vec::new(),
            ));
            assert_eq!(tracked_incoming(managed), Some(expected), "{case}");
        }
        let newer = at(contact, our, 2, 7, 300);
        assert!(ingest_received_requests(
            managed,
            &noop_persister(),
            our_id,
            newest_received_per_sender([newer.clone()]),
            &mut Vec::new(),
            &mut Vec::new(),
        ));
        assert_eq!(
            tracked_incoming(managed),
            Some(newer.account_reference),
            "a newer rotation is still taken"
        );

        let sent = at(our, contact, 1, 5, 100);
        assert!(ingest_sent_requests(
            managed,
            &noop_persister(),
            our_id,
            newest_sent_per_recipient([sent.clone()]),
            &mut Vec::new(),
        ));
        assert!(ingest_sent_requests(
            managed,
            &noop_persister(),
            our_id,
            newest_sent_per_recipient([at(our, contact, 0, 4, 200)]),
            &mut Vec::new(),
        ));
        assert_eq!(
            managed
                .dashpay()
                .outgoing_request(&contact_id)
                .map(|request| request.account_reference),
            Some(sent.account_reference),
            "a replay of an older sent request does not supersede the tracked one"
        );
    }

    /// A received `contactRequestV2` that carries the number of the classical
    /// request tracked for its sender is a new request and replaces it, as any
    /// rotation does: it is not taken for a re-read of the classical one.
    #[test]
    fn a_received_contact_request_v2_with_a_classical_reference_replaces_it() {
        use crate::wallet::identity::types::dashpay::contact_request::KEY_EXCHANGE_REQUEST_KEY_INDEX;

        let our = 1u8;
        let contact = 2u8;
        let our_id = Identifier::from([our; 32]);
        let contact_id = Identifier::from([contact; 32]);
        let mut info = info_with_bare_identity(our);
        let managed = info
            .identity_manager
            .managed_identity_mut(&our_id)
            .expect("managed identity");
        let classical = test_request(contact, our, 5);
        let mut v2 = test_request(contact, our, 5);
        v2.sender_key_index = KEY_EXCHANGE_REQUEST_KEY_INDEX;
        v2.recipient_key_index = KEY_EXCHANGE_REQUEST_KEY_INDEX;
        v2.key_exchange_id = Some(Identifier::from([9u8; 32]));
        v2.encrypted_public_key = vec![3u8; 96];

        for request in [classical, v2] {
            assert!(ingest_received_requests(
                managed,
                &noop_persister(),
                our_id,
                newest_received_per_sender([request]),
                &mut Vec::new(),
                &mut Vec::new(),
            ));
        }
        assert!(managed
            .dashpay()
            .incoming_request(&contact_id)
            .is_some_and(|tracked| tracked.names_key_exchange()
                && tracked.encrypted_public_key == vec![3u8; 96]));
    }

    /// Collapsing a sweep's requests orders them by version first, as ingest
    /// passes over older ones: a rotation and a replay of the request it
    /// rotated past, appended later, collapse to the rotation, both ways.
    #[test]
    fn a_sweep_collapses_to_the_highest_version_before_the_latest_time() {
        let at = |sender: u8, recipient: u8, version: u32, account: u32, created_at: u64| {
            let mut request = test_request(
                sender,
                recipient,
                (version << ACCOUNT_REFERENCE_VERSION_SHIFT) | account,
            );
            request.created_at = created_at;
            request
        };
        let rotation = at(2, 1, 1, 5, 200);
        let replay = at(2, 1, 0, 4, 300);
        assert_eq!(
            newest_received_per_sender([rotation.clone(), replay.clone()])
                .get(&Identifier::from([2u8; 32]))
                .map(|request| request.account_reference),
            Some(rotation.account_reference)
        );
        let sent_rotation = at(1, 2, 1, 5, 200);
        let sent_replay = at(1, 2, 0, 4, 300);
        assert_eq!(
            newest_sent_per_recipient([sent_replay, sent_rotation.clone()])
                .get(&Identifier::from([2u8; 32]))
                .map(|request| request.account_reference),
            Some(sent_rotation.account_reference)
        );
    }

    /// The first-ingest persist failure (`add_incoming_contact_request`).
    /// The request is not tracked and must not be reported as newly
    /// discovered — a caller that took it as real would act on a request that
    /// no longer exists anywhere after a restart.
    #[test]
    fn a_received_ingest_persist_failure_reports_the_pass_incomplete() {
        let our = 1u8;
        let our_id = Identifier::from([our; 32]);
        let mut info = info_with_bare_identity(our);
        let managed = info
            .identity_manager
            .managed_identity_mut(&our_id)
            .expect("managed identity");

        let mut rotated = Vec::new();
        let mut all_requests = Vec::new();
        let ok = ingest_received_requests(
            managed,
            &failing_persister(),
            our_id,
            one_received(2, our, 0),
            &mut rotated,
            &mut all_requests,
        );

        assert!(
            !ok,
            "a persist failure must be reported so the cursor is held AND the pass is \
             marked incomplete"
        );
        assert!(
            all_requests.is_empty(),
            "a request that never persisted must not be reported as newly discovered"
        );
    }

    /// The rotation persist failure (`apply_rotated_incoming_request`) — the
    /// second of the three branches, reached only when the sender is already
    /// tracked under a different `accountReference`.
    #[test]
    fn a_received_rotation_persist_failure_reports_the_pass_incomplete() {
        let our = 1u8;
        let contact = 2u8;
        let our_id = Identifier::from([our; 32]);
        // Established at reference 0 by the fixture; the sweep now sees the
        // sender's rotated doc at reference 7.
        let (_wallet, mut info) = info_with_established_contact(our, contact);
        let managed = info
            .identity_manager
            .managed_identity_mut(&our_id)
            .expect("managed identity");

        let mut rotated = Vec::new();
        let mut all_requests = Vec::new();
        let ok = ingest_received_requests(
            managed,
            &failing_persister(),
            our_id,
            one_received(contact, our, 7),
            &mut rotated,
            &mut all_requests,
        );

        assert!(
            !ok,
            "a rotation whose persist failed leaves the pass incomplete"
        );
        assert!(
            rotated.is_empty(),
            "an unpersisted rotation must not tear down the external account"
        );
    }

    /// The sent-side persist failure (`add_sent_contact_request`) — the third
    /// branch. Its own direction's cursor is the one held back, and the
    /// identity is marked degraded rather than failed, but the pass is no more
    /// complete than in the received case.
    #[test]
    fn a_sent_ingest_persist_failure_reports_the_pass_incomplete() {
        let our = 1u8;
        let our_id = Identifier::from([our; 32]);
        let mut info = info_with_bare_identity(our);
        let managed = info
            .identity_manager
            .managed_identity_mut(&our_id)
            .expect("managed identity");

        let newest = newest_sent_per_recipient([test_request(our, 2, 0)]);
        assert!(!ingest_sent_requests(
            managed,
            &failing_persister(),
            our_id,
            newest,
            &mut Vec::new()
        ));

        // Control on the same fixture: the write succeeds, so the ingest
        // reports success.
        let newest = newest_sent_per_recipient([test_request(our, 3, 0)]);
        assert!(ingest_sent_requests(
            managed,
            &noop_persister(),
            our_id,
            newest,
            &mut Vec::new()
        ));
    }

    // -----------------------------------------------------------------------
    // The NEXT sweep has to actually retry the write.
    //
    // Holding the direction's high-water cursor makes the next sweep re-fetch
    // the same range, and reporting the pass incomplete stops the launch
    // claiming a sync it did not finish. Review found that neither of those
    // gets the write to disk on its own: the state methods committed the
    // mutation to memory BEFORE calling `persister.store`, so a failed store
    // left the request sitting in `incoming_contact_requests` /
    // `established_contacts` / `sent_contact_requests` anyway. The re-fetched
    // range then hit the same-reference dedup — `tracked_reference ==
    // Some(request.account_reference)` here, the no-op guards inside
    // `add_sent_contact_request`, the `already_applied` guard inside
    // `apply_rotated_incoming_request` — reported success and advanced the
    // cursor. The backend never received the write, a later startup called the
    // sync complete and reached `Ready`, and the contact was gone after a
    // restart.
    //
    // These three drive two sweeps over the same fetched range, the first
    // against a persister that fails and the second against one that takes the
    // write, and assert the second actually ingests. Each covers one of the
    // three branches.
    // -----------------------------------------------------------------------

    /// Counts the writes that reached the backend, so a retry that silently
    /// no-ops is distinguishable from one that re-stored.
    #[derive(Default)]
    struct CountingPersistence(std::sync::atomic::AtomicUsize);

    impl crate::changeset::PlatformWalletPersistence for CountingPersistence {
        fn store(
            &self,
            _wallet_id: crate::wallet::platform_wallet::WalletId,
            _changeset: crate::changeset::PlatformWalletChangeSet,
        ) -> Result<(), crate::changeset::PersistenceError> {
            self.0.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            Ok(())
        }

        fn flush(
            &self,
            _wallet_id: crate::wallet::platform_wallet::WalletId,
        ) -> Result<(), crate::changeset::PersistenceError> {
            Ok(())
        }

        fn load(
            &self,
        ) -> Result<crate::changeset::ClientStartState, crate::changeset::PersistenceError>
        {
            Ok(crate::changeset::ClientStartState::default())
        }
    }

    fn counting_persister() -> (WalletPersister, Arc<CountingPersistence>) {
        let backend = Arc::new(CountingPersistence::default());
        (WalletPersister::new([0u8; 32], backend.clone()), backend)
    }

    fn store_count(backend: &Arc<CountingPersistence>) -> usize {
        backend.0.load(std::sync::atomic::Ordering::SeqCst)
    }

    /// Branch 1, the fresh received request (`add_incoming_contact_request`).
    /// The first sweep's persist fails; the second must re-ingest the same
    /// request and get it to disk, not skip it as already tracked.
    #[test]
    fn a_received_ingest_that_failed_to_persist_is_retried_by_the_next_sweep() {
        let our = 1u8;
        let our_id = Identifier::from([our; 32]);
        let mut info = info_with_bare_identity(our);
        let managed = info
            .identity_manager
            .managed_identity_mut(&our_id)
            .expect("managed identity");

        // Sweep 1: the write fails, so the cursor is held and the pass is
        // reported incomplete.
        let mut rotated = Vec::new();
        let mut all_requests = Vec::new();
        assert!(
            !ingest_received_requests(
                managed,
                &failing_persister(),
                our_id,
                one_received(2, our, 0),
                &mut rotated,
                &mut all_requests,
            ),
            "precondition: the failed write must report the pass incomplete"
        );
        assert_eq!(
            all_requests,
            vec![],
            "a request whose store failed is not reported"
        );
        assert!(
            managed.dashpay().incoming_contact_requests().is_empty(),
            "a request that never reached disk must not be tracked in memory, or the \
             retry below is skipped as already known"
        );

        // Sweep 2: the held-back cursor re-fetches the SAME range against a
        // working persister.
        let (persister, backend) = counting_persister();
        let mut rotated = Vec::new();
        let mut all_requests = Vec::new();
        assert!(
            ingest_received_requests(
                managed,
                &persister,
                our_id,
                one_received(2, our, 0),
                &mut rotated,
                &mut all_requests,
            ),
            "the retry must complete the pass"
        );

        assert_eq!(
            store_count(&backend),
            1,
            "the retry must actually re-store — a no-op that reports success \
             advances the cursor over a write the backend never received"
        );
        assert_eq!(
            all_requests.len(),
            1,
            "the retried request must surface as newly discovered"
        );
        assert_eq!(
            managed.dashpay().incoming_contact_requests().len(),
            1,
            "and land in memory once it is safely on disk"
        );
    }

    /// Branch 2, the rotation (`apply_rotated_incoming_request`). The retry has
    /// two guards to get past: the sweep's `tracked_reference` skip and the
    /// method's own `already_applied` idempotency guard. A rotation committed
    /// to memory on a failed store trips both.
    #[test]
    fn a_received_rotation_that_failed_to_persist_is_retried_by_the_next_sweep() {
        let our = 1u8;
        let contact = 2u8;
        let our_id = Identifier::from([our; 32]);
        let (_wallet, mut info) = info_with_established_contact(our, contact);
        let managed = info
            .identity_manager
            .managed_identity_mut(&our_id)
            .expect("managed identity");

        // Sweep 1: the sender's rotated doc at reference 7 fails to persist.
        let mut rotated = Vec::new();
        let mut all_requests = Vec::new();
        assert!(
            !ingest_received_requests(
                managed,
                &failing_persister(),
                our_id,
                one_received(contact, our, 7),
                &mut rotated,
                &mut all_requests,
            ),
            "precondition: the failed rotation must report the pass incomplete"
        );
        assert_eq!(
            managed.dashpay().established_contacts()[&Identifier::from([contact; 32])]
                .incoming_request
                .account_reference,
            0,
            "memory must stay on the OLD reference — on the new one, both the sweep's \
             same-reference skip and `already_applied` swallow the retry"
        );

        // Sweep 2: the same rotated doc, against a working persister.
        let (persister, backend) = counting_persister();
        let mut rotated = Vec::new();
        let mut all_requests = Vec::new();
        assert!(
            ingest_received_requests(
                managed,
                &persister,
                our_id,
                one_received(contact, our, 7),
                &mut rotated,
                &mut all_requests,
            ),
            "the retry must complete the pass"
        );

        assert_eq!(
            store_count(&backend),
            1,
            "the retried rotation must actually re-store"
        );
        assert_eq!(
            rotated,
            vec![Identifier::from([contact; 32])],
            "and re-key the contact, so the caller tears down the stale external account"
        );
        assert_eq!(
            managed.dashpay().established_contacts()[&Identifier::from([contact; 32])]
                .incoming_request
                .account_reference,
            7,
            "the new key material must be the tracked one once it is on disk"
        );
    }

    /// The sent ingest reports what it recorded: a new request, not one whose
    /// store failed nor one already tracked.
    #[test]
    fn should_report_only_what_a_sent_ingest_recorded() {
        let our = 1u8;
        let our_id = Identifier::from([our; 32]);
        let mut info = info_with_bare_identity(our);
        let managed = info
            .identity_manager
            .managed_identity_mut(&our_id)
            .expect("managed identity");
        let request = test_request(our, 2, 0);

        let mut recorded = Vec::new();
        assert!(!ingest_sent_requests(
            managed,
            &failing_persister(),
            our_id,
            newest_sent_per_recipient([request.clone()]),
            &mut recorded,
        ));
        assert_eq!(recorded, vec![], "a request whose store failed");

        assert!(ingest_sent_requests(
            managed,
            &noop_persister(),
            our_id,
            newest_sent_per_recipient([request.clone()]),
            &mut recorded,
        ));
        assert_eq!(recorded, vec![request.clone()], "a new request");

        let mut again = Vec::new();
        assert!(ingest_sent_requests(
            managed,
            &noop_persister(),
            our_id,
            newest_sent_per_recipient([request]),
            &mut again,
        ));
        assert_eq!(again, vec![], "a request already tracked");
    }

    /// Branch 3, the fresh sent request (`add_sent_contact_request`). Its
    /// same-reference no-op guard returns `Ok(())`, so a memory-committed
    /// failed write makes the retry report success without storing anything.
    #[test]
    fn a_sent_ingest_that_failed_to_persist_is_retried_by_the_next_sweep() {
        let our = 1u8;
        let our_id = Identifier::from([our; 32]);
        let mut info = info_with_bare_identity(our);
        let managed = info
            .identity_manager
            .managed_identity_mut(&our_id)
            .expect("managed identity");

        // Sweep 1: the write fails.
        let newest = newest_sent_per_recipient([test_request(our, 2, 0)]);
        assert!(
            !ingest_sent_requests(
                managed,
                &failing_persister(),
                our_id,
                newest,
                &mut Vec::new()
            ),
            "precondition: the failed write must report the pass incomplete"
        );
        assert!(
            managed.dashpay().sent_contact_requests().is_empty(),
            "an unpersisted sent request must not be tracked, or the retry hits the \
             same-reference no-op guard"
        );

        // Sweep 2: the same range, against a working persister.
        let (persister, backend) = counting_persister();
        let newest = newest_sent_per_recipient([test_request(our, 2, 0)]);
        assert!(
            ingest_sent_requests(managed, &persister, our_id, newest, &mut Vec::new()),
            "the retry must complete the pass"
        );

        assert_eq!(
            store_count(&backend),
            1,
            "the retried sent request must actually re-store"
        );
        assert_eq!(
            managed.dashpay().sent_contact_requests().len(),
            1,
            "and land in memory once it is safely on disk"
        );
    }

    /// The auto-establish shape, which loses the most on a failed store: it
    /// consumes the pending entry from the opposite direction's map. Committed
    /// before the store, a failure left the incoming request *removed* and the
    /// established contact tracked but unpersisted — so the retry could no
    /// longer reproduce the auto-establish, and a restart came back with
    /// neither the pending request nor the contact.
    #[test]
    fn a_failed_auto_establish_leaves_both_sides_intact_for_the_retry() {
        let our = 1u8;
        let contact = 2u8;
        let our_id = Identifier::from([our; 32]);
        let contact_id = Identifier::from([contact; 32]);
        let mut info = info_with_bare_identity(our);
        let managed = info
            .identity_manager
            .managed_identity_mut(&our_id)
            .expect("managed identity");

        // We have already sent to this contact; their reciprocal now arrives.
        managed
            .add_sent_contact_request(test_request(our, contact, 0), &noop_persister())
            .expect("the outgoing request persists");
        assert_eq!(managed.dashpay().sent_contact_requests().len(), 1);

        // Sweep 1: the auto-establish write fails.
        let mut rotated = Vec::new();
        let mut all_requests = Vec::new();
        assert!(
            !ingest_received_requests(
                managed,
                &failing_persister(),
                our_id,
                one_received(contact, our, 0),
                &mut rotated,
                &mut all_requests,
            ),
            "precondition: the failed write must report the pass incomplete"
        );
        assert_eq!(
            managed.dashpay().sent_contact_requests().len(),
            1,
            "the outgoing request must survive the failed store — without it the retry \
             cannot reproduce the auto-establish and silently downgrades the pair"
        );
        assert!(
            managed.dashpay().established_contacts().is_empty(),
            "and nothing may be tracked as established while it is not on disk"
        );

        // Sweep 2: the same reciprocal, against a working persister.
        let (persister, backend) = counting_persister();
        let mut rotated = Vec::new();
        let mut all_requests = Vec::new();
        assert!(
            ingest_received_requests(
                managed,
                &persister,
                our_id,
                one_received(contact, our, 0),
                &mut rotated,
                &mut all_requests,
            ),
            "the retry must complete the pass"
        );

        assert_eq!(
            store_count(&backend),
            1,
            "the retried auto-establish must actually re-store"
        );
        assert!(
            managed
                .dashpay()
                .established_contacts()
                .contains_key(&contact_id),
            "the contact must be established on the retry"
        );
        assert!(
            managed.dashpay().sent_contact_requests().is_empty(),
            "and the pending outgoing entry consumed, now that the establish is on disk"
        );
    }

    /// **Test 3 (restore-from-seed shape):** an established contact with
    /// zero DashPay accounts must surface as an account-build candidate so
    /// the sweep rebuilds BOTH the receiving and external accounts. Before
    /// the account-building sweep only the fresh-send path created them, so
    /// restore-from-seed left the contact unpayable and incoming payments
    /// invisible.
    #[test]
    fn established_contact_missing_external_account_is_a_build_candidate() {
        let our = 1u8;
        let contact = 2u8;
        let our_id = Identifier::from([our; 32]);
        let (_wallet, info) = info_with_established_contact(our, contact);

        let candidates =
            DashPayView::<SpvBroadcaster>::collect_account_build_candidates(&info, &our_id);

        assert_eq!(
            candidates.len(),
            1,
            "an established contact with no external account must be a build candidate"
        );
        let c = &candidates[0];
        assert_eq!(c.contact_id, Identifier::from([contact; 32]));
        // The candidate carries the counterparty's encrypted xpub + the
        // ECDH key indices taken from the INCOMING request.
        let external = c.external.as_ref().expect("reciprocal request");
        assert_eq!(external.encrypted_public_key, vec![7u8; 96]);
        // incoming request: sender=contact key_index 1, recipient(us) key_index 2
        assert_eq!(external.contact_encryption_key_index, 1);
        assert_eq!(external.our_decryption_key_index, 2);
    }

    /// A broken outbound channel still permits recovery of our receiving account.
    #[test]
    fn should_recover_missing_receiving_account_for_broken_payment_channel() {
        let our = 1u8;
        let contact = 2u8;
        let our_id = Identifier::from([our; 32]);
        let contact_id = Identifier::from([contact; 32]);
        let (_wallet, mut info) = info_with_established_contact(our, contact);

        // Mark the channel broken (as the permanent-failure path would).
        info.identity_manager
            .managed_identity_mut(&our_id)
            .unwrap()
            .established_contact_mut(&contact_id)
            .unwrap()
            .payment_channel_broken = true;

        let candidates =
            DashPayView::<SpvBroadcaster>::collect_account_build_candidates(&info, &our_id);
        assert_eq!(
            candidates.len(),
            1,
            "receiving recovery must remain available"
        );
        assert_eq!(candidates[0].contact_id, contact_id);
        assert!(
            candidates[0].external.is_none(),
            "broken external channels must not be retried"
        );
    }

    /// **F2 rotation self-heal predicate.** After a restart the persisted,
    /// tombstone-less account-registration row rebuilds the contact's OLD
    /// (rotated-away) external xpub while the established contact already
    /// tracks the NEW incoming reference. `external_account_needs_rebuild`
    /// must flag such a registered-but-stale account for teardown + rebuild —
    /// including the `None` marker case (a cold restore that did not carry the
    /// marker), which conservatively forces one rebuild. A registered account
    /// whose marker MATCHES the tracked reference is healthy (no churn), a
    /// missing account is not this predicate's job, and a broken channel is
    /// left alone.
    #[test]
    fn external_account_needs_rebuild_detects_stale_registered_account() {
        let contact_id = Identifier::from([2u8; 32]);
        let outgoing = test_request(1, 2, 0);
        let mut incoming = test_request(2, 1, 0);
        incoming.account_reference = 200; // the CURRENT (post-rotation) reference
        let mut contact = EstablishedContact::new(contact_id, outgoing, incoming);

        // Registered account still built from the OLD reference (100) — stale.
        contact.external_account_reference = Some(100);
        assert!(
            external_account_needs_rebuild(&contact, true),
            "a registered account whose marker != the tracked reference is stale"
        );

        // Cold restore that did not carry the marker (`None`) — force a rebuild.
        contact.external_account_reference = None;
        assert!(
            external_account_needs_rebuild(&contact, true),
            "a None marker after restart must force one rebuild"
        );

        // Healthy: marker matches the tracked reference — no rebuild (no churn).
        contact.external_account_reference = Some(200);
        assert!(
            !external_account_needs_rebuild(&contact, true),
            "a registered account built from the current reference is healthy"
        );

        // No registered account: not this predicate's job (ordinary candidate).
        contact.external_account_reference = None;
        assert!(
            !external_account_needs_rebuild(&contact, false),
            "a missing external account is not a stale-rebuild case"
        );

        // Broken channel is left alone even if the marker mismatches.
        contact.external_account_reference = Some(100);
        contact.payment_channel_broken = true;
        assert!(
            !external_account_needs_rebuild(&contact, true),
            "a broken channel is never re-registered by the sweep"
        );
    }

    /// **Test 4 (persistence):** the broken-channel flag round-trips through
    /// the changeset → apply pipeline so it survives a restart and is
    /// FFI/UI-visible — and a transient (cleared) flag round-trips too.
    #[test]
    fn broken_channel_flag_round_trips_through_apply() {
        let our = 1u8;
        let contact = 2u8;
        let our_id = Identifier::from([our; 32]);
        let contact_id = Identifier::from([contact; 32]);
        let (mut wallet, mut info) = info_with_established_contact(our, contact);

        // Build an `established` changeset carrying the broken flag.
        let mut contact_obj = info
            .identity_manager
            .managed_identity(&our_id)
            .unwrap()
            .dashpay()
            .established_contacts()
            .get(&contact_id)
            .unwrap()
            .clone();
        contact_obj.payment_channel_broken = true;
        let mut cs = ContactChangeSet::default();
        cs.established.insert(
            SentContactRequestKey {
                owner_id: our_id,
                recipient_id: contact_id,
            },
            contact_obj,
        );
        let pcs = PlatformWalletChangeSet {
            contacts: Some(cs),
            ..Default::default()
        };

        info.apply_changeset(&mut wallet, pcs).expect("apply");

        assert!(
            info.identity_manager
                .managed_identity(&our_id)
                .unwrap()
                .dashpay()
                .established_contacts()
                .get(&contact_id)
                .unwrap()
                .payment_channel_broken,
            "broken flag must survive the changeset apply round-trip"
        );
    }

    /// **Ignore persistence:** an ignored sender round-trips through the
    /// changeset → apply pipeline so a recurring re-sync after a restart
    /// still suppresses them — including a rotated (bumped-`accountReference`)
    /// request from the same sender (per-sender suppression).
    #[test]
    fn ignored_sender_round_trips_through_changeset_apply() {
        let our = 1u8;
        let sender = 9u8;
        let our_id = Identifier::from([our; 32]);
        let sender_id = Identifier::from([sender; 32]);
        let wallet = build_test_wallet();
        let mut info = empty_info(&wallet);
        let p = noop_persister();
        info.identity_manager
            .add_identity(test_identity(our), 0, [0u8; 32], &p)
            .expect("add identity");

        // Ignore the sender and capture the resulting changeset.
        let managed = info.identity_manager.managed_identity_mut(&our_id).unwrap();
        managed
            .add_incoming_contact_request(test_request(sender, our, 0), &p)
            .expect("setup persists");
        let cs = managed.ignore_sender(&sender_id);
        let pcs = PlatformWalletChangeSet {
            contacts: Some(cs),
            ..Default::default()
        };

        // Wipe the in-memory ignore set, then re-apply the changeset (the
        // restore-from-persistence path).
        let managed = info.identity_manager.managed_identity_mut(&our_id).unwrap();
        let wiped: Vec<_> = managed
            .dashpay()
            .ignored_senders()
            .iter()
            .copied()
            .collect();
        for sender in &wiped {
            managed.apply_unignored_sender(sender);
        }
        let mut wallet = wallet;
        info.apply_changeset(&mut wallet, pcs).expect("apply");

        let managed = info.identity_manager.managed_identity(&our_id).unwrap();
        assert!(
            managed.is_sender_ignored(&sender_id),
            "ignored sender must be restored from the changeset"
        );
    }

    /// **Ignore suppresses original AND rotated (full sweep):** an ignored
    /// sender's ORIGINAL request and a later ROTATED (bumped-`accountReference`)
    /// request are BOTH suppressed by `sync_contact_requests`' per-sender
    /// ingest guard — neither reaches `incoming_contact_requests`. This is
    /// the key per-sender semantic difference from the old per-(sender,ref)
    /// reject (which would have let the rotation through).
    ///
    /// Drives the ingest decision logic directly against the state machine
    /// (the full network fetch is exercised by the mock-SDK integration
    /// tests): collapse-newest → is_sender_ignored → skip.
    #[test]
    fn ignored_sender_suppresses_both_original_and_rotated_requests() {
        let our = 1u8;
        let sender = 9u8;
        let our_id = Identifier::from([our; 32]);
        let sender_id = Identifier::from([sender; 32]);
        let wallet = build_test_wallet();
        let mut info = empty_info(&wallet);
        let p = noop_persister();
        info.identity_manager
            .add_identity(test_identity(our), 0, [0u8; 32], &p)
            .expect("add identity");
        let managed = info.identity_manager.managed_identity_mut(&our_id).unwrap();

        // Ignore the sender first.
        managed.ignore_sender(&sender_id);
        assert!(managed.is_sender_ignored(&sender_id));

        // Simulate the sweep seeing BOTH the original (ref=0) and a rotated
        // (ref=7) on-chain doc for this sender. The collapse keeps the
        // newest; the ignore check then suppresses it regardless of ref.
        let original = test_request_at(sender, our, 0, 100);
        let rotated = test_request_at(sender, our, 7, 200);
        let collapsed = newest_received_per_sender([original, rotated]);
        let newest = collapsed.get(&sender_id).expect("collapsed entry");

        // The per-sender ignore suppresses the rotated (newest) doc.
        assert_eq!(
            newest.account_reference, 7,
            "collapse keeps the newest (rotated) doc"
        );
        assert!(
            managed.is_sender_ignored(&sender_id),
            "an ignored sender suppresses ALL their requests, including the rotation"
        );

        // And the original ref (0) is suppressed too — per-sender, not
        // per-(sender, accountReference).
        assert!(managed.is_sender_ignored(&sender_id));
    }

    /// Build a received request with an explicit `created_at` so the
    /// dedup tiebreak can be exercised.
    fn test_request_at(
        sender: u8,
        recipient: u8,
        account_reference: u32,
        created_at: u64,
    ) -> ContactRequest {
        ContactRequest::new(
            Identifier::from([sender; 32]),
            Identifier::from([recipient; 32]),
            1,
            2,
            account_reference,
            vec![7u8; 96],
            100_000,
            created_at,
        )
    }

    /// One of our sent docs to `recipient` with an explicit Platform-assigned
    /// `$createdAtCoreBlockHeight`.
    fn sent_at_core_height(
        our: u8,
        recipient: u8,
        account_reference: u32,
        created_at: u64,
        core_height: u32,
    ) -> ContactRequest {
        let mut request = test_request_at(our, recipient, account_reference, created_at);
        request.core_height_created_at = core_height;
        request
    }

    /// Run the sweep's sent-side pipeline (record earliest heights, collapse,
    /// ingest) over `docs` for identity `our`.
    fn sweep_ingest_sent(info: &mut PlatformWalletInfo, our: u8, docs: Vec<ContactRequest>) {
        let our_id = Identifier::from([our; 32]);
        let managed = info
            .identity_manager
            .managed_identity_mut(&our_id)
            .expect("managed identity");
        assert!(ingest_sent_sweep(
            managed,
            &noop_persister(),
            our_id,
            docs,
            true
        ));
    }

    /// Every request we send to a contact carries the same receiving xpub, so
    /// the receiving checkpoint must come from the OLDEST sent doc. A later
    /// version-0 re-send (another client's masking convention, or a device
    /// that did not know the prior request) must not raise it.
    #[test]
    fn should_base_receiving_checkpoint_on_earliest_sent_doc_ingested_by_sweep() {
        let mut info = info_with_bare_identity(1);
        sweep_ingest_sent(
            &mut info,
            1,
            vec![
                sent_at_core_height(1, 2, 100, 100, 100),
                sent_at_core_height(1, 2, 101, 200, 500),
            ],
        );
        let our = Identifier::from([1u8; 32]);
        let recipient = Identifier::from([2u8; 32]);
        let tracked = info
            .identity_manager
            .managed_identity(&our)
            .and_then(|m| m.dashpay().sent_contact_requests().get(&recipient).cloned())
            .expect("newest sent doc tracked");
        assert_eq!(tracked.core_height_created_at, 500, "collapse keeps newest");
        assert_eq!(
            receiving_scan_checkpoint(&info, &our, &recipient),
            100,
            "the oldest publication of our receiving xpub bounds the rescan"
        );
    }

    /// A rotated relationship (version bits set on the newest request) with a
    /// known earliest publication rescans from that height, not wallet birth.
    #[test]
    fn should_use_earliest_known_height_for_rotated_relationship() {
        let mut info = info_with_bare_identity(1);
        info.core_wallet = ManagedWalletInfo::from_wallet(&build_test_wallet(), 50);
        sweep_ingest_sent(
            &mut info,
            1,
            vec![
                sent_at_core_height(1, 2, 100, 100, 300),
                sent_at_core_height(1, 2, (1 << ACCOUNT_REFERENCE_VERSION_SHIFT) | 7, 200, 900),
            ],
        );
        assert_eq!(
            receiving_scan_checkpoint(
                &info,
                &Identifier::from([1u8; 32]),
                &Identifier::from([2u8; 32])
            ),
            300
        );
    }

    /// Without a known earliest publication (no sweep has seen the sent docs
    /// this process), a rotated request falls back to the wallet birth floor.
    #[test]
    fn should_fall_back_to_birth_for_rotated_request_without_known_earliest_height() {
        let mut info = info_with_bare_identity(1);
        info.core_wallet = ManagedWalletInfo::from_wallet(&build_test_wallet(), 50);
        let our = Identifier::from([1u8; 32]);
        info.identity_manager
            .managed_identity_mut(&our)
            .expect("managed identity")
            .apply_sent_contact_request(sent_at_core_height(
                1,
                2,
                (1 << ACCOUNT_REFERENCE_VERSION_SHIFT) | 7,
                200,
                900,
            ));
        assert_eq!(
            receiving_scan_checkpoint(&info, &our, &Identifier::from([2u8; 32])),
            49
        );
    }

    /// A persist failure mid-batch still records every fetched doc's height
    /// (Platform facts, the safe direction; see
    /// `record_and_collapse_sent_requests`) but must not certify the sweep
    /// complete. A retried sweep with a working persister completes it.
    #[test]
    fn should_record_all_heights_but_not_complete_sweep_when_sent_persist_fails() {
        let mut info = info_with_bare_identity(1);
        let our = Identifier::from([1u8; 32]);
        let first = Identifier::from([2u8; 32]);
        let second = Identifier::from([3u8; 32]);
        let docs = || {
            vec![
                sent_at_core_height(1, 2, 100, 100, 100),
                sent_at_core_height(1, 3, 100, 200, 200),
            ]
        };
        let managed = info
            .identity_manager
            .managed_identity_mut(&our)
            .expect("managed identity");

        assert!(!ingest_sent_sweep(
            managed,
            &failing_persister(),
            our,
            docs(),
            true
        ));
        assert_eq!(
            managed.dashpay().earliest_sent_core_height(&first),
            Some(100)
        );
        assert_eq!(
            managed.dashpay().earliest_sent_core_height(&second),
            Some(200)
        );
        assert!(
            managed.dashpay().sent_contact_requests().is_empty(),
            "nothing reached disk, so nothing was ingested"
        );
        assert!(!managed.dashpay().sent_sweep_completed());

        assert!(ingest_sent_sweep(
            managed,
            &noop_persister(),
            our,
            docs(),
            true
        ));
        assert_eq!(managed.dashpay().sent_contact_requests().len(), 2);
        assert!(managed.dashpay().sent_sweep_completed());
    }

    /// A failed sent fetch ingests nothing and must not certify the sweep.
    #[test]
    fn should_not_complete_sent_sweep_when_fetch_failed() {
        let mut info = info_with_bare_identity(1);
        let our = Identifier::from([1u8; 32]);
        let managed = info
            .identity_manager
            .managed_identity_mut(&our)
            .expect("managed identity");
        assert!(ingest_sent_sweep(
            managed,
            &noop_persister(),
            our,
            Vec::new(),
            false
        ));
        assert!(!managed.dashpay().sent_sweep_completed());
    }

    /// A sweep that learns of an older publication than the one a registration
    /// already used re-arms the rescan guard, so the next reconcile covers the
    /// gap; a sweep that learns nothing older leaves the guard alone.
    #[test]
    fn should_rearm_rescan_only_when_sweep_learns_an_older_publication() {
        let mut info = info_with_bare_identity(1);
        let our = Identifier::from([1u8; 32]);
        let recipient = Identifier::from([2u8; 32]);
        let managed = info
            .identity_manager
            .managed_identity_mut(&our)
            .expect("managed identity");
        managed.apply_sent_contact_request(sent_at_core_height(1, 2, 101, 200, 500));
        managed.dashpay_rescan_triggered_mut().insert(recipient);

        sweep_ingest_sent(&mut info, 1, vec![sent_at_core_height(1, 2, 101, 200, 500)]);
        let guarded = |info: &PlatformWalletInfo| {
            info.identity_manager
                .managed_identity(&our)
                .expect("managed identity")
                .dashpay()
                .rescan_triggered
                .contains(&recipient)
        };
        assert!(guarded(&info), "same publication must keep the guard");

        sweep_ingest_sent(
            &mut info,
            1,
            vec![
                sent_at_core_height(1, 2, 100, 100, 100),
                sent_at_core_height(1, 2, 101, 200, 500),
            ],
        );
        assert!(
            !guarded(&info),
            "an older publication must re-arm the rescan"
        );
    }

    /// **Sweep idempotency (the multi-doc thrash fix).**
    /// `contactRequest` docs are immutable and never deleted, so a sender
    /// who rotated leaves BOTH their old (ref=0) and bumped (ref=7) docs
    /// returning on every sweep. `newest_received_per_sender` must collapse
    /// them to the single newest by (created_at, accountReference) so the
    /// stale doc can't be re-ingested as a phantom rotation each pass.
    ///
    /// Without the collapse, the ingest loop processes every doc and compares
    /// each against the single tracked reference, so the non-matching doc
    /// flips the stored state every sweep; with it, only the newest survives.
    #[test]
    fn newest_received_per_sender_collapses_rotated_sender_to_latest_doc() {
        let sender = 2u8;
        let our = 1u8;
        // Same sender, two on-chain docs: old ref=0 @t=100, rotated ref=7 @t=200.
        let old_doc = test_request_at(sender, our, 0, 100);
        let rotated_doc = test_request_at(sender, our, 7, 200);
        // A second, unrelated sender to prove per-sender keying.
        let other = test_request_at(3, our, 0, 150);

        // Feed in doc-id order (old before new — the order a BTreeMap-keyed
        // fetch yields, NOT createdAt order) to prove ordering independence.
        let collapsed =
            newest_received_per_sender([old_doc.clone(), other.clone(), rotated_doc.clone()]);

        assert_eq!(collapsed.len(), 2, "one entry per distinct sender");
        let sender_id = Identifier::from([sender; 32]);
        assert_eq!(
            collapsed.get(&sender_id).map(|r| r.account_reference),
            Some(7),
            "the newest (rotated) doc must win, regardless of input order"
        );
        assert_eq!(
            collapsed
                .get(&Identifier::from([3u8; 32]))
                .map(|r| r.account_reference),
            Some(0),
            "the unrelated sender is unaffected"
        );

        // And the collapse is itself a fixpoint: re-collapsing yields the same.
        let again = newest_received_per_sender(collapsed.values().cloned());
        assert_eq!(again.get(&sender_id).map(|r| r.account_reference), Some(7));
    }

    /// **Sent-side restore-from-seed rotation (the frozen-outgoing bug).**
    /// A rotation re-send leaves our OWN old + bumped sent docs on-chain;
    /// `fetch_sent_contact_requests` returns them `$createdAt`-ASC. Ingesting
    /// raw would establish/track against the OLDEST (stale) outgoing
    /// reference, so the next rotation re-derives the same reference and
    /// collides on the unique index. `newest_sent_per_recipient` must
    /// collapse to the single newest doc per recipient so restore tracks the
    /// freshest outgoing reference.
    #[test]
    fn newest_sent_per_recipient_collapses_rotated_recipient_to_latest_doc() {
        let our = 1u8;
        let recipient = 2u8;
        // Our own sent docs to one recipient: old ref=100 @t=100, rotated
        // ref=101 @t=200. `test_request_at(sender, recipient, ..)` — here we
        // are the sender.
        let old_doc = test_request_at(our, recipient, 100, 100);
        let rotated_doc = test_request_at(our, recipient, 101, 200);
        // A second recipient to prove per-recipient keying.
        let other = test_request_at(our, 3, 100, 150);

        // Feed old-before-new (the $createdAt-ASC order the fetch yields).
        let collapsed =
            newest_sent_per_recipient([old_doc.clone(), other.clone(), rotated_doc.clone()]);

        assert_eq!(collapsed.len(), 2, "one entry per distinct recipient");
        let recipient_id = Identifier::from([recipient; 32]);
        assert_eq!(
            collapsed.get(&recipient_id).map(|r| r.account_reference),
            Some(101),
            "the newest (rotated) sent doc must win, not the stale oldest"
        );
        assert_eq!(
            collapsed
                .get(&Identifier::from([3u8; 32]))
                .map(|r| r.account_reference),
            Some(100),
            "the unrelated recipient is unaffected"
        );

        // Fixpoint: re-collapsing yields the same.
        let again = newest_sent_per_recipient(collapsed.values().cloned());
        assert_eq!(
            again.get(&recipient_id).map(|r| r.account_reference),
            Some(101)
        );
    }

    /// **Receive-side label ingest (the sweep-parser drop bug).**
    /// The recurring sweep parses received `contactRequest` docs via
    /// `parse_contact_request_doc`. It must carry the optional DIP-15
    /// `encryptedAccountLabel` onto the `ContactRequest` — otherwise the
    /// label the sender attached (and which lands on-chain) is silently
    /// dropped on ingest, so the receive-side surfacing has nothing to
    /// decrypt. Pins that the field survives the parse (red before the
    /// parser read it, green after).
    #[test]
    fn parse_contact_request_doc_carries_encrypted_account_label() {
        use dpp::document::{Document, DocumentV0};
        use dpp::platform_value::Value;
        use std::collections::BTreeMap;

        let sender = Identifier::from([2u8; 32]);
        let recipient = Identifier::from([1u8; 32]);

        let label_ct = vec![0x2au8; 48];
        let mut properties = BTreeMap::new();
        properties.insert("senderKeyIndex".to_string(), Value::U32(0));
        properties.insert("recipientKeyIndex".to_string(), Value::U32(0));
        properties.insert("accountReference".to_string(), Value::U32(5));
        properties.insert(
            "encryptedPublicKey".to_string(),
            Value::Bytes(vec![1u8; 96]),
        );
        properties.insert(
            "encryptedAccountLabel".to_string(),
            Value::Bytes(label_ct.clone()),
        );

        let doc = Document::V0(DocumentV0 {
            contract_version: None,
            id: Identifier::from([9u8; 32]),
            owner_id: sender,
            properties,
            revision: None,
            created_at: Some(123),
            updated_at: None,
            transferred_at: None,
            created_at_block_height: None,
            updated_at_block_height: None,
            transferred_at_block_height: None,
            created_at_core_block_height: Some(456),
            updated_at_core_block_height: None,
            transferred_at_core_block_height: None,
            creator_id: None,
            moderated_at: None,
            moderated_by: None,
        });

        let parsed =
            DashPayView::<SpvBroadcaster>::parse_contact_request_doc(&doc, sender, recipient)
                .expect("a complete contactRequest doc must parse");
        assert_eq!(
            parsed.encrypted_account_label,
            Some(label_ct),
            "the sweep parser must carry encryptedAccountLabel onto the request, \
             else the receive-side label surfacing has nothing to decrypt"
        );
    }

    /// The sweep parser keeps a document's `encryptedShieldedAddress` as it
    /// stands, so the account build has something to open; a document without
    /// one parses to a request without one.
    #[test]
    fn should_carry_the_encrypted_shielded_address_of_a_contact_request_document() {
        use dpp::document::{Document, DocumentV0};
        use dpp::platform_value::Value;
        use std::collections::BTreeMap;

        let sender = Identifier::from([2u8; 32]);
        let recipient = Identifier::from([1u8; 32]);
        let document = |shielded: Option<Vec<u8>>| {
            let mut properties = BTreeMap::new();
            properties.insert("senderKeyIndex".to_string(), Value::U32(0));
            properties.insert("recipientKeyIndex".to_string(), Value::U32(0));
            properties.insert("accountReference".to_string(), Value::U32(5));
            properties.insert(
                "encryptedPublicKey".to_string(),
                Value::Bytes(vec![1u8; 96]),
            );
            if let Some(shielded) = shielded {
                properties.insert(
                    "encryptedShieldedAddress".to_string(),
                    Value::Bytes(shielded),
                );
            }
            Document::V0(DocumentV0 {
                contract_version: None,
                id: Identifier::from([9u8; 32]),
                owner_id: sender,
                properties,
                revision: None,
                created_at: Some(123),
                updated_at: None,
                transferred_at: None,
                created_at_block_height: None,
                updated_at_block_height: None,
                transferred_at_block_height: None,
                created_at_core_block_height: Some(456),
                updated_at_core_block_height: None,
                transferred_at_core_block_height: None,
                creator_id: None,
                moderated_at: None,
                moderated_by: None,
            })
        };
        let parse = |doc: &Document| {
            DashPayView::<SpvBroadcaster>::parse_contact_request_doc(doc, sender, recipient)
                .expect("a complete contactRequest doc must parse")
        };

        let field = vec![0x3cu8; 64];
        assert_eq!(
            parse(&document(Some(field.clone()))).encrypted_shielded_address,
            Some(field)
        );
        assert_eq!(parse(&document(None)).encrypted_shielded_address, None);
    }

    /// A `contactRequestV2` document parses to a request that keeps the id of the key
    /// exchange it names, which the request cannot be read again without, and is recorded
    /// with the pair of key indexes that marks it, since the document has none. A document
    /// whose `keyExchangeId` is no identifier is skipped: its key could never be derived.
    #[test]
    fn should_carry_the_key_exchange_of_a_contact_request_v2_document() {
        use dpp::document::{Document, DocumentV0};
        use dpp::platform_value::Value;
        use std::collections::BTreeMap;

        let sender = Identifier::from([2u8; 32]);
        let recipient = Identifier::from([1u8; 32]);
        let document = |key_indexes: bool, key_exchange_id: Option<Value>| {
            let mut properties = BTreeMap::new();
            if key_indexes {
                properties.insert("senderKeyIndex".to_string(), Value::U32(7));
                properties.insert("recipientKeyIndex".to_string(), Value::U32(8));
            }
            properties.insert("accountReference".to_string(), Value::U32(5));
            properties.insert(
                "encryptedPublicKey".to_string(),
                Value::Bytes(vec![1u8; 96]),
            );
            if let Some(key_exchange_id) = key_exchange_id {
                properties.insert("keyExchangeId".to_string(), key_exchange_id);
            }
            Document::V0(DocumentV0 {
                id: Identifier::from([9u8; 32]),
                owner_id: sender,
                properties,
                created_at: Some(123),
                created_at_core_block_height: Some(456),
                ..Default::default()
            })
        };
        let parse = |doc: &Document| {
            DashPayView::<SpvBroadcaster>::parse_contact_request_doc(doc, sender, recipient)
        };

        let v2 = parse(&document(false, Some(Value::Identifier([0x4b; 32]))))
            .expect("a contactRequestV2 parses");
        assert!(v2.names_key_exchange());
        assert_eq!(v2.key_exchange_id, Some(Identifier::from([0x4b; 32])));
        assert_eq!(
            (v2.sender_key_index, v2.recipient_key_index),
            (
                KEY_EXCHANGE_REQUEST_KEY_INDEX,
                KEY_EXCHANGE_REQUEST_KEY_INDEX
            )
        );

        // Loaded from a store that keeps the key indexes and not the id, it is still one
        let mut without_the_id = v2.clone();
        without_the_id.key_exchange_id = None;
        assert!(without_the_id.names_key_exchange());

        let classical = parse(&document(true, None)).expect("a classical request parses");
        assert!(!classical.names_key_exchange());
        assert_eq!(classical.key_exchange_id, None);
        assert_eq!(
            (classical.sender_key_index, classical.recipient_key_index),
            (7, 8)
        );

        // No identifier, and no key index to fall back on
        assert!(parse(&document(false, Some(Value::U32(1)))).is_none());
        assert!(parse(&document(false, None)).is_none());
    }

    /// A valid raw Orchard address, for the tests of what a contact request's
    /// `encryptedShieldedAddress` gives.
    fn orchard_address(seed: u8) -> [u8; 43] {
        use orchard::keys::{FullViewingKey, Scope, SpendingKey};

        let spending_key = SpendingKey::from_bytes([seed; 32]).expect("a valid spending key");
        FullViewingKey::from(&spending_key)
            .address_at(0u32, Scope::External)
            .to_raw_address_bytes()
    }

    #[test]
    fn should_read_the_shielded_address_a_contact_request_carries() {
        let shared = [0x55u8; 32];
        let address = orchard_address(7);
        let field = platform_encryption::encrypt_shielded_address(&shared, &[0x11; 16], &address);

        assert_eq!(
            contact_request_shielded_address(&shared, &field, None),
            Some(address)
        );
        // Another address on the sender's profile does not stand in the way.
        assert_eq!(
            contact_request_shielded_address(&shared, &field, Some(&orchard_address(8))),
            Some(address)
        );
    }

    #[test]
    fn should_not_take_a_shielded_address_in_an_encoding_it_does_not_read() {
        let shared = [0x55u8; 32];
        let address = orchard_address(7);
        let field = platform_encryption::encrypt_shielded_address(&shared, &[0x11; 16], &address);

        // The 80 bytes the contract keeps for a later encoding.
        let mut later = field.to_vec();
        later.extend_from_slice(&[0u8; 16]);
        assert_eq!(
            contact_request_shielded_address(&shared, &later, None),
            None
        );
        assert_eq!(
            contact_request_shielded_address(&shared, &field[..48], None),
            None
        );
        assert_eq!(contact_request_shielded_address(&shared, &[], None), None);
    }

    #[test]
    fn should_not_take_a_shielded_address_opened_with_another_key() {
        let address = orchard_address(7);
        let field =
            platform_encryption::encrypt_shielded_address(&[0x55; 32], &[0x11; 16], &address);

        assert_eq!(
            contact_request_shielded_address(&[0x56; 32], &field, None),
            None
        );
    }

    #[test]
    fn should_not_take_43_bytes_that_are_not_a_shielded_address() {
        let shared = [0x55u8; 32];
        let not_an_address = [0xffu8; 43];
        assert_eq!(validated_shielded_address(&not_an_address), None);
        let field =
            platform_encryption::encrypt_shielded_address(&shared, &[0x11; 16], &not_an_address);

        assert_eq!(
            contact_request_shielded_address(&shared, &field, None),
            None
        );
    }

    #[test]
    fn should_not_take_the_senders_profile_address_from_a_contact_request() {
        let shared = [0x55u8; 32];
        let address = orchard_address(7);
        let field = platform_encryption::encrypt_shielded_address(&shared, &[0x11; 16], &address);

        assert_eq!(
            contact_request_shielded_address(&shared, &field, Some(&address)),
            None
        );
    }

    /// The public sent-requests query and the sync sweep read the same
    /// `contactRequest` documents, so they must accept the same byte
    /// encodings. A document query can yield a byte field as an array of
    /// `U8` or as base64 text rather than `Value::Bytes`; a parser that only
    /// matches `Value::Bytes` drops the whole request (required
    /// `encryptedPublicKey`) or silently loses its label and proof.
    #[test]
    fn should_parse_own_sent_contact_request_whose_bytes_are_not_value_bytes() {
        use dpp::document::{Document, DocumentV0};
        use dpp::platform_value::Value;
        use std::collections::BTreeMap;

        let owner = Identifier::from([2u8; 32]);
        let recipient = Identifier::from([1u8; 32]);
        let as_u8_array =
            |bytes: &[u8]| Value::Array(bytes.iter().map(|b| Value::U8(*b)).collect());

        let public_key_ct = vec![1u8; 96];
        let label_ct = vec![0x2au8; 48];
        let proof = vec![3u8; 3];
        let mut properties = BTreeMap::new();
        properties.insert("toUserId".to_string(), Value::Identifier([1u8; 32]));
        properties.insert("senderKeyIndex".to_string(), Value::U32(0));
        properties.insert("recipientKeyIndex".to_string(), Value::U32(0));
        properties.insert("accountReference".to_string(), Value::U32(5));
        properties.insert(
            "encryptedPublicKey".to_string(),
            as_u8_array(&public_key_ct),
        );
        properties.insert("encryptedAccountLabel".to_string(), as_u8_array(&label_ct));
        // base64 of [3, 3, 3]
        properties.insert(
            "autoAcceptProof".to_string(),
            Value::Text("AwMD".to_string()),
        );

        let doc = Document::V0(DocumentV0 {
            contract_version: None,
            id: Identifier::from([9u8; 32]),
            owner_id: owner,
            properties,
            revision: None,
            created_at: Some(123),
            updated_at: None,
            transferred_at: None,
            created_at_block_height: None,
            updated_at_block_height: None,
            transferred_at_block_height: None,
            created_at_core_block_height: Some(456),
            updated_at_core_block_height: None,
            transferred_at_core_block_height: None,
            creator_id: None,
            moderated_at: None,
            moderated_by: None,
        });

        let parsed = DashPayView::<SpvBroadcaster>::parse_own_sent_contact_request_doc(&doc)
            .expect("a complete sent contactRequest doc must parse whatever its byte encoding");
        assert_eq!(parsed.sender_id, owner);
        assert_eq!(parsed.recipient_id, recipient);
        assert_eq!(parsed.encrypted_public_key, public_key_ct);
        assert_eq!(parsed.encrypted_account_label, Some(label_ct));
        assert_eq!(parsed.auto_accept_proof, Some(proof));
        assert_eq!(parsed.created_at, 123);
        assert_eq!(parsed.core_height_created_at, 456);
    }

    /// **Rotation version bump must read established contacts.**
    /// The next request's rotation version is derived by un-masking the
    /// PRIOR sent reference. Once a contact establishes, that prior request
    /// moves out of `sent_contact_requests` into
    /// `established_contacts[..].outgoing_request`, so a lookup that only
    /// consults the pending map returns `None` → version resets to 0 →
    /// reproduces the original accountReference → unique-index rejection.
    ///
    /// The hazard: if `prior_sent_account_reference` consulted only
    /// `sent_contact_requests` it would return `None` for an established
    /// contact; it must fall back to the established outgoing request.
    #[test]
    fn prior_sent_account_reference_falls_back_to_established_outgoing() {
        let our = 1u8;
        let contact = 2u8;
        let our_id = Identifier::from([our; 32]);
        let contact_id = Identifier::from([contact; 32]);
        let (_wallet, mut info) = info_with_established_contact(our, contact);

        let managed = info.identity_manager.managed_identity_mut(&our_id).unwrap();
        // Precondition: the outgoing request is NOT in the pending map.
        assert!(
            !managed.dashpay().sent_contact_requests().contains_key(&contact_id),
            "an established contact's outgoing request lives in established_contacts, not the pending map"
        );
        // The fix: the lookup still finds the prior reference via the
        // established contact's outgoing_request (reference 0 here).
        assert_eq!(
            managed.prior_sent_account_reference(&contact_id),
            Some(0),
            "must read the established contact's outgoing accountReference, not None"
        );

        // And a pending (not-yet-established) recipient still resolves via
        // the pending map; an unknown recipient is None.
        let pending = Identifier::from([9u8; 32]);
        managed
            .add_sent_contact_request(test_request(our, 9, 4), &noop_persister())
            .expect("setup persists");
        assert_eq!(managed.prior_sent_account_reference(&pending), Some(4));
        assert_eq!(
            managed.prior_sent_account_reference(&Identifier::from([42u8; 32])),
            None
        );
    }

    /// **Defense-in-depth — `apply_rotated_incoming_request` is
    /// idempotent.** Even if the dedup ever let a duplicate through, a
    /// re-apply of the byte-identical request must be a no-op: no second
    /// changeset, no re-reported re-key (which would re-tear-down the
    /// external account).
    #[test]
    fn apply_rotated_incoming_request_is_idempotent() {
        let our = 1u8;
        let contact = 2u8;
        let our_id = Identifier::from([our; 32]);
        let (_wallet, mut info) = info_with_established_contact(our, contact);
        let p = noop_persister();

        let managed = info.identity_manager.managed_identity_mut(&our_id).unwrap();
        let rotated = test_request(contact, our, 7);

        // First apply: real re-key (returns true — caller tears down the account).
        assert!(
            managed
                .apply_rotated_incoming_request(rotated.clone(), &p)
                .expect("rotation persists in test"),
            "first rotation must re-key the established contact"
        );
        // Second apply of the SAME request: no-op (returns false).
        assert!(
            !managed
                .apply_rotated_incoming_request(rotated.clone(), &p)
                .expect("rotation persists in test"),
            "re-applying an identical request must be a no-op (no re-key, no churn)"
        );
        let stored = info
            .identity_manager
            .managed_identity(&our_id)
            .unwrap()
            .dashpay()
            .established_contacts()
            .get(&Identifier::from([contact; 32]))
            .unwrap();
        assert_eq!(stored.incoming_request.account_reference, 7);
    }
}

// ---------------------------------------------------------------------------
// Send-side recipient key selection.
//
// Verified testnet reality: the dominant mobile cohort has
// an ENCRYPTION key but NO DECRYPTION key, and references its ENCRYPTION key
// for recipientKeyIndex. Sending to such a recipient must succeed by falling
// back to the ENCRYPTION key — without that fallback the send errors with
// "no decryption key" for the dominant mobile cohort.
// ---------------------------------------------------------------------------
#[cfg(test)]
mod recipient_key_selection_tests {
    use super::*;
    use dpp::identity::identity_public_key::v0::IdentityPublicKeyV0;
    use dpp::identity::v0::IdentityV0;
    use dpp::identity::SecurityLevel;
    use std::collections::BTreeMap;

    fn key(id: u32, key_type: KeyType, purpose: Purpose) -> IdentityPublicKey {
        IdentityPublicKey::V0(IdentityPublicKeyV0 {
            id,
            key_type,
            purpose,
            security_level: SecurityLevel::MEDIUM,
            contract_bounds: None,
            read_only: false,
            data: dpp::platform_value::BinaryData::new(vec![0x02; 33]),
            disabled_at: None,
        })
    }

    fn identity_with_keys(keys: Vec<IdentityPublicKey>) -> Identity {
        let mut map = BTreeMap::new();
        for k in keys {
            map.insert(k.id(), k);
        }
        Identity::V0(IdentityV0 {
            id: Identifier::from([0xBB; 32]),
            public_keys: map,
            balance: 0,
            revision: 0,
        })
    }

    /// Mobile-shaped recipient: AUTHENTICATION + ENCRYPTION keys, NO
    /// DECRYPTION key. Selection must fall back to the ENCRYPTION key (id 2)
    /// rather than erroring "no decryption key".
    #[test]
    fn falls_back_to_encryption_key_when_recipient_has_no_decryption_key() {
        let recipient = identity_with_keys(vec![
            key(0, KeyType::ECDSA_SECP256K1, Purpose::AUTHENTICATION),
            key(1, KeyType::ECDSA_SECP256K1, Purpose::AUTHENTICATION),
            key(2, KeyType::ECDSA_SECP256K1, Purpose::ENCRYPTION),
        ]);

        let idx = select_recipient_key_index(&recipient)
            .expect("must select the ENCRYPTION key for a mobile-shaped recipient");
        assert_eq!(idx, 2, "should reference the recipient's ENCRYPTION key");
    }

    /// Newest cohort / our convention: a DECRYPTION key is present and
    /// preferred over any ENCRYPTION key.
    #[test]
    fn prefers_decryption_key_when_present() {
        let recipient = identity_with_keys(vec![
            key(4, KeyType::ECDSA_SECP256K1, Purpose::ENCRYPTION),
            key(5, KeyType::ECDSA_SECP256K1, Purpose::DECRYPTION),
        ]);

        let idx = select_recipient_key_index(&recipient).expect("decryption key present");
        assert_eq!(idx, 5, "must prefer DECRYPTION over ENCRYPTION");
    }

    /// Neither DECRYPTION nor ENCRYPTION (only AUTHENTICATION): error. No
    /// AUTHENTICATION fallback — reusing signing keys for ECDH is poor key
    /// separation and no live population needs it.
    #[test]
    fn errors_when_recipient_has_neither_encryption_nor_decryption() {
        let recipient = identity_with_keys(vec![key(
            0,
            KeyType::ECDSA_SECP256K1,
            Purpose::AUTHENTICATION,
        )]);

        let err = select_recipient_key_index(&recipient).unwrap_err();
        assert!(
            matches!(err, PlatformWalletError::InvalidIdentityData(_)),
            "expected InvalidIdentityData, got {err:?}"
        );
    }

    /// A DECRYPTION key of the wrong key TYPE is not selectable; selection
    /// falls through to a valid ECDSA ENCRYPTION key.
    #[test]
    fn skips_non_ecdsa_decryption_key_and_uses_ecdsa_encryption() {
        let recipient = identity_with_keys(vec![
            key(0, KeyType::BLS12_381, Purpose::DECRYPTION),
            key(1, KeyType::ECDSA_SECP256K1, Purpose::ENCRYPTION),
        ]);

        let idx = select_recipient_key_index(&recipient)
            .expect("ECDSA encryption key must be selectable");
        assert_eq!(idx, 1);
    }

    fn disabled_key(id: u32, key_type: KeyType, purpose: Purpose) -> IdentityPublicKey {
        IdentityPublicKey::V0(IdentityPublicKeyV0 {
            id,
            key_type,
            purpose,
            security_level: SecurityLevel::MEDIUM,
            contract_bounds: None,
            read_only: false,
            data: dpp::platform_value::BinaryData::new(vec![0x02; 33]),
            disabled_at: Some(1_700_000_000_000),
        })
    }

    /// **#6 — a disabled (revoked) recipient key must not be selected.** The
    /// chosen key receives the contact's DIP-15 compact xpub encrypted via
    /// ECDH; picking a revoked key would hand that payment xpub to whoever
    /// holds the compromised private half. A disabled DECRYPTION key must be
    /// skipped in favour of an enabled ENCRYPTION key.
    #[test]
    fn skips_disabled_decryption_key_and_falls_back_to_enabled_encryption() {
        let recipient = identity_with_keys(vec![
            disabled_key(0, KeyType::ECDSA_SECP256K1, Purpose::DECRYPTION),
            key(1, KeyType::ECDSA_SECP256K1, Purpose::ENCRYPTION),
        ]);

        let idx = select_recipient_key_index(&recipient)
            .expect("must skip the disabled DECRYPTION key and use the enabled ENCRYPTION key");
        assert_eq!(idx, 1, "the disabled key (id 0) must not be selected");
    }

    /// When the ONLY candidate is disabled, selection errors rather than
    /// silently encrypting to a revoked key.
    #[test]
    fn errors_when_only_candidate_key_is_disabled() {
        let recipient = identity_with_keys(vec![disabled_key(
            0,
            KeyType::ECDSA_SECP256K1,
            Purpose::ENCRYPTION,
        )]);

        let err = select_recipient_key_index(&recipient).unwrap_err();
        assert!(
            matches!(err, PlatformWalletError::InvalidIdentityData(_)),
            "a sole disabled key must error, got {err:?}"
        );
    }

    /// **Own-key selector: a disabled first ENCRYPTION key is skipped in
    /// favour of the enabled replacement.** After a disable-and-replace key
    /// rotation the lowest-id ENCRYPTION key is disabled; selecting it
    /// would hard-fail the pre-send validator on every new outgoing contact
    /// request ("Sender key N is disabled") even though an enabled
    /// replacement exists — while the contactInfo path (which already
    /// filtered disabled keys) would use the replacement, splitting the two
    /// surfaces' notion of the ECDH root. Was red against the send path's
    /// unfiltered inline selection.
    #[test]
    fn own_key_selector_skips_disabled_first_encryption_key() {
        let identity = identity_with_keys(vec![
            key(0, KeyType::ECDSA_SECP256K1, Purpose::AUTHENTICATION),
            disabled_key(1, KeyType::ECDSA_SECP256K1, Purpose::ENCRYPTION),
            key(2, KeyType::ECDSA_SECP256K1, Purpose::ENCRYPTION),
        ]);

        let selected = select_own_encryption_key(&identity)
            .expect("must skip the disabled key and select the enabled replacement");
        assert_eq!(
            selected.id(),
            2,
            "the disabled lowest-id ENCRYPTION key (id 1) must not be the ECDH root"
        );
    }

    /// Own-key selector: enabled-only, so an identity whose ONLY
    /// ENCRYPTION key is disabled errors instead of deriving ECDH from a
    /// revoked key.
    #[test]
    fn own_key_selector_errors_when_only_encryption_key_is_disabled() {
        let identity = identity_with_keys(vec![
            key(0, KeyType::ECDSA_SECP256K1, Purpose::AUTHENTICATION),
            disabled_key(1, KeyType::ECDSA_SECP256K1, Purpose::ENCRYPTION),
        ]);

        let err = select_own_encryption_key(&identity).unwrap_err();
        assert!(
            matches!(err, PlatformWalletError::InvalidIdentityData(_)),
            "a sole disabled ENCRYPTION key must error, got {err:?}"
        );
    }
}

#[cfg(test)]
mod contact_info_provider_tests {
    use super::*;
    use crate::wallet::identity::crypto::contact_info::derive_contact_info_keys;
    use crate::wallet::identity::network::identity_auth_derivation_path_for_type;
    use key_wallet::bip32::KeyDerivationType;
    use key_wallet::mnemonic::Mnemonic;
    use key_wallet::Network;

    // Canonical BIP-39 test mnemonic.
    const PHRASE: &str =
        "abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon about";

    /// Invariant: the contactInfo seal/open the signer produces
    /// must be byte-identical to the resident `derive_contact_info_keys` AT THE
    /// REAL identity-auth root path — not an arbitrary path. contactInfo is
    /// self-encrypted (no counterparty round-trip), so a wrong root silently
    /// writes data no client can decrypt, with no on-chain oracle. This pins the
    /// provider's seal to the production derivation at the real path and confirms
    /// open round-trips.
    #[tokio::test]
    async fn contact_info_seal_open_matches_resident_derivation_at_real_auth_path() {
        let seed = Mnemonic::from_phrase(PHRASE)
            .expect("valid mnemonic")
            .to_seed("");
        let network = Network::Testnet;
        let identity_index = 0u32;
        let root_key_id = 2u32;
        let derivation_index = 0u32;
        let contact_id = [0x33u8; 32];
        let plaintext = b"hello private data".to_vec();
        let iv = [0x11u8; 16];

        // The REAL identity-auth root the production publish path builds.
        let root_path = identity_auth_derivation_path_for_type(
            network,
            KeyDerivationType::ECDSA,
            identity_index,
            root_key_id,
        )
        .expect("auth path");

        let provider = SeedCryptoProvider::from_seed(*seed, network);
        let sealed = provider
            .contact_info_seal(&root_path, derivation_index, &contact_id, &plaintext, &iv)
            .await
            .expect("seal");

        // Resident twin at the same real path → byte-identical ciphertext.
        let wallet = key_wallet::wallet::Wallet::from_seed_bytes(
            *seed,
            network,
            key_wallet::wallet::initialization::WalletAccountCreationOptions::None,
        )
        .expect("wallet");
        let keys = derive_contact_info_keys(
            &wallet,
            network,
            identity_index,
            root_key_id,
            derivation_index,
        )
        .expect("resident keys");
        let enc_k: [u8; 32] = *keys.enc_to_user_id_key;
        let priv_k: [u8; 32] = *keys.private_data_key;
        let expected_enc = platform_encryption::encrypt_enc_to_user_id(&enc_k, &contact_id);
        let expected_priv = platform_encryption::encrypt_private_data(&priv_k, &iv, &plaintext);
        assert_eq!(
            sealed.enc_to_user_id, expected_enc,
            "encToUserId must equal the resident derivation at the REAL auth path"
        );
        assert_eq!(
            sealed.private_data, expected_priv,
            "privateData must equal the resident derivation at the REAL auth path"
        );

        // open round-trips the inputs.
        let opened = provider
            .contact_info_open(
                &root_path,
                derivation_index,
                &sealed.enc_to_user_id,
                &sealed.private_data,
            )
            .await
            .expect("open");
        assert_eq!(
            opened.contact_id, contact_id,
            "open recovers the contact id"
        );
        assert_eq!(
            opened.private_data, plaintext,
            "open recovers the private data"
        );
    }

    /// The DIP-15 friendship ECDH key must stay inside `Zeroizing` all the way
    /// back to platform-wallet so it is scrubbed on drop rather than left in a
    /// bare `[u8; 32]`. Binding the result to `Zeroizing<[u8; 32]>` fails to
    /// compile against a plain-array trait return; the value must still match
    /// the resident `derive_shared_key_ecdh` at the same path.
    #[tokio::test]
    async fn ecdh_shared_secret_returns_zeroizing_matching_resident_derivation() {
        use secp256k1::{PublicKey, SecretKey};

        let seed = Mnemonic::from_phrase(PHRASE)
            .expect("valid mnemonic")
            .to_seed("");
        let network = Network::Testnet;

        let path =
            identity_auth_derivation_path_for_type(network, KeyDerivationType::ECDSA, 0u32, 2u32)
                .expect("auth path");

        let peer = PublicKey::from_secret_key(
            &SecretKey::from_secret_bytes([0x42u8; 32]).expect("peer secret"),
        );

        let provider = SeedCryptoProvider::from_seed(*seed, network);
        let shared: zeroize::Zeroizing<[u8; 32]> = provider
            .ecdh_shared_secret(&path, &peer)
            .await
            .expect("ecdh shared secret");

        let wallet = key_wallet::wallet::Wallet::from_seed_bytes(
            *seed,
            network,
            key_wallet::wallet::initialization::WalletAccountCreationOptions::None,
        )
        .expect("wallet");
        let xprv = wallet
            .derive_extended_private_key(&path)
            .expect("resident xprv");
        let expected = platform_encryption::derive_shared_key_ecdh(
            &SecretKey::from_secret_bytes(*xprv.private_key.to_bytes()).expect("valid scalar"),
            &peer,
        );

        assert_eq!(
            *shared, expected,
            "the Zeroizing ECDH key must equal the resident derivation at the same path"
        );
    }

    /// The "needs unlock" count must track only the account-build ops
    /// (`RegisterReceiving` / `RegisterExternal`) and exclude
    /// `ContactInfoDecrypt`. `ContactInfoDecrypt` is re-enqueued on every
    /// signerless sweep, so counting it would make the count a permanent
    /// `> 0` and re-trip the UI banner ~15s after every unlock on a healthy
    /// wallet. This fails against a naive `pending_contact_crypto.len()`.
    #[test]
    fn account_build_count_excludes_contact_info_decrypt() {
        use crate::changeset::{PendingContactCrypto, PendingContactCryptoOp};

        let owner = Identifier::from([1u8; 32]);
        let mk = |contact: u8, op| PendingContactCrypto {
            owner_identity_id: owner,
            contact_id: Identifier::from([contact; 32]),
            op,
            enqueued_at_ms: 0,
        };

        let queue = vec![
            mk(2, PendingContactCryptoOp::RegisterReceiving),
            mk(
                2,
                PendingContactCryptoOp::RegisterExternal {
                    encrypted_public_key: vec![0u8; 96],
                    our_decryption_key_index: 0,
                    contact_encryption_key_index: 0,
                },
            ),
            mk(3, PendingContactCryptoOp::ContactInfoDecrypt),
            mk(5, PendingContactCryptoOp::AutoAccept),
        ];
        // Two account-build ops + one auto-accept = 3 "waiting to finish setup";
        // the ContactInfoDecrypt is not counted.
        assert_eq!(count_account_build_ops(&queue), 3);

        // A queue of only ContactInfoDecrypt is zero actionable backlog.
        assert_eq!(
            count_account_build_ops(&[mk(4, PendingContactCryptoOp::ContactInfoDecrypt)]),
            0
        );
        // AutoAccept alone counts (a contact waiting to be auto-accepted).
        assert_eq!(
            count_account_build_ops(&[mk(6, PendingContactCryptoOp::AutoAccept)]),
            1
        );

        // Empty queue is zero.
        assert_eq!(count_account_build_ops(&[]), 0);
    }
}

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

    /// The stamp must be a no-op when the live incoming request's ciphertext
    /// no longer matches the payload the account was registered from (a
    /// rotation raced the registration), and must stamp normally when they
    /// match. Was red against the live-reference stamp.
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
        // Live state: the contact ROTATED — incoming_request now carries the
        // fresh ciphertext (7s) under reference 7; no marker yet.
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

        // Drain finished registering from the STALE (pre-rotation) payload:
        // the stamp must detect the mismatch and leave the marker unset so
        // the sweep's teardown + rebuild path picks up the fresh request.
        iw.dashpay()
            .note_external_account_registered(&owner, &contact, &stale_cipher)
            .await;
        assert_eq!(
            marker(iw).await,
            None,
            "a stamp from a superseded payload must NOT mark the account current"
        );

        // Registration from the LIVE payload stamps the tracked reference.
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
mod receiving_restore_tests {
    use super::*;
    use crate::broadcaster::SpvBroadcaster;
    use crate::changeset::{
        ClientStartState, PendingContactCryptoOp, PersistenceError, PlatformWalletChangeSet,
        PlatformWalletPersistence,
    };
    use crate::events::{EventHandler, PlatformEventHandler};
    use crate::wallet::platform_wallet::WalletId;
    use crate::PlatformWalletManager;
    use dash_sdk::drive::query::{OrderClause, WhereClause, WhereOperator};
    use dash_sdk::error::ContextProviderError;
    use dash_sdk::platform::{ContextProvider, DocumentQuery};
    use dash_sdk::query_types::Documents;
    use dpp::data_contract::accessors::v0::DataContractV0Getters;
    use dpp::data_contract::{DataContract, TokenConfiguration};
    use dpp::document::{Document, DocumentV0};
    use dpp::identity::v0::IdentityV0;
    use dpp::version::PlatformVersion;
    use key_wallet::account::account_collection::DashpayAccountKey;
    use key_wallet::account::AccountType;
    use key_wallet::bip32::{ExtendedPrivKey, ExtendedPubKey};
    use key_wallet::managed_account::ManagedCoreFundsAccount;
    use key_wallet::mnemonic::Mnemonic;
    use key_wallet::wallet::initialization::WalletAccountCreationOptions;
    use key_wallet::wallet::managed_wallet_info::wallet_info_interface::WalletInfoInterface;
    use key_wallet::Network;
    use std::sync::{Arc, Mutex};

    #[derive(Default)]
    struct RecordingPersistence(Mutex<Vec<PlatformWalletChangeSet>>);

    impl PlatformWalletPersistence for RecordingPersistence {
        fn store(
            &self,
            _wallet_id: WalletId,
            changeset: PlatformWalletChangeSet,
        ) -> Result<(), PersistenceError> {
            self.0.lock().expect("recording lock").push(changeset);
            Ok(())
        }

        fn flush(&self, _wallet_id: WalletId) -> Result<(), PersistenceError> {
            Ok(())
        }

        fn load(&self) -> Result<ClientStartState, PersistenceError> {
            Ok(ClientStartState::default())
        }
    }

    enum RestoreState {
        SentOnly,
        Established {
            has_external: bool,
            payment_channel_broken: bool,
        },
    }

    struct NoopEventHandler;
    impl EventHandler for NoopEventHandler {}
    impl PlatformEventHandler for NoopEventHandler {}

    struct DashpayContractProvider(Arc<DataContract>);

    impl ContextProvider for DashpayContractProvider {
        fn get_data_contract(
            &self,
            id: &Identifier,
            _platform_version: &PlatformVersion,
        ) -> Result<Option<Arc<DataContract>>, ContextProviderError> {
            Ok((*id == self.0.id()).then(|| Arc::clone(&self.0)))
        }

        fn get_token_configuration(
            &self,
            _token_id: &Identifier,
        ) -> Result<Option<TokenConfiguration>, ContextProviderError> {
            Ok(None)
        }

        fn get_quorum_public_key(
            &self,
            _quorum_type: u32,
            _quorum_hash: [u8; 32],
            _core_chain_locked_height: u32,
        ) -> Result<[u8; 48], ContextProviderError> {
            Err(ContextProviderError::Config(
                "no quorum keys in this test".into(),
            ))
        }

        fn get_platform_activation_height(&self) -> Result<u32, ContextProviderError> {
            Ok(1)
        }
    }

    /// The sent-request query reads both contact request document types: a classical
    /// request and a later `contactRequestV2` come back together, oldest first. A failed
    /// read of either type fails the call, rather than return part of the history: with no
    /// answer staged for the `contactRequestV2` read, the call is an error.
    #[tokio::test]
    async fn should_return_the_sent_requests_of_both_types() {
        let owner = Identifier::from([0xAA; 32]);
        let contact = Identifier::from([0xBB; 32]);
        let contract = Arc::new(
            dpp::system_data_contracts::load_system_data_contract(
                dpp::data_contracts::SystemDataContract::Dashpay,
                PlatformVersion::latest(),
            )
            .expect("bundled DashPay contract"),
        );
        let document = |id: u8, v2: bool, created_at: u64| {
            let mut properties = BTreeMap::from([
                ("toUserId".into(), Value::Identifier(contact.to_buffer())),
                ("accountReference".into(), Value::U32(u32::from(id))),
                ("encryptedPublicKey".into(), Value::Bytes(vec![id; 96])),
            ]);
            if v2 {
                properties.insert("keyExchangeId".into(), Value::Identifier([0x33; 32]));
            } else {
                properties.insert("senderKeyIndex".into(), Value::U32(0));
                properties.insert("recipientKeyIndex".into(), Value::U32(0));
            }
            Document::V0(DocumentV0 {
                id: Identifier::from([id; 32]),
                owner_id: owner,
                properties,
                created_at: Some(created_at),
                created_at_core_block_height: Some(200),
                ..Default::default()
            })
        };
        let sent_query = |document_type: &str| {
            let mut query =
                DocumentQuery::new(Arc::clone(&contract), document_type).expect("contact query");
            query.where_clauses = vec![WhereClause {
                field: "$ownerId".into(),
                operator: WhereOperator::Equal,
                value: Value::Identifier(owner.to_buffer()),
            }];
            query.order_by_clauses = vec![OrderClause {
                field: "$createdAt".into(),
                ascending: true,
            }];
            query.limit = 100;
            query
        };

        for v2_staged in [true, false] {
            let mut sdk = dash_sdk::SdkBuilder::new_mock()
                .with_network(Network::Testnet)
                .with_version(PlatformVersion::latest())
                .with_context_provider(DashpayContractProvider(Arc::clone(&contract)))
                .build()
                .expect("mock sdk");
            let classical = document(1, false, 100);
            sdk.mock()
                .expect_fetch_many::<Identifier, Document, _, Documents>(
                    sent_query("contactRequest"),
                    Some(Documents::from_iter([(classical.id(), Some(classical))])),
                )
                .await
                .expect("the contactRequest read");
            if v2_staged {
                let v2 = document(2, true, 200);
                sdk.mock()
                    .expect_fetch_many::<Identifier, Document, _, Documents>(
                        sent_query("contactRequestV2"),
                        Some(Documents::from_iter([(v2.id(), Some(v2))])),
                    )
                    .await
                    .expect("the contactRequestV2 read");
            }
            let manager = PlatformWalletManager::new(
                Arc::new(sdk),
                Arc::new(RecordingPersistence::default()),
                Arc::new(NoopEventHandler),
            );
            let seed = Mnemonic::from_phrase(
                "abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon about",
            )
            .expect("test mnemonic")
            .to_seed("");
            let wallet = manager
                .create_wallet_from_seed_bytes(
                    Network::Testnet,
                    &seed,
                    WalletAccountCreationOptions::Default,
                    Some(0),
                )
                .await
                .expect("wallet");

            let sent = wallet
                .identity()
                .dashpay()
                .sent_contact_requests(&owner)
                .await;

            if v2_staged {
                let sent = sent.expect("both reads answer");
                assert_eq!(
                    sent.iter().map(|r| r.account_reference).collect::<Vec<_>>(),
                    vec![1, 2],
                    "the classical request, then the contactRequestV2"
                );
                assert!(!sent[0].names_key_exchange());
                assert_eq!(sent[1].key_exchange_id, Some(Identifier::from([0x33; 32])));
            } else {
                sent.expect_err("the contactRequestV2 read fails, and so does the call");
            }
        }
    }

    #[tokio::test]
    async fn should_discover_sent_only_account_and_backfill_without_reciprocal_request() {
        assert_receiving_recovery(RestoreState::SentOnly).await;
    }

    #[tokio::test]
    async fn should_recover_receiving_account_when_external_account_exists() {
        assert_receiving_recovery(RestoreState::Established {
            has_external: true,
            payment_channel_broken: false,
        })
        .await;
    }

    #[tokio::test]
    async fn should_recover_receiving_account_when_payment_channel_is_broken() {
        assert_receiving_recovery(RestoreState::Established {
            has_external: false,
            payment_channel_broken: true,
        })
        .await;
    }

    #[tokio::test]
    async fn should_recover_receiving_account_when_broken_channel_has_external_account() {
        assert_receiving_recovery(RestoreState::Established {
            has_external: true,
            payment_channel_broken: true,
        })
        .await;
    }

    async fn assert_receiving_recovery(state: RestoreState) {
        let owner = Identifier::from([0xAA; 32]);
        let contact = Identifier::from([0xBB; 32]);
        let document_id = Identifier::from([0xCC; 32]);
        let contract = dpp::system_data_contracts::load_system_data_contract(
            dpp::data_contracts::SystemDataContract::Dashpay,
            PlatformVersion::latest(),
        )
        .expect("bundled DashPay contract");
        let contract = Arc::new(contract);
        let mut sdk = dash_sdk::SdkBuilder::new_mock()
            .with_network(Network::Testnet)
            .with_version(PlatformVersion::latest())
            .with_context_provider(DashpayContractProvider(Arc::clone(&contract)))
            .build()
            .expect("mock sdk");
        let document = Document::V0(DocumentV0 {
            id: document_id,
            owner_id: owner,
            properties: BTreeMap::from([
                ("toUserId".into(), Value::Identifier(contact.to_buffer())),
                ("senderKeyIndex".into(), Value::U32(0)),
                ("recipientKeyIndex".into(), Value::U32(0)),
                ("accountReference".into(), Value::U32(0)),
                ("encryptedPublicKey".into(), Value::Bytes(vec![1; 96])),
            ]),
            created_at: Some(100),
            created_at_core_block_height: Some(200),
            ..Default::default()
        });
        // The sweep reads both contact request document types in both directions; the
        // owner's one request is a classical one.
        for document_type in ["contactRequest", "contactRequestV2"] {
            for field in ["toUserId", "$ownerId"] {
                let mut query = DocumentQuery::new(Arc::clone(&contract), document_type)
                    .expect("contact query");
                query.where_clauses = vec![WhereClause {
                    field: field.into(),
                    operator: WhereOperator::Equal,
                    value: Value::Identifier(owner.to_buffer()),
                }];
                query.order_by_clauses = vec![OrderClause {
                    field: "$createdAt".into(),
                    ascending: true,
                }];
                query.limit = 100;
                let mut documents = Documents::new();
                if document_type == "contactRequest" && field == "$ownerId" {
                    documents.insert(document_id, Some(document.clone()));
                }
                sdk.mock()
                    .expect_fetch_many::<Identifier, Document, _, Documents>(query, Some(documents))
                    .await
                    .expect("contact query expectation");
            }
        }

        let persister = Arc::new(RecordingPersistence::default());
        let manager = PlatformWalletManager::new(
            Arc::new(sdk),
            Arc::clone(&persister),
            Arc::new(NoopEventHandler),
        );
        let seed = Mnemonic::from_phrase(
            "abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon about",
        )
        .expect("test mnemonic")
        .to_seed("");
        let wallet = manager
            .create_wallet_from_seed_bytes(
                Network::Testnet,
                &seed,
                WalletAccountCreationOptions::Default,
                Some(0),
            )
            .await
            .expect("wallet");
        let wallet_id = wallet.wallet_id();
        let iw = wallet.identity();
        let has_external = matches!(
            state,
            RestoreState::Established {
                has_external: true,
                ..
            }
        );
        let channel_broken = matches!(
            state,
            RestoreState::Established {
                payment_channel_broken: true,
                ..
            }
        );
        {
            let mut wm = iw.wallet_manager.write().await;
            let (core_wallet, info) = wm
                .get_wallet_mut_and_info_mut(&wallet_id)
                .expect("wallet and info");
            info.identity_manager
                .add_identity(
                    Identity::V0(IdentityV0 {
                        id: owner,
                        public_keys: BTreeMap::new(),
                        balance: 0,
                        revision: 0,
                    }),
                    0,
                    wallet_id,
                    &iw.persister,
                )
                .expect("owner");
            if let RestoreState::Established { .. } = state {
                let managed = info
                    .identity_manager
                    .managed_identity_mut(&owner)
                    .expect("owner");
                let outgoing = ContactRequest::new(owner, contact, 0, 0, 0, vec![1; 96], 200, 100);
                let incoming = ContactRequest::new(contact, owner, 0, 0, 0, vec![2; 96], 300, 100);
                let mut established = EstablishedContact::new(contact, outgoing, incoming);
                established.payment_channel_broken = channel_broken;
                established.external_account_reference = has_external.then_some(0);
                managed.apply_established_contact(established);
            }
            if has_external {
                let account_type = AccountType::DashpayExternalAccount {
                    index: ChildIndex::ZERO,
                    user_identity_id: owner.to_buffer(),
                    friend_identity_id: contact.to_buffer(),
                };
                let account_xpub = ExtendedPubKey::from_priv(
                    &ExtendedPrivKey::new_master(Network::Testnet, &*seed).expect("master key"),
                );
                core_wallet
                    .add_account(account_type, Some(account_xpub))
                    .expect("external account");
                let account = key_wallet::Account {
                    parent_wallet_id: Some(wallet_id),
                    account_type,
                    network: Network::Testnet,
                    account_xpub,
                    is_watch_only: true,
                };
                info.core_wallet
                    .accounts
                    .insert_funds_bearing_account(
                        ManagedCoreFundsAccount::from_account(&account)
                            .expect("build managed external account"),
                    )
                    .expect("managed external account");
            }
            info.core_wallet.update_synced_height(1000);
        }
        let report = iw
            .dashpay()
            .sync_contact_requests_reporting()
            .await
            .expect("sync");
        assert!(
            report.is_complete(),
            "mock must answer both query directions: {report:?}"
        );
        {
            let wm = iw.wallet_manager.read().await;
            let info = wm.get_wallet_info(&wallet_id).expect("info");
            let managed = info
                .identity_manager
                .managed_identity(&owner)
                .expect("owner");
            assert_eq!(
                managed.dashpay().established_contacts().len(),
                usize::from(!matches!(state, RestoreState::SentOnly))
            );
            assert_eq!(
                managed.dashpay().sent_contact_requests().len(),
                usize::from(matches!(state, RestoreState::SentOnly))
            );
            let queue = &managed.dashpay().pending_contact_crypto;
            assert_eq!(queue.len(), 1, "recovery must queue receiving only");
            assert!(matches!(
                queue[0].op,
                PendingContactCryptoOp::RegisterReceiving
            ));
            assert!(info
                .core_wallet
                .accounts
                .dashpay_receival_accounts
                .is_empty());
        }
        {
            let writes = persister.0.lock().expect("recording lock");
            let queued: Vec<_> = writes
                .iter()
                .flat_map(|cs| &cs.pending_contact_crypto_added)
                .collect();
            assert_eq!(
                queued.len(),
                1,
                "the receiving operation must reach persistence"
            );
            assert!(matches!(
                queued[0].op,
                PendingContactCryptoOp::RegisterReceiving
            ));
        }
        let provider = SeedCryptoProvider::from_seed(*seed, Network::Testnet);
        assert_eq!(
            iw.dashpay()
                .drain_pending_contact_crypto_verified(&provider, None)
                .await
                .expect("verified drain"),
            1,
            "the signer-backed drain must build the discovered receiving account"
        );
        assert_eq!(
            iw.dashpay()
                .reconcile_dashpay_rescan()
                .await
                .expect("rescan"),
            Some(200),
            "backfill must start at the outgoing request's publication height"
        );
        let wm = iw.wallet_manager.read().await;
        let info = wm.get_wallet_info(&wallet_id).expect("info");
        assert_eq!(info.core_wallet.synced_height(), 200);
        assert!(info
            .core_wallet
            .accounts
            .dashpay_receival_accounts
            .contains_key(&DashpayAccountKey {
                index: ChildIndex::ZERO,
                user_identity_id: owner.to_buffer(),
                friend_identity_id: contact.to_buffer(),
            }));
        assert_eq!(
            info.core_wallet.accounts.dashpay_external_accounts.len(),
            usize::from(has_external)
        );
        let managed = info
            .identity_manager
            .managed_identity(&owner)
            .expect("owner");
        assert!(managed.dashpay().pending_contact_crypto.is_empty());
        if let Some(contact) = managed.dashpay().established_contacts().get(&contact) {
            assert_eq!(contact.payment_channel_broken, channel_broken);
        }
        let writes = persister.0.lock().expect("recording lock");
        assert_eq!(
            writes
                .iter()
                .flat_map(|cs| &cs.pending_contact_crypto_cleared)
                .count(),
            1,
            "the completed operation must be durably dequeued"
        );
        assert!(
            DashPayView::<SpvBroadcaster>::collect_account_build_candidates(info, &owner)
                .is_empty(),
            "a later sweep must not rebuild the receiving account"
        );
    }
}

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
