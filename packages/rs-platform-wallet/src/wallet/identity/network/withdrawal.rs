//! Withdraw credits from an identity.

use std::future::ready;

use async_trait::async_trait;
use dashcore::Address as DashAddress;
use dpp::address_funds::AddressWitness;
use dpp::consensus::ConsensusError;
use dpp::identity::core_script::CoreScript;
use dpp::identity::Identity;
use dpp::identity::IdentityPublicKey;
use dpp::identity::Purpose;
use dpp::platform_value::BinaryData;
use dpp::prelude::Identifier;
use dpp::state_transition::identity_credit_withdrawal_transition::methods::validate_withdrawal_output_script;
use dpp::ProtocolError;

use dpp::identity::signer::Signer;

use dash_sdk::platform::identity_withdrawals::IdentityWithdrawal;
use dash_sdk::platform::transition::put_settings::PutSettings;
use dash_sdk::platform::transition::withdraw_from_identity::WithdrawFromIdentityWithMetadata;

use crate::error::PlatformWalletError;
use crate::{BlockTime, WithdrawalOutcome};

use super::key_selection::{
    check_signing_key_eligibility, SigningScope, PLATFORM_SIGNING_KEY_TYPES,
};
use super::signing_key::{
    credit_signing_key, wallet_credit_signing_key, SigningAttempts, CREDIT_SIGNING_LEVELS,
};
use super::*;

// Borrowed-signer adapter — see `dpns.rs`/`transfer.rs` for the same
// pattern. Lets a `&S: Signer<IdentityPublicKey>` satisfy APIs that
// take an owned signer by generic bound.
pub(crate) struct SignerRef<'a, S: ?Sized>(pub(crate) &'a S);

impl<'a, S: ?Sized> std::fmt::Debug for SignerRef<'a, S> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("SignerRef")
    }
}

#[async_trait]
impl<'a, K, S> Signer<K> for SignerRef<'a, S>
where
    K: Send + Sync,
    S: Signer<K> + ?Sized + Send + Sync,
{
    async fn sign(&self, key: &K, data: &[u8]) -> Result<BinaryData, ProtocolError> {
        self.0.sign(key, data).await
    }

    async fn sign_create_witness(
        &self,
        key: &K,
        data: &[u8],
    ) -> Result<AddressWitness, ProtocolError> {
        self.0.sign_create_witness(key, data).await
    }

    fn can_sign_with(&self, key: &K) -> bool {
        self.0.can_sign_with(key)
    }
}

// ---------------------------------------------------------------------------
// Withdrawal
// ---------------------------------------------------------------------------

impl IdentityWallet {
    /// Withdraw credits using an externally-supplied signer.
    ///
    /// Signing is routed through the supplied `&S: Signer<IdentityPublicKey>`.
    /// Required for external-signable wallets (no seed Rust-side) and the
    /// architecturally correct path per `swift-sdk/CLAUDE.md`.
    ///
    /// The identity is still looked up from the in-process
    /// `IdentityManager` so the local balance bookkeeping in
    /// `ManagedIdentity` stays consistent.
    pub async fn withdraw_credits_with_external_signer<S>(
        &self,
        identity_id: &Identifier,
        amount: u64,
        to_address: &DashAddress,
        signer: &S,
        settings: Option<PutSettings>,
    ) -> Result<(), PlatformWalletError>
    where
        S: Signer<IdentityPublicKey> + Send + Sync,
    {
        let identity = {
            let wm = self.wallet_manager.read().await;
            let info = wm.get_wallet_info(&self.wallet_id).ok_or_else(|| {
                crate::error::PlatformWalletError::WalletNotFound(
                    "Wallet info not found in wallet manager".to_string(),
                )
            })?;
            let manager = &info.identity_manager;
            manager
                .identity(identity_id)
                .map(|m| m.identity.clone())
                .ok_or(PlatformWalletError::IdentityNotFound(*identity_id))?
        };

        // A key the signer reports unavailable when asked to sign is passed over and the
        // next eligible key signs: nothing was sent with the first.
        let signer = &SigningAttempts::new(signer);
        let identity = &identity;
        let (new_balance, metadata) = signer
            .sign_with_a_usable_key(
                || {
                    // Platform refuses an OWNER key for a withdrawal to a chosen address.
                    ready(
                        wallet_credit_signing_key(identity, signer, "a credit withdrawal").cloned(),
                    )
                },
                |signing_key| async move {
                    identity
                        .withdraw_with_metadata(
                            &self.sdk,
                            Some(to_address.clone()),
                            amount,
                            None, // core_fee_per_byte
                            Some(&signing_key),
                            SignerRef(signer),
                            settings,
                        )
                        .await
                        .map_err(|e| {
                            // A balance refusal stays typed (FFI code 39) so the host can
                            // word it; a structured key-unavailable signer failure is
                            // preserved so the FFI boundary can still restore code 31;
                            // only other failures get stringified into
                            // `InvalidIdentityData`.
                            crate::error::promote_identity_insufficient_balance_or(e, |e| {
                                PlatformWalletError::InvalidIdentityData(format!(
                                    "Failed to withdraw credits: {}",
                                    e
                                ))
                            })
                        })
                },
            )
            .await?;

        {
            let mut wm = self.wallet_manager.write().await;
            let info_guard = wm.get_wallet_info_mut(&self.wallet_id).ok_or_else(|| {
                crate::error::PlatformWalletError::WalletNotFound(
                    "Wallet info not found in wallet manager".to_string(),
                )
            })?;
            if let Some(managed) = info_guard.identity_manager.identity_mut(identity_id) {
                managed.persist_confirmed_balance(
                    new_balance,
                    BlockTime::from(metadata),
                    &self.persister,
                );
            }
        }

        Ok(())
    }

    /// Every withdrawal of `identity_id` to Core, each listed once, most recently updated
    /// first, read with proofs as the withdrawals system contract stood at one block height:
    /// each one's amount, destination, status, and the asset unlock transaction that carries
    /// it once Platform pooled it. A read whose pages keep coming back at different heights
    /// fails after a few walks and can be tried again; see
    /// [`Sdk::fetch_all_identity_withdrawals`](dash_sdk::Sdk::fetch_all_identity_withdrawals).
    ///
    /// Any identity can be asked for, not only the wallet's. Withdrawals from Platform
    /// addresses and from the shielded pool are not found: the withdrawals contract stores
    /// them under its own owner, not under anything the wallet keeps.
    pub async fn identity_withdrawals(
        &self,
        identity_id: &Identifier,
    ) -> Result<Vec<IdentityWithdrawal>, PlatformWalletError> {
        Ok(self
            .sdk
            .fetch_all_identity_withdrawals(*identity_id)
            .await?)
    }

    /// Withdraw credits using an externally-provided identity and signer.
    ///
    /// Unlike [`Self::withdraw_credits_with_external_signer`], this method does
    /// **not** look up the identity in the internal `IdentityManager`. Instead,
    /// the caller supplies the `Identity` object and a `Signer` implementation
    /// directly. This is useful when the caller manages identities outside of
    /// the platform-wallet `IdentityManager` (e.g. evo-tool's
    /// `QualifiedIdentity`).
    ///
    /// Returns the remaining credit balance after the withdrawal, with the
    /// block that proved it.
    // TODO: test that `proved_at` is the wait response's metadata. The rs-sdk
    // mock cannot be given a WaitForStateTransitionResult proof expectation
    // from outside rs-sdk, and without one it verifies a real proof.
    #[allow(clippy::too_many_arguments)]
    pub async fn withdraw_credits_with_signer<S: Signer<IdentityPublicKey> + Send>(
        &self,
        identity: &Identity,
        to_address: Option<DashAddress>,
        amount: u64,
        signing_withdrawal_key_to_use: Option<&IdentityPublicKey>,
        signer: S,
        settings: Option<PutSettings>,
    ) -> Result<WithdrawalOutcome, dash_sdk::Error> {
        check_withdrawal_destination(to_address.as_ref(), signing_withdrawal_key_to_use)?;

        // Automatic selection considers OWNER only for the identity's payout address.
        let allow_owner = signing_withdrawal_key_to_use.is_some() || to_address.is_none();
        // A key the wallet chose itself and the signer reports unavailable when asked to
        // sign is passed over, and the next eligible key signs: nothing was sent with the
        // first. A key the caller named is never replaced.
        let signer = &SigningAttempts::new(&signer);
        let to_address = &to_address;
        let (remaining_credits, metadata) = signer
            .sign_with_a_usable_key(
                || {
                    ready(
                        credit_signing_key(
                            identity,
                            signing_withdrawal_key_to_use,
                            signer,
                            allow_owner,
                        )
                        .cloned(),
                    )
                },
                |signing_key| async move {
                    identity
                        .withdraw_with_metadata(
                            &self.sdk,
                            to_address.clone(),
                            amount,
                            Some(1), // core_fee_per_byte
                            Some(&signing_key),
                            SignerRef(signer),
                            settings,
                        )
                        .await
                },
            )
            .await?;
        Ok(WithdrawalOutcome::proved(remaining_credits, metadata))
    }
}

/// Refuse an explicit OWNER key with a destination before expiry or signer availability.
pub(crate) fn check_withdrawal_destination(
    to_address: Option<&DashAddress>,
    signing_key: Option<&IdentityPublicKey>,
) -> Result<(), dash_sdk::Error> {
    if let Some((address, key)) = to_address.zip(signing_key) {
        check_signing_key_eligibility(
            key,
            &[Purpose::TRANSFER, Purpose::OWNER],
            &CREDIT_SIGNING_LEVELS,
            &PLATFORM_SIGNING_KEY_TYPES,
            SigningScope::NonBatch,
        )?;
        // Drive rejects the output script before expiry and signer availability.
        let output_script = CoreScript::new(address.script_pubkey());
        validate_withdrawal_output_script(key, Some(&output_script))
            .map_err(ConsensusError::from)?;
    }
    Ok(())
}
