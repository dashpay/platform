//! Concrete helper over the SDK's DashPay write/broadcast surface.

use super::signing_key::SignerRef;
use super::IdentityWallet;
use crate::broadcaster::TransactionBroadcaster;

use dpp::data_contract::document_type::DocumentType;
use dpp::document::Document;
use dpp::fee::Credits;
use dpp::identity::signer::Signer;
use dpp::identity::{Identity, IdentityPublicKey};

use dash_sdk::dapi_grpc::platform::v0::ResponseMetadata;
use dash_sdk::platform::dashpay::{
    ContactRequestInput, EcdhProvider, PreparedContactRequest, RecipientIdentity,
    SendContactRequestInput, SignedContactRequest,
};

use crate::error::PlatformWalletError;

/// Pre-derived inputs for a single contact-request broadcast.
pub(crate) struct SendContactRequestParams<'a> {
    /// The DashPay contract snapshot `signing_public_key` was chosen by;
    /// the document is built and submitted as its `contactRequest` type,
    /// carrying the shielded address the request was prepared with.
    pub prepared: PreparedContactRequest,
    /// Sender (owner) identity — already loaded from local state.
    pub sender_identity: Identity,
    /// Recipient identity — already fetched from Platform.
    pub recipient_identity: Identity,
    /// Sender encryption-key id used for ECDH.
    pub sender_key_index: u32,
    /// Recipient decryption-key id used for ECDH.
    pub recipient_key_index: u32,
    /// DashPay account reference (currently `0`).
    pub account_reference: u32,
    /// Optional unencrypted account label (SDK encrypts it).
    pub account_label: Option<String>,
    /// Optional unencrypted auto-accept proof.
    pub auto_accept_proof: Option<Vec<u8>>,
    /// ECDH shared secret, already derived by the caller against the
    /// recipient's encryption key (client-side ECDH). The SDK encrypts
    /// the shared xpub with this directly; no private key crosses into
    /// the helper. Held in [`zeroize::Zeroizing`] so it is scrubbed on
    /// drop — it is only dereferenced when handed to the SDK's `ClientSide` closure.
    pub shared_secret: zeroize::Zeroizing<[u8; 32]>,
    /// The recipient encryption public key the `shared_secret` was
    /// derived against. The helper's `ClientSide` closure asserts the SDK
    /// asks for ECDH against this exact key before handing back the
    /// secret — the client-side equivalent of the old SdkSide key-id
    /// guard, so a recipient-key mismatch fails loudly instead of
    /// silently encrypting with the wrong secret.
    pub expected_recipient_pubkey: secp256k1::PublicKey,
    /// DashPay receiving-account xpub to share with the recipient, in the
    /// **69-byte DIP-15 compact form** (`parentFingerprint ‖ chainCode ‖
    /// pubKey`) — NOT `ExtendedPubKey::encode()`.
    pub xpub_bytes: Vec<u8>,
    /// HIGH/CRITICAL authentication key the transition is signed with.
    pub signing_public_key: IdentityPublicKey,
    /// Borrowed host signer for the document state transition.
    pub signer: &'a (dyn Signer<IdentityPublicKey> + Send + Sync),
}

/// Pre-built inputs for a single DashPay document put.
pub(crate) struct PutDocumentParams<'a> {
    /// Fully-built document to broadcast.
    pub document: Document,
    /// Owned document type for the target document.
    pub document_type: DocumentType,
    /// HIGH/CRITICAL authentication key the transition is signed with.
    pub signing_public_key: IdentityPublicKey,
    /// Borrowed host signer for the document state transition.
    pub signer: &'a (dyn Signer<IdentityPublicKey> + Send + Sync),
}

impl<B: TransactionBroadcaster + ?Sized> IdentityWallet<B> {
    pub(super) async fn sign_contact_request(
        &self,
        params: SendContactRequestParams<'_>,
    ) -> Result<SignedContactRequest, PlatformWalletError> {
        let SendContactRequestParams {
            prepared,
            sender_identity,
            recipient_identity,
            sender_key_index,
            recipient_key_index,
            account_reference,
            account_label,
            auto_accept_proof,
            shared_secret,
            expected_recipient_pubkey,
            xpub_bytes,
            signing_public_key,
            signer,
        } = params;

        let contact_request_input = ContactRequestInput {
            sender_identity,
            recipient: RecipientIdentity::Identity(recipient_identity),
            sender_key_index,
            recipient_key_index,
            account_reference,
            account_label,
            auto_accept_proof,
            shielded_address: None,
        };

        let send_input = SendContactRequestInput {
            contact_request: contact_request_input,
            identity_public_key: signing_public_key,
            signer: SignerRef(signer),
        };

        type UnusedSdkSideEcdh =
            fn(
                &IdentityPublicKey,
                u32,
            ) -> std::future::Ready<Result<secp256k1::SecretKey, dash_sdk::Error>>;
        let ecdh_provider: EcdhProvider<UnusedSdkSideEcdh, _, _, _> = EcdhProvider::ClientSide {
            get_shared_secret: move |peer: &secp256k1::PublicKey| {
                let peer_matches = *peer == expected_recipient_pubkey;
                async move {
                    if !peer_matches {
                        return Err(dash_sdk::Error::Generic(
                            "ECDH recipient-key mismatch: the SDK resolved a recipient \
                             encryption key different from the one the shared secret was \
                             derived against"
                                .to_string(),
                        ));
                    }
                    Ok(*shared_secret)
                }
            },
        };

        let xpub_bytes_clone = xpub_bytes.clone();
        self.core
            .sdk
            .sign_prepared_contact_request(
                prepared,
                send_input,
                ecdh_provider,
                |_account_ref: u32| async move { Ok::<Vec<u8>, dash_sdk::Error>(xpub_bytes_clone) },
            )
            .await
            .map_err(PlatformWalletError::Sdk)
    }

    pub(super) async fn put_document(
        &self,
        params: PutDocumentParams<'_>,
    ) -> Result<(Document, Option<Credits>, ResponseMetadata), PlatformWalletError> {
        use dash_sdk::platform::transition::put_document::PutDocument;

        let PutDocumentParams {
            document,
            document_type,
            signing_public_key,
            signer,
        } = params;

        document
            .put_to_platform_and_wait_for_response_with_owner_balance_and_metadata(
                &self.core.sdk,
                document_type,
                None,
                signing_public_key,
                None,
                &SignerRef(signer),
                None,
            )
            .await
            .map_err(PlatformWalletError::Sdk)
    }
}
