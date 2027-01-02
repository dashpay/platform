//! Signer-aware identity key selection shared by wallet operations.

use super::key_selection::{
    check_signing_key, usable_signing_key, SigningScope, PLATFORM_SIGNING_KEY_TYPES,
    WALLET_SIGNING_KEY_TYPES,
};
use crate::error::{PlatformWalletError, SIGNER_KEY_UNAVAILABLE_PREFIX};
use async_trait::async_trait;
use dash_sdk::platform::emergency_switches::StoppedKeyTypes;
use dash_sdk::platform::transition::update_identity::{
    update_signing_key as sdk_update_signing_key, UpdateSigningKey,
};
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

pub(super) struct SignerRef<'a, S: ?Sized>(pub(super) &'a S);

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
    /// contract's groups is reported, or the wallet or the identity the selection reads again
    /// for each key being gone ([`PlatformWalletError::WalletNotFound`],
    /// [`PlatformWalletError::IdentityNotFound`],
    /// [`PlatformWalletError::WalletRemovedBeforeSend`]), removed while the host signed.
    /// Every other failure after a key was passed over means no key is left: the signer can
    /// sign with none of the eligible ones, or none is eligible any more (the key passed over
    /// was disabled or expired meanwhile).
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

/// The host signer as one operation sees it: a key the signer reported unavailable when asked
/// to sign is not offered again in that operation.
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

    /// `error` of the write these attempts sign for, as a refusal before dispatch
    /// ([`PlatformWalletError::before_dispatch`]) while the host has returned no signature: a
    /// transition nobody signed cannot have been sent. Once a signature was returned the error
    /// is kept as it is, since the SDK broadcasts right after signing.
    ///
    /// Only for an error of this write. One that reports an earlier write, whose outcome may
    /// still be open, says nothing about whether this one was signed.
    pub(super) fn before_dispatch_unless_signed(
        &self,
        error: PlatformWalletError,
    ) -> PlatformWalletError {
        if self.keys().signed.is_empty() {
            error.before_dispatch()
        } else {
            error
        }
    }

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

pub(super) const MASTER_SIGNING_LEVELS: [SecurityLevel; 1] = [SecurityLevel::MASTER];

pub(super) fn contract_signing_key<'a>(
    identity: &'a Identity,
    signer: &impl Signer<IdentityPublicKey>,
    security_levels: &[SecurityLevel],
    scope: SigningScope<'_>,
    stopped: &StoppedKeyTypes,
) -> Result<Option<&'a IdentityPublicKey>, dash_sdk::Error> {
    usable_signing_key(
        identity,
        signer,
        Purpose::AUTHENTICATION,
        security_levels,
        &WALLET_SIGNING_KEY_TYPES,
        scope,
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

pub(super) const CREDIT_SIGNING_LEVELS: [SecurityLevel; 1] = [SecurityLevel::CRITICAL];

/// The key that signs a credit transfer or withdrawal: a CRITICAL TRANSFER key, or a CRITICAL OWNER
/// key when `allow_owner`. Automatic selection only sets it for a withdrawal to the identity's
/// payout address. An explicit key is never substituted; it is checked by the rules automatic
/// selection applies, and refused with Platform's typed error. Automatic withdrawals exhaust
/// TRANSFER keys before OWNER. Among keys of one purpose the automatic choice takes the order of
/// [`usable_signing_key`] over [`PLATFORM_SIGNING_KEY_TYPES`], so an identity holding only HASH160
/// keys still signs with one. A key of a type in `stopped` is the automatic choice only when no key
/// of another type can sign, of either purpose: an OWNER key of a type no switch stops signs before
/// a TRANSFER key of a stopped one.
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
    usable_signing_key_of_purposes(
        identity,
        signer,
        purposes,
        &CREDIT_SIGNING_LEVELS,
        &PLATFORM_SIGNING_KEY_TYPES,
        SigningScope::NonBatch,
        stopped,
    )
}

/// The automatic choice among the keys of several purposes, in the order of `purposes`: the
/// key [`usable_signing_key`] gives for the first purpose that has one the signer can sign
/// with.
///
/// A key of a type in `stopped` is refused by the network while its switch is on, so it is
/// the choice only when no key of another type can sign, of any of the purposes: a working
/// key of a later purpose signs before a stopped key of an earlier one. Among keys that work,
/// the earlier purpose wins.
///
/// `Ok(None)` when no key qualifies, and the signer's refusal when keys qualify and it holds
/// none of them.
pub(super) fn usable_signing_key_of_purposes<'a>(
    identity: &'a Identity,
    signer: &impl Signer<IdentityPublicKey>,
    purposes: &[Purpose],
    security_levels: &[SecurityLevel],
    key_types: &[KeyType],
    scope: SigningScope<'_>,
    stopped: &StoppedKeyTypes,
) -> Result<Option<&'a IdentityPublicKey>, dash_sdk::Error> {
    let mut unavailable = None;
    let mut of_a_stopped_type = None;
    for &purpose in purposes {
        match usable_signing_key(
            identity,
            signer,
            purpose,
            security_levels,
            key_types,
            scope,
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
pub(super) mod tests;
