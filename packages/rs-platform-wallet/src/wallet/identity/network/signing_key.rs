//! Signer-aware identity key selection and retry-on-unavailable attempts shared by wallet operations.

use std::collections::BTreeSet;
use std::fmt;
use std::future::Future;
use std::sync::{Mutex, MutexGuard};

use async_trait::async_trait;
use dash_sdk::platform::emergency_switches::StoppedKeyTypes;
use dash_sdk::platform::transition::update_identity::{
    update_signing_key as sdk_update_signing_key, UpdateSigningKey,
};
use dpp::address_funds::AddressWitness;
use dpp::identity::accessors::IdentityGettersV0;
use dpp::identity::identity_public_key::accessors::v0::IdentityPublicKeyGettersV0;
use dpp::identity::signer::Signer;
use dpp::identity::{Identity, IdentityPublicKey, KeyID, Purpose, SecurityLevel};
use dpp::platform_value::BinaryData;
use dpp::ProtocolError;

use crate::error::{PlatformWalletError, SIGNER_KEY_UNAVAILABLE_PREFIX};
use crate::util::lock_unpoisoned;

use super::key_selection::{
    check_signing_key, usable_signing_key, SigningScope, PLATFORM_SIGNING_KEY_TYPES,
    WALLET_SIGNING_KEY_TYPES,
};

pub(super) fn signing_key_unavailable(key: &IdentityPublicKey) -> dash_sdk::Error {
    ProtocolError::Generic(format!(
        "{SIGNER_KEY_UNAVAILABLE_PREFIX}Signing key {} is unavailable to signer",
        key.id()
    ))
    .into()
}

pub(super) fn reports_key_unavailable(error: &ProtocolError) -> bool {
    matches!(error, ProtocolError::Generic(message)
        if message.starts_with(SIGNER_KEY_UNAVAILABLE_PREFIX))
}

/// Whether a follow-up key-selection failure could not judge remaining keys (vs. no key left).
pub(crate) trait SelectionFailure {
    fn could_not_find_out(&self) -> bool;
}

impl SelectionFailure for dash_sdk::Error {
    fn could_not_find_out(&self) -> bool {
        false
    }
}

impl SelectionFailure for PlatformWalletError {
    fn could_not_find_out(&self) -> bool {
        matches!(
            self,
            PlatformWalletError::RefusedBeforeDispatch { .. }
                | PlatformWalletError::WalletNotFound(_)
                | PlatformWalletError::IdentityNotFound(_)
                | PlatformWalletError::WalletRemovedBeforeSend(_)
        )
    }
}

/// Per-operation signer wrapper that passes over keys reported unavailable before they sign.
pub(crate) struct SigningAttempts<'a, S: ?Sized> {
    signer: &'a S,
    keys: Mutex<AttemptedKeys>,
}

#[derive(Default)]
struct AttemptedKeys {
    signed: BTreeSet<KeyID>,
    unavailable: BTreeSet<KeyID>,
    reported: Option<KeyID>,
}

impl<'a, S: ?Sized> SigningAttempts<'a, S> {
    pub(crate) fn new(signer: &'a S) -> Self {
        Self {
            signer,
            keys: Mutex::default(),
        }
    }

    /// Select a key, run `submit`, and retry with the next selectable key whenever the chosen key
    /// is reported unavailable before producing a signature.
    pub(crate) async fn sign_with_a_usable_key<T, E, Select, Selected, Submit, Submitted>(
        &self,
        select: Select,
        submit: Submit,
    ) -> Result<T, E>
    where
        E: SelectionFailure,
        Select: Fn() -> Selected,
        Selected: Future<Output = Result<IdentityPublicKey, E>>,
        Submit: Fn(IdentityPublicKey) -> Submitted,
        Submitted: Future<Output = Result<T, E>>,
    {
        let first = Box::pin(select()).await?;
        self.sign_with_a_usable_key_after(first, select, submit)
            .await
    }

    /// Like [`Self::sign_with_a_usable_key`], starting with an already-selected `first` key.
    pub(crate) async fn sign_with_a_usable_key_after<T, E, Select, Selected, Submit, Submitted>(
        &self,
        first: IdentityPublicKey,
        select: Select,
        submit: Submit,
    ) -> Result<T, E>
    where
        E: SelectionFailure,
        Select: Fn() -> Selected,
        Selected: Future<Output = Result<IdentityPublicKey, E>>,
        Submit: Fn(IdentityPublicKey) -> Submitted,
        Submitted: Future<Output = Result<T, E>>,
    {
        let mut key = first;
        loop {
            let attempt = Box::pin(submit(key.clone())).await;
            if !self.passes_over(&key, &attempt) {
                return attempt;
            }
            match Box::pin(select()).await {
                Ok(next) => key = next,
                Err(failure) if failure.could_not_find_out() => return Err(failure),
                Err(_no_key_left) => return attempt,
            }
        }
    }

    fn passes_over<T, E>(&self, key: &IdentityPublicKey, attempt: &Result<T, E>) -> bool {
        let reported = self.keys().reported.take();
        attempt.is_err() && reported == Some(key.id())
    }

    fn keys(&self) -> MutexGuard<'_, AttemptedKeys> {
        lock_unpoisoned(&self.keys)
    }
}

impl<S: ?Sized> fmt::Debug for SigningAttempts<'_, S> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("SigningAttempts")
    }
}

#[async_trait]
impl<S> Signer<IdentityPublicKey> for SigningAttempts<'_, S>
where
    S: Signer<IdentityPublicKey> + ?Sized,
{
    async fn sign(
        &self,
        key: &IdentityPublicKey,
        data: &[u8],
    ) -> Result<BinaryData, ProtocolError> {
        let signed = self.signer.sign(key, data).await;
        let mut keys = self.keys();
        match &signed {
            Ok(_) => {
                keys.signed.insert(key.id());
            }
            Err(error) if reports_key_unavailable(error) && !keys.signed.contains(&key.id()) => {
                if keys.unavailable.insert(key.id()) {
                    keys.reported = Some(key.id());
                }
            }
            Err(_) => {}
        }
        signed
    }

    async fn sign_create_witness(
        &self,
        key: &IdentityPublicKey,
        data: &[u8],
    ) -> Result<AddressWitness, ProtocolError> {
        let witness = self.signer.sign_create_witness(key, data).await;
        if witness.is_ok() {
            self.keys().signed.insert(key.id());
        }
        witness
    }

    fn can_sign_with(&self, key: &IdentityPublicKey) -> bool {
        if self.keys().unavailable.contains(&key.id()) {
            return false;
        }
        self.signer.can_sign_with(key)
    }
}

pub(super) fn require_available<'a>(
    key: &'a IdentityPublicKey,
    signer: &impl Signer<IdentityPublicKey>,
) -> Result<&'a IdentityPublicKey, dash_sdk::Error> {
    if signer.can_sign_with(key) {
        Ok(key)
    } else {
        Err(signing_key_unavailable(key))
    }
}

/// First eligible key that `signer` can sign with (`Ok(None)` if empty; `Err` if all unavailable).
pub(super) fn first_available<'a>(
    keys: impl Iterator<Item = &'a IdentityPublicKey>,
    signer: &impl Signer<IdentityPublicKey>,
) -> Result<Option<&'a IdentityPublicKey>, dash_sdk::Error> {
    let mut unavailable = None;
    for key in keys {
        if signer.can_sign_with(key) {
            return Ok(Some(key));
        }
        unavailable.get_or_insert(key);
    }
    unavailable.map_or(Ok(None), |key| Err(signing_key_unavailable(key)))
}

pub(super) const CONTRACT_CREATE_SIGNING_LEVELS: [SecurityLevel; 2] =
    [SecurityLevel::CRITICAL, SecurityLevel::HIGH];
pub(super) const CONTRACT_UPDATE_SIGNING_LEVELS: [SecurityLevel; 1] = [SecurityLevel::CRITICAL];
pub(super) const MASTER_SIGNING_LEVELS: [SecurityLevel; 1] = [SecurityLevel::MASTER];
pub(super) const CREDIT_SIGNING_LEVELS: [SecurityLevel; 1] = [SecurityLevel::CRITICAL];

pub(super) fn contract_signing_key<'a>(
    identity: &'a Identity,
    signer: &impl Signer<IdentityPublicKey>,
    security_levels: &[SecurityLevel],
    stopped: &StoppedKeyTypes,
) -> Result<Option<&'a IdentityPublicKey>, dash_sdk::Error> {
    usable_signing_key(
        identity,
        signer,
        Purpose::AUTHENTICATION,
        security_levels,
        &WALLET_SIGNING_KEY_TYPES,
        SigningScope::NonBatch,
        stopped,
    )
}

pub(super) fn master_signing_key<'a>(
    identity: &'a Identity,
    signer: &impl Signer<IdentityPublicKey>,
    stopped: &StoppedKeyTypes,
) -> Result<Option<&'a IdentityPublicKey>, dash_sdk::Error> {
    match sdk_update_signing_key(identity, signer, stopped) {
        UpdateSigningKey::Signable(key) => Ok(Some(key)),
        UpdateSigningKey::NotSignable(key) => Err(signing_key_unavailable(key)),
        UpdateSigningKey::NoEligibleKey => Ok(None),
    }
}

/// Select or validate the CRITICAL TRANSFER (or OWNER when `allow_owner`) key for credit ops.
pub(crate) fn credit_signing_key<'a>(
    identity: &'a Identity,
    explicit: Option<&'a IdentityPublicKey>,
    signer: &impl Signer<IdentityPublicKey>,
    allow_owner: bool,
    stopped: &StoppedKeyTypes,
) -> Result<&'a IdentityPublicKey, dash_sdk::Error> {
    let purposes: Vec<Purpose> = [Purpose::TRANSFER]
        .into_iter()
        .chain(allow_owner.then_some(Purpose::OWNER))
        .collect();
    if let Some(key) = explicit {
        check_signing_key(
            key,
            signer,
            &purposes,
            &CREDIT_SIGNING_LEVELS,
            &PLATFORM_SIGNING_KEY_TYPES,
            SigningScope::NonBatch,
        )?;
        return Ok(key);
    }
    automatic_credit_signing_key(identity, signer, &purposes, stopped)?.ok_or_else(|| {
        ProtocolError::DesiredKeyWithTypePurposeSecurityLevelMissing(
            "No requested credit signing key available to signer".to_string(),
        )
        .into()
    })
}

fn automatic_credit_signing_key<'a>(
    identity: &'a Identity,
    signer: &impl Signer<IdentityPublicKey>,
    purposes: &[Purpose],
    stopped: &StoppedKeyTypes,
) -> Result<Option<&'a IdentityPublicKey>, dash_sdk::Error> {
    let mut unavailable = None;
    let mut of_a_stopped_type = None;
    for &purpose in purposes {
        match usable_signing_key(
            identity,
            signer,
            purpose,
            &CREDIT_SIGNING_LEVELS,
            &PLATFORM_SIGNING_KEY_TYPES,
            SigningScope::NonBatch,
            stopped,
        ) {
            Ok(Some(key)) if stopped.contains(key.key_type()) => {
                of_a_stopped_type.get_or_insert(key);
            }
            Ok(Some(key)) => return Ok(Some(key)),
            Ok(None) => {}
            Err(error) => {
                unavailable.get_or_insert(error);
            }
        }
    }
    match of_a_stopped_type {
        Some(key) => Ok(Some(key)),
        None => unavailable.map_or(Ok(None), Err),
    }
}

pub(super) fn wallet_credit_signing_key<'a>(
    identity: &'a Identity,
    signer: &impl Signer<IdentityPublicKey>,
    transition: &str,
    stopped: &StoppedKeyTypes,
) -> Result<&'a IdentityPublicKey, PlatformWalletError> {
    automatic_credit_signing_key(identity, signer, &[Purpose::TRANSFER], stopped)?.ok_or_else(
        || PlatformWalletError::NoUsableSigningKey {
            identity_id: identity.id(),
            purposes: vec![Purpose::TRANSFER],
            security_levels: CREDIT_SIGNING_LEVELS.to_vec(),
            key_types: PLATFORM_SIGNING_KEY_TYPES.to_vec(),
            transition: transition.to_string(),
        },
    )
}

#[cfg(test)]
pub(super) mod tests {
    use super::super::key_selection::tests::{
        bound_key, identity as identity_of, key as auth_key, refused_purposes, signature_refusal_of,
    };
    use super::super::tx_pipeline::test_helpers::wallet_with_identity_in;
    use super::*;
    use crate::changeset::{
        ClientStartState, IdentityKeyEntry, PersistenceError, PlatformWalletChangeSet,
        PlatformWalletPersistence,
    };
    use crate::test_support::doubles::ScriptedIdentitySigner;
    use crate::wallet::core::WalletGeneration;
    use crate::wallet::identity::ProfileUpdate;
    use crate::wallet::persister::NoPlatformPersistence;
    use crate::wallet::platform_wallet::WalletId;
    use crate::{PaymentDelivery, PlatformWallet};
    use dash_sdk::platform::emergency_switches::{
        EmergencySwitch, EmergencySwitchStatus, EmergencySwitchStatuses,
        EmergencySwitchStatusesQuery,
    };
    use dash_sdk::query_types::IdentityNonceFetcher;
    use dash_sdk::SdkBuilder;
    use dashcore::{Address as DashAddress, Network, PublicKey as CorePublicKey};
    use dpp::address_funds::PlatformAddress;
    use dpp::consensus::basic::identity::WithdrawalOutputScriptNotAllowedWhenSigningWithOwnerKeyError;
    use dpp::consensus::signature::SignatureError;
    use dpp::consensus::ConsensusError;
    use dpp::identity::core_script::CoreScript;
    use dpp::identity::identity_public_key::accessors::v0::IdentityPublicKeySettersV0;
    use dpp::identity::identity_public_key::contract_bounds::ContractBounds;
    use dpp::identity::identity_public_key::v0::IdentityPublicKeyV0;
    use dpp::identity::KeyType;
    use dpp::prelude::Identifier;
    use dpp::version::PlatformVersion;
    use std::collections::BTreeMap;
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
    use std::sync::Arc;

    pub(crate) struct KeyFilter<F: Fn(&IdentityPublicKey) -> bool>(pub F);

    impl<F: Fn(&IdentityPublicKey) -> bool> fmt::Debug for KeyFilter<F> {
        fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
            f.write_str("KeyFilter")
        }
    }

    #[async_trait]
    impl<F: Fn(&IdentityPublicKey) -> bool + Send + Sync> Signer<IdentityPublicKey> for KeyFilter<F> {
        async fn sign(&self, _: &IdentityPublicKey, _: &[u8]) -> Result<BinaryData, ProtocolError> {
            panic!("key selection must not sign")
        }
        async fn sign_create_witness(
            &self,
            _: &IdentityPublicKey,
            _: &[u8],
        ) -> Result<AddressWitness, ProtocolError> {
            panic!("key selection must not create a witness")
        }
        fn can_sign_with(&self, key: &IdentityPublicKey) -> bool {
            (self.0)(key)
        }
    }

    #[derive(Debug)]
    pub(crate) struct MismatchedStoredKeys {
        mismatched: Vec<KeyID>,
        asked: Mutex<Vec<KeyID>>,
    }

    impl MismatchedStoredKeys {
        pub(crate) fn new(mismatched: &[KeyID]) -> Self {
            Self {
                mismatched: mismatched.to_vec(),
                asked: Mutex::default(),
            }
        }
        pub(crate) fn asked(&self) -> Vec<KeyID> {
            lock_unpoisoned(&self.asked).clone()
        }
    }

    #[async_trait]
    impl Signer<IdentityPublicKey> for MismatchedStoredKeys {
        async fn sign(
            &self,
            key: &IdentityPublicKey,
            _: &[u8],
        ) -> Result<BinaryData, ProtocolError> {
            lock_unpoisoned(&self.asked).push(key.id());
            if self.mismatched.contains(&key.id()) {
                Err(ProtocolError::Generic(format!(
                    "{SIGNER_KEY_UNAVAILABLE_PREFIX}the stored private key is not key {}'s",
                    key.id()
                )))
            } else {
                Ok(BinaryData::new(vec![7; 65]))
            }
        }
        async fn sign_create_witness(
            &self,
            _: &IdentityPublicKey,
            _: &[u8],
        ) -> Result<AddressWitness, ProtocolError> {
            panic!("an identity operation creates no witness")
        }
        fn can_sign_with(&self, _: &IdentityPublicKey) -> bool {
            true
        }
    }

    #[derive(Debug)]
    pub(crate) struct DisablesAKeyWhileRefusingKey1 {
        pub(crate) wallet: Arc<PlatformWallet>,
        pub(crate) disables: KeyID,
        pub(crate) asked: Mutex<Vec<KeyID>>,
    }

    #[async_trait]
    impl Signer<IdentityPublicKey> for DisablesAKeyWhileRefusingKey1 {
        async fn sign(
            &self,
            key: &IdentityPublicKey,
            _: &[u8],
        ) -> Result<BinaryData, ProtocolError> {
            lock_unpoisoned(&self.asked).push(key.id());
            if key.id() != 1 {
                return Ok(BinaryData::new(vec![7; 65]));
            }
            self.wallet
                .identity()
                .write_managed(&Identifier::default(), |m| {
                    m.identity
                        .public_keys_mut()
                        .get_mut(&self.disables)
                        .unwrap()
                        .set_disabled_at(1);
                })
                .await
                .unwrap();
            Err(ProtocolError::Generic(format!(
                "{SIGNER_KEY_UNAVAILABLE_PREFIX}the stored private key is not key 1's"
            )))
        }
        async fn sign_create_witness(
            &self,
            _: &IdentityPublicKey,
            _: &[u8],
        ) -> Result<AddressWitness, ProtocolError> {
            panic!("an identity operation creates no witness")
        }
        fn can_sign_with(&self, _: &IdentityPublicKey) -> bool {
            true
        }
    }

    pub(crate) async fn wallet_and_signer_disabling_key_2(
        sdk: dash_sdk::Sdk,
    ) -> (Arc<PlatformWallet>, DisablesAKeyWhileRefusingKey1) {
        let wallet = wallet_with_signing_keys_on(sdk, Arc::new(NoPlatformPersistence)).await;
        wallet
            .identity()
            .write_managed(&Identifier::default(), |m| {
                m.identity.add_public_key(
                    IdentityPublicKeyV0 {
                        id: 3,
                        purpose: Purpose::AUTHENTICATION,
                        security_level: SecurityLevel::CRITICAL,
                        key_type: KeyType::ECDSA_SECP256K1,
                        data: vec![3; KeyType::ECDSA_SECP256K1.default_size()].into(),
                        ..Default::default()
                    }
                    .into(),
                );
            })
            .await
            .unwrap();
        let signer = DisablesAKeyWhileRefusingKey1 {
            wallet: Arc::clone(&wallet),
            disables: 2,
            asked: Mutex::default(),
        };
        (wallet, signer)
    }

    #[derive(Debug)]
    pub(crate) struct ReplacesTheWalletWhileRefusingKey1 {
        pub(crate) wallet: Arc<PlatformWallet>,
        pub(crate) asked: Mutex<Vec<KeyID>>,
    }

    #[async_trait]
    impl Signer<IdentityPublicKey> for ReplacesTheWalletWhileRefusingKey1 {
        async fn sign(
            &self,
            key: &IdentityPublicKey,
            _: &[u8],
        ) -> Result<BinaryData, ProtocolError> {
            lock_unpoisoned(&self.asked).push(key.id());
            if key.id() != 1 {
                return Ok(BinaryData::new(vec![7; 65]));
            }
            self.wallet
                .identity()
                .write_wallet_info(|info| info.generation = Arc::new(WalletGeneration::new()))
                .await
                .unwrap();
            Err(ProtocolError::Generic(format!(
                "{SIGNER_KEY_UNAVAILABLE_PREFIX}the stored private key is not key 1's"
            )))
        }
        async fn sign_create_witness(
            &self,
            _: &IdentityPublicKey,
            _: &[u8],
        ) -> Result<AddressWitness, ProtocolError> {
            panic!("an identity operation creates no witness")
        }
        fn can_sign_with(&self, _: &IdentityPublicKey) -> bool {
            true
        }
    }

    pub(crate) async fn wallet_and_signer_replacing_the_wallet(
        sdk: dash_sdk::Sdk,
    ) -> (Arc<PlatformWallet>, ReplacesTheWalletWhileRefusingKey1) {
        let wallet = wallet_with_signing_keys_on(sdk, Arc::new(NoPlatformPersistence)).await;
        let signer = ReplacesTheWalletWhileRefusingKey1 {
            wallet: Arc::clone(&wallet),
            asked: Mutex::default(),
        };
        (wallet, signer)
    }

    pub(crate) fn assert_sent_once_with_the_next_key(
        signer: &MismatchedStoredKeys,
        passed_over: &[KeyID],
        signed_with: KeyID,
        error: &impl fmt::Debug,
    ) {
        let expected: Vec<KeyID> = passed_over.iter().copied().chain([signed_with]).collect();
        assert_eq!(signer.asked(), expected, "{error:?}");
        assert!(
            format!("{error:?}").contains("BroadcastStateTransitionRequest"),
            "expected the mock's refusal of the one broadcast, got {error:?}"
        );
    }

    pub(crate) fn available(
        ids: &[u32],
    ) -> KeyFilter<impl Fn(&IdentityPublicKey) -> bool + Send + Sync + '_> {
        KeyFilter(move |key| ids.contains(&key.id()))
    }

    pub(crate) fn lock_checking_signer(
        wallet: &super::super::IdentityWallet,
    ) -> KeyFilter<impl Fn(&IdentityPublicKey) -> bool + Send + Sync + '_> {
        KeyFilter(move |_| {
            assert!(
                wallet.wallet_manager.try_write().is_ok(),
                "signer callback holds wallet manager lock"
            );
            false
        })
    }

    pub(crate) fn identity(purpose: Purpose, level: SecurityLevel, key_type: KeyType) -> Identity {
        let mut id = Identity::default_versioned(PlatformVersion::latest()).unwrap();
        for kid in [1, 2] {
            id.add_public_key(
                IdentityPublicKeyV0 {
                    id: kid,
                    purpose,
                    security_level: level,
                    key_type,
                    data: vec![kid as u8; key_type.default_size()].into(),
                    ..Default::default()
                }
                .into(),
            );
        }
        id
    }

    #[derive(Default)]
    pub(crate) struct CapturingStore(Mutex<Vec<PlatformWalletChangeSet>>);

    impl PlatformWalletPersistence for CapturingStore {
        fn store(&self, _: WalletId, cs: PlatformWalletChangeSet) -> Result<(), PersistenceError> {
            lock_unpoisoned(&self.0).push(cs);
            Ok(())
        }
        fn flush(&self, _: WalletId) -> Result<(), PersistenceError> {
            Ok(())
        }
        fn load(&self) -> Result<ClientStartState, PersistenceError> {
            Ok(Default::default())
        }
    }

    impl CapturingStore {
        pub(crate) fn take(&self) -> Vec<PlatformWalletChangeSet> {
            std::mem::take(&mut *lock_unpoisoned(&self.0))
        }
        pub(crate) fn stored_key(
            &self,
            identity_id: Identifier,
            key_id: KeyID,
        ) -> Option<IdentityKeyEntry> {
            lock_unpoisoned(&self.0)
                .iter()
                .rev()
                .filter_map(|cs| cs.identity_keys.as_ref())
                .find_map(|keys| keys.upserts.get(&(identity_id, key_id)).cloned())
        }
    }

    pub(crate) async fn sdk_answering_the_identity_nonce() -> dash_sdk::Sdk {
        let mut sdk = SdkBuilder::new_mock()
            .with_version(PlatformVersion::latest())
            .build()
            .unwrap();
        sdk.mock()
            .expect_fetch(Identifier::default(), Some(IdentityNonceFetcher(3)))
            .await
            .expect("nonce read");
        sdk
    }

    pub(crate) async fn wallet_with_signing_keys() -> Arc<PlatformWallet> {
        wallet_with_signing_keys_on(
            SdkBuilder::new_mock().build().unwrap(),
            Arc::new(NoPlatformPersistence),
        )
        .await
    }

    pub(crate) async fn wallet_with_signing_keys_on<P: PlatformWalletPersistence + 'static>(
        sdk: dash_sdk::Sdk,
        persistence: Arc<P>,
    ) -> Arc<PlatformWallet> {
        wallet_with_identity_in(
            sdk,
            persistence,
            identity(
                Purpose::AUTHENTICATION,
                SecurityLevel::CRITICAL,
                KeyType::ECDSA_SECP256K1,
            ),
        )
        .await
    }

    pub(crate) async fn wallet_with_identity(identity: Identity) -> Arc<PlatformWallet> {
        wallet_with_identity_on(SdkBuilder::new_mock().build().unwrap(), identity).await
    }

    pub(crate) async fn wallet_with_identity_on(
        sdk: dash_sdk::Sdk,
        identity: Identity,
    ) -> Arc<PlatformWallet> {
        wallet_with_identity_in(sdk, Arc::new(NoPlatformPersistence), identity).await
    }

    pub(crate) async fn sdk_stopping(key_type: KeyType) -> dash_sdk::Sdk {
        const BLOCK_TIME_MS: u64 = 1_800_000_000_000;
        let version = PlatformVersion::latest();
        let mut sdk = SdkBuilder::new_mock()
            .with_version(version)
            .build()
            .unwrap();
        let paused = EmergencySwitchStatus::default()
            .advance(1, 4, BLOCK_TIME_MS, version)
            .unwrap();
        sdk.mock().set_response_time_ms(BLOCK_TIME_MS);
        sdk.mock()
            .expect_fetch(
                EmergencySwitchStatusesQuery,
                Some(EmergencySwitchStatuses(
                    [(EmergencySwitch::for_key_type(key_type), paused)].into(),
                )),
            )
            .await
            .unwrap();
        sdk.emergency_switch_snapshot().await.unwrap();
        assert_eq!(sdk.stopped_key_types(), StoppedKeyTypes::new([key_type]));
        sdk
    }

    pub(crate) fn assert_no_usable_key(
        error: PlatformWalletError,
        identity: Identifier,
        level: SecurityLevel,
    ) {
        assert!(
            matches!(&error, PlatformWalletError::NoUsableSigningKey { identity_id, purposes, security_levels, key_types, .. }
            if *identity_id == identity && purposes == &[Purpose::AUTHENTICATION] && security_levels == &[level] && key_types == &WALLET_SIGNING_KEY_TYPES),
            "{error:?}"
        );
    }

    fn assert_unavailable(error: dash_sdk::Error) {
        assert!(
            matches!(error, dash_sdk::Error::Protocol(ProtocolError::Generic(ref m)) if m.starts_with(SIGNER_KEY_UNAVAILABLE_PREFIX)),
            "{error:?}"
        );
    }

    fn assert_missing(result: Result<&IdentityPublicKey, dash_sdk::Error>) {
        assert!(matches!(
            result,
            Err(dash_sdk::Error::Protocol(
                ProtocolError::DesiredKeyWithTypePurposeSecurityLevelMissing(_)
            ))
        ));
    }

    fn key(id: &Identity, kid: KeyID) -> &IdentityPublicKey {
        id.public_keys().get(&kid).unwrap()
    }

    fn transfer_keys_of_types(keys: [(u32, KeyType); 2]) -> Identity {
        let mut id = Identity::default_versioned(PlatformVersion::latest()).unwrap();
        for (kid, kt) in keys {
            id.add_public_key(
                IdentityPublicKeyV0 {
                    id: kid,
                    purpose: Purpose::TRANSFER,
                    security_level: SecurityLevel::CRITICAL,
                    key_type: kt,
                    data: vec![kid as u8; kt.default_size()].into(),
                    ..Default::default()
                }
                .into(),
            );
        }
        id
    }

    fn core_address() -> DashAddress {
        let g = [
            0x02, 0x79, 0xBE, 0x66, 0x7E, 0xF9, 0xDC, 0xBB, 0xAC, 0x55, 0xA0, 0x62, 0x95, 0xCE,
            0x87, 0x0B, 0x07, 0x02, 0x9B, 0xFC, 0xDB, 0x2D, 0xCE, 0x28, 0xD9, 0x59, 0xF2, 0x81,
            0x5B, 0x16, 0xF8, 0x17, 0x98,
        ];
        DashAddress::p2pkh(&CorePublicKey::from_slice(&g).unwrap(), Network::Testnet)
    }

    #[tokio::test]
    async fn should_pass_over_only_unexecuted_unavailable_keys_in_signing_attempts() {
        let id = identity(
            Purpose::AUTHENTICATION,
            SecurityLevel::CRITICAL,
            KeyType::ECDSA_SECP256K1,
        );
        let pick_auth = |s: &SigningAttempts<'_, MismatchedStoredKeys>| {
            usable_signing_key(
                &id,
                s,
                Purpose::AUTHENTICATION,
                &[SecurityLevel::CRITICAL],
                &[KeyType::ECDSA_SECP256K1],
                SigningScope::NonBatch,
                &StoppedKeyTypes::none(),
            )
        };

        // 1. Key reported unavailable before signing is passed over once
        let host = MismatchedStoredKeys::new(&[1]);
        let attempts = SigningAttempts::new(&host);
        assert!(attempts.can_sign_with(key(&id, 1)));
        let attempt = attempts.sign(key(&id, 1), b"tx").await;
        assert!(attempts.passes_over(key(&id, 1), &attempt));
        assert!(!attempts.can_sign_with(key(&id, 1)) && attempts.can_sign_with(key(&id, 2)));
        assert_eq!(pick_auth(&attempts).unwrap().map(|k| k.id()), Some(2));
        assert!(!attempts.passes_over(key(&id, 1), &attempt));
        let again = attempts.sign(key(&id, 1), b"tx").await;
        assert!(!attempts.passes_over(key(&id, 1), &again));

        // 2. All keys passed over -> unavailable error
        let host = MismatchedStoredKeys::new(&[1, 2]);
        let attempts = SigningAttempts::new(&host);
        for kid in [1, 2] {
            let a = attempts.sign(key(&id, kid), b"tx").await;
            assert!(attempts.passes_over(key(&id, kid), &a));
        }
        assert_unavailable(pick_auth(&attempts).unwrap_err());

        // 3. Selection failure indicating identity/wallet removal surfaces immediately
        let host = MismatchedStoredKeys::new(&[1]);
        let signer = SigningAttempts::new(&host);
        let calls = AtomicUsize::new(0);
        let res: Result<(), PlatformWalletError> = signer
            .sign_with_a_usable_key(
                || async {
                    if calls.fetch_add(1, Ordering::SeqCst) == 0 {
                        Ok(key(&id, 1).clone())
                    } else {
                        Err(PlatformWalletError::IdentityNotFound(id.id()))
                    }
                },
                |k| {
                    let s = &signer;
                    async move {
                        s.sign(&k, b"data")
                            .await
                            .map(|_| ())
                            .map_err(|e| PlatformWalletError::Sdk(e.into()))
                    }
                },
            )
            .await;
        assert!(
            matches!(res, Err(PlatformWalletError::IdentityNotFound(_))) && host.asked() == vec![1]
        );

        // 4. Key that already signed is never passed over
        let so = Arc::new(AtomicBool::new(false));
        let host = ScriptedIdentitySigner::fixed().with_sign(move |k, _| {
            if so.swap(true, Ordering::SeqCst) {
                Err(ProtocolError::Generic(format!(
                    "{SIGNER_KEY_UNAVAILABLE_PREFIX}key {} went away",
                    k.id()
                )))
            } else {
                Ok(BinaryData::new(vec![7; 65]))
            }
        });
        let attempts = SigningAttempts::new(&host);
        assert!(attempts.sign(key(&id, 1), b"preorder").await.is_ok());
        let second = attempts.sign(key(&id, 1), b"domain").await;
        assert!(
            second.is_err()
                && !attempts.passes_over(key(&id, 1), &second)
                && attempts.can_sign_with(key(&id, 1))
        );

        // 5. Non-matching error, wrapped prefix, other key's report, or Ok result do not pass over
        for msg in [
            "the signature failed".to_string(),
            format!("wrapped: {SIGNER_KEY_UNAVAILABLE_PREFIX}key 1"),
        ] {
            let host = ScriptedIdentitySigner::fixed()
                .with_sign(move |_, _| Err(ProtocolError::Generic(msg.clone())));
            let attempts = SigningAttempts::new(&host);
            let a = attempts.sign(key(&id, 1), b"tx").await;
            assert!(!attempts.passes_over(key(&id, 1), &a) && attempts.can_sign_with(key(&id, 1)));
        }
        let host = MismatchedStoredKeys::new(&[2]);
        let attempts = SigningAttempts::new(&host);
        let other = attempts.sign(key(&id, 2), b"tx").await;
        assert!(!attempts.passes_over(key(&id, 1), &other));
        let host = MismatchedStoredKeys::new(&[1]);
        let attempts = SigningAttempts::new(&host);
        assert!(attempts.sign(key(&id, 1), b"tx").await.is_err());
        assert!(!attempts.passes_over(key(&id, 1), &Ok::<(), ProtocolError>(())));
    }

    #[test]
    fn should_select_credit_contract_and_master_keys_with_exact_precedence() {
        let none = StoppedKeyTypes::none();
        // Basic availability & eligibility
        let mut id = identity(
            Purpose::AUTHENTICATION,
            SecurityLevel::HIGH,
            KeyType::ECDSA_HASH160,
        );
        let mut inelig = id.public_keys()[&2].clone();
        inelig.set_id(3);
        inelig.set_purpose(Purpose::ENCRYPTION);
        id.add_public_key(inelig);
        let sel = |i: &Identity, ids: &[u32]| {
            usable_signing_key(
                i,
                &available(ids),
                Purpose::AUTHENTICATION,
                &[SecurityLevel::HIGH],
                &[KeyType::ECDSA_HASH160],
                SigningScope::NonBatch,
                &none,
            )
            .map(|k| k.map(|k| k.id()))
        };
        assert_eq!(sel(&id, &[2, 3]).unwrap(), Some(2));
        assert_eq!(sel(&id, &[1, 2]).unwrap(), Some(1));
        assert_unavailable(sel(&id, &[3]).unwrap_err());
        id.public_keys_mut().retain(|k, _| *k == 3);
        assert_eq!(sel(&id, &[3]).unwrap(), None);

        // Disabled skipped; wrong purpose/level/type rejected
        let mut id = identity(
            Purpose::AUTHENTICATION,
            SecurityLevel::CRITICAL,
            KeyType::ECDSA_SECP256K1,
        );
        id.public_keys_mut().get_mut(&1).unwrap().set_disabled_at(1);
        assert_eq!(
            usable_signing_key(
                &id,
                &available(&[1, 2]),
                Purpose::AUTHENTICATION,
                &[SecurityLevel::CRITICAL],
                &[KeyType::ECDSA_SECP256K1],
                SigningScope::NonBatch,
                &none
            )
            .unwrap()
            .map(|k| k.id()),
            Some(2)
        );
        for (p, l, kt) in [
            (
                Purpose::TRANSFER,
                SecurityLevel::CRITICAL,
                KeyType::ECDSA_SECP256K1,
            ),
            (
                Purpose::AUTHENTICATION,
                SecurityLevel::HIGH,
                KeyType::ECDSA_SECP256K1,
            ),
            (
                Purpose::AUTHENTICATION,
                SecurityLevel::CRITICAL,
                KeyType::ECDSA_HASH160,
            ),
        ] {
            assert_eq!(
                usable_signing_key(
                    &id,
                    &available(&[1, 2]),
                    p,
                    &[l],
                    &[kt],
                    SigningScope::NonBatch,
                    &none
                )
                .unwrap(),
                None
            );
        }

        // Credit keys: CRITICAL only, verifiable types only, DIP-11 > BLS > HASH160 > ML-DSA, stopped last, OWNER fallback
        let mut cred = identity(
            Purpose::TRANSFER,
            SecurityLevel::HIGH,
            KeyType::ECDSA_HASH160,
        );
        let (mut crit, mut owner_h) = (
            cred.public_keys()[&2].clone(),
            cred.public_keys()[&2].clone(),
        );
        crit.set_id(3);
        crit.set_security_level(SecurityLevel::CRITICAL);
        owner_h.set_id(4);
        owner_h.set_purpose(Purpose::OWNER);
        cred.add_public_key(crit);
        cred.add_public_key(owner_h);
        assert_eq!(
            credit_signing_key(&cred, None, &available(&[1, 2, 3, 4]), true, &none)
                .unwrap()
                .id(),
            3
        );
        for kid in [1, 4] {
            assert!(matches!(
                credit_signing_key(
                    &cred,
                    cred.public_keys().get(&kid),
                    &available(&[1, 2, 3, 4]),
                    true,
                    &none
                )
                .err()
                .as_ref()
                .and_then(signature_refusal_of),
                Some(SignatureError::InvalidSignaturePublicKeySecurityLevelError(
                    _
                ))
            ));
        }

        let mut unv = identity(
            Purpose::TRANSFER,
            SecurityLevel::CRITICAL,
            KeyType::ECDSA_HASH160,
        );
        unv.public_keys_mut()
            .get_mut(&1)
            .unwrap()
            .set_key_type(KeyType::BIP13_SCRIPT_HASH);
        unv.public_keys_mut()
            .get_mut(&2)
            .unwrap()
            .set_key_type(KeyType::EDDSA_25519_HASH160);
        let mut ok_k = unv.public_keys()[&2].clone();
        ok_k.set_id(3);
        ok_k.set_key_type(KeyType::ECDSA_HASH160);
        unv.add_public_key(ok_k);
        assert_eq!(
            credit_signing_key(&unv, None, &available(&[1, 2, 3]), false, &none)
                .unwrap()
                .id(),
            3
        );

        // ECDSA_SECP256K1 > BLS12_381 > ECDSA_HASH160 > ML_DSA_65
        assert_eq!(
            credit_signing_key(
                &transfer_keys_of_types([
                    (3, KeyType::ECDSA_HASH160),
                    (4, KeyType::ECDSA_SECP256K1)
                ]),
                None,
                &available(&[3, 4]),
                false,
                &none
            )
            .unwrap()
            .id(),
            4
        );
        assert_eq!(
            credit_signing_key(
                &transfer_keys_of_types([(3, KeyType::ML_DSA_65), (4, KeyType::ECDSA_HASH160)]),
                None,
                &available(&[3, 4]),
                false,
                &none
            )
            .unwrap()
            .id(),
            4
        );
        assert_eq!(
            credit_signing_key(
                &transfer_keys_of_types([(3, KeyType::ML_DSA_65), (4, KeyType::ECDSA_HASH160)]),
                None,
                &available(&[3]),
                false,
                &none
            )
            .unwrap()
            .id(),
            3
        );
        for ids in [[3, 4], [4, 3]] {
            assert_eq!(
                credit_signing_key(
                    &transfer_keys_of_types([
                        (ids[0], KeyType::BLS12_381),
                        (ids[1], KeyType::ECDSA_HASH160)
                    ]),
                    None,
                    &available(&[3, 4]),
                    false,
                    &none
                )
                .unwrap()
                .id(),
                ids[0]
            );
        }

        // Emergency switch skips stopped TRANSFER for non-stopped TRANSFER or OWNER
        let hash160_stopped = StoppedKeyTypes::new([KeyType::ECDSA_HASH160]);
        let tk = transfer_keys_of_types([(3, KeyType::ML_DSA_65), (4, KeyType::ECDSA_HASH160)]);
        assert_eq!(
            credit_signing_key(&tk, None, &available(&[3, 4]), false, &hash160_stopped)
                .unwrap()
                .id(),
            3
        );
        assert_eq!(
            credit_signing_key(&tk, None, &available(&[4]), false, &hash160_stopped)
                .unwrap()
                .id(),
            4
        );
        let mut with_owner =
            transfer_keys_of_types([(3, KeyType::ECDSA_HASH160), (4, KeyType::ECDSA_HASH160)]);
        with_owner.add_public_key(
            IdentityPublicKeyV0 {
                id: 5,
                purpose: Purpose::OWNER,
                security_level: SecurityLevel::CRITICAL,
                key_type: KeyType::ML_DSA_65,
                data: vec![5; KeyType::ML_DSA_65.default_size()].into(),
                ..Default::default()
            }
            .into(),
        );
        assert_eq!(
            credit_signing_key(&with_owner, None, &available(&[3, 4, 5]), true, &none)
                .unwrap()
                .id(),
            3
        );
        assert_eq!(
            credit_signing_key(
                &with_owner,
                None,
                &available(&[3, 4, 5]),
                true,
                &hash160_stopped
            )
            .unwrap()
            .id(),
            5
        );
        assert_eq!(
            credit_signing_key(
                &with_owner,
                None,
                &available(&[3, 4, 5]),
                false,
                &hash160_stopped
            )
            .unwrap()
            .id(),
            3
        );

        // Disabled TRANSFER skipped before OWNER fallback; missing vs unavailable; explicit credit key checks
        let mut dis_t = identity(
            Purpose::TRANSFER,
            SecurityLevel::CRITICAL,
            KeyType::ECDSA_HASH160,
        );
        let mut own = dis_t.public_keys()[&1].clone();
        own.set_id(0);
        own.set_purpose(Purpose::OWNER);
        dis_t.add_public_key(own);
        dis_t
            .public_keys_mut()
            .get_mut(&1)
            .unwrap()
            .set_disabled_at(1);
        assert_eq!(
            credit_signing_key(&dis_t, None, &available(&[0, 1, 2]), true, &none)
                .unwrap()
                .id(),
            2
        );
        assert_eq!(
            credit_signing_key(&dis_t, None, &available(&[0, 1]), true, &none)
                .unwrap()
                .id(),
            0
        );
        assert_unavailable(
            credit_signing_key(&dis_t, None, &available(&[1]), false, &none).unwrap_err(),
        );
        assert!(matches!(
            credit_signing_key(
                &dis_t,
                dis_t.public_keys().get(&1),
                &available(&[0, 1, 2]),
                true,
                &none
            )
            .err()
            .as_ref()
            .and_then(signature_refusal_of),
            Some(SignatureError::PublicKeyIsDisabledError(_))
        ));
        assert_eq!(
            credit_signing_key(
                &dis_t,
                dis_t.public_keys().get(&0),
                &available(&[0, 1, 2]),
                false,
                &none
            )
            .err()
            .as_ref()
            .and_then(refused_purposes),
            Some(vec![Purpose::TRANSFER])
        );
        assert_eq!(
            credit_signing_key(
                &dis_t,
                dis_t.public_keys().get(&0),
                &available(&[0, 1, 2]),
                true,
                &none
            )
            .unwrap()
            .id(),
            0
        );
        assert_unavailable(
            credit_signing_key(
                &dis_t,
                dis_t.public_keys().get(&2),
                &available(&[0]),
                true,
                &none,
            )
            .unwrap_err(),
        );

        let mut owner_only = identity(
            Purpose::OWNER,
            SecurityLevel::CRITICAL,
            KeyType::ECDSA_HASH160,
        );
        assert_missing(credit_signing_key(
            &owner_only,
            None,
            &available(&[1, 2]),
            false,
            &none,
        ));
        assert_unavailable(
            credit_signing_key(&owner_only, None, &available(&[]), true, &none).unwrap_err(),
        );
        owner_only.public_keys_mut().clear();
        assert_missing(credit_signing_key(
            &owner_only,
            None,
            &available(&[]),
            true,
            &none,
        ));

        // Contract & master signing keys
        let c_id = identity_of(vec![
            bound_key(
                1,
                SecurityLevel::CRITICAL,
                Some(ContractBounds::SingleContract {
                    id: Identifier::from([0x0C; 32]),
                }),
            ),
            auth_key(2, SecurityLevel::CRITICAL).with_limits(Some(1_000), None),
            auth_key(3, SecurityLevel::CRITICAL),
        ]);
        assert_eq!(
            contract_signing_key(
                &c_id,
                &KeyFilter(|_| true),
                &CONTRACT_UPDATE_SIGNING_LEVELS,
                &none
            )
            .unwrap()
            .map(|k| k.id()),
            Some(3)
        );
        let layout = identity_of(vec![
            auth_key(0, SecurityLevel::MASTER),
            auth_key(1, SecurityLevel::CRITICAL),
            auth_key(2, SecurityLevel::HIGH),
        ]);
        assert_eq!(
            contract_signing_key(
                &layout,
                &KeyFilter(|_| true),
                &CONTRACT_CREATE_SIGNING_LEVELS,
                &none
            )
            .unwrap()
            .map(|k| k.id()),
            Some(2)
        );
        assert_eq!(
            contract_signing_key(
                &layout,
                &KeyFilter(|_| true),
                &CONTRACT_UPDATE_SIGNING_LEVELS,
                &none
            )
            .unwrap()
            .map(|k| k.id()),
            Some(1)
        );
        assert_eq!(
            contract_signing_key(
                &identity_of(vec![
                    auth_key(0, SecurityLevel::MASTER),
                    auth_key(2, SecurityLevel::HIGH)
                ]),
                &KeyFilter(|_| true),
                &CONTRACT_UPDATE_SIGNING_LEVELS,
                &none
            )
            .unwrap(),
            None
        );

        let mut m = identity(
            Purpose::AUTHENTICATION,
            SecurityLevel::MASTER,
            KeyType::ECDSA_SECP256K1,
        );
        m.public_keys_mut().get_mut(&1).unwrap().set_disabled_at(1);
        assert_eq!(
            master_signing_key(&m, &available(&[1, 2]), &none)
                .unwrap()
                .map(|k| k.id()),
            Some(2)
        );
        assert_unavailable(master_signing_key(&m, &available(&[1]), &none).unwrap_err());
        m.public_keys_mut().retain(|k, _| *k == 1);
        assert_eq!(
            master_signing_key(&m, &available(&[1]), &none).unwrap(),
            None
        );
    }

    #[tokio::test]
    async fn should_handle_credit_operation_errors_key_fallback_and_lock_release() {
        let w = wallet_with_signing_keys().await;
        let t_id = identity(
            Purpose::TRANSFER,
            SecurityLevel::CRITICAL,
            KeyType::ECDSA_HASH160,
        );
        for explicit in [None, t_id.public_keys().get(&1)] {
            assert_unavailable(
                w.identity()
                    .transfer_credits_with_signer(
                        &t_id,
                        Identifier::from([2; 32]),
                        1,
                        explicit,
                        available(&[]),
                        None,
                    )
                    .await
                    .unwrap_err(),
            );
            assert_unavailable(
                w.identity()
                    .withdraw_credits_with_signer(&t_id, None, 1, explicit, available(&[]), None)
                    .await
                    .unwrap_err(),
            );
        }

        // Disabled-only TRANSFER key -> NoUsableSigningKey + NotSent
        let mut holder = identity(
            Purpose::TRANSFER,
            SecurityLevel::CRITICAL,
            KeyType::ECDSA_HASH160,
        );
        holder.public_keys_mut().remove(&2);
        holder
            .public_keys_mut()
            .get_mut(&1)
            .unwrap()
            .set_disabled_at(1);
        let hid = holder.id();
        let hw = wallet_with_identity(holder).await;
        let s = available(&[]);
        for err in [
            hw.identity()
                .transfer_credits_with_external_signer(
                    &hid,
                    &Identifier::from([2; 32]),
                    1,
                    &s,
                    None,
                )
                .await
                .unwrap_err(),
            hw.identity()
                .transfer_credits_to_addresses_with_external_signer(&hid, BTreeMap::new(), &s, None)
                .await
                .unwrap_err(),
            hw.identity()
                .withdraw_credits_with_external_signer(
                    &hid,
                    1,
                    &DashAddress::dummy(Network::Testnet, 1),
                    &s,
                    None,
                )
                .await
                .unwrap_err(),
        ] {
            assert!(
                matches!(&err, PlatformWalletError::NoUsableSigningKey { purposes, .. } if *purposes == [Purpose::TRANSFER])
            );
            assert_eq!(err.payment_delivery(), PaymentDelivery::NotSent);
        }

        // OWNER key refused for withdrawal to chosen address (automatic, explicit, unavailable, expired)
        let mut owner_id = identity(
            Purpose::OWNER,
            SecurityLevel::CRITICAL,
            KeyType::ECDSA_HASH160,
        );
        let to_addr = DashAddress::dummy(Network::Testnet, 1);
        let expected = ConsensusError::from(
            WithdrawalOutputScriptNotAllowedWhenSigningWithOwnerKeyError::new(
                CoreScript::new(to_addr.script_pubkey()),
                1,
            ),
        );
        assert_missing(
            w.identity()
                .withdraw_credits_with_signer(
                    &owner_id,
                    Some(to_addr.clone()),
                    1,
                    None,
                    available(&[1, 2]),
                    None,
                )
                .await
                .map(|_| owner_id.public_keys().get(&1).unwrap()),
        );
        let err = w
            .identity()
            .withdraw_credits_with_signer(
                &owner_id,
                Some(to_addr.clone()),
                1,
                owner_id.public_keys().get(&1),
                KeyFilter(|_| panic!("no signer query")),
                None,
            )
            .await
            .unwrap_err();
        assert_eq!(err.consensus_error(), Some(&expected));
        owner_id.add_public_key(
            owner_id.public_keys()[&1]
                .clone()
                .with_limits(None, Some(1)),
        );
        let err = w
            .identity()
            .withdraw_credits_with_signer(
                &owner_id,
                Some(to_addr),
                1,
                owner_id.public_keys().get(&1),
                available(&[1]),
                None,
            )
            .await
            .unwrap_err();
        assert_eq!(err.consensus_error(), Some(&expected));

        // Credit operation fallback to next key & explicit key not replaced
        let make_transfer_wallet = || async {
            let wallet = wallet_with_signing_keys_on(
                sdk_answering_the_identity_nonce().await,
                Arc::new(NoPlatformPersistence),
            )
            .await;
            wallet
                .identity()
                .write_managed(&Identifier::default(), |m| {
                    for kid in [3, 4] {
                        m.identity.add_public_key(
                            IdentityPublicKeyV0 {
                                id: kid,
                                purpose: Purpose::TRANSFER,
                                security_level: SecurityLevel::CRITICAL,
                                key_type: KeyType::ECDSA_SECP256K1,
                                data: vec![kid as u8; 33].into(),
                                ..Default::default()
                            }
                            .into(),
                        );
                    }
                })
                .await
                .unwrap();
            wallet
        };
        let (owner, other) = (Identifier::default(), Identifier::from([2; 32]));
        let s = MismatchedStoredKeys::new(&[3]);
        assert_sent_once_with_the_next_key(
            &s,
            &[3],
            4,
            &make_transfer_wallet()
                .await
                .identity()
                .transfer_credits_with_external_signer(&owner, &other, 1_000, &s, None)
                .await
                .unwrap_err(),
        );
        let s = MismatchedStoredKeys::new(&[3]);
        assert_sent_once_with_the_next_key(
            &s,
            &[3],
            4,
            &make_transfer_wallet()
                .await
                .identity()
                .transfer_credits_to_addresses_with_external_signer(
                    &owner,
                    [(PlatformAddress::P2pqkh([8; 32]), 1_000_000)].into(),
                    &s,
                    None,
                )
                .await
                .unwrap_err(),
        );
        let s = MismatchedStoredKeys::new(&[3]);
        assert_sent_once_with_the_next_key(
            &s,
            &[3],
            4,
            &make_transfer_wallet()
                .await
                .identity()
                .withdraw_credits_with_external_signer(&owner, 1_000_000, &core_address(), &s, None)
                .await
                .unwrap_err(),
        );

        let w1 = wallet_with_signing_keys_on(
            sdk_answering_the_identity_nonce().await,
            Arc::new(NoPlatformPersistence),
        )
        .await;
        let s = Arc::new(MismatchedStoredKeys::new(&[1]));
        assert_sent_once_with_the_next_key(
            &s,
            &[1],
            2,
            &w1.identity()
                .transfer_credits_with_signer(&t_id, other, 1_000, None, s.clone(), None)
                .await
                .unwrap_err(),
        );
        let w2 = wallet_with_signing_keys_on(
            sdk_answering_the_identity_nonce().await,
            Arc::new(NoPlatformPersistence),
        )
        .await;
        let s = Arc::new(MismatchedStoredKeys::new(&[1]));
        assert_sent_once_with_the_next_key(
            &s,
            &[1],
            2,
            &w2.identity()
                .withdraw_credits_with_signer(
                    &t_id,
                    Some(core_address()),
                    1_000_000,
                    None,
                    s.clone(),
                    None,
                )
                .await
                .unwrap_err(),
        );
        let w3 = wallet_with_signing_keys_on(
            sdk_answering_the_identity_nonce().await,
            Arc::new(NoPlatformPersistence),
        )
        .await;
        let s = Arc::new(MismatchedStoredKeys::new(&[1]));
        let err = w3
            .identity()
            .transfer_credits_with_signer(
                &t_id,
                other,
                1_000,
                t_id.public_keys().get(&1),
                s.clone(),
                None,
            )
            .await
            .unwrap_err();
        assert_eq!(s.asked(), vec![1]);
        assert_unavailable(err);

        // Typed NoUsableSigningKey errors for contract create/update & identity update, and profile lock release
        let high_id = identity(
            Purpose::AUTHENTICATION,
            SecurityLevel::HIGH,
            KeyType::ECDSA_SECP256K1,
        );
        let hid = high_id.id();
        let hw = wallet_with_identity(high_id.clone()).await;
        assert_no_usable_key(
            hw.identity()
                .update_data_contract_with_signer(
                    &hid,
                    &Identifier::from([0x0C; 32]),
                    "{}",
                    None,
                    None,
                    None,
                    None,
                    None,
                    None,
                    &KeyFilter(|_| true),
                )
                .await
                .unwrap_err(),
            hid,
            SecurityLevel::CRITICAL,
        );

        let med_id = identity(
            Purpose::AUTHENTICATION,
            SecurityLevel::MEDIUM,
            KeyType::ECDSA_SECP256K1,
        );
        let mid = med_id.id();
        let mw = wallet_with_identity(med_id).await;
        let err = mw
            .identity()
            .create_data_contract_with_signer(
                &mid,
                "{}",
                None,
                None,
                None,
                None,
                None,
                &KeyFilter(|_| true),
            )
            .await
            .unwrap_err();
        assert!(
            matches!(&err, PlatformWalletError::NoUsableSigningKey { security_levels, .. } if security_levels == &[SecurityLevel::CRITICAL, SecurityLevel::HIGH])
        );

        let mut sdk = SdkBuilder::new_mock().build().unwrap();
        sdk.mock()
            .expect_fetch::<Identity, Identifier>(hid, Some(high_id.clone()))
            .await
            .unwrap();
        let uw = wallet_with_identity_on(sdk, high_id).await;
        assert_no_usable_key(
            uw.identity()
                .update_identity_with_external_signer(
                    &hid,
                    vec![],
                    vec![],
                    &KeyFilter(|_| true),
                    None,
                )
                .await
                .unwrap_err(),
            hid,
            SecurityLevel::MASTER,
        );

        let lock_s = lock_checking_signer(w.identity());
        let err = w
            .identity()
            .dashpay()
            .create_profile_with_external_signer(
                &Identifier::default(),
                ProfileUpdate::default(),
                &lock_s,
            )
            .await
            .unwrap_err();
        assert!(err.to_string().contains("available to signer"), "{err}");
    }
}
