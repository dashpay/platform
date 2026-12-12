//! Shared state-transition execution pipeline and wallet-state combinators for
//! [`IdentityWallet`].
//!
//! Centralizes the single [`SignerRef`] adapter, wallet/identity lock-and-lookup
//! helpers, contract fetch-and-register plumbing, and (under `#[cfg(test)]`)
//! reusable identity/wallet/SDK fixtures built on `crate::test_support`.

use std::sync::Arc;

use async_trait::async_trait;
use dash_sdk::dapi_grpc::platform::v0::ResponseMetadata;
use dash_sdk::platform::{ContextProvider, DataContract, Fetch};
use dpp::address_funds::AddressWitness;
use dpp::fee::Credits;
use dpp::identity::signer::Signer;
use dpp::identity::Identity;
use dpp::platform_value::BinaryData;
use dpp::prelude::Identifier;
use dpp::ProtocolError;

use crate::broadcaster::TransactionBroadcaster;
use crate::error::PlatformWalletError;
use crate::wallet::identity::state::managed_identity::ManagedIdentity;
use crate::wallet::platform_wallet::PlatformWalletInfo;
use crate::BlockTime;

use super::IdentityWallet;

/// Borrowed-signer adapter satisfying owned `S: Signer<K>` SDK bounds from a
/// `&S` or `&dyn Signer<K>` without cloning or wrapping in an `Arc` per call.
pub(super) struct SignerRef<'a, S: ?Sized>(pub(super) &'a S);

impl<S: ?Sized> std::fmt::Debug for SignerRef<'_, S> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("SignerRef")
    }
}

#[async_trait]
impl<K, S> Signer<K> for SignerRef<'_, S>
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

impl<B: TransactionBroadcaster + ?Sized> IdentityWallet<B> {
    /// Read this wallet's [`PlatformWalletInfo`] under the manager read lock,
    /// fenced to this handle's generation.
    pub(super) async fn read_wallet_info<T>(
        &self,
        f: impl FnOnce(&PlatformWalletInfo) -> T,
    ) -> Result<T, PlatformWalletError> {
        let wm = self.wallet_manager.read().await;
        let info = self.current_wallet_info(&wm)?;
        Ok(f(info))
    }

    /// Mutate this wallet's [`PlatformWalletInfo`] under the manager write lock,
    /// fenced to this handle's generation.
    pub(super) async fn write_wallet_info<T>(
        &self,
        f: impl FnOnce(&mut PlatformWalletInfo) -> T,
    ) -> Result<T, PlatformWalletError> {
        let mut wm = self.wallet_manager.write().await;
        let info = self.current_wallet_info_mut(&mut wm)?;
        Ok(f(info))
    }

    /// Read a managed identity under the manager read lock.
    pub(super) async fn read_managed<T>(
        &self,
        identity_id: &Identifier,
        f: impl FnOnce(&ManagedIdentity) -> T,
    ) -> Result<T, PlatformWalletError> {
        self.read_wallet_info(|info| {
            info.identity_manager
                .identity(identity_id)
                .map(f)
                .ok_or(PlatformWalletError::IdentityNotFound(*identity_id))
        })
        .await?
    }

    /// Mutate a managed identity under the manager write lock.
    #[cfg(test)]
    pub(super) async fn write_managed<T>(
        &self,
        identity_id: &Identifier,
        f: impl FnOnce(&mut ManagedIdentity) -> T,
    ) -> Result<T, PlatformWalletError> {
        self.write_wallet_info(|info| {
            info.identity_manager
                .managed_identity_mut(identity_id)
                .map(f)
                .ok_or(PlatformWalletError::IdentityNotFound(*identity_id))
        })
        .await?
    }

    /// Mutate a managed identity under the manager write lock only while this
    /// handle still belongs to the wallet's live generation. Returns `Ok(None)`
    /// if the identity itself was removed; returns `Err(WalletNotFound)` if
    /// the wallet was removed or replaced.
    #[allow(dead_code)]
    pub(super) async fn write_managed_if_current_generation<T>(
        &self,
        identity_id: &Identifier,
        f: impl FnOnce(&mut ManagedIdentity) -> T,
    ) -> Result<Option<T>, PlatformWalletError> {
        let mut wm = self.wallet_manager.write().await;
        let info = self.current_wallet_info_mut(&mut wm)?;
        Ok(info
            .identity_manager
            .managed_identity_mut(identity_id)
            .map(f))
    }

    /// Read a managed identity under the manager read lock only while this
    /// handle still belongs to the wallet's live generation.
    pub(super) async fn read_managed_if_current_generation<T>(
        &self,
        identity_id: &Identifier,
        f: impl FnOnce(&ManagedIdentity) -> T,
    ) -> Result<T, PlatformWalletError> {
        let wm = self.wallet_manager.read().await;
        let info = self.current_wallet_info(&wm)?;
        info.identity_manager
            .identity(identity_id)
            .map(f)
            .ok_or(PlatformWalletError::IdentityNotFound(*identity_id))
    }

    /// Clone the local [`Identity`] snapshot for `identity_id`.
    pub(super) async fn clone_identity(
        &self,
        identity_id: &Identifier,
    ) -> Result<Identity, PlatformWalletError> {
        self.read_managed(identity_id, |managed| managed.identity.clone())
            .await
    }

    /// Record a confirmed post-transition credit balance on `identity_id` when
    /// it is still managed by this wallet.
    pub(super) async fn persist_confirmed_balance_for(
        &self,
        identity_id: &Identifier,
        balance: Credits,
        metadata: ResponseMetadata,
    ) -> Result<(), PlatformWalletError> {
        self.write_wallet_info(|info| {
            if let Some(managed) = info.identity_manager.managed_identity_mut(identity_id) {
                managed.persist_confirmed_balance(
                    balance,
                    BlockTime::from(metadata),
                    &self.persister,
                );
            }
        })
        .await
    }

    /// Register `contract` in the SDK's context provider so subsequent proof
    /// verification can resolve it without an extra network fetch.
    pub(super) fn register_contract_arc(&self, contract: Arc<DataContract>) {
        if let Some(provider) = self.sdk.context_provider() {
            provider.register_data_contract(contract);
        }
    }

    /// Fetch `contract_id` from Platform, register it with the SDK's context
    /// provider, and map fetch/missing errors with caller-provided closures.
    pub(super) async fn fetch_and_register_contract_with(
        &self,
        contract_id: Identifier,
        on_err: impl FnOnce(dash_sdk::Error) -> PlatformWalletError,
        on_missing: impl FnOnce() -> PlatformWalletError,
    ) -> Result<Arc<DataContract>, PlatformWalletError> {
        let contract = Box::pin(DataContract::fetch(&self.sdk, contract_id))
            .await
            .map_err(on_err)?
            .ok_or_else(on_missing)?;
        let contract = Arc::new(contract);
        self.register_contract_arc(Arc::clone(&contract));
        Ok(contract)
    }

    /// Fetch `contract_id` from Platform and register it for proof verification,
    /// returning `PlatformWalletError::Sdk` on transport/SDK error and
    /// `InvalidIdentityData` when not found.
    #[allow(dead_code)]
    pub(super) async fn fetch_and_register_contract(
        &self,
        contract_id: Identifier,
    ) -> Result<Arc<DataContract>, PlatformWalletError> {
        self.fetch_and_register_contract_with(contract_id, PlatformWalletError::Sdk, || {
            PlatformWalletError::InvalidIdentityData(format!(
                "Data contract {contract_id} not found on Platform"
            ))
        })
        .await
    }
}

/// Run a state-transition operation through [`SigningAttempts`] with key
/// selection and [`SignerRef`] wrapping.
///
/// The `$select` expression receives `$attempts: &SigningAttempts<'_, _>` and
/// evaluates to a `Future<Output = Result<IdentityPublicKey, E>>`; `$submit`
/// receives the chosen `$key: IdentityPublicKey` and `$signer_ref: SignerRef`.
#[allow(unused_macros)]
macro_rules! execute_with_usable_key {
    ($signer:expr, |$attempts:ident| $select:expr, |$key:ident, $signer_ref:ident| $submit:expr) => {{
        let $attempts =
            &crate::wallet::identity::network::signing_key::SigningAttempts::new($signer);
        $attempts
            .sign_with_a_usable_key(
                || async { $select.await },
                |$key| {
                    let $signer_ref =
                        crate::wallet::identity::network::tx_pipeline::SignerRef($attempts);
                    async move { $submit.await }
                },
            )
            .await
    }};
}

#[allow(unused_imports)]
pub(super) use execute_with_usable_key;

#[cfg(test)]
#[allow(dead_code)]
pub(super) mod test_helpers {
    use std::collections::BTreeMap;
    use std::sync::Arc;

    use dash_sdk::platform::DataContract;
    use dpp::identity::identity_public_key::accessors::v0::IdentityPublicKeyGettersV0;
    use dpp::identity::identity_public_key::v0::IdentityPublicKeyV0;
    use dpp::identity::v0::IdentityV0;
    use dpp::identity::{Identity, IdentityPublicKey, KeyID, KeyType, Purpose, SecurityLevel};
    use dpp::prelude::Identifier;
    use dpp::version::PlatformVersion;
    use key_wallet::wallet::initialization::WalletAccountCreationOptions;
    use key_wallet::Network;

    use crate::changeset::PlatformWalletPersistence;
    use crate::test_support::doubles::{NoopEventHandler, StaticContractProvider};
    use crate::test_support::persisters::RecordingPersister;
    use crate::wallet::persister::NoPlatformPersistence;
    use crate::{PlatformWallet, PlatformWalletManager};

    /// Build a mock testnet SDK with `contracts` registered in a
    /// [`StaticContractProvider`].
    pub(crate) fn mock_sdk_with_contracts(
        contracts: impl IntoIterator<Item = Arc<DataContract>>,
    ) -> dash_sdk::Sdk {
        dash_sdk::SdkBuilder::new_mock()
            .with_network(Network::Testnet)
            .with_version(PlatformVersion::latest())
            .with_context_provider(StaticContractProvider::new().with_contracts(contracts))
            .build()
            .expect("build mock sdk with contracts")
    }

    /// Construct a deterministic [`IdentityPublicKey`] with default-sized key bytes.
    pub(crate) fn make_key(
        id: KeyID,
        purpose: Purpose,
        security_level: SecurityLevel,
        key_type: KeyType,
    ) -> IdentityPublicKey {
        IdentityPublicKeyV0 {
            id,
            purpose,
            security_level,
            key_type,
            data: vec![id as u8; key_type.default_size()].into(),
            ..Default::default()
        }
        .into()
    }

    /// Build a V0 [`Identity`] with `id`, zero balance/revision, and `keys`.
    pub(crate) fn identity_with_keys(
        id: Identifier,
        keys: impl IntoIterator<Item = IdentityPublicKey>,
    ) -> Identity {
        IdentityV0 {
            id,
            public_keys: keys
                .into_iter()
                .map(|key| (key.id(), key))
                .collect::<BTreeMap<_, _>>(),
            balance: 0,
            revision: 0,
        }
        .into()
    }

    /// Create an empty testnet wallet backed by `sdk` and `persistence`.
    pub(crate) async fn empty_wallet_on<P>(
        sdk: dash_sdk::Sdk,
        persistence: Arc<P>,
    ) -> Arc<PlatformWallet>
    where
        P: PlatformWalletPersistence + 'static,
    {
        let manager =
            PlatformWalletManager::new(Arc::new(sdk), persistence, Arc::new(NoopEventHandler));
        manager
            .create_wallet_from_seed_bytes(
                Network::Testnet,
                &[7; 64],
                WalletAccountCreationOptions::Default,
                Some(0),
            )
            .await
            .expect("create test wallet")
    }

    /// Create a wallet backed by `sdk` and `persistence` with `identity` registered.
    pub(crate) async fn wallet_with_identity_in<P>(
        sdk: dash_sdk::Sdk,
        persistence: Arc<P>,
        identity: Identity,
    ) -> Arc<PlatformWallet>
    where
        P: PlatformWalletPersistence + 'static,
    {
        let wallet = empty_wallet_on(sdk, persistence).await;
        let iw = wallet.identity();
        let mut wm = iw.wallet_manager.write().await;
        wm.get_wallet_info_mut(&wallet.wallet_id())
            .expect("wallet info")
            .identity_manager
            .add_identity(identity, 0, wallet.wallet_id(), &iw.persister)
            .expect("add identity");
        drop(wm);
        wallet
    }

    /// Create a mock-SDK wallet owning `identity` with [`NoPlatformPersistence`].
    pub(crate) async fn wallet_with_identity(identity: Identity) -> Arc<PlatformWallet> {
        wallet_with_identity_on(
            dash_sdk::SdkBuilder::new_mock()
                .build()
                .expect("build mock sdk"),
            identity,
        )
        .await
    }

    /// Create a wallet on `sdk` owning `identity` with [`NoPlatformPersistence`].
    pub(crate) async fn wallet_with_identity_on(
        sdk: dash_sdk::Sdk,
        identity: Identity,
    ) -> Arc<PlatformWallet> {
        wallet_with_identity_in(sdk, Arc::new(NoPlatformPersistence), identity).await
    }

    /// Create a wallet on `sdk` owning `identity` with a fresh [`RecordingPersister`].
    pub(crate) async fn wallet_with_recording_persister(
        sdk: dash_sdk::Sdk,
        identity: Identity,
    ) -> (Arc<PlatformWallet>, Arc<RecordingPersister>) {
        let persister = Arc::new(RecordingPersister::new());
        let wallet = wallet_with_identity_in(sdk, Arc::clone(&persister), identity).await;
        (wallet, persister)
    }
}
