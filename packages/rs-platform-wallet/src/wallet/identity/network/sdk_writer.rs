//! Concrete helper over the SDK's DashPay write/broadcast surface.

use std::fmt;
use std::future::Ready;
use std::sync::Arc;

use dash_sdk::dapi_grpc::platform::v0::ResponseMetadata;
use dash_sdk::platform::dashpay::{
    ContactRequestInput, EcdhProvider, PreparedContactRequest, RecipientIdentity,
    SendContactRequestInput, SignedContactRequest,
};
use dash_sdk::platform::transition::put_document::PutDocument;
use dash_sdk::Sdk;
use dpp::data_contract::document_type::DocumentType;
use dpp::document::Document;
use dpp::fee::Credits;
use dpp::identity::signer::Signer;
use dpp::identity::{Identity, IdentityPublicKey};
use secp256k1::{PublicKey, SecretKey};
use zeroize::Zeroizing;

use crate::error::PlatformWalletError;

use super::tx_pipeline::SignerRef;

/// Pre-derived inputs for a single contact-request broadcast.
pub(crate) struct SendContactRequestParams<'a> {
    pub prepared: PreparedContactRequest,
    pub sender_identity: Identity,
    pub recipient_identity: Identity,
    pub sender_key_index: u32,
    pub recipient_key_index: u32,
    pub account_reference: u32,
    pub account_label: Option<String>,
    pub auto_accept_proof: Option<Vec<u8>>,
    pub shared_secret: Zeroizing<[u8; 32]>,
    pub expected_recipient_pubkey: PublicKey,
    pub xpub_bytes: Vec<u8>,
    pub signing_public_key: IdentityPublicKey,
    pub signer: &'a (dyn Signer<IdentityPublicKey> + Send + Sync),
}

/// Pre-built inputs for a single DashPay document put.
pub(crate) struct PutDocumentParams<'a> {
    pub document: Document,
    pub document_type: DocumentType,
    pub signing_public_key: IdentityPublicKey,
    pub signer: &'a (dyn Signer<IdentityPublicKey> + Send + Sync),
}

/// Concrete DashPay write helper erasing the SDK's generic write bounds behind `Send` futures.
#[derive(Clone)]
pub(crate) struct SdkWriter {
    sdk: Arc<Sdk>,
}

impl fmt::Debug for SdkWriter {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SdkWriter").finish()
    }
}

impl SdkWriter {
    pub(crate) fn new(sdk: Arc<Sdk>) -> Self {
        Self { sdk }
    }

    /// Sign a prepared contact-request document create transition using client-side ECDH.
    pub(crate) async fn sign_contact_request(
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

        let send_input = SendContactRequestInput {
            contact_request: ContactRequestInput {
                sender_identity,
                recipient: RecipientIdentity::Identity(recipient_identity),
                sender_key_index,
                recipient_key_index,
                account_reference,
                account_label,
                auto_accept_proof,
                shielded_address: None,
            },
            identity_public_key: signing_public_key,
            signer: SignerRef(signer),
        };

        type UnusedSdkSideEcdh =
            fn(&IdentityPublicKey, u32) -> Ready<Result<SecretKey, dash_sdk::Error>>;
        let ecdh_provider: EcdhProvider<UnusedSdkSideEcdh, _, _, _> = EcdhProvider::ClientSide {
            get_shared_secret: move |peer: &PublicKey| {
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
        self.sdk
            .sign_prepared_contact_request(
                prepared,
                send_input,
                ecdh_provider,
                |_account_ref: u32| async move { Ok::<Vec<u8>, dash_sdk::Error>(xpub_bytes_clone) },
            )
            .await
            .map_err(PlatformWalletError::Sdk)
    }

    /// Broadcast a pre-built DashPay document and wait for its confirmation proof.
    pub(crate) async fn put_document(
        &self,
        params: PutDocumentParams<'_>,
    ) -> Result<(Document, Option<Credits>, ResponseMetadata), PlatformWalletError> {
        let PutDocumentParams {
            document,
            document_type,
            signing_public_key,
            signer,
        } = params;

        document
            .put_to_platform_and_wait_for_response_with_owner_balance_and_metadata(
                &self.sdk,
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
