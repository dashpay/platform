//! Signer-aware identity key selection shared by wallet operations.

use crate::error::{PlatformWalletError, SIGNER_KEY_UNAVAILABLE_PREFIX};
use async_trait::async_trait;
use dpp::address_funds::AddressWitness;
use dpp::identity::accessors::IdentityGettersV0;
use dpp::identity::identity_public_key::accessors::v0::IdentityPublicKeyGettersV0;
use dpp::identity::signer::Signer;
use dpp::identity::{Identity, IdentityPublicKey, KeyID, KeyType, Purpose, SecurityLevel};
use dpp::platform_value::BinaryData;
use dpp::ProtocolError;
use std::collections::BTreeSet;
use std::future::Future;
use std::sync::Mutex;

/// Preserve the signer's unavailable-key discriminator through SDK and FFI errors.
pub(super) fn signing_key_unavailable(key: &IdentityPublicKey) -> dash_sdk::Error {
    ProtocolError::Generic(format!(
        "{SIGNER_KEY_UNAVAILABLE_PREFIX}Signing key {} is unavailable to signer",
        key.id()
    ))
    .into()
}

/// Whether `error` is a signer's report that it does not hold the key it was asked to sign
/// with: the reserved prefix at the start of a `ProtocolError::Generic`, never a mention of it
/// further in.
pub(super) fn reports_key_unavailable(error: &ProtocolError) -> bool {
    matches!(error, ProtocolError::Generic(message)
        if message.starts_with(SIGNER_KEY_UNAVAILABLE_PREFIX))
}

/// How a key selection failed, once a key was passed over: with no key left to choose, or
/// without finding out whether one is.
pub(crate) trait SelectionFailure {
    /// Whether the selection could not judge the keys that are left, because something it
    /// had to read first failed: the wallet's refusal before dispatch
    /// ([`PlatformWalletError::RefusedBeforeDispatch`]), as a failed read of a token
    /// contract's groups is reported. Every other failure after a key was passed over means
    /// no key is left: the signer can sign with none of the eligible ones, or none is
    /// eligible any more (the key passed over was disabled or expired meanwhile).
    fn could_not_find_out(&self) -> bool;
}

impl SelectionFailure for dash_sdk::Error {
    fn could_not_find_out(&self) -> bool {
        false
    }
}

impl SelectionFailure for PlatformWalletError {
    fn could_not_find_out(&self) -> bool {
        matches!(self, PlatformWalletError::RefusedBeforeDispatch { .. })
    }
}

/// The host signer as one operation sees it: a key the signer reported unavailable when asked
/// to sign is not offered again in that operation.
///
/// A host's `can_sign_with` confirms that a private key is stored for the key and can be read.
/// It does not check that the stored private key is the key's, which could prompt for the
/// device credential. Signing with one that is not ends in the signer's key-unavailable error,
/// and the next eligible key may still sign. An operation that chooses its key itself selects
/// through this signer and signs through it, with
/// [`sign_with_a_usable_key`](Self::sign_with_a_usable_key).
///
/// A key is passed over only when it produced no signature in the operation. Every state
/// transition these operations broadcast carries the selected key's signature, so nothing
/// was broadcast in an attempt whose key is passed over, and the next attempt cannot send
/// anything a second time.
pub(crate) struct SigningAttempts<'a, S: ?Sized> {
    signer: &'a S,
    keys: Mutex<AttemptedKeys>,
}

#[derive(Default)]
struct AttemptedKeys {
    /// Keys that produced a signature in this operation.
    signed: BTreeSet<KeyID>,
    /// Keys the signer reported unavailable before they produced a signature.
    unavailable: BTreeSet<KeyID>,
    /// The key the last such report was about, until [`SigningAttempts::passes_over`] reads it.
    reported: Option<KeyID>,
}

impl<'a, S: ?Sized> SigningAttempts<'a, S> {
    pub(crate) fn new(signer: &'a S) -> Self {
        Self {
            signer,
            keys: Mutex::default(),
        }
    }

    /// Runs an operation that chooses its own signing key: `select` chooses among the keys
    /// this signer offers, and `submit` builds, signs and sends with the key chosen. Both ask
    /// this signer, not the host's.
    ///
    /// When `submit` fails and the key is [passed over](Self::passes_over), nothing was sent,
    /// and `submit` runs again with the next key `select` chooses. When `select` then has no
    /// key left, the failed attempt is the result: the signer's own report about the key, as
    /// before. When `select` could not find out ([`SelectionFailure`]), because a read it
    /// needs to judge the next key failed, that failure is the result. Any other outcome of
    /// `submit` is the result at once, and `select` failing before anything was signed ends
    /// the operation as it always did.
    ///
    /// A `submit` that reserves its own identity nonce before it signs, as the SDK's write
    /// calls do, leaves that nonce unused for each key passed over: the SDK's nonce cache
    /// does not take a reservation back. Platform accepts the gap, as it did for the one
    /// nonce a failed signature already cost. An operation that reads its nonce itself
    /// passes the same one to every attempt.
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
        let first = select().await?;
        self.sign_with_a_usable_key_after(first, select, submit)
            .await
    }

    /// [`sign_with_a_usable_key`](Self::sign_with_a_usable_key) for an operation that chose
    /// its `first` key earlier, through this signer, to refuse a missing key before its
    /// other work: `select` is asked only for the keys after it.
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
            let attempt = submit(key.clone()).await;
            if !self.passes_over(&key, &attempt) {
                return attempt;
            }
            match select().await {
                Ok(next) => key = next,
                Err(failure) if failure.could_not_find_out() => return Err(failure),
                Err(_no_key_left) => return attempt,
            }
        }
    }

    /// Whether the failed `attempt`, signed with `key`, sent nothing and may be made again with
    /// the next eligible key: the signer reported `key` unavailable in it, and `key` produced no
    /// signature in the operation. `key` is then no longer offered by `can_sign_with`. `false`
    /// for an attempt that succeeded, for one that failed for any other reason, and for a key
    /// already passed over, so a selection that offers it again ends the operation.
    fn passes_over<T, E>(&self, key: &IdentityPublicKey, attempt: &Result<T, E>) -> bool {
        let reported = self.keys().reported.take();
        attempt.is_err() && reported == Some(key.id())
    }

    fn keys(&self) -> std::sync::MutexGuard<'_, AttemptedKeys> {
        self.keys.lock().unwrap_or_else(|e| e.into_inner())
    }
}

impl<S: ?Sized> std::fmt::Debug for SigningAttempts<'_, S> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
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
                // A key reported a second time was offered again by a selection that does
                // not ask `can_sign_with`: it is not reported, so the operation ends.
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
        // The record is read before the host is asked: its answer can take a while.
        if self.keys().unavailable.contains(&key.id()) {
            return false;
        }
        self.signer.can_sign_with(key)
    }
}

/// `key` itself, or the signer-unavailable error when `signer` cannot sign with it.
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

/// The first of the eligible `keys` that `signer` can sign with.
/// `Ok(None)` means no eligible key; `Err` means eligible keys are unavailable.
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

/// Signer-aware `get_first_public_key_matching`: key-ID order, same eligibility policy.
/// Call on an identity snapshot, outside wallet manager guards.
/// `Ok(None)` means no eligible key; `Err` means eligible keys are unavailable.
pub(super) trait AvailableSigningKey {
    fn available_signing_key(
        &self,
        signer: &impl Signer<IdentityPublicKey>,
        purpose: Purpose,
        security_levels: &[SecurityLevel],
        key_types: &[KeyType],
        allow_disabled: bool,
    ) -> Result<Option<&IdentityPublicKey>, dash_sdk::Error>;
}

impl AvailableSigningKey for Identity {
    fn available_signing_key(
        &self,
        signer: &impl Signer<IdentityPublicKey>,
        purpose: Purpose,
        security_levels: &[SecurityLevel],
        key_types: &[KeyType],
        allow_disabled: bool,
    ) -> Result<Option<&IdentityPublicKey>, dash_sdk::Error> {
        let eligible = self.public_keys().values().filter(|key| {
            key.purpose() == purpose
                && security_levels.contains(&key.security_level())
                && key_types.contains(&key.key_type())
                && (allow_disabled || !key.is_disabled())
        });
        first_available(eligible, signer)
    }
}

/// Respect explicit keys; automatic withdrawals exhaust TRANSFER before OWNER.
pub(super) fn credit_signing_key<'a>(
    identity: &'a Identity,
    explicit: Option<&'a IdentityPublicKey>,
    signer: &impl Signer<IdentityPublicKey>,
    allow_owner: bool,
) -> Result<&'a IdentityPublicKey, dash_sdk::Error> {
    if let Some(key) = explicit {
        return require_available(key, signer);
    }
    let mut unavailable = None;
    for purpose in [Purpose::TRANSFER]
        .into_iter()
        .chain(allow_owner.then_some(Purpose::OWNER))
    {
        match identity.available_signing_key(
            signer,
            purpose,
            &SecurityLevel::full_range(),
            &KeyType::all_key_types(),
            true,
        ) {
            Ok(Some(key)) => return Ok(key),
            Ok(None) => {}
            Err(error) => {
                unavailable.get_or_insert(error);
            }
        }
    }
    Err(unavailable.unwrap_or_else(|| {
        ProtocolError::DesiredKeyWithTypePurposeSecurityLevelMissing(
            "No requested credit signing key available to signer".to_string(),
        )
        .into()
    }))
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;
    use dpp::identity::identity_public_key::accessors::v0::IdentityPublicKeySettersV0;
    use dpp::identity::identity_public_key::v0::IdentityPublicKeyV0;
    use dpp::prelude::Identifier;
    use dpp::version::PlatformVersion;

    /// Test signer that can sign with the keys `F` accepts; selection must never sign.
    pub(crate) struct KeyFilter<F: Fn(&IdentityPublicKey) -> bool>(pub F);

    impl<F: Fn(&IdentityPublicKey) -> bool> std::fmt::Debug for KeyFilter<F> {
        fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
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

    /// A host signer whose stored private key for each of the `mismatched` keys is not that
    /// key's. Like the hosts, it reports every key available, since that check does not read
    /// the private key; asked to sign with a mismatched key it answers with the signer's
    /// key-unavailable error, and it signs with any other key. It records each key it was
    /// asked to sign with, in order.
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

        /// The keys it was asked to sign with, in order.
        pub(crate) fn asked(&self) -> Vec<KeyID> {
            self.asked.lock().unwrap().clone()
        }
    }

    #[async_trait]
    impl Signer<IdentityPublicKey> for MismatchedStoredKeys {
        async fn sign(
            &self,
            key: &IdentityPublicKey,
            _: &[u8],
        ) -> Result<BinaryData, ProtocolError> {
            self.asked.lock().unwrap().push(key.id());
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

    /// A host signer like [`MismatchedStoredKeys`] refusing key 1, during whose refusal the
    /// wallet's copy of the default identity changes: the key `disables` is disabled, as an
    /// identity update landing meanwhile leaves it.
    #[derive(Debug)]
    pub(crate) struct DisablesAKeyWhileRefusingKey1 {
        pub(crate) wallet: std::sync::Arc<crate::PlatformWallet>,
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
            self.asked.lock().unwrap().push(key.id());
            if key.id() != 1 {
                return Ok(BinaryData::new(vec![7; 65]));
            }
            let identity_wallet = self.wallet.identity();
            let mut wm = identity_wallet.wallet_manager.write().await;
            wm.get_wallet_info_mut(&identity_wallet.wallet_id)
                .unwrap()
                .identity_manager
                .managed_identity_mut(&Identifier::default())
                .unwrap()
                .identity
                .public_keys_mut()
                .get_mut(&self.disables)
                .unwrap()
                .set_disabled_at(1);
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

    /// [`wallet_with_signing_keys_on`] whose identity also holds key 3, a third unbound
    /// CRITICAL AUTHENTICATION key, with a signer that disables key 2 as it refuses key 1.
    pub(crate) async fn wallet_and_signer_disabling_key_2(
        sdk: dash_sdk::Sdk,
    ) -> (
        std::sync::Arc<crate::PlatformWallet>,
        DisablesAKeyWhileRefusingKey1,
    ) {
        let wallet = wallet_with_signing_keys_on(
            sdk,
            std::sync::Arc::new(crate::wallet::persister::NoPlatformPersistence),
        )
        .await;
        {
            let identity_wallet = wallet.identity();
            let mut wm = identity_wallet.wallet_manager.write().await;
            wm.get_wallet_info_mut(&identity_wallet.wallet_id)
                .unwrap()
                .identity_manager
                .managed_identity_mut(&Identifier::default())
                .unwrap()
                .identity
                .add_public_key(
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
        }
        let signer = DisablesAKeyWhileRefusingKey1 {
            wallet: std::sync::Arc::clone(&wallet),
            disables: 2,
            asked: Mutex::default(),
        };
        (wallet, signer)
    }

    /// Asserts that an operation run with `signer` on a mock SDK that answers no broadcast
    /// passed over `passed_over` and sent one state transition, signed with `signed_with`.
    ///
    /// The mock refuses the first state transition it is sent, which ends the operation with
    /// `error`. The signer was asked for one signature per key passed over, each refused, and
    /// then for one signature of `signed_with`, so nothing was signed, and so nothing sent,
    /// before that one: a transition sent earlier would have ended the operation before
    /// `signed_with` was asked.
    pub(crate) fn assert_sent_once_with_the_next_key(
        signer: &MismatchedStoredKeys,
        passed_over: &[KeyID],
        signed_with: KeyID,
        error: &impl std::fmt::Debug,
    ) {
        let expected: Vec<KeyID> = passed_over.iter().copied().chain([signed_with]).collect();
        assert_eq!(signer.asked(), expected, "{error:?}");
        assert!(
            format!("{error:?}").contains("BroadcastStateTransitionRequest"),
            "expected the mock's refusal of the one broadcast, got {error:?}"
        );
    }

    /// A signer available only for the listed key ids.
    pub(crate) fn available(
        ids: &[u32],
    ) -> KeyFilter<impl Fn(&IdentityPublicKey) -> bool + Send + Sync + '_> {
        KeyFilter(move |key| ids.contains(&key.id()))
    }

    /// A signer with no available keys that asserts the wallet manager lock is free.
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
        let mut identity = Identity::default_versioned(PlatformVersion::latest()).unwrap();
        for id in [1, 2] {
            identity.add_public_key(
                IdentityPublicKeyV0 {
                    id,
                    purpose,
                    security_level: level,
                    key_type,
                    data: vec![id as u8; key_type.default_size()].into(),
                    ..Default::default()
                }
                .into(),
            );
        }
        identity
    }

    fn assert_unavailable(error: dash_sdk::Error) {
        assert!(
            matches!(error, dash_sdk::Error::Protocol(ProtocolError::Generic(ref message))
            if message.starts_with(SIGNER_KEY_UNAVAILABLE_PREFIX)),
            "{error:?}"
        );
    }

    fn assert_missing(result: Result<&IdentityPublicKey, dash_sdk::Error>) {
        assert!(
            matches!(
                result,
                Err(dash_sdk::Error::Protocol(
                    ProtocolError::DesiredKeyWithTypePurposeSecurityLevelMissing(_)
                ))
            ),
            "{result:?}"
        );
    }

    fn key(identity: &Identity, id: KeyID) -> &IdentityPublicKey {
        identity.public_keys().get(&id).unwrap()
    }

    fn two_authentication_keys() -> Identity {
        identity(
            Purpose::AUTHENTICATION,
            SecurityLevel::CRITICAL,
            KeyType::ECDSA_SECP256K1,
        )
    }

    /// A key the signer reports unavailable when asked to sign, before it signed anything, is
    /// passed over once: the failed attempt may be made again, and the key is no longer
    /// offered, so the selection moves to the next one.
    #[tokio::test]
    async fn should_pass_over_a_key_reported_unavailable_before_it_signed() {
        let identity = two_authentication_keys();
        let host = MismatchedStoredKeys::new(&[1]);
        let attempts = SigningAttempts::new(&host);
        assert!(attempts.can_sign_with(key(&identity, 1)));

        let attempt = attempts.sign(key(&identity, 1), b"transition").await;
        assert!(attempts.passes_over(key(&identity, 1), &attempt));
        assert!(!attempts.can_sign_with(key(&identity, 1)));
        assert!(attempts.can_sign_with(key(&identity, 2)));
        let chosen = identity.available_signing_key(
            &attempts,
            Purpose::AUTHENTICATION,
            &[SecurityLevel::CRITICAL],
            &[KeyType::ECDSA_SECP256K1],
            false,
        );
        assert_eq!(chosen.unwrap().map(|key| key.id()), Some(2));

        // The report is read once, and a key offered again by a selection that did not ask
        // is not passed over a second time: the operation ends.
        assert!(!attempts.passes_over(key(&identity, 1), &attempt));
        let again = attempts.sign(key(&identity, 1), b"transition").await;
        assert!(!attempts.passes_over(key(&identity, 1), &again));
    }

    /// When every eligible key was passed over, the selection ends in the same
    /// signer-unavailable error it gives when the signer holds none of them.
    #[tokio::test]
    async fn should_end_in_the_unavailable_error_when_every_key_was_passed_over() {
        let identity = two_authentication_keys();
        let host = MismatchedStoredKeys::new(&[1, 2]);
        let attempts = SigningAttempts::new(&host);
        for id in [1, 2] {
            let attempt = attempts.sign(key(&identity, id), b"transition").await;
            assert!(attempts.passes_over(key(&identity, id), &attempt));
        }
        let chosen = identity.available_signing_key(
            &attempts,
            Purpose::AUTHENTICATION,
            &[SecurityLevel::CRITICAL],
            &[KeyType::ECDSA_SECP256K1],
            false,
        );
        assert_unavailable(chosen.unwrap_err());
    }

    /// A key that produced a signature in the operation is never passed over: what it signed
    /// may have been sent. A signer that signs with a key once and then reports it
    /// unavailable ends the operation with that error.
    #[tokio::test]
    async fn should_not_pass_over_a_key_that_already_signed() {
        #[derive(Debug, Default)]
        struct SignsOnce(Mutex<bool>);
        #[async_trait]
        impl Signer<IdentityPublicKey> for SignsOnce {
            async fn sign(
                &self,
                key: &IdentityPublicKey,
                _: &[u8],
            ) -> Result<BinaryData, ProtocolError> {
                if std::mem::replace(&mut *self.0.lock().unwrap(), true) {
                    Err(signing_key_unavailable_protocol_error(key))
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
        fn signing_key_unavailable_protocol_error(key: &IdentityPublicKey) -> ProtocolError {
            ProtocolError::Generic(format!(
                "{SIGNER_KEY_UNAVAILABLE_PREFIX}key {} went away",
                key.id()
            ))
        }

        let identity = two_authentication_keys();
        let host = SignsOnce::default();
        let attempts = SigningAttempts::new(&host);
        assert!(attempts.sign(key(&identity, 1), b"preorder").await.is_ok());
        let second = attempts.sign(key(&identity, 1), b"domain").await;
        assert!(second.is_err());
        assert!(!attempts.passes_over(key(&identity, 1), &second));
        assert!(attempts.can_sign_with(key(&identity, 1)));
    }

    /// Only the selected key's own report passes it over: not a failure of another kind, not
    /// a mention of the marker further into a message, not a report about another key (an
    /// identity update also signs with each key it adds), and not an attempt that succeeded.
    #[tokio::test]
    async fn should_pass_over_only_for_the_selected_keys_own_unavailable_report() {
        #[derive(Debug)]
        struct FailsWith(fn() -> ProtocolError);
        #[async_trait]
        impl Signer<IdentityPublicKey> for FailsWith {
            async fn sign(
                &self,
                _: &IdentityPublicKey,
                _: &[u8],
            ) -> Result<BinaryData, ProtocolError> {
                Err((self.0)())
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

        let identity = two_authentication_keys();
        for failure in [
            (|| ProtocolError::Generic("the signature failed".to_string())) as fn() -> _,
            || ProtocolError::Generic(format!("wrapped: {SIGNER_KEY_UNAVAILABLE_PREFIX}key 1")),
        ] {
            let host = FailsWith(failure);
            let attempts = SigningAttempts::new(&host);
            let attempt = attempts.sign(key(&identity, 1), b"transition").await;
            assert!(!attempts.passes_over(key(&identity, 1), &attempt));
            assert!(attempts.can_sign_with(key(&identity, 1)));
        }

        let host = MismatchedStoredKeys::new(&[2]);
        let attempts = SigningAttempts::new(&host);
        let added_key = attempts.sign(key(&identity, 2), b"transition").await;
        assert!(!attempts.passes_over(key(&identity, 1), &added_key));

        let host = MismatchedStoredKeys::new(&[1]);
        let attempts = SigningAttempts::new(&host);
        assert!(attempts
            .sign(key(&identity, 1), b"transition")
            .await
            .is_err());
        assert!(!attempts.passes_over(key(&identity, 1), &Ok::<(), ProtocolError>(())));
    }

    #[test]
    fn should_skip_unavailable_keys_and_distinguish_them_from_ineligible_keys() {
        let mut identity = identity(
            Purpose::AUTHENTICATION,
            SecurityLevel::HIGH,
            KeyType::ECDSA_HASH160,
        );
        let mut ineligible = identity.public_keys().get(&2).unwrap().clone();
        ineligible.set_id(3);
        ineligible.set_purpose(Purpose::ENCRYPTION);
        identity.add_public_key(ineligible);
        let select = |identity: &Identity, ids: &[u32]| {
            identity
                .available_signing_key(
                    &available(ids),
                    Purpose::AUTHENTICATION,
                    &[SecurityLevel::HIGH],
                    &[KeyType::ECDSA_HASH160],
                    false,
                )
                .map(|key| key.map(|key| key.id()))
        };
        assert_eq!(select(&identity, &[2, 3]).unwrap(), Some(2));
        assert_eq!(select(&identity, &[1, 2]).unwrap(), Some(1));
        assert_unavailable(select(&identity, &[3]).unwrap_err());
        identity.public_keys_mut().retain(|id, _| *id == 3);
        assert_eq!(select(&identity, &[3]).unwrap(), None);
    }

    #[test]
    fn should_not_relax_eligibility_for_available_keys() {
        use KeyType::{ECDSA_HASH160 as HASH160, ECDSA_SECP256K1 as SECP};
        use Purpose::{AUTHENTICATION as AUTH, TRANSFER};
        use SecurityLevel::{CRITICAL, HIGH};
        let mut identity = identity(AUTH, CRITICAL, SECP);
        let key = identity.public_keys_mut().get_mut(&1).unwrap();
        key.set_disabled_at(1);
        let select = |purpose, level, key_type| {
            let signer = available(&[1, 2]);
            let key =
                identity.available_signing_key(&signer, purpose, &[level], &[key_type], false);
            key.unwrap().map(|k| k.id())
        };
        assert_eq!(
            select(AUTH, CRITICAL, SECP),
            Some(2),
            "disabled key 1 is skipped"
        );
        for (purpose, level, key_type) in [
            (TRANSFER, CRITICAL, SECP),
            (AUTH, HIGH, SECP),
            (AUTH, CRITICAL, HASH160),
        ] {
            assert_eq!(select(purpose, level, key_type), None);
        }
    }

    #[test]
    fn should_exhaust_transfer_keys_including_disabled_before_owner_fallback() {
        let mut identity = identity(
            Purpose::TRANSFER,
            SecurityLevel::CRITICAL,
            KeyType::ECDSA_HASH160,
        );
        let mut owner = identity.public_keys().get(&1).unwrap().clone();
        owner.set_id(0);
        owner.set_purpose(Purpose::OWNER);
        identity.add_public_key(owner);
        identity
            .public_keys_mut()
            .get_mut(&1)
            .unwrap()
            .set_disabled_at(1);
        let select = |ids: &[u32], allow_owner| {
            credit_signing_key(&identity, None, &available(ids), allow_owner).map(|k| k.id())
        };
        assert_eq!(select(&[0, 1], true).unwrap(), 1);
        assert_eq!(select(&[0, 2], true).unwrap(), 2);
        assert_eq!(select(&[0], true).unwrap(), 0);
        assert_unavailable(select(&[0], false).unwrap_err());
    }

    #[test]
    fn should_distinguish_unavailable_credit_keys_from_missing_purposes() {
        let mut identity = identity(
            Purpose::OWNER,
            SecurityLevel::CRITICAL,
            KeyType::ECDSA_HASH160,
        );
        assert_missing(credit_signing_key(
            &identity,
            None,
            &available(&[1, 2]),
            false,
        ));
        assert_unavailable(credit_signing_key(&identity, None, &available(&[]), true).unwrap_err());
        identity.public_keys_mut().clear();
        for allow_owner in [false, true] {
            assert_missing(credit_signing_key(
                &identity,
                None,
                &available(&[]),
                allow_owner,
            ));
        }
    }

    #[test]
    fn should_not_substitute_an_explicit_credit_key() {
        let identity = identity(
            Purpose::TRANSFER,
            SecurityLevel::CRITICAL,
            KeyType::ECDSA_HASH160,
        );
        let first = identity.public_keys().get(&1).unwrap();
        let second = identity.public_keys().get(&2).unwrap();
        assert_unavailable(
            credit_signing_key(&identity, Some(first), &available(&[2]), true).unwrap_err(),
        );
        assert_eq!(
            credit_signing_key(&identity, Some(second), &available(&[1, 2]), false).unwrap(),
            second
        );
    }

    #[tokio::test]
    async fn should_surface_unavailable_signer_from_credit_operations() {
        let wallet = wallet_with_signing_keys().await;
        let identity = identity(
            Purpose::TRANSFER,
            SecurityLevel::CRITICAL,
            KeyType::ECDSA_HASH160,
        );
        for explicit in [None, identity.public_keys().get(&1)] {
            let transfer = wallet.identity().transfer_credits_with_signer(
                &identity,
                Identifier::from([2; 32]),
                1,
                explicit,
                available(&[]),
                None,
            );
            assert_unavailable(transfer.await.unwrap_err());
            let withdraw = wallet.identity().withdraw_credits_with_signer(
                &identity,
                None,
                1,
                explicit,
                available(&[]),
                None,
            );
            assert_unavailable(withdraw.await.unwrap_err());
        }
    }

    /// [`wallet_with_signing_keys_on`] whose identity also holds the TRANSFER keys 3 and 4,
    /// on a mock SDK that answers the read of the identity's nonce and no broadcast.
    async fn wallet_with_transfer_keys() -> std::sync::Arc<crate::PlatformWallet> {
        let wallet = wallet_with_signing_keys_on(
            sdk_answering_the_identity_nonce().await,
            std::sync::Arc::new(crate::wallet::persister::NoPlatformPersistence),
        )
        .await;
        {
            let identity_wallet = wallet.identity();
            let mut wm = identity_wallet.wallet_manager.write().await;
            let managed = wm
                .get_wallet_info_mut(&identity_wallet.wallet_id)
                .unwrap()
                .identity_manager
                .managed_identity_mut(&Identifier::default())
                .unwrap();
            for id in [3, 4] {
                managed.identity.add_public_key(
                    IdentityPublicKeyV0 {
                        id,
                        purpose: Purpose::TRANSFER,
                        security_level: SecurityLevel::CRITICAL,
                        key_type: KeyType::ECDSA_SECP256K1,
                        data: vec![id as u8; KeyType::ECDSA_SECP256K1.default_size()].into(),
                        ..Default::default()
                    }
                    .into(),
                );
            }
        }
        wallet
    }

    /// A mock SDK that answers the read of the default identity's nonce and no broadcast.
    async fn sdk_answering_the_identity_nonce() -> dash_sdk::Sdk {
        let mut sdk = dash_sdk::SdkBuilder::new_mock()
            .with_version(PlatformVersion::latest())
            .build()
            .unwrap();
        sdk.mock()
            .expect_fetch(
                Identifier::default(),
                Some(dash_sdk::query_types::IdentityNonceFetcher(3)),
            )
            .await
            .expect("expects the nonce read");
        sdk
    }

    /// A testnet Core address: the pay-to-key-hash address of the curve's generator point.
    fn core_address() -> dashcore::Address {
        let generator = [
            0x02, 0x79, 0xBE, 0x66, 0x7E, 0xF9, 0xDC, 0xBB, 0xAC, 0x55, 0xA0, 0x62, 0x95, 0xCE,
            0x87, 0x0B, 0x07, 0x02, 0x9B, 0xFC, 0xDB, 0x2D, 0xCE, 0x28, 0xD9, 0x59, 0xF2, 0x81,
            0x5B, 0x16, 0xF8, 0x17, 0x98,
        ];
        let public = dashcore::PublicKey::from_slice(&generator).expect("the generator point");
        dashcore::Address::p2pkh(&public, dashcore::Network::Testnet)
    }

    /// Every credit operation that chooses its key passes over a TRANSFER key whose stored
    /// private key is not the key's and signs with the next one. Nothing is sent with the
    /// first key, and one state transition is sent with the second: see
    /// [`assert_sent_once_with_the_next_key`].
    #[tokio::test]
    async fn should_send_each_credit_operation_once_signed_with_the_next_key() {
        let owner = Identifier::default();
        let other = Identifier::from([2; 32]);

        let wallet = wallet_with_transfer_keys().await;
        let signer = MismatchedStoredKeys::new(&[3]);
        let error = wallet
            .identity()
            .transfer_credits_with_external_signer(&owner, &other, 1_000, &signer, None)
            .await
            .unwrap_err();
        assert_sent_once_with_the_next_key(&signer, &[3], 4, &("transfer", error));

        let wallet = wallet_with_transfer_keys().await;
        let signer = MismatchedStoredKeys::new(&[3]);
        let error = wallet
            .identity()
            .transfer_credits_to_addresses_with_external_signer(
                &owner,
                [(
                    dpp::address_funds::PlatformAddress::P2pqkh([8; 32]),
                    1_000_000,
                )]
                .into(),
                &signer,
                None,
            )
            .await
            .unwrap_err();
        assert_sent_once_with_the_next_key(&signer, &[3], 4, &("transfer to addresses", error));

        let wallet = wallet_with_transfer_keys().await;
        let signer = MismatchedStoredKeys::new(&[3]);
        let error = wallet
            .identity()
            .withdraw_credits_with_external_signer(
                &owner,
                1_000_000,
                &core_address(),
                &signer,
                None,
            )
            .await
            .unwrap_err();
        assert_sent_once_with_the_next_key(&signer, &[3], 4, &("withdrawal", error));

        // The same two operations given the identity, with no key named: TRANSFER keys 1
        // and 2.
        let identity = identity(
            Purpose::TRANSFER,
            SecurityLevel::CRITICAL,
            KeyType::ECDSA_HASH160,
        );
        let wallet = wallet_with_signing_keys_on(
            sdk_answering_the_identity_nonce().await,
            std::sync::Arc::new(crate::wallet::persister::NoPlatformPersistence),
        )
        .await;
        let signer = std::sync::Arc::new(MismatchedStoredKeys::new(&[1]));
        let error = wallet
            .identity()
            .transfer_credits_with_signer(&identity, other, 1_000, None, signer.clone(), None)
            .await
            .unwrap_err();
        assert_sent_once_with_the_next_key(&signer, &[1], 2, &("transfer given", error));

        let wallet = wallet_with_signing_keys_on(
            sdk_answering_the_identity_nonce().await,
            std::sync::Arc::new(crate::wallet::persister::NoPlatformPersistence),
        )
        .await;
        let signer = std::sync::Arc::new(MismatchedStoredKeys::new(&[1]));
        let error = wallet
            .identity()
            .withdraw_credits_with_signer(
                &identity,
                Some(core_address()),
                1_000_000,
                None,
                signer.clone(),
                None,
            )
            .await
            .unwrap_err();
        assert_sent_once_with_the_next_key(&signer, &[1], 2, &("withdrawal given", error));
    }

    /// A key the caller names is never replaced: when the signer reports it unavailable,
    /// the operation ends with the signer's own report, no other key is asked, and nothing
    /// is sent.
    #[tokio::test]
    async fn should_not_replace_a_named_credit_key_the_signer_reports_unavailable() {
        let identity = identity(
            Purpose::TRANSFER,
            SecurityLevel::CRITICAL,
            KeyType::ECDSA_HASH160,
        );
        let named = identity.public_keys().get(&1);
        let wallet = wallet_with_signing_keys_on(
            sdk_answering_the_identity_nonce().await,
            std::sync::Arc::new(crate::wallet::persister::NoPlatformPersistence),
        )
        .await;
        let signer = std::sync::Arc::new(MismatchedStoredKeys::new(&[1]));
        let error = wallet
            .identity()
            .transfer_credits_with_signer(
                &identity,
                Identifier::from([2; 32]),
                1_000,
                named,
                signer.clone(),
                None,
            )
            .await
            .unwrap_err();
        assert_eq!(signer.asked(), vec![1]);
        assert!(
            matches!(&error, dash_sdk::Error::Protocol(ProtocolError::Generic(message))
                if message.starts_with(SIGNER_KEY_UNAVAILABLE_PREFIX)
                    && message.contains("the stored private key is not key 1's")),
            "{error:?}"
        );
    }

    /// Records every changeset, so a test can read what reached the store.
    #[derive(Default)]
    pub(crate) struct CapturingStore(
        std::sync::Mutex<Vec<crate::changeset::PlatformWalletChangeSet>>,
    );

    impl crate::changeset::PlatformWalletPersistence for CapturingStore {
        fn store(
            &self,
            _: crate::wallet::platform_wallet::WalletId,
            changeset: crate::changeset::PlatformWalletChangeSet,
        ) -> Result<(), crate::changeset::PersistenceError> {
            self.0.lock().unwrap().push(changeset);
            Ok(())
        }
        fn flush(
            &self,
            _: crate::wallet::platform_wallet::WalletId,
        ) -> Result<(), crate::changeset::PersistenceError> {
            Ok(())
        }
        fn load(
            &self,
        ) -> Result<crate::changeset::ClientStartState, crate::changeset::PersistenceError>
        {
            Ok(Default::default())
        }
    }

    impl CapturingStore {
        /// Every changeset stored so far, removed from the record.
        pub(crate) fn take(&self) -> Vec<crate::changeset::PlatformWalletChangeSet> {
            std::mem::take(&mut *self.0.lock().unwrap())
        }

        /// The last key row stored for `key_id`.
        pub(crate) fn stored_key(
            &self,
            identity_id: Identifier,
            key_id: dpp::identity::KeyID,
        ) -> Option<crate::changeset::IdentityKeyEntry> {
            self.0
                .lock()
                .unwrap()
                .iter()
                .rev()
                .filter_map(|changeset| changeset.identity_keys.as_ref())
                .find_map(|keys| keys.upserts.get(&(identity_id, key_id)).cloned())
        }
    }

    pub(crate) async fn wallet_with_signing_keys() -> std::sync::Arc<crate::PlatformWallet> {
        wallet_with_signing_keys_on(
            dash_sdk::SdkBuilder::new_mock().build().unwrap(),
            std::sync::Arc::new(crate::wallet::persister::NoPlatformPersistence),
        )
        .await
    }

    /// [`wallet_with_signing_keys`] on a given SDK and store, for a test
    /// that sets mock expectations first or reads what was persisted.
    pub(crate) async fn wallet_with_signing_keys_on<P>(
        sdk: dash_sdk::Sdk,
        persistence: std::sync::Arc<P>,
    ) -> std::sync::Arc<crate::PlatformWallet>
    where
        P: crate::changeset::PlatformWalletPersistence + 'static,
    {
        use crate::events::{EventHandler, PlatformEventHandler};
        use crate::PlatformWalletManager;
        use key_wallet::wallet::initialization::WalletAccountCreationOptions;
        use std::sync::Arc;

        struct Events;
        impl EventHandler for Events {}
        impl PlatformEventHandler for Events {}
        let manager = PlatformWalletManager::new(Arc::new(sdk), persistence, Arc::new(Events));
        let wallet = manager
            .create_wallet_from_seed_bytes(
                key_wallet::Network::Testnet,
                &[7; 64],
                WalletAccountCreationOptions::Default,
                Some(0),
            )
            .await
            .unwrap();
        let mut wm = manager.wallet_manager.write().await;
        wm.get_wallet_info_mut(&wallet.wallet_id())
            .unwrap()
            .identity_manager
            .add_identity(
                identity(
                    Purpose::AUTHENTICATION,
                    SecurityLevel::CRITICAL,
                    KeyType::ECDSA_SECP256K1,
                ),
                0,
                wallet.wallet_id(),
                &wallet.identity().persister,
            )
            .unwrap();
        wallet
    }

    #[tokio::test]
    async fn should_release_profile_wallet_lock_before_signer_callback() {
        let wallet = wallet_with_signing_keys().await;
        let signer = lock_checking_signer(wallet.identity());
        let error = wallet
            .identity()
            .dashpay()
            .create_profile_with_external_signer(
                &dpp::prelude::Identifier::default(),
                crate::wallet::identity::ProfileUpdate::default(),
                &signer,
            )
            .await
            .unwrap_err();
        assert!(error.to_string().contains("available to signer"), "{error}");
    }
}
