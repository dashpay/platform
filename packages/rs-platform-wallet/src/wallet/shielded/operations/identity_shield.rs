//! The shielded side of a shield from an identity
//! ([`crate::PlatformWallet::shielded_shield_from_identity`]): what is checked before it is
//! signed, and its bundle. Sending it and settling its outcome belong to the wallet's pending
//! operations.

use super::*;

/// Refuse a shield from `identity_id` while a retry guard an older build saved for one is not
/// settled. This build saves no such guard: its shields are pending operations of the wallet.
pub(in crate::wallet) async fn refuse_over_an_older_builds_identity_shield<S: ShieldedStore>(
    store: &RwLock<S>,
    wallet_id: WalletId,
    identity_id: &Identifier,
) -> WalletResult<()> {
    let identity_id = identity_id.to_buffer();
    let unresolved = has_unresolved_identity_shield(&*store.read().await, wallet_id, identity_id)
        .map_err(|e| {
        PlatformWalletError::ShieldedStoreError(format!(
            "could not inspect unresolved identity debits: {e}"
        ))
        .before_dispatch()
    })?;
    if unresolved {
        return Err(PlatformWalletError::ShieldedIdentityDebitPending { identity_id });
    }
    Ok(())
}

/// Platform's proved balance of `identity_id`, refused when it does not cover `amount` and the
/// least fee a shield from an identity is charged, or when the network takes no such shield yet.
pub(in crate::wallet) async fn identity_credits_covering_shield(
    sdk: &dash_sdk::Sdk,
    identity_id: Identifier,
    amount: Credits,
) -> WalletResult<Credits> {
    sdk.ensure_protocol_requirement(shield_from_identity_requirement())
        .await?;
    let fee = compute_shielded_identity_balance_write_fee(SPEND_MIN_ACTIONS, sdk.version())
        .map_err(|e| {
            PlatformWalletError::ShieldedBuildError(format!("compute identity shield fee: {e}"))
        })?;
    let available = IdentityBalance::fetch(sdk, identity_id)
        .await?
        .ok_or(PlatformWalletError::IdentityBalanceUnavailable(identity_id))?;
    ensure_identity_credits(identity_id, amount.saturating_add(fee), available)?;
    Ok(available)
}

/// Refuse a signed shield of `amount` whose fee `available` does not cover. Only the signed
/// transition fixes the lengths of its key, nonce and proof, and with them the archive fee.
pub(in crate::wallet) fn ensure_credits_cover_signed_shield(
    identity_id: Identifier,
    amount: Credits,
    available: Credits,
    signed_len: usize,
    version: &PlatformVersion,
) -> WalletResult<()> {
    let fee = compute_shielded_identity_balance_write_fee(SPEND_MIN_ACTIONS, version)
        .and_then(|flat| with_archive(flat, signed_len, version))
        .map_err(map_shield_from_identity_build_error)?;
    ensure_identity_credits(identity_id, amount.saturating_add(fee), available)
}

fn ensure_identity_credits(
    identity_id: Identifier,
    required: Credits,
    available: Credits,
) -> WalletResult<()> {
    if available < required {
        return Err(PlatformWalletError::InsufficientIdentityCredits {
            identity_id,
            required,
            available,
        }
        .before_dispatch());
    }
    Ok(())
}

impl ShieldOutput {
    /// Prove the bundle of a shield from `identity` and have `signer` sign its transition over
    /// `nonce`.
    pub(in crate::wallet) async fn build_from_identity<
        Sig: Signer<IdentityPublicKey>,
        P: OrchardProver,
    >(
        &self,
        identity: &Identity,
        nonce: IdentityNonce,
        signer: &Sig,
        prover: &P,
        version: &PlatformVersion,
    ) -> WalletResult<StateTransition> {
        info!(
            account = self.id.account_index,
            credits = self.amount,
            identity = %identity.id(),
            external = self.recipient.counterparty.is_some(),
            "ShieldFromIdentity: building proof"
        );
        build_shield_from_identity_transition(
            identity,
            &self.recipient.address,
            self.amount,
            nonce,
            signer,
            None,
            0, // user_fee_increase
            prover,
            self.memo,
            Some(self.keys.outgoing_viewing_key.clone()),
            version,
        )
        .await
        .map_err(map_shield_from_identity_build_error)
    }
}

#[cfg(test)]
mod tests;
