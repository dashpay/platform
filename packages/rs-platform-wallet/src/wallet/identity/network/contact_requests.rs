//! DashPay contact request lifecycle: send, sync, accept, reject.

use super::document::document_signing_key;
use super::gated_signer::GatedSigner;
use super::identity_handle::{identity_auth_derivation_path_for_type, MASTER_KEY_INDEX};
use super::key_selection::{SigningScope, WALLET_SIGNING_KEY_TYPES};
use super::signing_key::SigningAttempts;
mod ingest;
pub(super) use ingest::*;
#[cfg(test)]
mod seed_provider;
use crate::WalletResult;
use dash_sdk::platform::types::identity_with_keys::fetch_large_identity;
use dpp::dashcore::crypto::ecdsa::EcdsaSecretKey;
use dpp::data_contract::accessors::v0::DataContractV0Getters;
use dpp::data_contract::document_type::accessors::DocumentTypeV0Getters;
use dpp::data_contract::document_type::restricted_creation::CreationRestrictionMode;
use dpp::data_contract::document_type::DocumentTypeRef;
use dpp::data_contracts::SystemDataContract;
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
use dpp::util::hash::ripemd160_sha256;
#[cfg(test)]
pub(crate) use seed_provider::SeedCryptoProvider;

use super::contact_request_intent::OlderRequestAskedFor;
use super::contact_request_route::refuse_older_request_behind_key_exchange;
use super::contacts::{has_receiving_account, ExternalAccountRegistration, RegisterExternalError};
use super::sdk_writer::SendContactRequestParams;
use super::*;
use crate::broadcaster::TransactionBroadcaster;
use crate::changeset::{
    upsert_pending_contact_crypto, ContactChangeSet, PendingContactCrypto, PendingContactCryptoOp,
    PlatformWalletChangeSet, SentContactRequestKey,
};
use crate::error::PlatformWalletError;
use crate::util::now_ms;
pub(super) use crate::wallet::identity::state::managed_identity::predates;
use crate::wallet::identity::state::managed_identity::{freshness, SentContactRequestOutcome};
use crate::wallet::identity::types::dashpay::contact_request::ContactRequest;
use crate::wallet::identity::types::dashpay::established_contact::EstablishedContact;
use crate::wallet::identity::types::dashpay::profile::validated_shielded_address;
use crate::wallet::identity::ManagedIdentity;
use crate::wallet::persister::WalletPersister;
use crate::wallet::platform_wallet::PlatformWalletInfo;
use crate::write_evidence::{AbsentWait, WriteEvidence, WriteStep, Written};

use super::contact_claim::ContactClaim;
use super::private_contact_requests::with_journaled_marker;
use crate::broadcast_outcome::{
    broadcast_tracking_delivery, carries_consensus_rejection, BroadcastDelivery,
};
use dash_sdk::drive::query::{WhereClause, WhereOperator};
use dash_sdk::platform::dashpay::{
    contact_request_key_bounds_are_valid, PrivateContactRequest, SignedContactRequest,
};
use dash_sdk::platform::emergency_switches::StoppedKeyTypes;
use dash_sdk::platform::private_document_entries::PrivateDocumentEntries;
use dash_sdk::platform::private_document_scan::PrivateDocumentScan;
#[cfg(test)]
use dash_sdk::platform::private_document_seal::seal_private_document;
use dash_sdk::platform::private_document_seal::PrivateDocumentEntryRequest;
use dash_sdk::platform::transition::broadcast::TypedWaitResult;
use dash_sdk::platform::transition::outcome::{OutcomeEvidence, TransitionOutcome};
use dash_sdk::platform::transition::waitable::WaitableWithWaitResult;
use dash_sdk::platform::{DataContract, DocumentQuery, Fetch, FetchMany};
use dash_sdk::RequestSettings;
use dpp::document::Document;
use dpp::identity::KeyID;
use dpp::platform_value::BinaryData;
use key_wallet::bip32::{ChildIndex, ExtendedPubKey};
use platform_encryption::AutoAcceptKey;
use std::collections::BTreeMap;

const ENCRYPTED_SHIELDED_ADDRESS: &str = "encryptedShieldedAddress";
const AUTO_ACCEPT_PROOF: &str = "autoAcceptProof";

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
    ) -> WalletResult<key_wallet::bip32::ExtendedPubKey>;

    /// Extended public keys at each of `paths`, in their order: what
    /// [`Self::receiving_xpub`] derives, for several paths at once. A provider
    /// backed by a seed it must resolve resolves it once for all of them.
    async fn extended_public_keys(
        &self,
        paths: &[key_wallet::bip32::DerivationPath],
    ) -> WalletResult<Vec<key_wallet::bip32::ExtendedPubKey>> {
        let mut keys = Vec::with_capacity(paths.len());
        for path in paths {
            keys.push(self.receiving_xpub(path).await?);
        }
        Ok(keys)
    }

    /// The hash of the MASTER key of `key_type` that the wallet's seed derives at
    /// `identity_index` on `network` (`dash_sdk::platform::identity_keys::master_key_hash_of_type`):
    /// what proves that an identity the wallet holds at that index is its own. The wallet asks
    /// only for the MASTER key types the identity carries. A post-quantum key comes from the
    /// seed's hardened trees, which no derivation path of an extended key reaches, so this takes
    /// the key type and the index where the other methods take a path.
    ///
    /// The default derives the secp256k1 key, the one of DIP-9's identity authentication path,
    /// through [`Self::receiving_xpub`], and refuses every other type. A provider backed by the
    /// seed derives them all.
    ///
    /// [`PlatformWalletError::KeyDerivation`] means that the provider derives no key of the type, so
    /// the slot is not proved by one. Every other error means that it could not answer, as when the
    /// seed could not be read.
    async fn master_key_hash(
        &self,
        network: key_wallet::Network,
        key_type: KeyType,
        identity_index: u32,
    ) -> WalletResult<[u8; 20]> {
        if key_type != KeyType::ECDSA_SECP256K1 {
            return Err(PlatformWalletError::KeyDerivation(format!(
                "this crypto provider derives no {key_type} master key"
            )));
        }
        let path = identity_auth_derivation_path_for_type(
            network,
            key_wallet::bip32::KeyDerivationType::ECDSA,
            identity_index,
            MASTER_KEY_INDEX,
        )?;
        let xpub = self.receiving_xpub(&path).await?;
        Ok(ripemd160_sha256(&xpub.public_key.to_compressed()))
    }

    /// The Orchard full viewing key, in its 96-byte encoding, that the wallet's seed derives on
    /// `network` for each of the shielded `accounts`, in their order
    /// (`AccountViewingKeys::to_fvk_bytes` of `OrchardKeySet::from_seed`): what the wallet binds
    /// the account of an identity with that was registered or found since its last bind. The
    /// spending keys stay in the provider, which resolves its seed once for all of them.
    ///
    /// Defaulted to an "unsupported" error, as [`Self::export_invitation_private_key`] is. A
    /// request that needs the account bound is then refused before it is sent, until the host binds
    /// it (`PlatformWallet::prepare_shielded_identity_address`).
    async fn shielded_viewing_keys(
        &self,
        _network: key_wallet::Network,
        _accounts: &[u32],
    ) -> WalletResult<Vec<[u8; 96]>> {
        Err(PlatformWalletError::ShieldedKeyDerivation(
            "the shielded account of the identity is not bound, and this crypto provider derives \
             no shielded viewing key to bind it with; prepare the identity's shielded address, \
             then send again"
                .to_string(),
        ))
    }

    /// ECDH shared secret between our key at `path` and the contact's `peer`
    /// pubkey. Returned in [`zeroize::Zeroizing`] so the DIP-15 friendship AES
    /// key is scrubbed on drop — it stays wrapped through the send / accept /
    /// drain flows and is only dereferenced at the final crypto boundary.
    async fn ecdh_shared_secret(
        &self,
        path: &key_wallet::bip32::DerivationPath,
        peer: &secp256k1::PublicKey,
    ) -> WalletResult<zeroize::Zeroizing<[u8; 32]>>;

    /// Export the raw **auto-accept private key** at `path` (DIP-15 QR auto-accept) — the **one
    /// deliberate exception** to "the signer never returns a raw scalar." The auto-accept key is a
    /// shareable, expiry-bounded bearer credential the owner embeds in a QR (`dapk`), so it must
    /// leave the signer. `path` MUST be an auto-accept path (`m/9'/coin'/16'/expiry'`); the only
    /// caller is [`DashPayView::show_contact_code`], which builds it via
    /// `auto_accept_derivation_path`. The key authorizes only contact auto-acceptance — never
    /// payments or identity control.
    async fn export_auto_accept_private_key(
        &self,
        path: &key_wallet::bip32::DerivationPath,
    ) -> WalletResult<EcdsaSecretKey>;

    /// The key of the contact code `owner_id` shows for requests through a key exchange, from the
    /// private key at `path`, and one-way from it. `path` MUST be the one
    /// `contact_code_key_derivation_path` builds (`m/9'/coin'/16'/expiry'/0'`), one step below the one
    /// [`Self::export_auto_accept_private_key`] takes: no private key at it ever leaves the signer.
    ///
    /// Defaulted to an "unsupported" error, as [`Self::export_invitation_private_key`] is: adding it
    /// breaks no provider, and none has its private key exported in its place. A provider backed by a
    /// signer derives the key there, so that the private key stays in it.
    async fn auto_accept_key(
        &self,
        _path: &key_wallet::bip32::DerivationPath,
        _owner_id: &Identifier,
    ) -> WalletResult<AutoAcceptKey> {
        Err(PlatformWalletError::InvalidIdentityData(
            "the key of a contact code for requests through a key exchange is not supported by this \
             crypto provider"
                .to_string(),
        ))
    }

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
    ) -> WalletResult<EcdsaSecretKey> {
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
    ) -> WalletResult<u32>;

    /// Inverse of [`Self::account_reference`] — recover `(version, account_index)`
    /// from a masked reference using the same in-signer scalar at `path`. Used
    /// on re-send to read the previous rotation version.
    async fn unmask_account_reference(
        &self,
        path: &key_wallet::bip32::DerivationPath,
        compact_xpub: &[u8],
        account_reference: u32,
    ) -> WalletResult<(u32, u32)>;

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
    ) -> WalletResult<ContactInfoSealed>;

    /// Inverse of [`Self::contact_info_seal`] — recover the contact id + private-data plaintext
    /// from the on-chain ciphertexts at `root_path` / `derivation_index`.
    async fn contact_info_open(
        &self,
        root_path: &key_wallet::bip32::DerivationPath,
        derivation_index: u32,
        enc_to_user_id: &[u8; 32],
        private_data_blob: &[u8],
    ) -> WalletResult<ContactInfoOpened>;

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
    ) -> WalletResult<PrivateDocumentScan> {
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
    ) -> WalletResult<Vec<PrivateDocumentScan>> {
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
    ) -> WalletResult<BinaryData> {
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
    ) -> WalletResult<BinaryData> {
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
pub(crate) enum ReplyOutcome {
    /// The reply was sent. The reason is that of [`ContactRequestOutcome::Sent`]; a reply through a
    /// key exchange has none.
    Sent(Option<MissingShieldedAddress>),
    /// A reply to the request's sender was already tracked by the time the
    /// pair was claimed or reserved: nothing was sent, and it is adopted.
    AlreadyReplied,
}

impl From<ContactRequestOutcome> for ReplyOutcome {
    fn from(outcome: ContactRequestOutcome) -> Self {
        match outcome {
            ContactRequestOutcome::Sent {
                missing_shielded_address,
                ..
            } => Self::Sent(missing_shielded_address),
            ContactRequestOutcome::AlreadySent(_) => Self::AlreadyReplied,
        }
    }
}

/// A public send that came to `request`, which this call found on Platform with a proved read and
/// took over: an earlier send published it, and this call sent nothing and waited for nothing
/// ([`AbsentWait::EarlierResultAdopted`]).
///
/// The read shows the effect and no more: at its height a `contactRequest` document of the
/// sender, to the recipient, with the account reference this send computes, is on Platform. It
/// does not show which state transition created the document, on which device, or in which
/// block.
pub(super) fn adopted_from_platform(request: ContactRequest) -> Written<ContactRequestOutcome> {
    Written {
        value: ContactRequestOutcome::AlreadySent(request),
        evidence: adopted_public_request_evidence(),
    }
}

/// The evidence of a public request that a proved read of this call returned from Platform and
/// the call took over: its step, with the reason it holds no wait.
pub(crate) fn adopted_public_request_evidence() -> WriteEvidence {
    WriteEvidence::absent(
        WriteStep::DashPayContactRequest,
        AbsentWait::EarlierResultAdopted,
    )
}

/// A public send that came to `request`, which the wallet tracked as sent already and no read of
/// this call returned. The evidence has no step: this call sent nothing and holds no result of a
/// wait. It does not say that nothing was sent, nor that any call waited for the request.
pub(super) fn tracked_as_sent(request: ContactRequest) -> Written<ContactRequestOutcome> {
    Written {
        value: ContactRequestOutcome::AlreadySent(request),
        evidence: WriteEvidence::none(),
    }
}

/// The DashPay document type a public contact request is created as.
pub(super) const CONTACT_REQUEST_DOCUMENT_TYPE_NAME: &str = "contactRequest";

/// Refuses to create a document of `document_type` when its data contract closes the type to
/// new documents (`creationRestrictionMode` "no creation allowed"), as
/// [`PlatformWalletError::DocumentTypeClosedToNewDocuments`]. The rule is the contract's; the
/// wallet keeps no protocol version for it. A type only its contract's owner creates is left
/// to the network, which knows the owner.
fn refuse_document_type_closed_to_new_documents(
    document_type: DocumentTypeRef<'_>,
) -> WalletResult<()> {
    match document_type.creation_restriction_mode() {
        CreationRestrictionMode::NoCreationAllowed => {
            Err(PlatformWalletError::DocumentTypeClosedToNewDocuments {
                contract_id: document_type.data_contract_id(),
                document_type_name: document_type.name().clone(),
            })
        }
        CreationRestrictionMode::NoRestrictions | CreationRestrictionMode::OwnerOnly => Ok(()),
    }
}

pub(super) fn sent_contact_request_query(
    sender: &Identifier,
    recipient: &Identifier,
    account_reference: u32,
) -> WalletResult<DocumentQuery> {
    let mut query = DocumentQuery::new(dashpay_contract()?, "contactRequest").map_err(
        PlatformWalletError::identity_failure("Failed to build the contact request query"),
    )?;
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

fn track_sent_contact_request(
    managed: &mut ManagedIdentity,
    request: &ContactRequest,
    persister: &WalletPersister,
) -> WalletResult<SentContactRequestOutcome> {
    managed
        .track_sent_contact_request(request.clone(), persister)
        .map_err(PlatformWalletError::persistence_failure(
            "sent contact request not persisted",
        ))
}

/// Refuses a call for a request to `recipient` while another one to them is being sent or may still
/// land, of any type. "Already sent" with an older one would say nothing of it. `journaled`: a payment
/// for one, saved before a restart, is unresolved (`WalletPersister::private_pair_journaled`).
pub(super) fn refuse_beside_a_request_under_way(
    managed: &ManagedIdentity,
    recipient: &Identifier,
    journaled: bool,
) -> WalletResult<()> {
    let dashpay = managed.dashpay();
    if dashpay.public_contact_request_unconfirmed(recipient)
        || dashpay.public_contact_request_claimed(recipient)
    {
        return Err(
            PlatformWalletError::PublicContactRequestUnconfirmed(*recipient).before_dispatch(),
        );
    }
    if journaled
        || dashpay.private_reply_pending(recipient)
        || dashpay.key_exchange_request_pending(recipient)
    {
        return Err(PlatformWalletError::PrivateContactRequestPending(
            *recipient,
        ));
    }
    Ok(())
}

fn private_pair_refusal(
    managed: &ManagedIdentity,
    persister: &WalletPersister,
    sender: &Identifier,
    recipient: &Identifier,
) -> WalletResult<()> {
    if managed.dashpay().private_reply_pending(recipient)
        || managed.dashpay().key_exchange_request_pending(recipient)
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

/// What settling a held public request came to
/// (`DashPayView::settle_held_public_request`).
#[derive(Debug, Default)]
pub(super) struct SettledPublicRequest {
    /// The held request's document was found on Platform: the two identities are linked on
    /// chain, whichever request the wallet tracks now.
    pub(super) delivered: bool,
    /// The request found, where it is the one the wallet tracks as sent. `None` beside
    /// `delivered` where the wallet tracks a newer one, which is kept.
    pub(super) recorded: Option<ContactRequest>,
}

/// The requests a read of an identity's own public requests found, proved, on Platform
/// (`DashPayView::read_sent_public_requests`): those of every document the read returned,
/// whether or not the wallet tracked them before.
#[derive(Debug, Default)]
pub(crate) struct SentRequestsRead(Vec<ContactRequest>);

impl SentRequestsRead {
    /// Whether the read found `request` on Platform: one of the requests it returned is this
    /// request ([`is_the_request_read`]).
    pub(crate) fn found(&self, request: &ContactRequest) -> bool {
        self.0.iter().any(|read| is_the_request_read(read, request))
    }

    /// The same read with `request`, which another proved read of this call returned.
    pub(super) fn and(mut self, request: Option<ContactRequest>) -> Self {
        self.0.extend(request);
        self
    }

    /// Adds what `other`, a later proved read of this call, returned.
    pub(super) fn extend(&mut self, other: Self) {
        self.0.extend(other.0);
    }
}

/// Whether `returned`, the request a send answers with, is `read`, a request a proved read of the
/// same call returned: the same sender, recipient and account reference, and the same kind, public
/// or private. A public and a private request to one contact can share all but the kind, and a
/// read of the public documents does not vouch for the private one. Only such a request is
/// reported as adopted from Platform ([`AbsentWait::EarlierResultAdopted`]).
pub(super) fn is_the_request_read(read: &ContactRequest, returned: &ContactRequest) -> bool {
    read.sender_id == returned.sender_id
        && read.recipient_id == returned.recipient_id
        && read.account_reference == returned.account_reference
        && read.came_privately() == returned.came_privately()
}

/// What a public send that was about to claim its pair comes to
/// (`DashPayView::claim_public_pair`).
pub(super) enum PublicPairClaim {
    /// The request asked for was sent before: nothing is published.
    AlreadySent(ContactRequest),
    Claimed(ContactClaim),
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
    /// Refuses a contact request of DashPay's `document_type_name` where the DashPay contract
    /// the network holds closes that type to new documents. The network charges for refusing
    /// a create of a closed `contactRequest`. DashPay keeps `contactRequest` and
    /// `privateContactRequest` open at protocol version 16 and is expected to close them in a
    /// later version, once Core pays post-quantum addresses.
    ///
    /// The contract is fetched and proved from the network on every call, never taken from
    /// the SDK's context provider: a provider that keeps the contract it was first given goes
    /// on serving the DashPay from before a protocol upgrade, which leaves both types open.
    /// A contract that cannot be read refuses the send, as not sent; a network with no
    /// DashPay, or a DashPay without the type, says nothing of it, and the send goes on to
    /// the checks it had.
    pub(super) async fn refuse_dashpay_type_closed_to_new_documents(
        &self,
        document_type_name: &str,
    ) -> WalletResult<()> {
        let contract = DataContract::fetch(&self.core.sdk, SystemDataContract::Dashpay.id())
            .await
            .map_err(|error| PlatformWalletError::Sdk(error).before_dispatch())?;
        let Some(contract) = contract else {
            return Ok(());
        };
        match contract.document_type_for_name(document_type_name) {
            Ok(document_type) => refuse_document_type_closed_to_new_documents(document_type),
            Err(_) => Ok(()),
        }
    }

    /// Send a public contact request or adopt an equivalent request already proved on Platform.
    /// `signer` signs the document transition. `crypto` provides the friendship xpub, ECDH secret
    /// and masked DIP-15 account reference without exporting a private scalar. The wallet resolves
    /// the sender's index and encryption key and the recipient's decryption key (falling back to
    /// encryption) for account zero.
    ///
    /// `intent` says which request is wanted. The wallet reads, proved, what the sender sent before
    /// it decides, so a first request to a contact who has one is found, whichever device sent it, and
    /// answered with [`ContactRequestOutcome::AlreadySent`]. Where that cannot be read the call is
    /// refused as not sent.
    ///
    /// `shielded_address_choice` says whether the request gives the contact a shielded address.
    ///
    /// A public request without a shielded address that would replace one with is refused, unless that
    /// is the user's choice, with
    /// [`PlatformWalletError::ShieldedNotBound`], as not sent: the contact would lose the address they
    /// have. So it is while the wallet's shielded side is not bound, and in a build without one.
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
    ///
    /// # The evidence
    ///
    /// The request is one state transition, [`WriteStep::DashPayContactRequest`]:
    /// - [`ContactRequestOutcome::Sent`] comes with what the wait for it established;
    /// - [`ContactRequestOutcome::AlreadySent`] for a request this call found on Platform with a
    ///   proved read, and took over, names the step with [`AbsentWait::EarlierResultAdopted`]:
    ///   an earlier send, of this device or another, published it, and this call sent nothing
    ///   and waited for nothing. The read is the one of the sender's requests the call starts
    ///   with, the settle of a request held as unconfirmed, or the look for this request before
    ///   it is signed. It shows the effect and no more: a `contactRequest` document of the
    ///   sender, to the recipient, with the request's account reference, is on Platform at the
    ///   read's height. It does not show which state transition created it;
    /// - [`ContactRequestOutcome::AlreadySent`] for a request the wallet tracked as sent
    ///   already, which none of this call's reads returned, has no step
    ///   ([`WriteEvidence::none`]). That says that this call holds no result of a wait, and no
    ///   more: not that nothing was ever sent, and not that any call waited for the request. A
    ///   request can come to be tracked from a proved read alone, as one another device sent
    ///   does.
    #[allow(clippy::too_many_arguments)]
    pub async fn send_contact_request_with_external_signer<S, C>(
        &self,
        sender_identity_id: &Identifier,
        recipient_identity_id: &Identifier,
        intent: ContactRequestIntent,
        shielded_address_choice: ShieldedAddressChoice,
        account_label: Option<String>,
        auto_accept_proof: AutoAcceptProofSource,
        signer: &S,
        crypto: &C,
    ) -> WalletResult<Written<ContactRequestOutcome>>
    where
        S: Signer<IdentityPublicKey> + Send + Sync,
        C: ContactCryptoProvider + Sync,
    {
        let asked_for = self
            .older_request_asked_for(sender_identity_id, recipient_identity_id, intent)
            .await?;
        self.send_public_contact_request(
            sender_identity_id,
            recipient_identity_id,
            asked_for,
            shielded_address_choice,
            account_label,
            auto_accept_proof,
            signer,
            crypto,
        )
        .await
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) async fn send_public_contact_request<S, C>(
        &self,
        sender_identity_id: &Identifier,
        recipient_identity_id: &Identifier,
        asked_for: OlderRequestAskedFor,
        shielded_address_choice: ShieldedAddressChoice,
        account_label: Option<String>,
        auto_accept_proof: AutoAcceptProofSource,
        signer: &S,
        crypto: &C,
    ) -> WalletResult<Written<ContactRequestOutcome>>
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
        if let Some(request) = settled
            .recorded
            .filter(|request| asked_for.is_answered_by(request))
        {
            // The held request of an earlier send, found on Platform by the settle's proved read.
            return Ok(adopted_from_platform(request));
        }
        // What this call's own read of the sender's requests finds on Platform: a request it
        // answers with is then adopted from there, not only known from the wallet's record.
        let mut swept = SentRequestsRead::default();
        let read = match read {
            Ok(store_read) if asked_for.reads_sent_public_requests() => {
                Box::pin(self.read_sent_public_requests(sender_identity_id))
                    .await
                    .map(|found| {
                        swept = found;
                        store_read
                    })
            }
            read => read,
        };
        let mut claim = {
            let _lifecycle = self.core.generation_payment_guard().await;
            if !self.core.is_current_generation().await {
                return Err(PlatformWalletError::WalletRemovedBeforeSend(hex::encode(
                    self.core.wallet_id,
                )));
            }
            let store_read = match read {
                Ok(store_read) => store_read,
                Err(error) => {
                    return Err(self
                        .private_store_read_failure(
                            sender_identity_id,
                            recipient_identity_id,
                            error,
                        )
                        .await)
                }
            };
            self.release_discharged_private_requests().await?;
            match self
                .claim_public_pair(
                    sender_identity_id,
                    recipient_identity_id,
                    &asked_for,
                    store_read,
                )
                .await?
            {
                PublicPairClaim::Claimed(claim) => claim,
                PublicPairClaim::AlreadySent(sent) => {
                    return Ok(match swept.found(&sent) {
                        true => adopted_from_platform(sent),
                        false => tracked_as_sent(sent),
                    })
                }
            }
        };
        let sent = Box::pin(self.send_claimed_contact_request(
            &mut claim,
            (sender_identity_id, recipient_identity_id),
            &asked_for,
            shielded_address_choice,
            account_label,
            auto_accept_proof,
            signer,
            crypto,
        ))
        .await;
        claim.release().await;
        sent
    }

    /// Claim the pair `sender`, `recipient` for a public request, unless the wallet tracks the one
    /// asked for as sent by now ([`OlderRequestAskedFor::is_answered_by`]). That is judged in the lock
    /// that takes the claim, and a send records its request before it gives its claim up, so of two
    /// that overlap one at most is paid. Refused, in the same lock, while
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
        asked_for: &OlderRequestAskedFor,
        store_read: bool,
    ) -> WalletResult<PublicPairClaim> {
        let mut state = self.core.ledger().write().await.map_err(|_| {
            PlatformWalletError::WalletRemovedBeforeSend(hex::encode(self.core.wallet_id))
        })?;
        let managed = state
            .identity_manager
            .managed_identity_mut(sender)
            .ok_or(PlatformWalletError::IdentityNotFound(*sender))?;
        if !matches!(asked_for, OlderRequestAskedFor::Reply) {
            let journaled = self.persister.private_pair_journaled(sender, recipient);
            refuse_beside_a_request_under_way(managed, recipient, journaled)?;
        }
        if let Some(sent) = managed
            .dashpay()
            .outgoing_request(recipient)
            .filter(|sent| asked_for.is_answered_by(sent))
        {
            return Ok(PublicPairClaim::AlreadySent(sent.clone()));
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
        Ok(PublicPairClaim::Claimed(ContactClaim::new(
            &self.core, *sender, *recipient, attempt, None,
        )))
    }

    pub(super) async fn sender_identity_now(
        &self,
        identity_id: &Identifier,
    ) -> WalletResult<Identity> {
        self.core
            .ledger()
            .read()
            .await
            .map_err(|_| {
                PlatformWalletError::WalletRemovedBeforeSend(hex::encode(self.core.wallet_id))
            })?
            .identity_manager
            .managed_identity(identity_id)
            .map(|managed| managed.identity.clone())
            .ok_or(PlatformWalletError::IdentityNotFound(*identity_id))
    }

    #[allow(clippy::too_many_arguments)]
    async fn send_claimed_contact_request<S, C>(
        &self,
        claim: &mut ContactClaim,
        (sender_identity_id, recipient_identity_id): (&Identifier, &Identifier),
        asked_for: &OlderRequestAskedFor,
        shielded_address_choice: ShieldedAddressChoice,
        account_label: Option<String>,
        auto_accept_proof: AutoAcceptProofSource,
        signer: &S,
        crypto: &C,
    ) -> WalletResult<Written<ContactRequestOutcome>>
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
                CONTACT_REQUEST_DOCUMENT_TYPE_NAME,
                auto_accept_proof,
                crypto,
                None,
            )
            .await
            .map_err(PlatformWalletError::before_dispatch)?;

        match self
            .find_sent_contact_request(sender_identity_id, recipient_identity_id, account_reference)
            .await
        {
            Ok((Some(request), _)) => {
                let _lifecycle = self.core.generation_payment_guard().await;
                if !self.core.is_current_generation().await {
                    return Err(PlatformWalletError::WalletRemovedBeforeSend(hex::encode(
                        self.core.wallet_id,
                    )));
                }
                tracing::info!(
                    sender = %sender_identity_id,
                    recipient = %recipient_identity_id,
                    account_reference,
                    "contact request already on Platform; adopting it instead of sending another"
                );
                return self
                    .adopt_request_found_on_platform(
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

        // 4e. The sender's shielded payment address for this contact, when the
        //     wallet has a shielded side, `crypto` proves the identity's slot (the
        //     identity carries the master key the seed derives there) and the
        //     network's contact requests carry one; the request goes without it
        //     otherwise. The slot's shielded account is bound first if it is not.
        let shielded_address = self
            .shielded_address_for(
                (sender_identity_id, recipient_identity_id),
                account_reference,
                asked_for,
                shielded_address_choice,
                crypto,
            )
            .await
            .map_err(PlatformWalletError::before_dispatch)?;
        let missing_shielded_address = shielded_address.as_ref().err().copied();
        let shielded_address = shielded_address.ok();

        let prepared = self
            .core
            .sdk
            .prepare_contact_request(shielded_address.as_ref().map(|derived| derived.address))
            .await
            .map_err(|e| PlatformWalletError::Sdk(e).before_dispatch())?;
        // Before a signing key is chosen: a request found on Platform above is still adopted
        // where the type is closed.
        self.refuse_dashpay_type_closed_to_new_documents(CONTACT_REQUEST_DOCUMENT_TYPE_NAME)
            .await?;
        let attempts = SigningAttempts::new(signer);
        let select_signing_key = || async {
            let identity = self.sender_identity_now(sender_identity_id).await?;
            contact_request_signing_key(
                &identity,
                &attempts,
                prepared.contact_request_document_type(),
                &self.core.sdk.stopped_key_types(),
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
            .await
            .map_err(PlatformWalletError::before_dispatch)?;

        let gated = GatedSigner::new(&attempts, self);
        // Signs only: the request is dispatched below, once the claim holds it.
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
                        self.sign_contact_request(params).await.map_err(|error| {
                            match gated.removed() {
                                true => PlatformWalletError::WalletRemovedBeforeSend(hex::encode(
                                    self.core.wallet_id,
                                )),
                                false => error,
                            }
                        })
                    }
                },
            )
            .await
            .map_err(PlatformWalletError::before_dispatch)?;

        let SignedContactRequest {
            state_transition, ..
        } = signed;
        // What a bind can have changed at any time while this request was prepared and signed is
        // looked at last, with nothing waited for between it and the dispatch. A restore of the
        // wallet's private payments that failed holds every request back; that hold is not raised
        // during a dispatch.
        let dispatching = self.persister.held_request_dispatch().await;
        if let Some(shielded_address) = &shielded_address {
            self.check_contact_shielded_address(shielded_address)
                .await
                .map_err(PlatformWalletError::before_dispatch)?;
        }
        if self.persister.private_payments_unrestored() {
            return Err(PlatformWalletError::PrivateContactPaymentsNotRestored.before_dispatch());
        }
        // A sync can have read a request to the contact since the pair was claimed, and the reference
        // of this one was then made to follow it
        {
            let state = self.core.ledger().read().await.map_err(|_| {
                PlatformWalletError::WalletRemovedBeforeSend(hex::encode(self.core.wallet_id))
            })?;
            let managed = state
                .identity_manager
                .managed_identity(sender_identity_id)
                .ok_or(PlatformWalletError::IdentityNotFound(*sender_identity_id))?;
            if let Some(sent) = managed
                .dashpay()
                .outgoing_request(recipient_identity_id)
                .filter(|sent| asked_for.is_answered_by(sent))
            {
                return Ok(tracked_as_sent(sent.clone()));
            }
            private_pair_refusal(
                managed,
                &self.persister,
                sender_identity_id,
                recipient_identity_id,
            )?;
        }
        claim.dispatching(
            &state_transition,
            account_reference,
            account_index,
            contact_xpub_ext,
        );
        let delivery = Box::pin(broadcast_tracking_delivery(
            &self.core.sdk,
            &state_transition,
            None,
        ))
        .await;
        drop(dispatching);
        let confirmed = match delivery {
            BroadcastDelivery::NeverDelivered(error) => {
                claim.settled();
                return Err(PlatformWalletError::Sdk(error).before_dispatch());
            }
            BroadcastDelivery::MaybeDelivered(error) if carries_consensus_rejection(&error) => {
                Err(error)
            }
            BroadcastDelivery::Admitted | BroadcastDelivery::MaybeDelivered(_) => {
                Box::pin(
                    <Document as WaitableWithWaitResult>::wait_for_response_with_wait_result(
                        &self.core.sdk,
                        state_transition.clone(),
                        None,
                    ),
                )
                .await
            }
        };
        let confirmed = confirmed.map_err(|error| PlatformWalletError::Sdk(unconfirmed(error)))?;

        let outcome = self
            .record_confirmed_public_request(
                (sender_identity_id, recipient_identity_id),
                (sender_key_index, recipient_key_index),
                account_reference,
                confirmed,
                (account_index, contact_xpub_ext),
                missing_shielded_address,
            )
            .await?;
        claim.settled();
        Ok(outcome)
    }

    /// Records the request that the document of `confirmed`, as the wait for it proved it on
    /// Platform, holds, and gives what the send of it came to, with what that wait established
    /// ([`WriteStep::DashPayContactRequest`]). `receiving` is the account the sender gave the
    /// contact, by its index and its key, and `missing_shielded_address` why the request carries
    /// no shielded one.
    pub(super) async fn record_confirmed_public_request(
        &self,
        (sender_identity_id, recipient_identity_id): (&Identifier, &Identifier),
        (sender_key_index, recipient_key_index): (u32, u32),
        account_reference: u32,
        confirmed: TypedWaitResult<Document>,
        (account_index, contact_xpub_ext): (u32, ExtendedPubKey),
        missing_shielded_address: Option<MissingShieldedAddress>,
    ) -> WalletResult<Written<ContactRequestOutcome>> {
        let (document, wait) = confirmed.split();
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
        // Tells a host whether the request carries the proof of a scanned code
        contact_request.auto_accept_proof = document
            .properties()
            .get(AUTO_ACCEPT_PROOF)
            .and_then(|v: &Value| v.to_binary_bytes().ok());

        let recorded = self
            .record_sent_contact_request(
                sender_identity_id,
                recipient_identity_id,
                contact_request,
                account_index,
                contact_xpub_ext,
            )
            .await?;
        Ok(Written {
            value: ContactRequestOutcome::Sent {
                request: recorded,
                missing_shielded_address,
            },
            evidence: WriteEvidence::waited(WriteStep::DashPayContactRequest, wait),
        })
    }

    /// Records `found`, the request a read of this call returned from Platform, as sent, and
    /// answers the send with the request the wallet tracks after that.
    ///
    /// That is `found` itself unless a newer request to the contact was tracked meanwhile, as a
    /// sync running beside the send does: the newer one is kept and returned
    /// ([`Self::record_sent_contact_request`]). The evidence says that a request was adopted
    /// from Platform only where the request returned is the one the read found. A newer one
    /// was not read by this call, so it is answered as tracked, with no step.
    pub(super) async fn adopt_request_found_on_platform(
        &self,
        sender: &Identifier,
        recipient: &Identifier,
        found: ContactRequest,
        account_index: u32,
        contact_xpub: ExtendedPubKey,
    ) -> WalletResult<Written<ContactRequestOutcome>> {
        let tracked = self
            .record_sent_contact_request(
                sender,
                recipient,
                found.clone(),
                account_index,
                contact_xpub,
            )
            .await?;
        Ok(match is_the_request_read(&found, &tracked) {
            true => adopted_from_platform(tracked),
            false => tracked_as_sent(tracked),
        })
    }

    pub(super) async fn record_sent_contact_request(
        &self,
        sender: &Identifier,
        recipient: &Identifier,
        request: ContactRequest,
        account_index: u32,
        contact_xpub: ExtendedPubKey,
    ) -> WalletResult<ContactRequest> {
        {
            let mut state = self.core.ledger().write().await?;
            let managed = state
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
    ) -> WalletResult<Option<ContactRequest>> {
        {
            let mut state = self.core.ledger().write().await?;
            let managed = state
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

    pub(super) async fn find_sent_contact_request(
        &self,
        sender: &Identifier,
        recipient: &Identifier,
        account_reference: u32,
    ) -> WalletResult<(Option<ContactRequest>, u64)> {
        let query = sent_contact_request_query(sender, recipient, account_reference)?;
        let (documents, metadata) = Document::fetch_many_with_metadata(&self.core.sdk, query, None)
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
    ) -> WalletResult<bool> {
        Ok(self
            .core
            .ledger()
            .read()
            .await?
            .identity_manager
            .managed_identity(sender)
            .ok_or(PlatformWalletError::IdentityNotFound(*sender))?
            .dashpay()
            .public_contact_request_unconfirmed(recipient))
    }

    /// What [`Self::settle_held_public_request`] recorded, for the tests that settle a held request
    /// directly.
    #[cfg(test)]
    pub(super) async fn settle_unconfirmed_public_request(
        &self,
        sender: &Identifier,
        recipient: &Identifier,
        broadcast_again: bool,
    ) -> WalletResult<Option<ContactRequest>> {
        Box::pin(self.settle_held_public_request(sender, recipient, broadcast_again))
            .await
            .map(|settled| settled.recorded)
    }

    /// Settle a held public request by proved sender, recipient and account reference. Record a
    /// found document, and say that it was found ([`SettledPublicRequest`]). Release a missing
    /// one only if execution is impossible or a proved used nonce precedes the absence proof:
    /// read the nonce first, then the document at least as high.
    ///
    /// Otherwise keep the hold regardless of rebroadcast outcome. Only rebroadcast identical
    /// bytes when permitted and still eligible. Private sends never request it; public sends
    /// require a successful store read.
    async fn settle_held_public_request(
        &self,
        sender: &Identifier,
        recipient: &Identifier,
        broadcast_again: bool,
    ) -> WalletResult<SettledPublicRequest> {
        let held = {
            let state = self.core.ledger().read().await;
            state
                .as_deref()
                .ok()
                .and_then(|info| info.identity_manager.managed_identity(sender))
                .and_then(|managed| {
                    managed
                        .dashpay()
                        .unconfirmed_public_request(recipient)
                        .cloned()
                })
        };
        let Some(held) = held else {
            return Ok(SettledPublicRequest::default());
        };
        let outcome = self
            .core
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
                let _lifecycle = self.core.generation_payment_guard().await;
                let _dispatching = self.persister.held_request_dispatch().await;
                if self
                    .may_broadcast_held_public_request(sender, recipient, held.attempt)
                    .await
                {
                    let delivery =
                        broadcast_tracking_delivery(&self.core.sdk, &held.transition, None).await;
                    tracing::debug!(
                        sender = %sender,
                        recipient = %recipient,
                        ?delivery,
                        "unconfirmed public contact request broadcast again"
                    );
                }
            }
            return Ok(SettledPublicRequest::default());
        }
        let _lifecycle = self.core.generation_payment_guard().await;
        if !self.core.is_current_generation().await {
            return Ok(SettledPublicRequest::default());
        }
        match found {
            Some(request) => {
                let recorded = self
                    .record_settled_public_request(
                        sender,
                        recipient,
                        request,
                        held.attempt,
                        held.account_index,
                        held.contact_xpub,
                    )
                    .await?;
                Ok(SettledPublicRequest {
                    delivered: true,
                    recorded,
                })
            }
            None => {
                let mut state = self.core.ledger().write().await;
                if let Some(managed) = state
                    .as_deref_mut()
                    .ok()
                    .and_then(|info| info.identity_manager.managed_identity_mut(sender))
                {
                    managed.settle_unconfirmed_public_request(recipient, held.attempt);
                }
                Ok(SettledPublicRequest::default())
            }
        }
    }

    async fn may_broadcast_held_public_request(
        &self,
        sender: &Identifier,
        recipient: &Identifier,
        attempt: u64,
    ) -> bool {
        let state = self.core.ledger().read().await;
        if self.persister.private_payments_unrestored() {
            return false;
        }
        state
            .as_deref()
            .ok()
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
    ) -> SettledPublicRequest {
        match Box::pin(self.settle_held_public_request(sender, recipient, broadcast_again)).await {
            Ok(settled) => settled,
            Err(error) => {
                tracing::warn!(
                    sender = %sender,
                    recipient = %recipient,
                    %error,
                    "an unconfirmed public contact request could not be settled; it stays held"
                );
                SettledPublicRequest::default()
            }
        }
    }

    async fn settle_unconfirmed_public_requests(&self) {
        let pairs: Vec<(Identifier, Identifier)> = {
            let state = self.core.ledger().read().await;
            state
                .as_deref()
                .ok()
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

    /// A sender or recipient without the classical key a request of `document_type_name` needs
    /// is refused for that type being closed, where the network's DashPay closes it: a key
    /// added there would not let the request through. Where the type is open, as at protocol
    /// version 16, the missing key is the reason.
    ///
    /// Nothing here is signed for Platform or sent.
    ///
    /// `recipient_lookup` goes over the SDK's settings for the fetch of the recipient: a private
    /// request gives `PRIVATE_RECIPIENT_LOOKUP`, a public one `None`, as it publishes the pair.
    pub(super) async fn prepare_contact_request<C>(
        &self,
        sender_identity_id: &Identifier,
        recipient_identity_id: &Identifier,
        document_type_name: &str,
        auto_accept_proof: AutoAcceptProofSource,
        crypto: &C,
        recipient_lookup: Option<RequestSettings>,
    ) -> WalletResult<PreparedContactRequest>
    where
        C: ContactCryptoProvider + Sync,
    {
        let (sender_identity, identity_index) = {
            let info = self.core.read_info().await?;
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
            fetch_large_identity(&self.core.sdk, *recipient_identity_id, recipient_lookup)
                .await
                .map(|(identity, _)| identity)
                .map_err(PlatformWalletError::identity_failure(
                    "Failed to fetch recipient identity",
                ))?
                .ok_or_else(|| PlatformWalletError::IdentityNotFound(*recipient_identity_id))?
        };
        {
            let info = self.core.read_info().await?;
            let managed = info
                .identity_manager
                .managed_identity(sender_identity_id)
                .ok_or(PlatformWalletError::IdentityNotFound(*sender_identity_id))?;
            refuse_older_request_behind_key_exchange(managed, &recipient_identity)?;
        }

        let keys = select_own_encryption_key(&sender_identity).and_then(|own| {
            Ok((
                own.clone(),
                select_recipient_key_index(&recipient_identity)?,
            ))
        });
        let (sender_encryption_key, recipient_key_index) = match keys {
            Ok(keys) => keys,
            Err(missing_key) => {
                self.refuse_dashpay_type_closed_to_new_documents(document_type_name)
                    .await?;
                return Err(missing_key);
            }
        };
        let sender_key_index = sender_encryption_key.id();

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
            self.core.sdk.network,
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
            let state = self.core.ledger().read().await;
            state
                .as_deref()
                .ok()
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
            secp256k1::PublicKey::from_slice(key.data().as_slice()).map_err(
                PlatformWalletError::identity_failure("Recipient encryption public key is invalid"),
            )?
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

const SYNC_OVERLAP_MS: u64 = 10 * 60_000;

fn query_lower_bound(high_water: Option<u64>) -> Option<u64> {
    high_water.map(|hw| hw.saturating_sub(SYNC_OVERLAP_MS))
}

pub(super) async fn bounded<F: std::future::Future>(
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
        remove_external_account(wallet, info, &key_for(contact_id));
    }
}

fn remove_external_account(
    wallet: &mut key_wallet::wallet::Wallet,
    info: &mut PlatformWalletInfo,
    key: &key_wallet::account::account_collection::DashpayAccountKey,
) {
    wallet.accounts.dashpay_external_accounts.remove(key);
    info.core_wallet
        .accounts
        .dashpay_external_accounts
        .remove(key);
}

/// Removes the restored sending account of every contact whose channel is marked broken and whose
/// account was built from a request the contact has replaced since. The store still holds that
/// account, as the one for the newer request was never built, and a payment to it would go to
/// addresses the contact has moved away from. Without it the payment is refused until the account
/// is built ([`DashPayView::queue_missing_contact_accounts`]). Returns how many it removed.
pub(crate) fn drop_replaced_accounts_of_broken_channels(
    wallet: &mut key_wallet::wallet::Wallet,
    info: &mut PlatformWalletInfo,
) -> usize {
    let replaced: Vec<_> = info
        .core_wallet
        .accounts
        .dashpay_external_accounts
        .keys()
        .filter(|key| {
            info.identity_manager
                .managed_identity(&Identifier::from(key.user_identity_id))
                .and_then(|managed| {
                    managed.established_contact(&Identifier::from(key.friend_identity_id))
                })
                .is_some_and(|contact| {
                    contact.payment_channel_broken && external_account_is_replaced(contact)
                })
        })
        .copied()
        .collect();
    for key in &replaced {
        remove_external_account(wallet, info, key);
    }
    replaced.len()
}

/// The contacts of `identity_id` whose channel is marked broken although the account of their
/// current request is held, each with that request's encrypted key: the account was built, and
/// the separate write that clears the mark failed.
fn broken_channels_with_a_current_account(
    info: &PlatformWalletInfo,
    identity_id: &Identifier,
) -> Vec<(Identifier, Vec<u8>)> {
    let Some(managed) = info.identity_manager.managed_identity(identity_id) else {
        return Vec::new();
    };
    managed
        .dashpay()
        .established_contacts()
        .iter()
        .filter(|(contact_id, contact)| {
            let key = key_wallet::account::account_collection::DashpayAccountKey {
                index: ChildIndex::ZERO,
                user_identity_id: identity_id.to_buffer(),
                friend_identity_id: contact_id.to_buffer(),
            };
            contact.payment_channel_broken
                && !contact.incoming_request.came_through_key_exchange()
                && !external_account_is_replaced(contact)
                && info
                    .core_wallet
                    .accounts
                    .dashpay_external_accounts
                    .contains_key(&key)
        })
        .map(|(contact_id, contact)| {
            (
                *contact_id,
                contact.incoming_request.encrypted_public_key.clone(),
            )
        })
        .collect()
}

/// A contact's account label as the wallet keeps it: trimmed, and `None` when nothing is left or
/// it holds a control character.
pub(super) fn printable_account_label(label: &str) -> Option<String> {
    let trimmed = label.trim();
    (!trimmed.is_empty() && !trimmed.chars().any(char::is_control)).then(|| trimmed.to_string())
}

/// Whether a registered outbound `DashpayExternalAccount` for `contact` must be torn down + rebuilt
/// because it was NOT built from the contact's current `incoming_request.account_reference`. A
/// request through a key exchange gives nothing to rebuild one from: the account of the request it
/// replaced stays, for the payments made from it.
pub(super) fn external_account_needs_rebuild(
    contact: &EstablishedContact,
    has_external: bool,
) -> bool {
    has_external && !contact.payment_channel_broken && external_account_is_replaced(contact)
}

/// Whether the outbound account held for `contact` was not built from its current request, and
/// that request gives a key to build one from.
fn external_account_is_replaced(contact: &EstablishedContact) -> bool {
    !contact.incoming_request.came_through_key_exchange()
        && contact.external_account_reference != Some(contact.incoming_request.account_reference)
}

/// The key of `recipient_identity` a contact request is encrypted to: its enabled
/// `ECDSA_SECP256K1` DECRYPTION key, or its ENCRYPTION key when it holds no such DECRYPTION key.
/// A key bound to anything but DashPay as a whole or its contact requests is passed over
/// (`contact_request_key_bounds_are_valid`).
/// Refused for an identity with neither, which no `contactRequest` or `privateContactRequest`
/// can be written to. The rule a send holds its recipient to, and the one that says whether an
/// identity of the wallet has yet to add such a key
/// (`IdentityWallet::classical_dashpay_key_slot`).
pub(super) fn select_recipient_key_index(recipient_identity: &Identity) -> WalletResult<u32> {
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
                && contact_request_key_bounds_are_valid(k)
        })
        .collect();
    eligible.sort_by_key(|(_, k)| k.purpose() != Purpose::DECRYPTION);
    eligible.first().map(|(id, _)| **id).ok_or_else(|| {
        PlatformWalletError::InvalidIdentityData(
            "Recipient identity has no enabled ECDSA_SECP256K1 DECRYPTION or ENCRYPTION key \
             DashPay contact requests may use"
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

/// The key of `identity` it encrypts the contact requests it sends with: its first enabled
/// `ECDSA_SECP256K1` ENCRYPTION key that is unbound or bound to DashPay as a whole or to its
/// contact requests (`contact_request_key_bounds_are_valid`). Refused for an identity with none,
/// which can send neither a `contactRequest` nor a `privateContactRequest`. The rule a send holds its sender to, and the
/// one that says whether an identity of the wallet has yet to add such a key
/// (`IdentityWallet::classical_dashpay_key_slot`).
pub(crate) fn select_own_encryption_key(identity: &Identity) -> WalletResult<&IdentityPublicKey> {
    enabled_encryption_keys(identity)
        .find(|key| contact_request_key_bounds_are_valid(key))
        .ok_or_else(|| {
            PlatformWalletError::InvalidIdentityData(
                "Identity has no enabled ECDSA_SECP256K1 encryption key DashPay contact requests may \
                 use"
                    .to_string(),
            )
        })
}

/// The key a new `contactInfo` document of `identity` takes its root from: its first enabled
/// `ECDSA_SECP256K1` ENCRYPTION key, whatever it is bound to. The document is encrypted to the
/// identity itself, so the bounds a contact request holds its keys to are not asked.
pub(super) fn select_contact_info_root_key(identity: &Identity) -> Option<&IdentityPublicKey> {
    enabled_encryption_keys(identity).next()
}

/// The `ECDSA_SECP256K1` ENCRYPTION keys of `identity` that are not disabled, in key id order.
fn enabled_encryption_keys(identity: &Identity) -> impl Iterator<Item = &IdentityPublicKey> {
    identity.public_keys().values().filter(|key| {
        key.purpose() == Purpose::ENCRYPTION
            && key.key_type() == KeyType::ECDSA_SECP256K1
            && key.disabled_at().is_none()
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
    /// [`PlatformWalletError::ContactSyncUnreachable`] when the pass had identities to fetch for
    /// and not one of them could be read. That ending is indistinguishable from a clean empty
    /// result in the return value alone, and reporting it as success is what let a startup sequence
    /// record an unreachable Platform as a completed contact pass. Callers that need to tell a
    /// partial pass from a complete one — rather than only a total failure from everything else —
    /// should call [`Self::sync_contact_requests_reporting`] instead.
    pub async fn sync_contact_requests(&self) -> WalletResult<Vec<ContactRequest>> {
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
    pub async fn sync_contact_requests_reporting(&self) -> WalletResult<ContactSyncReport> {
        self.settle_unconfirmed_public_requests().await;
        let identities: Vec<(Identifier, Option<u64>, Option<u64>)> = {
            let info = self.core.read_info().await?;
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
                .core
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
                .core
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

            let (candidates, healed) = {
                let Ok(mut state) = self.core.ledger().write().await else {
                    report.unpersisted_identities.push(identity_id);
                    continue;
                };
                let (wallet, info) = state.wallet_mut_and_info_mut();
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

                (
                    Self::collect_account_build_candidates(info, &identity_id),
                    broken_channels_with_a_current_account(info, &identity_id),
                )
            };

            for (contact_id, encrypted_public_key) in healed {
                self.note_external_account_registered(
                    &identity_id,
                    &contact_id,
                    &encrypted_public_key,
                )
                .await;
            }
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

    /// Reads the public requests `identity_id` published since the last read of them, all of them
    /// after a start, and tracks the newest to each contact, as the sent half of
    /// [`Self::sync_contact_requests_reporting`] does. Asks for the identity's own documents and
    /// names no contact. An error unless every one was read and what they changed is stored.
    ///
    /// Returns the requests of the documents this read found, proved, on Platform
    /// ([`SentRequestsRead`]).
    pub(super) async fn read_sent_public_requests(
        &self,
        identity_id: &Identifier,
    ) -> WalletResult<SentRequestsRead> {
        let mut found = SentRequestsRead::default();
        let mut high_water = {
            let info = self.core.read_info().await?;
            info.identity_manager
                .managed_identity(identity_id)
                .ok_or(PlatformWalletError::IdentityNotFound(*identity_id))?
                .dashpay()
                .high_water_sent_ms()
        };
        let mut after = query_lower_bound(high_water);
        loop {
            let read = self
                .core
                .sdk
                .fetch_sent_contact_requests_resumable(*identity_id, after)
                .await
                .map_err(PlatformWalletError::Sdk)?;
            let documents = || read.documents.values().flatten();
            let newest = documents()
                .filter_map(|document| document.created_at())
                .max();
            {
                let mut state = self.core.ledger().write().await?;
                let managed = state
                    .identity_manager
                    .managed_identity_mut(identity_id)
                    .ok_or(PlatformWalletError::IdentityNotFound(*identity_id))?;
                let sent: Vec<ContactRequest> = documents()
                    .filter_map(Self::parse_own_sent_contact_request_doc)
                    .collect();
                found.0.extend(sent.iter().cloned());
                if !ingest_sent_sweep(managed, &self.persister, *identity_id, sent, read.complete) {
                    return Err(PlatformWalletError::Persistence(
                        "a public contact request read from the network was not stored".to_string(),
                    ));
                }
                managed.advance_high_water_sent(high_water, newest);
                high_water = managed.dashpay().high_water_sent_ms();
            }
            if read.complete {
                return Ok(found);
            }
            // The rest from where it stopped, not from the ten minutes before it that a new read goes
            // back over: those may hold as many as one read takes
            if newest <= after {
                return Err(PlatformWalletError::Sdk(dash_sdk::Error::Generic(
                    "not every public contact request the identity sent can be read: too many of \
                     one moment"
                        .to_string(),
                )));
            }
            after = newest;
        }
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
            .get(AUTO_ACCEPT_PROOF)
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
            let Ok(info) = self.core.ledger().read().await else {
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

        let Ok(mut info) = self.core.ledger().write().await else {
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
        if let Err(e) = self.persister.store_or_owe(changeset) {
            tracing::warn!(
                owner = %identity_id, error = %e,
                "failed to persist auto-accept enqueue; will re-enqueue next sweep"
            );
        }
    }

    /// Queue the account builds a restored wallet's contacts are missing, for the drain that
    /// follows the load.
    ///
    /// The queue lives in memory, and no host hands it back. A host drains when it unlocks the
    /// wallet it loaded, before the first sweep could fill the queue again, so without this a
    /// contact whose accounts were never built stays without them on every launch: the Core sync
    /// never watches the addresses the contact pays to (dashpay/platform#7338).
    ///
    /// A channel marked broken is tried again here, once per launch: it may have been marked for a
    /// reason this version no longer holds against the contact, and building the account clears
    /// the mark.
    ///
    /// Nothing is stored: the queue is derived from the contacts and accounts on file.
    pub(crate) fn queue_missing_contact_accounts(info: &mut PlatformWalletInfo) -> usize {
        let enqueued_at_ms = now_ms();
        let mut queued = 0;
        for owner in info.identity_manager.identity_ids() {
            let is_ours = info
                .identity_manager
                .managed_identity(&owner)
                .is_some_and(|managed| managed.identity_index.is_some());
            if !is_ours {
                continue;
            }
            let builds: Vec<_> = Self::account_build_candidates(info, &owner, true)
                .iter()
                .flat_map(|candidate| candidate.account_builds(&owner, enqueued_at_ms))
                .collect();
            let Some(managed) = info.identity_manager.managed_identity_mut(&owner) else {
                continue;
            };
            queued += builds.len();
            for build in builds {
                upsert_pending_contact_crypto(managed.dashpay_pending_contact_crypto_mut(), build);
            }
        }
        queued
    }

    pub(super) fn collect_account_build_candidates(
        info: &crate::wallet::platform_wallet::PlatformWalletInfo,
        identity_id: &Identifier,
    ) -> Vec<AccountBuildCandidate> {
        Self::account_build_candidates(info, identity_id, false)
    }

    /// The accounts missing for the contacts of `identity_id`. The sending account of a contact
    /// whose channel is marked broken is one of them only with `retry_broken`.
    fn account_build_candidates(
        info: &crate::wallet::platform_wallet::PlatformWalletInfo,
        identity_id: &Identifier,
        retry_broken: bool,
    ) -> Vec<AccountBuildCandidate> {
        use key_wallet::account::account_collection::DashpayAccountKey;

        let Some(managed) = info.identity_manager.managed_identity(identity_id) else {
            return Vec::new();
        };

        let lacks_receiving = |contact_id: &Identifier| {
            managed.may_have_given_receiving_key(contact_id)
                && !has_receiving_account(&info.core_wallet, identity_id, contact_id)
        };
        let mut out = Vec::new();
        for contact_id in managed.dashpay().sent_contact_requests().keys() {
            if lacks_receiving(contact_id) {
                out.push(AccountBuildCandidate {
                    contact_id: *contact_id,
                    receiving: true,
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
            let receiving = lacks_receiving(contact_id);
            let has_external = info
                .core_wallet
                .accounts
                .dashpay_external_accounts
                .contains_key(&key);
            // A broken outbound channel must not prevent receiving recovery. A
            // request through a key exchange gives no key to build one from.
            let external = if has_external
                || (contact.payment_channel_broken && !retry_broken)
                || contact.incoming_request.came_through_key_exchange()
            {
                None
            } else {
                let incoming = &contact.incoming_request;
                Some(ExternalAccountBuild {
                    encrypted_public_key: incoming.encrypted_public_key.clone(),
                    our_decryption_key_index: incoming.recipient_key_index,
                    contact_encryption_key_index: incoming.sender_key_index,
                })
            };
            if receiving || external.is_some() {
                out.push(AccountBuildCandidate {
                    contact_id: *contact_id,
                    receiving,
                    external,
                });
            }
        }
        out
    }

    /// Builds the account each of `pairs`, an identity of the wallet and a contact it sent an older
    /// request to, receives the contact's Core payments at, unless the wallet has it. For a pair
    /// whose older request one through a key exchange replaces, which leaves nothing on file that
    /// says the contact was given a key. A failure is logged: the caller leaves what depends on the
    /// account for its next pass.
    pub(super) async fn build_receiving_accounts<C>(
        &self,
        pairs: Vec<(Identifier, Identifier)>,
        crypto: &C,
    ) where
        C: ContactCryptoProvider + Sync,
    {
        for (owner, contact) in pairs {
            if let Err(error) = self.build_receiving_account(&owner, &contact, crypto).await {
                tracing::warn!(
                    "the account a contact with an older request pays to is not built yet; the \
                     next pass builds it"
                );
                tracing::debug!(%owner, %contact, %error, "the account not built yet");
            }
        }
    }

    async fn build_receiving_account<C>(
        &self,
        owner: &Identifier,
        contact: &Identifier,
        crypto: &C,
    ) -> WalletResult<()>
    where
        C: ContactCryptoProvider + Sync,
    {
        let queued: Vec<PendingContactCrypto> = {
            let info = self.core.ledger().read().await?;
            if has_receiving_account(&info.core_wallet, owner, contact) {
                return Ok(());
            }
            info.identity_manager
                .managed_identity(owner)
                .ok_or(PlatformWalletError::IdentityNotFound(*owner))?
                .dashpay()
                .pending_contact_crypto
                .iter()
                .filter(|queued| {
                    queued.contact_id == *contact
                        && matches!(queued.op, PendingContactCryptoOp::RegisterReceiving)
                })
                .cloned()
                .collect()
        };
        // An account of another seed would be watched for good, in place of the right one
        self.verify_seed_binds(crypto).await?;
        let xpub = self.receiving_xpub_for(owner, contact, 0, crypto).await?;
        self.register_contact_account(owner, contact, 0, xpub)
            .await?;
        let done: Vec<_> = queued.iter().map(PendingContactCrypto::key).collect();
        self.flush_drained_contact_crypto(&queued, &done).await;
        Ok(())
    }

    pub(super) async fn build_contact_accounts(
        &self,
        identity_id: &Identifier,
        candidate: AccountBuildCandidate,
    ) {
        let contact_id = candidate.contact_id;

        let is_ours = {
            let state = self.core.ledger().read().await;
            state
                .as_deref()
                .ok()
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
        let entries = candidate.account_builds(identity_id, now_ms());

        let Ok(mut info) = self.core.ledger().write().await else {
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
        if let Err(e) = self.persister.store_or_owe(changeset) {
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
        let state = self.core.ledger().read().await;
        state
            .as_deref()
            .ok()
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
        let state = self.core.ledger().read().await;
        state
            .as_deref()
            .ok()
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
            let state = self.core.ledger().read().await;
            state
                .as_deref()
                .ok()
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
                if let Ok(info) = self.core.ledger().read().await {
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
                    let path = account_type.derivation_path(self.core.sdk.network);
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
                    let identity_index = {
                        let state = self.core.ledger().read().await;
                        state
                            .as_deref()
                            .ok()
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

                    let path = match IdentityWallet::<B>::identity_auth_derivation_path(
                        self.core.sdk.network,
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
                        let state = self.core.ledger().read().await;
                        state
                            .as_deref()
                            .ok()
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
                        crate::wallet::identity::crypto::validation::validate_received_recipient_key(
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
                        {
                            cleared.push(entry.key());
                        }
                        continue;
                    }

                    let contact_identity = {
                        let fetched = bounded(
                            deadline,
                            fetch_large_identity(&self.core.sdk, entry.contact_id, None),
                        )
                        .await;
                        let Some(fetched) = fetched else {
                            tracing::info!(
                                owner = %entry.owner_identity_id, contact = %entry.contact_id,
                                "drain: budget spent fetching the contact identity; leaving queued"
                            );
                            continue;
                        };
                        match fetched {
                            Ok((Some(id), _)) => id,
                            Ok((None, _)) => {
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
                        crate::wallet::identity::crypto::validation::validate_received_sender_key(
                            &contact_identity,
                            *contact_encryption_key_index,
                        );
                    if !validation.is_valid {
                        if self
                            .apply_drain_validation_failure(entry, validation, &mut policy_blocked)
                            .await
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
                PendingContactCryptoOp::AutoAccept => {}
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
            match self.core.ledger().write().await {
                Ok(mut info) => {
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
                Err(_) => Vec::new(),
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
        if let Err(e) = self.persister.store_or_owe(changeset) {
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
            let state = self.core.ledger().read().await;
            state
                .as_deref()
                .ok()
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
                let Ok(info) = self.core.ledger().read().await else {
                    // Removed or replaced since the snapshot: the queue is no longer this
                    // handle's to decide, and an entry it cannot read is not a resolved one.
                    break;
                };
                info.identity_manager
                    .managed_identity(&owner)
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
            // It took the place of the older one this was queued for, and has a proof of another kind
            if request.came_through_key_exchange() {
                cleared.push(entry.key());
                continue;
            }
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

            let path = match auto_accept_derivation_path(self.core.sdk.network, expiry) {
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
                .accept_contact_request_with_external_signer(
                    &request,
                    ShieldedAddressChoice::Give,
                    signer,
                    provider,
                )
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
            let Ok(mut info) = self.core.ledger().write().await else {
                // The store is keyed by wallet id: a handle to a removed or replaced
                // registration must not dequeue the entries of the one that holds the id now.
                return;
            };
            if !cleared.is_empty() {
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
            for (owner, sender, proof) in verify_failed {
                if let Some(managed) = info.identity_manager.managed_identity_mut(owner) {
                    managed.mark_auto_accept_verify_failed(sender, proof);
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
        if let Err(e) = self.persister.store_or_owe(changeset) {
            tracing::warn!(error = %e,
                "auto-accept: failed to persist cleared entries (in-memory already updated)");
        }
    }

    /// Mark an established contact's payment channel as permanently broken
    /// and persist the transition through the changeset pipeline so
    /// it survives restarts and is FFI/UI-visible. Idempotent.
    pub(super) async fn mark_contact_channel_broken(
        &self,
        identity_id: &Identifier,
        contact_id: &Identifier,
    ) {
        let Ok(mut info) = self.core.ledger().write().await else {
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
        if let Err(e) = self.persister.store_or_owe(cs.into()) {
            tracing::error!("Failed to persist broken-channel changeset: {}", e);
        }
    }

    pub(crate) async fn note_external_account_registered(
        &self,
        identity_id: &Identifier,
        contact_id: &Identifier,
        built_from_ciphertext: &[u8],
    ) {
        let Ok(mut info) = self.core.ledger().write().await else {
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
        let Ok(mut info) = self.core.ledger().write().await else {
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

        let decrypted = match platform_encryption::decrypt_account_label(shared_key, &ciphertext) {
            Ok(s) => printable_account_label(&s),
            Err(e) => {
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
        if let Err(e) = self.persister.store_or_owe(cs.into()) {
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

        let Ok(mut info) = self.core.ledger().write().await else {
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
            let Ok(info) = self.core.ledger().read().await else {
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

    pub(super) async fn is_own_shielded_address(&self, address: &[u8; 43]) -> bool {
        #[cfg(feature = "shielded")]
        {
            self.operations
                .contact_shielded_addresses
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
    receiving: bool,
    external: Option<ExternalAccountBuild>,
}

impl AccountBuildCandidate {
    /// The queue entries that build this contact's missing accounts.
    fn account_builds(&self, owner: &Identifier, enqueued_at_ms: u64) -> Vec<PendingContactCrypto> {
        let external =
            self.external
                .as_ref()
                .map(|external| PendingContactCryptoOp::RegisterExternal {
                    encrypted_public_key: external.encrypted_public_key.clone(),
                    our_decryption_key_index: external.our_decryption_key_index,
                    contact_encryption_key_index: external.contact_encryption_key_index,
                });
        self.receiving
            .then_some(PendingContactCryptoOp::RegisterReceiving)
            .into_iter()
            .chain(external)
            .map(|op| PendingContactCrypto {
                owner_identity_id: *owner,
                contact_id: self.contact_id,
                op,
                enqueued_at_ms,
            })
            .collect()
    }
}

/// Public request material needed to build an external sending account.
struct ExternalAccountBuild {
    encrypted_public_key: Vec<u8>,
    our_decryption_key_index: u32,
    contact_encryption_key_index: u32,
}

impl<B: TransactionBroadcaster + ?Sized> DashPayView<'_, B> {
    /// Accept an incoming contact request using an externally-supplied
    /// signer.
    ///
    /// # The evidence
    ///
    /// An accept sends one state transition at most, its reply
    /// ([`WriteStep::DashPayContactRequest`]), and its evidence is the reply's, as
    /// [`Self::send_contact_request_with_external_signer`] gives it: what the wait for the reply
    /// established, or [`AbsentWait::EarlierResultAdopted`] for a reply this call found on
    /// Platform. An accept that sent no reply, because the wallet tracked one already, has no
    /// step ([`WriteEvidence::none`]): this call holds no result of a wait. That does not say
    /// that no reply was sent, nor that any call waited for it.
    pub async fn accept_contact_request_with_external_signer<S, C>(
        &self,
        request: &ContactRequest,
        shielded_address_choice: ShieldedAddressChoice,
        signer: &S,
        crypto: &C,
    ) -> WalletResult<Written<AcceptedContactRequest>>
    where
        S: Signer<IdentityPublicKey> + Send + Sync,
        C: ContactCryptoProvider + Sync,
    {
        if let Err(error) =
            Box::pin(self.read_private_store_before_deciding(&request.recipient_id, crypto)).await
        {
            return Err(self
                .private_store_read_failure(&request.recipient_id, &request.sender_id, error)
                .await);
        }
        if self.needs_private_reply(request).await {
            return Err(PlatformWalletError::PrivateContactRequestNeedsPrivateReply(
                request.sender_id,
            ));
        }
        self.accept_contact_request_replying_with(request, crypto, || async {
            self.send_public_contact_request(
                &request.recipient_id,
                &request.sender_id,
                OlderRequestAskedFor::Reply,
                shielded_address_choice,
                None,
                AutoAcceptProofSource::None,
                signer,
                crypto,
            )
            .await
            .map(|replied| replied.map(ReplyOutcome::from))
        })
        .await
    }

    pub(super) async fn needs_private_reply(&self, request: &ContactRequest) -> bool {
        let state = self.core.ledger().read().await;
        state
            .as_deref()
            .ok()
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

    pub(crate) async fn accept_contact_request_replying_with<C, R, Fut>(
        &self,
        request: &ContactRequest,
        crypto: &C,
        send_reply: R,
    ) -> WalletResult<Written<AcceptedContactRequest>>
    where
        C: ContactCryptoProvider + Sync,
        R: FnOnce() -> Fut,
        Fut: std::future::Future<Output = WalletResult<Written<ReplyOutcome>>>,
    {
        let our_identity_id = request.recipient_id;
        let sender_id = request.sender_id;

        let (_, already_reciprocated) = {
            let info = self
                .core
                .read_info()
                .await
                .map_err(PlatformWalletError::before_dispatch)?;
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

        // The accept's evidence is its reply's, as `send_reply` hands it back. Where the wallet
        // tracks a reply already none is sent, and the evidence has no step.
        let Written {
            value: reply,
            evidence,
        } = if already_reciprocated {
            Written {
                value: ReplyOutcome::AlreadyReplied,
                evidence: WriteEvidence::none(),
            }
        } else {
            send_reply().await?
        };
        let (adopt, missing_shielded_address) = match reply {
            ReplyOutcome::Sent(missing_shielded_address) => (false, missing_shielded_address),
            ReplyOutcome::AlreadyReplied => (true, None),
        };
        if adopt {
            tracing::info!(
                our_identity = %our_identity_id,
                contact = %sender_id,
                "Accept: reciprocal already on Platform — adopting instead of re-broadcasting"
            );
            let may_hold_key = {
                let mut state = self
                    .core
                    .ledger()
                    .write()
                    .await
                    .map_err(PlatformWalletError::before_dispatch)?;
                let managed = state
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
                        .map_err(PlatformWalletError::persistence_failure(
                            "accept-adopt: incoming request not persisted",
                        ))
                        .map_err(PlatformWalletError::before_dispatch)?;
                }
                managed.may_have_given_receiving_key(&sender_id)
            };
            let receiving_xpub = if may_hold_key {
                Some(
                    self.receiving_xpub_for(&our_identity_id, &sender_id, 0, crypto)
                        .await,
                )
            } else {
                None
            };
            match receiving_xpub {
                None => {}
                Some(Ok(xpub)) => {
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
                Some(Err(e)) => tracing::warn!(
                    our_identity = %our_identity_id,
                    contact = %sender_id,
                    error = %e,
                    "Accept-adopt: failed to derive receiving xpub via signer; will retry on next sweep"
                ),
            }
        }

        // A request through a key exchange gives no key to build a Core account from
        if !request.came_through_key_exchange() {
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
        }

        let established = self.core.ledger().read().await.and_then(|info| {
            info.identity_manager
                .managed_identity(&our_identity_id)
                .ok_or(PlatformWalletError::IdentityNotFound(our_identity_id))?
                .dashpay()
                .established_contacts()
                .get(&sender_id)
                .cloned()
                .ok_or(PlatformWalletError::ContactRequestNotFound(sender_id))
        });
        established
            .map(|contact| Written {
                value: AcceptedContactRequest {
                    contact,
                    missing_shielded_address,
                },
                evidence,
            })
            .map_err(if adopt {
                PlatformWalletError::before_dispatch
            } else {
                PlatformWalletError::after_dispatch
            })
    }

    async fn accept_register_external_validated<C: ContactCryptoProvider + Sync>(
        &self,
        our_identity_id: &Identifier,
        contact_id: &Identifier,
        contact_encrypted_xpub: &[u8],
        our_decryption_key_index: u32,
        contact_encryption_key_index: u32,
        crypto: &C,
    ) -> WalletResult<()> {
        let contact_identity = fetch_large_identity(&self.core.sdk, *contact_id, None)
            .await
            .map_err(|e| {
                PlatformWalletError::InvalidIdentityData(format!(
                    "Failed to fetch contact identity {contact_id} for validation: {e}"
                ))
            })?
            .0
            .ok_or(PlatformWalletError::IdentityNotFound(*contact_id))?;

        let (our_identity, identity_index) = {
            let state = self.core.ledger().read().await;
            let managed = state
                .as_deref()
                .ok()
                .and_then(|info| info.identity_manager.managed_identity(our_identity_id))
                .ok_or(PlatformWalletError::IdentityNotFound(*our_identity_id))?;
            let index = managed
                .identity_index
                .ok_or(PlatformWalletError::IdentityIndexNotSet(*our_identity_id))?;
            (managed.identity.clone(), index)
        };

        let validation =
            crate::wallet::identity::crypto::validation::validate_received_contact_request(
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
            self.core.sdk.network,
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
            secp256k1::PublicKey::from_slice(key.data().as_slice()).map_err(
                PlatformWalletError::identity_failure("Contact encryption public key is invalid"),
            )?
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

    pub(super) async fn receiving_xpub_for<C: ContactCryptoProvider + Sync>(
        &self,
        our_identity_id: &Identifier,
        contact_id: &Identifier,
        account_index: u32,
        crypto: &C,
    ) -> WalletResult<key_wallet::bip32::ExtendedPubKey> {
        let account_index = ChildIndex::new(account_index).map_err(
            PlatformWalletError::identity_failure("Failed to build DashPay derivation path"),
        )?;
        let account_type = key_wallet::account::AccountType::DashpayReceivingFunds {
            index: account_index,
            user_identity_id: our_identity_id.to_buffer(),
            friend_identity_id: contact_id.to_buffer(),
        };
        let path = account_type.derivation_path(self.core.sdk.network);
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
    ) -> WalletResult<Vec<ContactRequest>> {
        let sent_docs = self
            .core
            .sdk
            .fetch_sent_contact_requests(*identity_id, None)
            .await
            .map_err(PlatformWalletError::identity_failure(
                "Failed to fetch sent contact requests",
            ))?;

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
    ) -> WalletResult<()> {
        let mut info = self.core.write_info().await?;
        let managed = info
            .identity_manager
            .managed_identity_mut(identity_id)
            .ok_or(PlatformWalletError::IdentityNotFound(*identity_id))?;

        let mut ignoring = managed.clone();
        let cs = ignoring.ignore_sender(contact_identity_id);
        self.persister
            .store(cs.into())
            .map_err(PlatformWalletError::persistence_failure(
                "ignore not persisted",
            ))?;
        *managed = ignoring;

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
    ) -> WalletResult<()> {
        let mut info = self.core.write_info().await?;
        let managed = info
            .identity_manager
            .managed_identity_mut(identity_id)
            .ok_or(PlatformWalletError::IdentityNotFound(*identity_id))?;

        // Applied only once it is stored: a retry of a refused un-ignore would otherwise find
        // nothing left to do.
        let mut unignored = managed.clone();
        let mut cs = unignored.unignore_sender(contact_identity_id);
        if <crate::changeset::ContactChangeSet as crate::changeset::Merge>::is_empty(&cs) {
            return Ok(());
        }
        if self.persister.persists_private_contact_scan_state() {
            cs.private_contact_requests_positions.insert(
                *identity_id,
                with_journaled_marker(
                    &self.persister,
                    *identity_id,
                    unignored.private_contact_requests_position_record(),
                ),
            );
        }
        self.persister
            .store(cs.into())
            .map_err(PlatformWalletError::persistence_failure(
                "un-ignore not persisted",
            ))?;
        *managed = unignored;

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
        const { assert!(SYNC_OVERLAP_MS > 0) };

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
        assert!(!report.is_fully_degraded());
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
        assert!(!report.is_fully_degraded());
    }

    #[test]
    fn a_local_persist_failure_makes_the_pass_incomplete() {
        let report = ContactSyncReport {
            identities_attempted: 2,
            unpersisted_identities: vec![id(1)],
            ..Default::default()
        };

        assert!(!report.is_complete());
    }

    #[test]
    fn a_local_persist_failure_is_not_an_outage() {
        let report = ContactSyncReport {
            identities_attempted: 2,
            unpersisted_identities: vec![id(1), id(2)],
            ..Default::default()
        };

        assert!(!report.is_fully_degraded());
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
    use crate::events::PlatformEventHandler;
    use crate::test_support::NoopTestEventHandler as NoopEventHandler;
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
        let sdk = Arc::new(dash_sdk::SdkBuilder::new_mock().build().unwrap());
        let persister = Arc::new(NoPlatformPersistence);
        let handler: Arc<dyn PlatformEventHandler> = Arc::new(NoopEventHandler);
        let manager = Arc::new(crate::PlatformWalletManager::new(
            sdk,
            Arc::clone(&persister),
            handler,
        ));
        let mnemonic = Mnemonic::from_phrase(TEST_MNEMONIC).unwrap();
        let seed = mnemonic.to_seed("");
        let wallet = manager
            .create_wallet_from_seed_bytes(
                Network::Testnet,
                &seed,
                WalletAccountCreationOptions::None,
                Some(0),
            )
            .await
            .unwrap();
        let wallet_id = wallet.wallet_id();
        let iw = wallet.identity();
        let p = WalletPersister::new(wallet_id, Arc::clone(&persister) as _);

        let owner = Identifier::from([0xAA; 32]);
        let contact = Identifier::from([0xBB; 32]);
        let fresh_cipher = vec![7u8; 96];
        let stale_cipher = vec![9u8; 96];
        {
            let mut wm = iw.core.wallet_manager.write().await;
            let info = wm.get_wallet_info_mut(&wallet_id).unwrap();
            info.identity_manager
                .add_identity(bare_identity([0xAA; 32]), 0, wallet_id, &p)
                .unwrap();
            let outgoing = ContactRequest::new(owner, contact, 0, 0, 0, vec![0u8; 96], 100, 0);
            let incoming =
                ContactRequest::new(contact, owner, 0, 0, 7, fresh_cipher.clone(), 100, 0);
            info.identity_manager
                .managed_identity_mut(&owner)
                .unwrap()
                .apply_established_contact(EstablishedContact::new(contact, outgoing, incoming));
        }

        let marker = |iw: &IdentityWallet<crate::broadcaster::SpvBroadcaster>| {
            let iw = iw.clone();
            async move {
                let wm = iw.core.wallet_manager.read().await;
                wm.get_wallet_info(&wallet_id)
                    .and_then(|info| info.identity_manager.managed_identity(&owner))
                    .and_then(|m| m.dashpay().established_contacts().get(&contact).cloned())
                    .unwrap()
                    .external_account_reference
            }
        };

        iw.dashpay()
            .note_external_account_registered(&owner, &contact, &stale_cipher)
            .await;
        assert_eq!(marker(iw).await, None);

        iw.dashpay()
            .note_external_account_registered(&owner, &contact, &fresh_cipher)
            .await;
        assert_eq!(marker(iw).await, Some(7));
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
        assert!(!polled);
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
        assert_eq!(result, None);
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
            receiving: true,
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
            let mut wm = iw.core.wallet_manager.write().await;
            wm.get_wallet_info_mut(&iw.core.wallet_id)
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
    use super::*;
    use crate::test_support::signing::KeyFilter;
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
        .unwrap();
        let contact_request = contract.document_type_for_name("contactRequest").unwrap();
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
            Some(2)
        );
        assert_eq!(
            pick(&identity(vec![bound_to(1, "contactRequest")])),
            Some(1)
        );
    }
}
