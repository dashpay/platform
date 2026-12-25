use super::{
    AddressInputDeclaration, AddressWitnessAuthorization, AssetLockSignatureAuthorization,
    AssetLockTransitionRef, BatchBundleToCheck, BatchShieldedBundleAuthorization,
    IdentitySignatureAuthorization, ProofOfPossessionAuthorization, ShieldedBundleAuthorization,
    SplitAuthorizationOutcome, SplitStateTransitionAuthorization, StateTransitionAuthorization,
};
use crate::error::Error;
use crate::execution::check_tx::CheckTxLevel;
use crate::execution::validation::state_transition::shielded_common::SignedBundles;
use dpp::address_funds::{AddressPublicKey, PlatformAddress};
use dpp::identity::identity_public_key::accessors::v0::IdentityPublicKeyGettersV0;
use dpp::identity::{IdentityPublicKey, KeyType};
use dpp::state_transition::public_key_in_creation::accessors::IdentityPublicKeyInCreationV0Getters;
use dpp::state_transition::public_key_in_creation::IdentityPublicKeyInCreation;
use dpp::state_transition::split_form::SplitStateTransitionV0;
use dpp::state_transition::StateTransition;
use dpp::util::hash::hash_single;
use dpp::validation::SimpleConsensusValidationResult;
use dpp::version::PlatformVersion;
use std::cell::Cell;
use std::collections::BTreeMap;

/// Material resolved from state. Key eligibility, balances and nonces are never cached.
/// The transaction id already binds all inline keys and the exact witness.
#[derive(Clone, Copy, Default)]
pub(crate) struct ResolvedKeys {
    identity: Option<(KeyType, [u8; 32])>,
    addresses: Option<[u8; 32]>,
    asset_lock: Option<[u8; 32]>,
}

/// Scoped to a single, freshly decoded pair. The calling state checks load keys
/// before invoking the corresponding authorization method, also on a cache hit.
pub(crate) struct CheckTxAuthorization<'a> {
    strict: SplitStateTransitionAuthorization<'a>,
    admitted: Option<ResolvedKeys>,
    level: CheckTxLevel,
    resolved: Cell<ResolvedKeys>,
    pending: Cell<Option<SignedBundles>>,
}

impl<'a> CheckTxAuthorization<'a> {
    pub(crate) fn new(
        split: &'a SplitStateTransitionV0,
        admitted: Option<ResolvedKeys>,
        level: CheckTxLevel,
        platform_version: &'a PlatformVersion,
    ) -> Self {
        Self {
            strict: SplitStateTransitionAuthorization::new(split, platform_version),
            admitted,
            level,
            resolved: Cell::default(),
            pending: Cell::default(),
        }
    }

    pub(crate) fn into_parts(self) -> (ResolvedKeys, Option<SignedBundles>) {
        (self.resolved.into_inner(), self.pending.into_inner())
    }
}

impl StateTransitionAuthorization for CheckTxAuthorization<'_> {}

#[cfg(test)]
thread_local! {
    pub(super) static IDENTITY_CHECKS: Cell<usize> = const { Cell::new(0) };
}

impl IdentitySignatureAuthorization for CheckTxAuthorization<'_> {
    fn authorize_identity_signature(
        &self,
        transition: &StateTransition,
        key: &IdentityPublicKey,
        platform_version: &PlatformVersion,
    ) -> Result<SimpleConsensusValidationResult, Error> {
        let material = (key.key_type(), hash_single(key.data().as_slice()));
        self.resolved.set(ResolvedKeys {
            identity: Some(material),
            ..self.resolved.get()
        });
        if self.admitted.and_then(|keys| keys.identity) == Some(material) {
            return Ok(SimpleConsensusValidationResult::new());
        }
        #[cfg(test)]
        IDENTITY_CHECKS.with(|checks| checks.set(checks.get() + 1));
        self.strict
            .authorize_identity_signature(transition, key, platform_version)
    }
}

impl AssetLockSignatureAuthorization for CheckTxAuthorization<'_> {
    fn authorize_asset_lock_signature(
        &self,
        executed: AssetLockTransitionRef<'_>,
        message: &[u8],
        public_key_hash: &[u8],
        platform_version: &PlatformVersion,
    ) -> Result<SimpleConsensusValidationResult, Error> {
        let material = hash_single(public_key_hash);
        self.resolved.set(ResolvedKeys {
            asset_lock: Some(material),
            ..self.resolved.get()
        });
        if self.admitted.and_then(|keys| keys.asset_lock) == Some(material)
            && self
                .strict
                .binds_asset_lock(&executed, message, platform_version)?
        {
            return Ok(SimpleConsensusValidationResult::new());
        }
        self.strict.authorize_asset_lock_signature(
            executed,
            message,
            public_key_hash,
            platform_version,
        )
    }
}

impl AddressWitnessAuthorization for CheckTxAuthorization<'_> {
    fn authorize_address_witnesses(
        &self,
        transition: &StateTransition,
        declarations: &[AddressInputDeclaration],
        len: usize,
        stored: &BTreeMap<PlatformAddress, AddressPublicKey>,
        platform_version: &PlatformVersion,
    ) -> Result<SimpleConsensusValidationResult, Error> {
        // The map is ordered. Each stored address and tagged key hash is fixed width.
        let mut bytes = Vec::new();
        for (address, key) in stored {
            bytes.extend(address.to_bytes());
            bytes.extend(key.hash());
        }
        let material = hash_single(bytes);
        self.resolved.set(ResolvedKeys {
            addresses: Some(material),
            ..self.resolved.get()
        });
        if self.admitted.and_then(|keys| keys.addresses) == Some(material) {
            return Ok(SimpleConsensusValidationResult::new());
        }
        self.strict.authorize_address_witnesses(
            transition,
            declarations,
            len,
            stored,
            platform_version,
        )
    }
}

impl ProofOfPossessionAuthorization for CheckTxAuthorization<'_> {
    fn authorize_proofs_of_possession(
        &self,
        keys: &[IdentityPublicKeyInCreation],
        message: &[u8],
        platform_version: &PlatformVersion,
    ) -> Result<SimpleConsensusValidationResult, Error> {
        if self.admitted.is_some() {
            return Ok(SimpleConsensusValidationResult::new());
        }
        self.strict
            .authorize_proofs_of_possession(keys, message, platform_version)
    }
}

impl ShieldedBundleAuthorization for CheckTxAuthorization<'_> {
    fn authorize_shielded_bundles(
        &self,
        transition: &StateTransition,
        platform_version: &PlatformVersion,
    ) -> Result<SimpleConsensusValidationResult, Error> {
        if self.admitted.is_some() {
            return Ok(SimpleConsensusValidationResult::new());
        }
        match self.level {
            CheckTxLevel::FirstTimeCheck => {
                match self.strict.signed_bundles(transition, platform_version)? {
                    Ok(bundles) => self.pending.set(Some(bundles)),
                    Err(failure) => return Ok(failure.validation_result()),
                }
            }
            CheckTxLevel::Recheck => {
                // A pool-funded identity creation carries its key proofs alongside the bundle.
                if let Some(key) = self.strict.invalid_possession() {
                    return Ok(
                        SplitAuthorizationOutcome::InvalidProofOfPossession(key.id())
                            .validation_result(),
                    );
                }
            }
        }
        Ok(SimpleConsensusValidationResult::new())
    }
}

impl BatchShieldedBundleAuthorization for CheckTxAuthorization<'_> {
    fn authorize_batch_shielded_bundle(
        &self,
        bundle: BatchBundleToCheck<'_>,
    ) -> Result<SimpleConsensusValidationResult, Error> {
        self.strict.authorize_batch_shielded_bundle(bundle)
    }
}
