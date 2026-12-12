//! DashPay profile sync and create/update.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use dash_sdk::dapi_grpc::platform::v0::ResponseMetadata;
use dash_sdk::platform::dashpay::ProfileFields;
use dash_sdk::platform::emergency_switches::StoppedKeyTypes;
use dash_sdk::platform::Fetch;
use dpp::data_contract::accessors::v0::DataContractV0Getters;
use dpp::data_contract::document_type::accessors::DocumentTypeV0Getters;
use dpp::data_contract::document_type::DocumentTypeRef;
use dpp::data_contracts::SystemDataContract;
use dpp::document::{Document, DocumentV0Getters};
use dpp::fee::Credits;
use dpp::identity::accessors::IdentityGettersV0;
use dpp::identity::signer::Signer;
use dpp::identity::{Identity, IdentityPublicKey, SecurityLevel};
use dpp::platform_value::Value;
use dpp::prelude::{DataContract, Identifier};

use super::signing_key::SigningAttempts;
use super::*;
use crate::broadcaster::TransactionBroadcaster;
use crate::error::PlatformWalletError;
use crate::util::now_ms;
use crate::wallet::identity::types::dashpay::payment_address::{
    PLATFORM_PAYMENT_ADDRESS, POST_QUANTUM_PLATFORM_PAYMENT_ADDRESS,
};
use crate::wallet::identity::types::dashpay::profile::platform_address_updates;
use crate::wallet::identity::{
    calculate_avatar_hash, calculate_dhash_fingerprint, normalize_persisted_profile,
    ContactProfileEntry, DashPayProfile, PaymentAddressUpdate, ProfileUpdate,
};
use crate::{
    published_platform_address, valid_platform_payment_address, valid_transparent_payment_address,
    validated_shielded_address, ProfilePaymentAddressKind, ProfilePaymentAddressSupport,
};

const MAX_AVATAR_URL_LEN: usize = 2048;
const CONTACT_PROFILE_REFRESH_MS: u64 = 60 * 60_000;

#[derive(Clone, Copy)]
enum ProfileWriteOp {
    Create,
    Update,
}

fn profile_signing_key<'a>(
    identity: &'a Identity,
    dashpay_contract_id: Identifier,
    signer: &impl Signer<IdentityPublicKey>,
    stopped: &StoppedKeyTypes,
) -> Result<Option<&'a IdentityPublicKey>, dash_sdk::Error> {
    super::usable_authentication_key(
        identity,
        signer,
        dashpay_contract_id,
        "profile",
        &[SecurityLevel::HIGH, SecurityLevel::CRITICAL],
        &WALLET_SIGNING_KEY_TYPES,
        stopped,
    )
}

fn required_profile_signing_key(
    identity: &Identity,
    dashpay_contract_id: Identifier,
    signer: &impl Signer<IdentityPublicKey>,
    stopped: &StoppedKeyTypes,
) -> Result<IdentityPublicKey, PlatformWalletError> {
    profile_signing_key(identity, dashpay_contract_id, signer, stopped)?
        .cloned()
        .ok_or_else(|| {
            PlatformWalletError::InvalidIdentityData(
                "No HIGH or CRITICAL authentication key found on identity \
                 (required for document state transitions)"
                    .to_string(),
            )
        })
}

fn profile_type(contract: &DataContract) -> Result<DocumentTypeRef<'_>, PlatformWalletError> {
    contract
        .document_type_for_name("profile")
        .map_err(|e| PlatformWalletError::InvalidIdentityData(e.to_string()))
}

fn profile_fields(input: ProfileUpdate) -> Result<ProfileFields, PlatformWalletError> {
    let (platform_payment_address, post_quantum_platform_payment_address) =
        platform_address_updates(input.platform_payment_address);
    let (avatar_hash, avatar_fingerprint) = if let Some(bytes) = &input.avatar_bytes {
        let hash = calculate_avatar_hash(bytes);
        let fingerprint =
            calculate_dhash_fingerprint(bytes).map_err(PlatformWalletError::InvalidIdentityData)?;
        (Some(hash), Some(fingerprint))
    } else {
        (None, None)
    };
    Ok(ProfileFields {
        display_name: input.display_name,
        public_message: input.public_message,
        avatar_url: input.avatar_url,
        avatar_hash,
        avatar_fingerprint,
        core_payment_address: input.core_payment_address,
        platform_payment_address,
        shielded_address: input.shielded_address,
        post_quantum_platform_payment_address,
    })
}

fn payment_address_updates(
    input: &ProfileUpdate,
) -> [(ProfilePaymentAddressKind, &PaymentAddressUpdate); 3] {
    [
        (ProfilePaymentAddressKind::Core, &input.core_payment_address),
        (
            ProfilePaymentAddressKind::Platform,
            &input.platform_payment_address,
        ),
        (ProfilePaymentAddressKind::Shielded, &input.shielded_address),
    ]
}

fn profile_from_properties(props: &BTreeMap<String, Value>) -> DashPayProfile {
    let text = |key: &str| {
        props
            .get(key)
            .and_then(|v: &Value| v.as_str().map(ToString::to_string))
            .filter(|s| !s.is_empty())
    };
    let public_message = text("publicMessage");
    let avatar_hash = props
        .get("avatarHash")
        .and_then(|v: &Value| v.as_bytes_slice().ok())
        .and_then(|bytes| <[u8; 32]>::try_from(bytes).ok());
    let avatar_fingerprint = props
        .get("avatarFingerprint")
        .and_then(|v: &Value| v.as_bytes_slice().ok())
        .and_then(|bytes| <[u8; 8]>::try_from(bytes).ok());
    let address = |property: &str| props.get(property).and_then(|v| v.as_bytes_slice().ok());

    normalize_persisted_profile(DashPayProfile {
        display_name: text("displayName"),
        bio: public_message.clone(),
        avatar_url: text("avatarUrl"),
        avatar_hash,
        avatar_fingerprint,
        public_message,
        core_payment_address: address("corePaymentAddress").map(<[u8]>::to_vec),
        platform_payment_address: published_platform_address(
            address(POST_QUANTUM_PLATFORM_PAYMENT_ADDRESS),
            address(PLATFORM_PAYMENT_ADDRESS),
        ),
        shielded_address: address("shieldedAddress").map(<[u8]>::to_vec),
    })
}

fn is_valid_avatar_url(url: &str) -> bool {
    !url.is_empty() && url.len() <= MAX_AVATAR_URL_LEN && url.starts_with("https://")
}

fn should_fetch_profile(entry: Option<&ContactProfileEntry>, now_ms: u64) -> bool {
    match entry {
        None => true,
        Some(e) => now_ms.saturating_sub(e.checked_at_ms) >= CONTACT_PROFILE_REFRESH_MS,
    }
}

fn apply_fetched_profile(
    cache: &mut BTreeMap<Identifier, ContactProfileEntry>,
    contact_id: Identifier,
    fetched: Option<DashPayProfile>,
    now_ms: u64,
) -> bool {
    let changed = cache.get(&contact_id).map(|e| &e.profile) != Some(&fetched);
    cache.insert(
        contact_id,
        ContactProfileEntry {
            profile: fetched,
            checked_at_ms: now_ms,
        },
    );
    changed
}

fn cacheable_profile(props: &BTreeMap<String, Value>) -> Option<DashPayProfile> {
    let mut profile = profile_from_properties(props);
    if profile
        .avatar_url
        .as_deref()
        .is_some_and(|u| !is_valid_avatar_url(u))
    {
        profile.avatar_url = None;
    }
    (profile != DashPayProfile::default()).then_some(profile)
}

impl<B: TransactionBroadcaster + ?Sized> DashPayView<'_, B> {
    /// Fetch DashPay profiles for all managed identities and persist changes.
    pub async fn sync_profiles(&self) -> Result<u32, PlatformWalletError> {
        let identity_ids: Vec<Identifier> = {
            let wm = self.wallet_manager.read().await;
            let info = wm
                .get_wallet_info(&self.wallet_id)
                .ok_or_else(|| PlatformWalletError::WalletNotFound(hex::encode(self.wallet_id)))?;
            info.identity_manager
                .all_identities()
                .into_iter()
                .map(|i| i.id())
                .collect()
        };
        if identity_ids.is_empty() {
            return Ok(0);
        }

        let dashpay_contract = super::dashpay_contract()?;
        let found = match self.fetch_profiles(&dashpay_contract, &identity_ids).await {
            Ok(found) => found,
            Err(e) => {
                tracing::warn!(
                    error = %e,
                    "Failed to fetch the own profiles; will retry next sweep"
                );
                return Ok(0);
            }
        };
        let fetched: BTreeMap<Identifier, Option<DashPayProfile>> = identity_ids
            .iter()
            .map(|id| (*id, found.get(id).cloned().flatten()))
            .collect();

        let mut changed = 0u32;
        let mut wm = self.wallet_manager.write().await;
        let Some(info) = wm.get_wallet_info_mut(&self.wallet_id) else {
            return Ok(0);
        };
        for (identity_id, profile) in fetched {
            let Some(managed) = info.identity_manager.managed_identity_mut(&identity_id) else {
                continue;
            };
            if managed.dashpay().profile == profile {
                continue;
            }
            managed.set_dashpay_profile(profile, &self.persister);
            changed += 1;
        }
        Ok(changed)
    }

    /// Create a DashPay profile document using an externally-supplied signer.
    pub(crate) async fn create_profile_with_external_signer<S>(
        &self,
        identity_id: &Identifier,
        input: ProfileUpdate,
        signer: &S,
    ) -> Result<DashPayProfile, PlatformWalletError>
    where
        S: Signer<IdentityPublicKey> + Send + Sync,
    {
        self.write_profile_with_external_signer(ProfileWriteOp::Create, identity_id, input, signer)
            .await
    }

    /// Update an existing DashPay profile document using an externally-supplied signer.
    pub(crate) async fn update_profile_with_external_signer<S>(
        &self,
        identity_id: &Identifier,
        input: ProfileUpdate,
        signer: &S,
    ) -> Result<DashPayProfile, PlatformWalletError>
    where
        S: Signer<IdentityPublicKey> + Send + Sync,
    {
        self.write_profile_with_external_signer(ProfileWriteOp::Update, identity_id, input, signer)
            .await
    }

    async fn write_profile_with_external_signer<S>(
        &self,
        op: ProfileWriteOp,
        identity_id: &Identifier,
        input: ProfileUpdate,
        signer: &S,
    ) -> Result<DashPayProfile, PlatformWalletError>
    where
        S: Signer<IdentityPublicKey> + Send + Sync,
    {
        let dashpay_contract = self.profile_write_contract(&input).await?;
        let fields = profile_fields(input)?;
        let signer = &SigningAttempts::new(signer);
        let (dashpay_contract, fields) = (&dashpay_contract, &fields);
        let (document, owner_balance, metadata) = signer
            .sign_with_a_usable_key(
                || self.profile_signing_key_now(identity_id, dashpay_contract.id(), signer),
                |signing_key| async move {
                    match op {
                        ProfileWriteOp::Create => {
                            self.sdk
                                .create_profile_with_owner_balance_and_metadata(
                                    dashpay_contract,
                                    *identity_id,
                                    fields.clone(),
                                    &signing_key,
                                    signer,
                                )
                                .await
                        }
                        ProfileWriteOp::Update => {
                            self.sdk
                                .update_profile_with_owner_balance_and_metadata(
                                    dashpay_contract,
                                    *identity_id,
                                    fields.clone(),
                                    &signing_key,
                                    signer,
                                )
                                .await
                        }
                    }
                    .map_err(PlatformWalletError::Sdk)
                },
            )
            .await?;

        Ok(self
            .record_own_profile_write(identity_id, &document, owner_balance, metadata)
            .await)
    }

    async fn profile_write_contract(
        &self,
        input: &ProfileUpdate,
    ) -> Result<Arc<DataContract>, PlatformWalletError> {
        match self.validate_payment_address_update(input).await? {
            Some(network_contract) => Ok(network_contract),
            None => super::dashpay_contract(),
        }
    }

    async fn profile_signing_key_now(
        &self,
        identity_id: &Identifier,
        dashpay_contract_id: Identifier,
        signer: &impl Signer<IdentityPublicKey>,
    ) -> Result<IdentityPublicKey, PlatformWalletError> {
        let identity = {
            let wm = self.wallet_manager.read().await;
            let info = wm
                .get_wallet_info(&self.wallet_id)
                .ok_or_else(|| PlatformWalletError::WalletNotFound(hex::encode(self.wallet_id)))?;
            info.identity_manager
                .managed_identity(identity_id)
                .ok_or(PlatformWalletError::IdentityNotFound(*identity_id))?
                .identity
                .clone()
        };
        required_profile_signing_key(
            &identity,
            dashpay_contract_id,
            signer,
            &self.sdk.stopped_key_types(),
        )
    }

    /// Persist the proven owner balance and sanitized profile after a profile write.
    pub(super) async fn record_own_profile_write(
        &self,
        identity_id: &Identifier,
        document: &Document,
        owner_balance: Option<Credits>,
        metadata: ResponseMetadata,
    ) -> DashPayProfile {
        self.persist_proven_owner_balance(identity_id, owner_balance, metadata)
            .await;
        let profile = cacheable_profile(document.properties());
        let mut wm = self.wallet_manager.write().await;
        if let Some(info) = wm.get_wallet_info_mut(&self.wallet_id) {
            if let Some(managed) = info.identity_manager.managed_identity_mut(identity_id) {
                managed.set_dashpay_profile(profile.clone(), &self.persister);
            }
        }
        profile.unwrap_or_default()
    }

    /// Fetch and cache contact profiles (established contacts and pending senders).
    pub async fn sync_contact_profiles(&self) -> Result<u32, PlatformWalletError> {
        let now = now_ms();
        let dashpay_contract = super::dashpay_contract()?;

        let plan: Vec<(Identifier, Vec<Identifier>)> = {
            let wm = self.wallet_manager.read().await;
            let Some(info) = wm.get_wallet_info(&self.wallet_id) else {
                return Ok(0);
            };
            let own: BTreeSet<Identifier> = info
                .identity_manager
                .all_identities()
                .into_iter()
                .map(|i| i.id())
                .collect();

            own.iter()
                .filter_map(|owner_id| {
                    let managed = info.identity_manager.managed_identity(owner_id)?;
                    let mut targets: BTreeSet<Identifier> = managed
                        .dashpay()
                        .established_contacts()
                        .keys()
                        .copied()
                        .collect();
                    targets.extend(
                        managed
                            .dashpay()
                            .incoming_contact_requests()
                            .keys()
                            .copied(),
                    );
                    let to_fetch: Vec<Identifier> = targets
                        .into_iter()
                        .filter(|id| !own.contains(id))
                        .filter(|id| {
                            should_fetch_profile(managed.dashpay().contact_profiles.get(id), now)
                        })
                        .collect();
                    (!to_fetch.is_empty()).then_some((*owner_id, to_fetch))
                })
                .collect()
        };

        if plan.is_empty() {
            return Ok(0);
        }

        type OwnerContactProfiles = Vec<(Identifier, Option<DashPayProfile>)>;
        let mut results: Vec<(Identifier, OwnerContactProfiles)> = Vec::new();
        for (owner_id, to_fetch) in plan {
            match self.fetch_profiles(&dashpay_contract, &to_fetch).await {
                Ok(found) => {
                    let owner_results: OwnerContactProfiles = to_fetch
                        .iter()
                        .map(|id| (*id, found.get(id).cloned().flatten()))
                        .collect();
                    results.push((owner_id, owner_results));
                }
                Err(e) => {
                    tracing::warn!(
                        owner = %owner_id,
                        error = %e,
                        "Failed to fetch the contact profiles; will retry next sweep"
                    );
                }
            }
        }

        let mut written = 0u32;
        let mut wm = self.wallet_manager.write().await;
        let Some(info) = wm.get_wallet_info_mut(&self.wallet_id) else {
            return Ok(0);
        };
        for (owner_id, owner_results) in results {
            let Some(managed) = info.identity_manager.managed_identity_mut(&owner_id) else {
                continue;
            };
            for (contact_id, profile) in owner_results {
                if apply_fetched_profile(
                    managed.dashpay_contact_profiles_mut(),
                    contact_id,
                    profile,
                    now,
                ) {
                    written += 1;
                }
            }
            if let Err(e) = self.persister.store(managed.snapshot_changeset().into()) {
                tracing::warn!(
                    owner = %owner_id,
                    error = %e,
                    "Failed to persist contact profiles; will retry next sweep"
                );
            }
        }
        Ok(written)
    }

    /// Fetch `identity_id`'s published `shieldedAddress` from Platform without
    /// touching local caches.
    #[cfg(feature = "shielded")]
    pub(crate) async fn published_shielded_address(
        &self,
        identity_id: &Identifier,
    ) -> Result<Option<[u8; 43]>, PlatformWalletError> {
        let dashpay_contract = super::dashpay_contract()?;
        Ok(self
            .fetch_profiles(&dashpay_contract, &[*identity_id])
            .await?
            .remove(identity_id)
            .flatten()
            .and_then(|profile| profile.shielded_address)
            .and_then(|address| validated_shielded_address(&address)))
    }

    async fn fetch_profiles(
        &self,
        dashpay_contract: &Arc<DataContract>,
        owner_ids: &[Identifier],
    ) -> Result<BTreeMap<Identifier, Option<DashPayProfile>>, PlatformWalletError> {
        let docs = self
            .sdk
            .get_profiles(dashpay_contract, owner_ids)
            .await
            .map_err(PlatformWalletError::Sdk)?;

        Ok(docs
            .into_iter()
            .map(|(owner, doc)| (owner, cacheable_profile(doc.properties())))
            .collect())
    }

    /// Which payment address kinds the connected network's DashPay contract supports.
    pub async fn payment_address_support(
        &self,
    ) -> Result<ProfilePaymentAddressSupport, PlatformWalletError> {
        let contract = self.network_dashpay_contract().await?;
        let profile = profile_type(&contract)?;
        let has = |kind: ProfilePaymentAddressKind| {
            kind.property_names()
                .iter()
                .any(|property| profile.properties().contains_key(*property))
        };
        Ok(ProfilePaymentAddressSupport {
            core: has(ProfilePaymentAddressKind::Core),
            platform: has(ProfilePaymentAddressKind::Platform),
            shielded: has(ProfilePaymentAddressKind::Shielded) && cfg!(feature = "shielded"),
        })
    }

    async fn network_dashpay_contract(&self) -> Result<DataContract, PlatformWalletError> {
        DataContract::fetch(&self.sdk, SystemDataContract::Dashpay.id())
            .await?
            .ok_or_else(|| {
                PlatformWalletError::InvalidIdentityData(
                    "DashPay contract is not available".to_string(),
                )
            })
    }

    async fn validate_payment_address_update(
        &self,
        input: &ProfileUpdate,
    ) -> Result<Option<Arc<DataContract>>, PlatformWalletError> {
        let updates = payment_address_updates(input);
        if updates
            .iter()
            .all(|(_, patch)| !matches!(patch, PaymentAddressUpdate::Set(_)))
        {
            return Ok(None);
        }
        for (kind, patch) in updates {
            if let PaymentAddressUpdate::Set(bytes) = patch {
                let valid = match kind {
                    ProfilePaymentAddressKind::Core => valid_transparent_payment_address(bytes),
                    ProfilePaymentAddressKind::Platform => valid_platform_payment_address(bytes),
                    ProfilePaymentAddressKind::Shielded => {
                        validated_shielded_address(bytes).is_some()
                    }
                };
                if !valid {
                    return Err(PlatformWalletError::InvalidIdentityData(format!(
                        "Invalid or unsupported {}",
                        kind.property_name_of(bytes)
                    )));
                }
            }
        }
        let contract = self.network_dashpay_contract().await?;
        let profile = profile_type(&contract)?;
        for (kind, patch) in updates {
            if let PaymentAddressUpdate::Set(bytes) = patch {
                let property = kind.property_name_of(bytes);
                if !profile.properties().contains_key(property) {
                    return Err(PlatformWalletError::InvalidIdentityData(format!(
                        "The connected network does not support {property} yet"
                    )));
                }
            }
        }
        Ok(Some(Arc::new(contract)))
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;
    use std::sync::atomic::AtomicBool;

    use dash_sdk::drive::query::{OrderClause, WhereClause, WhereOperator};
    use dash_sdk::platform::DocumentQuery;
    use dash_sdk::query_types::{Documents, IdentityContractNonceFetcher};
    use dash_sdk::{Sdk, SdkBuilder};
    use dpp::address_funds::PlatformAddress;
    use dpp::document::DocumentV0;
    use dpp::identity::identity_public_key::accessors::v0::IdentityPublicKeyGettersV0;
    use dpp::identity::identity_public_key::contract_bounds::ContractBounds;
    use dpp::identity::identity_public_key::v0::IdentityPublicKeyV0;
    use dpp::identity::identity_public_key::Purpose;
    use dpp::identity::{IdentityV0, KeyType};
    use dpp::system_data_contracts::load_system_data_contract;
    use dpp::version::PlatformVersion;
    use key_wallet::account::StandardAccountType;
    use key_wallet::Network;
    use orchard::keys::{FullViewingKey, Scope, SpendingKey};
    use tokio::sync::Notify;

    use super::super::signing_key::tests::{
        assert_sent_once_with_the_next_key, sdk_stopping, wallet_and_signer_disabling_key_2,
        wallet_with_identity_on, wallet_with_signing_keys_on, KeyFilter, MismatchedStoredKeys,
    };
    use super::*;
    use crate::broadcaster::SpvBroadcaster;
    use crate::changeset::{DurableCursors, IdentityEntry, PlatformWalletPersistence};
    use crate::events::PlatformEventManager;
    use crate::spv::SpvRuntime;
    use crate::test_support::funded_wallet_manager;
    use crate::wallet::persister::{NoPlatformPersistence, WalletPersister};
    #[cfg(feature = "shielded")]
    use crate::wallet::shielded::OrchardKeySet;
    use crate::PlatformWallet;

    const DASHPAY: [u8; 32] = [0xDA; 32];

    fn profile_key(key_type: KeyType, security_level: SecurityLevel) -> IdentityPublicKeyV0 {
        IdentityPublicKeyV0 {
            id: 1,
            purpose: Purpose::AUTHENTICATION,
            security_level,
            key_type,
            data: vec![1; key_type.default_size()].into(),
            ..Default::default()
        }
    }

    fn identity_with_key(key: IdentityPublicKeyV0) -> Identity {
        let mut identity = Identity::default_versioned(PlatformVersion::latest()).unwrap();
        identity.add_public_key(key.into());
        identity
    }

    fn pick(identity: &Identity) -> Option<&IdentityPublicKey> {
        profile_signing_key(
            identity,
            Identifier::from(DASHPAY),
            &KeyFilter(|_| true),
            &StoppedKeyTypes::none(),
        )
        .unwrap()
    }

    fn profile_query(contract: Arc<DataContract>, owner: Identifier) -> DocumentQuery {
        DocumentQuery::new(contract, "profile")
            .unwrap()
            .with_where(WhereClause {
                field: "$ownerId".into(),
                operator: WhereOperator::In,
                value: Value::Array(vec![owner.into()]),
            })
            .with_order_by(OrderClause {
                field: "$ownerId".into(),
                ascending: true,
            })
            .with_limit(100)
    }

    fn profile_doc(owner: Identifier, properties: BTreeMap<String, Value>) -> Document {
        Document::V0(DocumentV0 {
            id: Identifier::from([0x62; 32]),
            owner_id: owner,
            revision: Some(1),
            properties,
            ..Default::default()
        })
    }

    fn reached_the_broadcast(error: &PlatformWalletError) -> bool {
        format!("{error:?}").contains("BroadcastStateTransitionRequest")
    }

    async fn mock_wallet_with_contract(dashpay: DataContract) -> PlatformWallet {
        let mut sdk = SdkBuilder::new_mock().build().unwrap();
        sdk.mock()
            .expect_fetch(SystemDataContract::Dashpay.id(), Some(dashpay))
            .await
            .unwrap();
        let (wm, wallet_id, generation, _) =
            funded_wallet_manager(StandardAccountType::BIP44Account).await;
        let spv = Arc::new(SpvRuntime::new(
            wm.clone(),
            Arc::new(PlatformEventManager::new(vec![])),
        ));
        PlatformWallet::new(
            Arc::new(sdk),
            wallet_id,
            wm,
            generation,
            Arc::new(Notify::new()),
            Arc::new(NoPlatformPersistence),
            Arc::new(SpvBroadcaster::new(spv)),
            Arc::new(AtomicBool::new(false)),
            DurableCursors::default(),
        )
    }

    async fn wallet_with_stored_profile_at(
        platform_version: &'static PlatformVersion,
        stored: BTreeMap<String, Value>,
    ) -> Arc<PlatformWallet> {
        let owner = Identifier::default();
        let contract =
            load_system_data_contract(SystemDataContract::Dashpay, platform_version).unwrap();
        let query = profile_query(Arc::new(contract.clone()), owner);
        let document = profile_doc(owner, stored);
        let mut sdk: Sdk = SdkBuilder::new_mock()
            .with_network(Network::Testnet)
            .with_version(platform_version)
            .build()
            .unwrap();
        sdk.mock()
            .expect_fetch(SystemDataContract::Dashpay.id(), Some(contract.clone()))
            .await
            .unwrap();
        sdk.mock()
            .expect_fetch_many::<Identifier, Document, _, Documents>(
                query,
                Some([(document.id(), Some(document))].into()),
            )
            .await
            .unwrap();
        sdk.mock()
            .expect_fetch(
                (owner, contract.id()),
                Some(IdentityContractNonceFetcher(3)),
            )
            .await
            .unwrap();
        wallet_with_signing_keys_on(sdk, Arc::new(NoPlatformPersistence)).await
    }

    fn older_platform_address_profile() -> BTreeMap<String, Value> {
        [
            ("displayName".to_string(), Value::Text("Alice".into())),
            (
                "platformPaymentAddress".to_string(),
                Value::Bytes(PlatformAddress::P2sh([1; 20]).to_bytes()),
            ),
        ]
        .into()
    }

    #[tokio::test]
    async fn should_send_a_profile_write_once_signed_with_the_next_key() {
        let owner = Identifier::default();
        let contract = super::super::dashpay_contract().unwrap();
        let sdk_with_nonce = || async {
            let mut sdk = SdkBuilder::new_mock()
                .with_network(Network::Testnet)
                .with_version(PlatformVersion::latest())
                .build()
                .unwrap();
            sdk.mock()
                .expect_fetch(
                    (owner, contract.id()),
                    Some(IdentityContractNonceFetcher(3)),
                )
                .await
                .unwrap();
            sdk
        };
        let named = || ProfileUpdate {
            display_name: Some("Alice".to_string()),
            ..Default::default()
        };

        let wallet =
            wallet_with_signing_keys_on(sdk_with_nonce().await, Arc::new(NoPlatformPersistence))
                .await;
        let signer = MismatchedStoredKeys::new(&[1]);
        let error = wallet
            .identity()
            .dashpay()
            .create_profile_with_external_signer(&owner, named(), &signer)
            .await
            .unwrap_err();
        assert_sent_once_with_the_next_key(&signer, &[1], 2, &("create", error));

        let stored = profile_doc(
            owner,
            [("displayName".into(), Value::Text("Al".into()))].into(),
        );
        let mut sdk = sdk_with_nonce().await;
        sdk.mock()
            .expect_fetch_many::<Identifier, Document, _, Documents>(
                profile_query(Arc::clone(&contract), owner),
                Some([(stored.id(), Some(stored))].into()),
            )
            .await
            .unwrap();
        let wallet = wallet_with_signing_keys_on(sdk, Arc::new(NoPlatformPersistence)).await;
        let signer = MismatchedStoredKeys::new(&[1]);
        let error = wallet
            .identity()
            .dashpay()
            .update_profile_with_external_signer(&owner, named(), &signer)
            .await
            .unwrap_err();
        assert_sent_once_with_the_next_key(&signer, &[1], 2, &("update", error));
    }

    #[tokio::test]
    async fn should_respect_emergency_switches_and_keys_disabled_mid_sign() {
        let identity = || {
            let mut id = Identity::default_versioned(PlatformVersion::latest()).unwrap();
            for (key_id, key_type) in [(1, KeyType::ECDSA_SECP256K1), (2, KeyType::ML_DSA_65)] {
                id.add_public_key(
                    IdentityPublicKeyV0 {
                        id: key_id,
                        ..profile_key(key_type, SecurityLevel::HIGH)
                    }
                    .into(),
                );
            }
            id
        };
        let chosen = |sdk: Sdk| async move {
            let wallet = wallet_with_identity_on(sdk, identity()).await;
            wallet
                .identity()
                .dashpay()
                .profile_signing_key_now(
                    &Identifier::default(),
                    Identifier::from(DASHPAY),
                    &KeyFilter(|_| true),
                )
                .await
                .map(|key| key.id())
        };
        assert_eq!(
            chosen(SdkBuilder::new_mock().build().unwrap())
                .await
                .unwrap(),
            1
        );
        assert_eq!(
            chosen(sdk_stopping(KeyType::ECDSA_SECP256K1).await)
                .await
                .unwrap(),
            2
        );

        let owner = Identifier::default();
        let contract = super::super::dashpay_contract().unwrap();
        let mut sdk = SdkBuilder::new_mock()
            .with_network(Network::Testnet)
            .with_version(PlatformVersion::latest())
            .build()
            .unwrap();
        sdk.mock()
            .expect_fetch(
                (owner, contract.id()),
                Some(IdentityContractNonceFetcher(3)),
            )
            .await
            .unwrap();
        let (wallet, signer) = wallet_and_signer_disabling_key_2(sdk).await;
        let error = wallet
            .identity()
            .dashpay()
            .create_profile_with_external_signer(
                &owner,
                ProfileUpdate {
                    display_name: Some("Alice".into()),
                    ..Default::default()
                },
                &signer,
            )
            .await
            .unwrap_err();
        assert_eq!(*signer.asked.lock().unwrap(), vec![1, 3], "{error:?}");
        assert!(reached_the_broadcast(&error), "{error:?}");
    }

    #[test]
    fn should_enforce_profile_signing_key_eligibility() {
        let mut elsewhere = profile_key(KeyType::ECDSA_SECP256K1, SecurityLevel::HIGH);
        elsewhere.contract_bounds = Some(ContractBounds::SingleContract {
            id: Identifier::from([0x0E; 32]),
        });
        assert!(pick(&identity_with_key(elsewhere)).is_none());

        let mut dashpay = profile_key(KeyType::ECDSA_SECP256K1, SecurityLevel::HIGH);
        dashpay.contract_bounds = Some(ContractBounds::SingleContractDocumentType {
            id: Identifier::from(DASHPAY),
            document_type_name: "profile".to_string(),
        });
        assert!(pick(&identity_with_key(dashpay)).is_some());

        for key_type in [KeyType::ECDSA_SECP256K1, KeyType::ECDSA_HASH160] {
            for level in [SecurityLevel::HIGH, SecurityLevel::CRITICAL] {
                assert!(pick(&identity_with_key(profile_key(key_type, level))).is_some());
            }
            for level in [SecurityLevel::MASTER, SecurityLevel::MEDIUM] {
                assert!(pick(&identity_with_key(profile_key(key_type, level))).is_none());
            }
            let mut disabled = profile_key(key_type, SecurityLevel::HIGH);
            disabled.disabled_at = Some(1);
            assert!(pick(&identity_with_key(disabled)).is_none());
            let mut transfer = profile_key(key_type, SecurityLevel::CRITICAL);
            transfer.purpose = Purpose::TRANSFER;
            assert!(pick(&identity_with_key(transfer)).is_none());
        }

        let empty = Identity::default_versioned(PlatformVersion::latest()).unwrap();
        assert!(pick(&empty).is_none());
        for key_type in [
            KeyType::BLS12_381,
            KeyType::BIP13_SCRIPT_HASH,
            KeyType::EDDSA_25519_HASH160,
        ] {
            assert!(pick(&identity_with_key(profile_key(
                key_type,
                SecurityLevel::HIGH
            )))
            .is_none());
        }

        let mut identity =
            identity_with_key(profile_key(KeyType::ECDSA_HASH160, SecurityLevel::HIGH));
        let mut master = profile_key(KeyType::ECDSA_HASH160, SecurityLevel::MASTER);
        master.id = 0;
        identity.add_public_key(master.into());
        let mut transfer = profile_key(KeyType::ECDSA_HASH160, SecurityLevel::CRITICAL);
        transfer.id = 2;
        transfer.purpose = Purpose::TRANSFER;
        identity.add_public_key(transfer.into());
        assert_eq!(pick(&identity), identity.public_keys().get(&1));
    }

    #[test]
    fn should_parse_sanitize_and_cache_profiles_with_refresh_window() {
        let mut props = BTreeMap::from([
            ("displayName".into(), Value::Text("Alice".into())),
            ("publicMessage".into(), Value::Text("hello".into())),
            ("avatarUrl".into(), Value::Text("https://x/a.png".into())),
            ("avatarHash".into(), Value::Bytes32([7u8; 32])),
            (
                "avatarFingerprint".into(),
                Value::Bytes(vec![1, 2, 3, 4, 5, 6, 7, 8]),
            ),
        ]);
        let prof = profile_from_properties(&props);
        assert_eq!(prof.display_name.as_deref(), Some("Alice"));
        assert_eq!(prof.public_message.as_deref(), Some("hello"));
        assert_eq!(prof.bio.as_deref(), Some("hello"));
        assert_eq!(prof.avatar_url.as_deref(), Some("https://x/a.png"));
        assert_eq!(prof.avatar_hash, Some([7u8; 32]));
        assert_eq!(prof.avatar_fingerprint, Some([1, 2, 3, 4, 5, 6, 7, 8]));

        // Untrusted avatar URLs are stripped; empty docs return None.
        props.insert("avatarUrl".into(), Value::Text("http://x/a.png".into()));
        assert_eq!(cacheable_profile(&props).unwrap().avatar_url, None);
        assert_eq!(cacheable_profile(&BTreeMap::new()), None);
        assert!(is_valid_avatar_url("https://example.com/a.png"));
        for bad in [
            "http://example.com/a.png",
            "javascript:alert(1)",
            "file:///etc/passwd",
            "",
        ] {
            assert!(!is_valid_avatar_url(bad));
        }
        assert!(!is_valid_avatar_url(&format!(
            "https://x/{}",
            "a".repeat(MAX_AVATAR_URL_LEN)
        )));

        // Refresh window applies to both present and negative-cached entries.
        let now = 10 * CONTACT_PROFILE_REFRESH_MS;
        assert!(should_fetch_profile(None, now));
        for profile in [Some(DashPayProfile::default()), None] {
            let recent = ContactProfileEntry {
                profile: profile.clone(),
                checked_at_ms: now - 1,
            };
            let stale = ContactProfileEntry {
                profile,
                checked_at_ms: now - CONTACT_PROFILE_REFRESH_MS,
            };
            assert!(!should_fetch_profile(Some(&recent), now));
            assert!(should_fetch_profile(Some(&stale), now));
        }

        // Full-replace + persist-on-change semantics.
        let mut cache = BTreeMap::new();
        let id = Identifier::from([0xC1; 32]);
        let with_avatar = DashPayProfile {
            display_name: Some("Bob".into()),
            avatar_url: Some("https://x/b.png".into()),
            ..Default::default()
        };
        assert!(apply_fetched_profile(
            &mut cache,
            id,
            Some(with_avatar.clone()),
            100
        ));
        assert!(!apply_fetched_profile(
            &mut cache,
            id,
            Some(with_avatar),
            200
        ));
        assert_eq!(cache[&id].checked_at_ms, 200);
        let no_avatar = DashPayProfile {
            display_name: Some("Bob".into()),
            ..Default::default()
        };
        assert!(apply_fetched_profile(&mut cache, id, Some(no_avatar), 300));
        assert_eq!(cache[&id].profile.as_ref().unwrap().avatar_url, None);
        assert!(apply_fetched_profile(&mut cache, id, None, 400));
        assert!(cache[&id].profile.is_none());
    }

    #[tokio::test]
    async fn should_gate_payment_address_support_and_removals_by_network_contract_version() {
        let v13 = load_system_data_contract(
            SystemDataContract::Dashpay,
            PlatformVersion::get(13).unwrap(),
        )
        .unwrap();
        let wallet_v13 = mock_wallet_with_contract(v13).await;
        assert_eq!(
            wallet_v13
                .identity()
                .dashpay()
                .payment_address_support()
                .await
                .unwrap(),
            ProfilePaymentAddressSupport::default()
        );

        let v14 = load_system_data_contract(
            SystemDataContract::Dashpay,
            PlatformVersion::get(14).unwrap(),
        )
        .unwrap();
        let wallet_v14 = mock_wallet_with_contract(v14).await;
        assert_eq!(
            wallet_v14
                .identity()
                .dashpay()
                .payment_address_support()
                .await
                .unwrap(),
            ProfilePaymentAddressSupport {
                core: true,
                platform: true,
                shielded: cfg!(feature = "shielded"),
            }
        );

        let v13_again = load_system_data_contract(
            SystemDataContract::Dashpay,
            PlatformVersion::get(13).unwrap(),
        )
        .unwrap();
        let wallet = mock_wallet_with_contract(v13_again).await;
        let remove = ProfileUpdate {
            display_name: Some("Alice II".into()),
            core_payment_address: PaymentAddressUpdate::Remove,
            platform_payment_address: PaymentAddressUpdate::Remove,
            shielded_address: PaymentAddressUpdate::Remove,
            ..Default::default()
        };
        wallet
            .identity()
            .dashpay()
            .validate_payment_address_update(&remove)
            .await
            .unwrap();
        let fields = profile_fields(remove).unwrap();
        assert_eq!(fields.core_payment_address, PaymentAddressUpdate::Remove);
        assert_eq!(
            fields.platform_payment_address,
            PaymentAddressUpdate::Remove
        );
        assert_eq!(fields.shielded_address, PaymentAddressUpdate::Remove);

        let mixed = ProfileUpdate {
            core_payment_address: PaymentAddressUpdate::Set(vec![0; 21]),
            shielded_address: PaymentAddressUpdate::Remove,
            ..Default::default()
        };
        let err = wallet
            .identity()
            .dashpay()
            .validate_payment_address_update(&mixed)
            .await
            .unwrap_err();
        assert!(err
            .to_string()
            .contains("does not support corePaymentAddress"));
    }

    #[tokio::test]
    async fn should_sync_address_only_profile_and_retain_it_in_snapshots() {
        let owner = Identifier::from([0x61; 32]);
        let key = SpendingKey::from_bytes([42; 32]).unwrap();
        let raw = FullViewingKey::from(&key)
            .address_at(19u32, Scope::External)
            .to_raw_address_bytes();
        let contract = super::super::dashpay_contract().unwrap();
        let document = profile_doc(
            owner,
            [("shieldedAddress".into(), Value::Bytes(raw.to_vec()))].into(),
        );
        let mut sdk = SdkBuilder::new_mock()
            .with_network(Network::Testnet)
            .with_version(PlatformVersion::latest())
            .build()
            .unwrap();
        sdk.mock()
            .expect_fetch_many::<Identifier, Document, _, Documents>(
                profile_query(contract, owner),
                Some([(document.id(), Some(document))].into()),
            )
            .await
            .unwrap();
        let (wm, wallet_id, generation, _) =
            funded_wallet_manager(StandardAccountType::BIP44Account).await;
        let persister: Arc<dyn PlatformWalletPersistence> = Arc::new(NoPlatformPersistence);
        wm.write()
            .await
            .get_wallet_info_mut(&wallet_id)
            .unwrap()
            .identity_manager
            .add_identity(
                Identity::V0(IdentityV0 {
                    id: owner,
                    public_keys: BTreeMap::new(),
                    balance: 0,
                    revision: 0,
                }),
                0,
                wallet_id,
                &WalletPersister::new(wallet_id, persister.clone()),
            )
            .unwrap();
        let spv = Arc::new(SpvRuntime::new(
            wm.clone(),
            Arc::new(PlatformEventManager::new(vec![])),
        ));
        let wallet = PlatformWallet::new(
            Arc::new(sdk),
            wallet_id,
            wm.clone(),
            generation,
            Arc::new(Notify::new()),
            persister,
            Arc::new(SpvBroadcaster::new(spv)),
            Arc::new(AtomicBool::new(false)),
            DurableCursors::default(),
        );
        assert_eq!(
            wallet.identity().dashpay().sync_profiles().await.unwrap(),
            1
        );
        let manager = wm.read().await;
        let managed = manager
            .get_wallet_info(&wallet_id)
            .unwrap()
            .identity_manager
            .managed_identity(&owner)
            .unwrap();
        assert_eq!(
            IdentityEntry::from_managed(managed)
                .dashpay_profile
                .unwrap()
                .shielded_address,
            Some(raw.to_vec())
        );
    }

    #[tokio::test]
    async fn should_enforce_dashpay_v3_and_v4_platform_address_rules_before_signing() {
        let owner = Identifier::default();
        let update = |address: PlatformAddress| ProfileUpdate {
            platform_payment_address: PaymentAddressUpdate::Set(address.to_bytes()),
            ..Default::default()
        };

        // DashPay v4 (latest): existing P2SH may be kept or upgraded to PQ, not changed to another legacy address.
        for (changed_to, allowed) in [
            (PlatformAddress::P2sh([2; 20]), false),
            (PlatformAddress::P2pkh([1; 20]), false),
            (PlatformAddress::P2sh([1; 20]), true),
            (PlatformAddress::P2pqkh([3; 32]), true),
            (PlatformAddress::P2pqsh([3; 32]), true),
        ] {
            let wallet = wallet_with_stored_profile_at(
                PlatformVersion::latest(),
                older_platform_address_profile(),
            )
            .await;
            let signer = MismatchedStoredKeys::new(&[]);
            let err = wallet
                .identity()
                .dashpay()
                .update_profile_with_external_signer(&owner, update(changed_to), &signer)
                .await
                .unwrap_err();
            if allowed {
                assert!(reached_the_broadcast(&err), "{changed_to:?}: {err:?}");
                assert_eq!(signer.asked(), vec![1], "{changed_to:?}");
            } else {
                assert!(err.to_string().contains("platformPaymentAddressKept"));
                assert!(signer.asked().is_empty());
            }
        }

        // New profile on v4: legacy refused, PQ accepted.
        for (address, allowed) in [
            (PlatformAddress::P2pkh([1; 20]), false),
            (PlatformAddress::P2pqkh([3; 32]), true),
        ] {
            let wallet =
                wallet_with_stored_profile_at(PlatformVersion::latest(), BTreeMap::new()).await;
            let signer = MismatchedStoredKeys::new(&[]);
            let err = wallet
                .identity()
                .dashpay()
                .create_profile_with_external_signer(&owner, update(address), &signer)
                .await
                .unwrap_err();
            if allowed {
                assert!(reached_the_broadcast(&err), "{address:?}: {err:?}");
            } else {
                assert!(err.to_string().contains("platformPaymentAddressKept"));
                assert!(signer.asked().is_empty());
            }
        }

        // Protocol v15 (DashPay v3): legacy change allowed, PQ rejected as unsupported.
        let v15 = PlatformVersion::get(15).unwrap();
        let wallet = wallet_with_stored_profile_at(v15, older_platform_address_profile()).await;
        let signer = MismatchedStoredKeys::new(&[]);
        let err = wallet
            .identity()
            .dashpay()
            .update_profile_with_external_signer(
                &owner,
                update(PlatformAddress::P2pkh([2; 20])),
                &signer,
            )
            .await
            .unwrap_err();
        assert!(reached_the_broadcast(&err), "{err:?}");
        assert_eq!(signer.asked(), vec![1]);

        let wallet = wallet_with_stored_profile_at(v15, older_platform_address_profile()).await;
        let signer = MismatchedStoredKeys::new(&[]);
        let err = wallet
            .identity()
            .dashpay()
            .update_profile_with_external_signer(
                &owner,
                update(PlatformAddress::P2pqkh([3; 32])),
                &signer,
            )
            .await
            .unwrap_err();
        assert!(err
            .to_string()
            .contains("does not support postQuantumPlatformPaymentAddress yet"));
        assert!(signer.asked().is_empty());
    }

    #[test]
    fn should_prefer_post_quantum_platform_address_and_ignore_invalid_addresses() {
        let pq = PlatformAddress::P2pqsh([3; 32]).to_bytes();
        let older = PlatformAddress::P2pkh([1; 20]).to_bytes();
        let props = |entries: &[(&str, &Vec<u8>)]| -> BTreeMap<String, Value> {
            entries
                .iter()
                .map(|(k, v)| ((*k).to_string(), Value::Bytes((*v).clone())))
                .collect()
        };

        let only = cacheable_profile(&props(&[(POST_QUANTUM_PLATFORM_PAYMENT_ADDRESS, &pq)]))
            .expect("PQ-only profile is present");
        assert_eq!(only.platform_payment_address, Some(pq.clone()));

        let both = profile_from_properties(&props(&[
            (POST_QUANTUM_PLATFORM_PAYMENT_ADDRESS, &pq),
            (PLATFORM_PAYMENT_ADDRESS, &older),
        ]));
        assert_eq!(both.platform_payment_address, Some(pq));

        let invalid = vec![1; 33];
        let beside = profile_from_properties(&props(&[
            (POST_QUANTUM_PLATFORM_PAYMENT_ADDRESS, &invalid),
            (PLATFORM_PAYMENT_ADDRESS, &older),
        ]));
        assert_eq!(beside.platform_payment_address, Some(older));
        assert_eq!(
            cacheable_profile(&props(&[(POST_QUANTUM_PLATFORM_PAYMENT_ADDRESS, &invalid)])),
            None
        );

        let mixed = profile_from_properties(&BTreeMap::from([
            ("displayName".into(), Value::Text("Alice".into())),
            ("shieldedAddress".into(), Value::Bytes(vec![255; 43])),
            ("corePaymentAddress".into(), Value::Bytes(vec![255; 21])),
        ]));
        assert_eq!(mixed.display_name.as_deref(), Some("Alice"));
        assert!(mixed.shielded_address.is_none());
        assert!(mixed.core_payment_address.is_none());
    }

    #[cfg(feature = "shielded")]
    #[test]
    fn should_accept_external_addresses_with_nondefault_diversifiers() {
        let keys = OrchardKeySet::from_seed(&[9; 64], Network::Testnet, 7).unwrap();
        let raw = keys.address_at(19).to_raw_address_bytes();
        assert_ne!(raw, keys.default_address.to_raw_address_bytes());
        let profile = profile_from_properties(&BTreeMap::from([(
            "shieldedAddress".into(),
            Value::Bytes(raw.to_vec()),
        )]));
        assert_eq!(profile.shielded_address, Some(raw.to_vec()));
        assert!(validated_shielded_address(&raw[..42]).is_none());
    }
}
