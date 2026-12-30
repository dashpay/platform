use super::broadcast::{BroadcastStateTransition, TypedWaitResult};
use super::put_settings::PutSettings;
use super::validation::PLACEHOLDER_ASSET_LOCK_KEY;
use super::waitable::Waitable;
use crate::{Error, Sdk};
#[cfg(feature = "core_key_wallet")]
use dapi_grpc::platform::v0::ResponseMetadata;
use dpp::dashcore::PrivateKey;
use dpp::identity::{Identity, PartialIdentity};
use dpp::prelude::{AssetLockProof, UserFeeIncrease};
use dpp::state_transition::identity_topup_transition::methods::IdentityTopUpTransitionMethodsV0;
use dpp::state_transition::identity_topup_transition::IdentityTopUpTransition;
use std::future::ready;

#[async_trait::async_trait]
pub trait TopUpIdentity: Waitable {
    /// Tops up an existing identity using an asset lock proof whose
    /// private key is held in-process.
    ///
    /// Prefer [`Self::top_up_identity_with_signer`] when the asset-lock
    /// private key lives outside Rust (Swift / hardware wallet / HSM):
    /// the `_with_signer` variant routes asset-lock signing through an
    /// external [`key_wallet::signer::Signer`] so the private key never
    /// crosses the FFI boundary as raw bytes.
    async fn top_up_identity_with_private_key(
        &self,
        sdk: &Sdk,
        asset_lock_proof: AssetLockProof,
        asset_lock_proof_private_key: &PrivateKey,
        settings: Option<PutSettings>,
    ) -> Result<u64, Error>;

    /// Tops up an existing identity using an asset-lock signer.
    ///
    /// Signer-driven counterpart to
    /// [`Self::top_up_identity_with_private_key`]. `asset_lock_signer`
    /// produces the outer state-transition ECDSA signature for the key
    /// at `asset_lock_proof_path` — atomically deriving, signing, and
    /// zeroising inside the signer's trust boundary.
    #[cfg(feature = "core_key_wallet")]
    async fn top_up_identity_with_signer<AS>(
        &self,
        sdk: &Sdk,
        asset_lock_proof: AssetLockProof,
        asset_lock_proof_path: &dpp::key_wallet::bip32::DerivationPath,
        asset_lock_signer: &AS,
        settings: Option<PutSettings>,
    ) -> Result<u64, Error>
    where
        AS: dpp::key_wallet::signer::Signer + Send + Sync;
}

/// Balance operations that also expose the committed proof metadata.
#[async_trait::async_trait]
pub trait TopUpIdentityWithMetadata: Waitable {
    /// Returns the confirmed balance result and its proof metadata.
    #[cfg(feature = "core_key_wallet")]
    async fn top_up_identity_with_signer_with_metadata<AS>(
        &self,
        sdk: &Sdk,
        asset_lock_proof: AssetLockProof,
        asset_lock_proof_path: &dpp::key_wallet::bip32::DerivationPath,
        asset_lock_signer: &AS,
        settings: Option<PutSettings>,
    ) -> Result<(u64, ResponseMetadata), Error>
    where
        AS: dpp::key_wallet::signer::Signer + Send + Sync;
}

#[async_trait::async_trait]
impl TopUpIdentity for Identity {
    async fn top_up_identity_with_private_key(
        &self,
        sdk: &Sdk,
        asset_lock_proof: AssetLockProof,
        asset_lock_proof_private_key: &PrivateKey,
        settings: Option<PutSettings>,
    ) -> Result<u64, Error> {
        self.top_up_identity_with_private_key_with_wait_result(
            sdk,
            asset_lock_proof,
            asset_lock_proof_private_key,
            settings,
        )
        .await
        .map(|waited| waited.value)
    }

    #[cfg(feature = "core_key_wallet")]
    async fn top_up_identity_with_signer<AS>(
        &self,
        sdk: &Sdk,
        asset_lock_proof: AssetLockProof,
        asset_lock_proof_path: &dpp::key_wallet::bip32::DerivationPath,
        asset_lock_signer: &AS,
        settings: Option<PutSettings>,
    ) -> Result<u64, Error>
    where
        AS: dpp::key_wallet::signer::Signer + Send + Sync,
    {
        self.top_up_identity_with_signer_with_wait_result(
            sdk,
            asset_lock_proof,
            asset_lock_proof_path,
            asset_lock_signer,
            settings,
        )
        .await
        .map(|waited| waited.value)
    }
}

#[async_trait::async_trait]
impl TopUpIdentityWithMetadata for Identity {
    #[cfg(feature = "core_key_wallet")]
    async fn top_up_identity_with_signer_with_metadata<AS>(
        &self,
        sdk: &Sdk,
        asset_lock_proof: AssetLockProof,
        asset_lock_proof_path: &dpp::key_wallet::bip32::DerivationPath,
        asset_lock_signer: &AS,
        settings: Option<PutSettings>,
    ) -> Result<(u64, ResponseMetadata), Error>
    where
        AS: dpp::key_wallet::signer::Signer + Send + Sync,
    {
        self.top_up_identity_with_signer_with_wait_result(
            sdk,
            asset_lock_proof,
            asset_lock_proof_path,
            asset_lock_signer,
            settings,
        )
        .await
        .map(|waited| (waited.value, waited.metadata))
    }
}

/// The [`TopUpIdentity`] writes that return the identity's balance with what their wait
/// established. [`TopUpIdentityWithMetadata::top_up_identity_with_signer_with_metadata`]
/// shares the twin of [`TopUpIdentity::top_up_identity_with_signer`].
#[async_trait::async_trait]
pub trait TopUpIdentityWithWaitResult: TopUpIdentity {
    /// [`TopUpIdentity::top_up_identity_with_private_key`] that returns the identity's balance
    /// after the top-up with the guarantee, the metadata, the receipt and the state before the
    /// transition's block.
    async fn top_up_identity_with_private_key_with_wait_result(
        &self,
        sdk: &Sdk,
        asset_lock_proof: AssetLockProof,
        asset_lock_proof_private_key: &PrivateKey,
        settings: Option<PutSettings>,
    ) -> Result<TypedWaitResult<u64>, Error>;

    /// [`TopUpIdentity::top_up_identity_with_signer`] that returns the identity's balance after
    /// the top-up with what the wait established.
    #[cfg(feature = "core_key_wallet")]
    async fn top_up_identity_with_signer_with_wait_result<AS>(
        &self,
        sdk: &Sdk,
        asset_lock_proof: AssetLockProof,
        asset_lock_proof_path: &dpp::key_wallet::bip32::DerivationPath,
        asset_lock_signer: &AS,
        settings: Option<PutSettings>,
    ) -> Result<TypedWaitResult<u64>, Error>
    where
        AS: dpp::key_wallet::signer::Signer + Send + Sync;
}

#[async_trait::async_trait]
impl TopUpIdentityWithWaitResult for Identity {
    async fn top_up_identity_with_private_key_with_wait_result(
        &self,
        sdk: &Sdk,
        asset_lock_proof: AssetLockProof,
        asset_lock_proof_private_key: &PrivateKey,
        settings: Option<PutSettings>,
    ) -> Result<TypedWaitResult<u64>, Error> {
        let user_fee_increase = settings
            .and_then(|s| s.user_fee_increase)
            .unwrap_or_default();
        check_top_up(self, sdk, &asset_lock_proof, user_fee_increase, settings).await?;
        let state_transition = IdentityTopUpTransition::try_from_identity_with_private_key(
            self,
            asset_lock_proof,
            &asset_lock_proof_private_key.inner.to_bytes()[..],
            user_fee_increase,
            sdk.version(),
            None,
        )?;
        sdk.ensure_valid_state_transition(&state_transition, settings)
            .await?;
        state_transition
            .broadcast_and_wait_for_affected_state_with_wait_result(sdk, settings)
            .await?
            .try_map(identity_balance)
    }

    #[cfg(feature = "core_key_wallet")]
    async fn top_up_identity_with_signer_with_wait_result<AS>(
        &self,
        sdk: &Sdk,
        asset_lock_proof: AssetLockProof,
        asset_lock_proof_path: &dpp::key_wallet::bip32::DerivationPath,
        asset_lock_signer: &AS,
        settings: Option<PutSettings>,
    ) -> Result<TypedWaitResult<u64>, Error>
    where
        AS: dpp::key_wallet::signer::Signer + Send + Sync,
    {
        let user_fee_increase = settings
            .and_then(|s| s.user_fee_increase)
            .unwrap_or_default();
        check_top_up(self, sdk, &asset_lock_proof, user_fee_increase, settings).await?;
        let state_transition = IdentityTopUpTransition::try_from_identity_with_signer(
            self,
            asset_lock_proof,
            asset_lock_proof_path,
            asset_lock_signer,
            user_fee_increase,
            sdk.version(),
            None,
        )
        .await?;
        sdk.ensure_valid_state_transition(&state_transition, settings)
            .await?;
        state_transition
            .broadcast_and_wait_for_affected_state_with_wait_result(sdk, settings)
            .await?
            .try_map(identity_balance)
    }
}

async fn check_top_up(
    identity: &Identity,
    sdk: &Sdk,
    proof: &AssetLockProof,
    user_fee_increase: UserFeeIncrease,
    settings: Option<PutSettings>,
) -> Result<(), Error> {
    sdk.ensure_valid_before_signing(
        settings,
        |version| {
            ready(
                IdentityTopUpTransition::try_from_identity_with_private_key(
                    identity,
                    proof.clone(),
                    &PLACEHOLDER_ASSET_LOCK_KEY,
                    user_fee_increase,
                    version,
                    None,
                )
                .map_err(Error::from),
            )
        },
        sdk.version(),
    )
    .await
}

/// The balance of the topped-up identity its proof shows.
fn identity_balance(identity: PartialIdentity) -> Result<u64, Error> {
    identity
        .balance
        .ok_or(Error::Generic("expected an identity balance".to_string()))
}
