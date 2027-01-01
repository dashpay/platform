//! Registering a new identity with its keys checked first, at the protocol version the network
//! proves, before anything is built, signed or sent.
//!
//! A registration whose keys Platform refuses costs the payer: an asset-lock-funded one is
//! charged to the lock, an address-funded one to its input addresses. From protocol version 16
//! Platform refuses most new classical keys (an ECDSA_SECP256K1 key is still taken), and before
//! it the key types that start at 16.
//! [`CheckedIdentityCreate::check_now`](crate::platform::transition::checked_identity_create::CheckedIdentityCreate::check_now)
//! refuses such keys first, and its puts are the only way to reach
//! [`PutIdentity`](crate::platform::transition::put_identity::PutIdentity) through it, so a
//! caller cannot send keys it did not check.
//!
//! The check runs once, when the handle is made, not on each put: a caller that resubmits (a
//! raised fee, a chain-lock proof after an instant-lock one) checks once and puts as often as it
//! needs.

use std::collections::BTreeMap;

use dpp::address_funds::PlatformAddress;
use dpp::dashcore::PrivateKey;
use dpp::fee::Credits;
use dpp::identity::accessors::IdentityGettersV0;
use dpp::identity::signer::Signer;
use dpp::identity::IdentityPublicKey;
#[cfg(feature = "core_key_wallet")]
use dpp::key_wallet::bip32::DerivationPath;
#[cfg(feature = "core_key_wallet")]
use dpp::key_wallet::signer::Signer as AssetLockSigner;
use dpp::prelude::{AddressNonce, AssetLockProof, Identity};
use dpp::state_transition::StateTransition;
use drive_proof_verifier::types::AddressInfos;

use super::broadcast::TypedWaitResult;
use super::put_identity::{PutIdentity, PutIdentityWithWaitResult};
use super::put_settings::PutSettings;
use crate::platform::identity_keys::{check_identity_create_keys_now, IdentityCreateKeysError};
use crate::{Error, Sdk};

/// A new identity whose keys passed the identity create key check
/// ([`check_identity_create_keys_now`]) at the protocol version the network proved for it, ready
/// to be registered with either funding method: an asset lock (its private key held here, or
/// by an external signer) or Platform addresses.
///
/// Made by [`Self::check_now`]. Every refusal of that call, an [`IdentityCreateKeysError`], is
/// made before anything is built, signed or sent: the asset lock or the input addresses are
/// untouched and nothing was paid, so a caller classes it as not sent. A version that could not
/// be proved ([`IdentityCreateKeysError::NetworkVersion`]) is not sent either, and can pass.
///
/// The puts are [`PutIdentity`]'s, with its results and errors: an error from a put is classed
/// as that put classes it, and [`Error::is_state_transition_result_unconfirmed`] tells a
/// submission that may have executed.
///
/// A caller that waits long between the check and a put, as for an asset lock's proof, checks
/// again with a new [`Self::check_now`] right before it: the network may have upgraded
/// meanwhile.
#[derive(Debug, Clone, Copy)]
pub struct CheckedIdentityCreate<'a> {
    sdk: &'a Sdk,
    identity: &'a Identity,
}

impl<'a> CheckedIdentityCreate<'a> {
    /// Checks `identity`'s keys with [`check_identity_create_keys_now`], at the protocol
    /// version the network runs as of this call (one proved query), and returns the identity
    /// ready to be registered through `sdk`.
    ///
    /// Refused, with nothing built, signed or sent, when Platform at that version would refuse
    /// the keys, when this build does not know that version, or when the version cannot be
    /// proved. A mock SDK with no verified version (`Sdk::mock_verified_protocol_version`) is
    /// refused the last way.
    pub async fn check_now(
        sdk: &'a Sdk,
        identity: &'a Identity,
    ) -> Result<Self, IdentityCreateKeysError> {
        check_identity_create_keys_now(sdk, identity.public_keys().values()).await?;
        Ok(Self { sdk, identity })
    }

    /// The identity whose keys were checked.
    pub fn identity(&self) -> &'a Identity {
        self.identity
    }

    /// [`PutIdentity::put_to_platform_with_private_key`]: registers the identity with an asset
    /// lock whose private key is held in this process, without waiting for the result.
    pub async fn put_to_platform_with_private_key<IS: Signer<IdentityPublicKey>>(
        &self,
        asset_lock_proof: AssetLockProof,
        asset_lock_proof_private_key: &PrivateKey,
        signer: &IS,
        settings: Option<PutSettings>,
    ) -> Result<StateTransition, Error> {
        self.identity
            .put_to_platform_with_private_key(
                self.sdk,
                asset_lock_proof,
                asset_lock_proof_private_key,
                signer,
                settings,
            )
            .await
    }

    /// [`PutIdentity::put_to_platform_and_wait_for_response_with_private_key`]: registers the
    /// identity with an asset lock whose private key is held in this process, and waits for
    /// the proved identity.
    pub async fn put_to_platform_and_wait_for_response_with_private_key<
        IS: Signer<IdentityPublicKey>,
    >(
        &self,
        asset_lock_proof: AssetLockProof,
        asset_lock_proof_private_key: &PrivateKey,
        signer: &IS,
        settings: Option<PutSettings>,
    ) -> Result<Identity, Error> {
        self.put_to_platform_and_wait_for_response_with_private_key_with_wait_result(
            asset_lock_proof,
            asset_lock_proof_private_key,
            signer,
            settings,
        )
        .await
        .map(|waited| waited.value)
    }

    /// [`PutIdentityWithWaitResult::put_to_platform_and_wait_for_response_with_private_key_with_wait_result`]:
    /// [`Self::put_to_platform_and_wait_for_response_with_private_key`] that returns the proved
    /// identity with what the wait established.
    pub async fn put_to_platform_and_wait_for_response_with_private_key_with_wait_result<
        IS: Signer<IdentityPublicKey>,
    >(
        &self,
        asset_lock_proof: AssetLockProof,
        asset_lock_proof_private_key: &PrivateKey,
        signer: &IS,
        settings: Option<PutSettings>,
    ) -> Result<TypedWaitResult<Identity>, Error> {
        self.identity
            .put_to_platform_and_wait_for_response_with_private_key_with_wait_result(
                self.sdk,
                asset_lock_proof,
                asset_lock_proof_private_key,
                signer,
                settings,
            )
            .await
    }

    /// [`PutIdentity::put_to_platform_with_signer`]: registers the identity with an asset lock
    /// whose private key an external signer holds, without waiting for the result.
    #[cfg(feature = "core_key_wallet")]
    pub async fn put_to_platform_with_signer<IS, AS>(
        &self,
        asset_lock_proof: AssetLockProof,
        asset_lock_proof_path: &DerivationPath,
        asset_lock_signer: &AS,
        identity_signer: &IS,
        settings: Option<PutSettings>,
    ) -> Result<StateTransition, Error>
    where
        IS: Signer<IdentityPublicKey>,
        AS: AssetLockSigner + Send + Sync,
    {
        self.identity
            .put_to_platform_with_signer(
                self.sdk,
                asset_lock_proof,
                asset_lock_proof_path,
                asset_lock_signer,
                identity_signer,
                settings,
            )
            .await
    }

    /// [`PutIdentity::put_to_platform_and_wait_for_response_with_signer`]: registers the
    /// identity with an asset lock whose private key an external signer holds, and waits for
    /// the proved identity.
    #[cfg(feature = "core_key_wallet")]
    pub async fn put_to_platform_and_wait_for_response_with_signer<IS, AS>(
        &self,
        asset_lock_proof: AssetLockProof,
        asset_lock_proof_path: &DerivationPath,
        asset_lock_signer: &AS,
        identity_signer: &IS,
        settings: Option<PutSettings>,
    ) -> Result<Identity, Error>
    where
        IS: Signer<IdentityPublicKey>,
        AS: AssetLockSigner + Send + Sync,
    {
        self.put_to_platform_and_wait_for_response_with_signer_with_wait_result(
            asset_lock_proof,
            asset_lock_proof_path,
            asset_lock_signer,
            identity_signer,
            settings,
        )
        .await
        .map(|waited| waited.value)
    }

    /// [`PutIdentityWithWaitResult::put_to_platform_and_wait_for_response_with_signer_with_wait_result`]:
    /// [`Self::put_to_platform_and_wait_for_response_with_signer`] that returns the proved
    /// identity with what the wait established.
    #[cfg(feature = "core_key_wallet")]
    pub async fn put_to_platform_and_wait_for_response_with_signer_with_wait_result<IS, AS>(
        &self,
        asset_lock_proof: AssetLockProof,
        asset_lock_proof_path: &DerivationPath,
        asset_lock_signer: &AS,
        identity_signer: &IS,
        settings: Option<PutSettings>,
    ) -> Result<TypedWaitResult<Identity>, Error>
    where
        IS: Signer<IdentityPublicKey>,
        AS: AssetLockSigner + Send + Sync,
    {
        self.identity
            .put_to_platform_and_wait_for_response_with_signer_with_wait_result(
                self.sdk,
                asset_lock_proof,
                asset_lock_proof_path,
                asset_lock_signer,
                identity_signer,
                settings,
            )
            .await
    }

    /// [`PutIdentity::put_with_address_funding`]: registers the identity funded by Platform
    /// addresses, at the nonces given, and waits for the proved identity and addresses.
    pub async fn put_with_address_funding<IS, AS>(
        &self,
        inputs_with_nonce: BTreeMap<PlatformAddress, (AddressNonce, Credits)>,
        output: Option<(PlatformAddress, Credits)>,
        identity_signer: &IS,
        input_address_signer: &AS,
        settings: Option<PutSettings>,
    ) -> Result<(Identity, AddressInfos, u64), Error>
    where
        IS: Signer<IdentityPublicKey>,
        AS: Signer<PlatformAddress> + Send + Sync,
    {
        self.put_with_address_funding_with_wait_result(
            inputs_with_nonce,
            output,
            identity_signer,
            input_address_signer,
            settings,
        )
        .await
        .map(|waited| (waited.value.0, waited.value.1, waited.metadata.height))
    }

    /// [`PutIdentityWithWaitResult::put_with_address_funding_with_wait_result`]:
    /// [`Self::put_with_address_funding`] that returns the proved identity and addresses with what the wait
    /// established. The height [`Self::put_with_address_funding`] returns is `metadata.height`.
    pub async fn put_with_address_funding_with_wait_result<IS, AS>(
        &self,
        inputs_with_nonce: BTreeMap<PlatformAddress, (AddressNonce, Credits)>,
        output: Option<(PlatformAddress, Credits)>,
        identity_signer: &IS,
        input_address_signer: &AS,
        settings: Option<PutSettings>,
    ) -> Result<TypedWaitResult<(Identity, AddressInfos)>, Error>
    where
        IS: Signer<IdentityPublicKey>,
        AS: Signer<PlatformAddress> + Send + Sync,
    {
        self.identity
            .put_with_address_funding_with_wait_result(
                self.sdk,
                inputs_with_nonce,
                output,
                identity_signer,
                input_address_signer,
                settings,
            )
            .await
    }

    /// [`PutIdentity::put_with_address_funding_fetching_nonces`]: registers the identity funded
    /// by Platform addresses, at the next nonce of each, which it fetches, and waits for the
    /// proved identity and addresses.
    pub async fn put_with_address_funding_fetching_nonces<IS, AS>(
        &self,
        inputs: BTreeMap<PlatformAddress, Credits>,
        output: Option<(PlatformAddress, Credits)>,
        identity_signer: &IS,
        input_address_signer: &AS,
        settings: Option<PutSettings>,
    ) -> Result<(Identity, AddressInfos, u64), Error>
    where
        IS: Signer<IdentityPublicKey>,
        AS: Signer<PlatformAddress> + Send + Sync,
    {
        self.put_with_address_funding_fetching_nonces_with_wait_result(
            inputs,
            output,
            identity_signer,
            input_address_signer,
            settings,
        )
        .await
        .map(|waited| (waited.value.0, waited.value.1, waited.metadata.height))
    }

    /// [`PutIdentityWithWaitResult::put_with_address_funding_fetching_nonces_with_wait_result`]:
    /// [`Self::put_with_address_funding_fetching_nonces`] that returns the proved identity and addresses with what the wait
    /// established. The height [`Self::put_with_address_funding_fetching_nonces`] returns is `metadata.height`.
    pub async fn put_with_address_funding_fetching_nonces_with_wait_result<IS, AS>(
        &self,
        inputs: BTreeMap<PlatformAddress, Credits>,
        output: Option<(PlatformAddress, Credits)>,
        identity_signer: &IS,
        input_address_signer: &AS,
        settings: Option<PutSettings>,
    ) -> Result<TypedWaitResult<(Identity, AddressInfos)>, Error>
    where
        IS: Signer<IdentityPublicKey>,
        AS: Signer<PlatformAddress> + Send + Sync,
    {
        self.identity
            .put_with_address_funding_fetching_nonces_with_wait_result(
                self.sdk,
                inputs,
                output,
                identity_signer,
                input_address_signer,
                settings,
            )
            .await
    }
}

#[cfg(all(test, feature = "mocks"))]
mod tests;
