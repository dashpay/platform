//! Transfer credits between identities.

use std::future::ready;

use dpp::identity::signer::Signer;
use dpp::identity::Identity;
use dpp::identity::IdentityPublicKey;
use dpp::prelude::Identifier;
use dpp::state_transition::identity_credit_transfer_transition::methods::IdentityCreditTransferTransitionMethodsV0;
use dpp::state_transition::identity_credit_transfer_transition::v0::IdentityCreditTransferTransitionV0;
use dpp::state_transition::identity_credit_transfer_transition::IdentityCreditTransferTransition;

use dash_sdk::platform::transition::put_settings::PutSettings;
use dash_sdk::platform::transition::transfer::TransferToIdentity;

use crate::outbox::kind::IdentityCreditTransfer;
use crate::WalletResult;

use super::credit_spend::{CreditSpend, SignedCreditSpend};
use super::signing_key::{credit_signing_key, SignerRef, SigningAttempts};
use super::*;

impl IdentityWallet {
    /// Build and sign a transfer of `amount` credits of the identity `from_id` to the identity
    /// `to_id`, and record it as a pending operation before the host is asked to sign
    /// ([`Self::sign_credit_spend`]).
    pub(crate) async fn sign_credit_transfer<S>(
        &self,
        from_id: &Identifier,
        to_id: &Identifier,
        amount: u64,
        signer: &S,
        settings: Option<PutSettings>,
    ) -> WalletResult<SignedCreditSpend>
    where
        S: Signer<IdentityPublicKey> + Send + Sync,
    {
        let identity = &self.identity_snapshot(from_id).await?;
        let signer = &SigningAttempts::new(signer);
        let user_fee_increase = settings
            .and_then(|settings| settings.user_fee_increase)
            .unwrap_or_default();
        let unsigned = IdentityCreditTransferTransition::V0(IdentityCreditTransferTransitionV0 {
            identity_id: *from_id,
            recipient_id: *to_id,
            amount,
            nonce: 0,
            user_fee_increase,
            signature_public_key_id: 0,
            signature: Default::default(),
        });
        self.sign_credit_spend(
            CreditSpend::Transfer(IdentityCreditTransfer {
                identity_id: *from_id,
                recipient_id: *to_id,
            }),
            identity,
            signer,
            settings,
            &unsigned,
            |signing_key, nonce, version| async move {
                IdentityCreditTransferTransition::try_from_identity(
                    identity,
                    *to_id,
                    amount,
                    user_fee_increase,
                    SignerRef(signer),
                    Some(&signing_key),
                    nonce,
                    version,
                    None,
                )
                .await
            },
        )
        .await
    }

    /// Transfer credits using an externally-provided identity and signer.
    pub async fn transfer_credits_with_signer<S: Signer<IdentityPublicKey> + Send>(
        &self,
        identity: &Identity,
        to_id: Identifier,
        amount: u64,
        signing_transfer_key_to_use: Option<&IdentityPublicKey>,
        signer: S,
        settings: Option<PutSettings>,
    ) -> Result<(u64, u64), dash_sdk::Error> {
        let signer = &SigningAttempts::new(&signer);
        let stopped = &self.core.sdk.stopped_key_types();
        signer
            .sign_with_a_usable_key(
                || {
                    ready(
                        credit_signing_key(
                            identity,
                            signing_transfer_key_to_use,
                            signer,
                            false,
                            stopped,
                        )
                        .cloned(),
                    )
                },
                |signing_key| async move {
                    identity
                        .transfer_credits(
                            &self.core.sdk,
                            to_id,
                            amount,
                            Some(&signing_key),
                            SignerRef(signer),
                            settings,
                        )
                        .await
                },
            )
            .await
    }
}
