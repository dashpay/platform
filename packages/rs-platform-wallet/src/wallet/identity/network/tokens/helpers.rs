//! Shared lookups for token state-transition methods on
//! [`IdentityWallet`]. All token actions need to (a) fetch the data
//! contract by id and (b) resolve the CRITICAL signing key on the actor
//! identity, so those steps live here rather than being copy-pasted
//! across each action file.
//!
//! `CRITICAL` is non-negotiable: rs-dpp's
//! `combined_security_level_requirement` collapses the allowed key
//! set for *any* batch containing a token transition to
//! `[SecurityLevel::CRITICAL]` only — MASTER, HIGH, and MEDIUM are
//! all rejected by Drive. See
//! `state_transitions/document/batch_transition/methods/v0/mod.rs:133-138`.

use super::super::key_selection::{
    check_signing_key, SigningScope, PLATFORM_SIGNING_KEY_TYPES, WALLET_SIGNING_KEY_TYPES,
};
use super::super::signing_key::SelectionFailure;
use super::super::{
    has_group_bound_authentication_key, token_key_after_group_fallback,
    token_key_authorized_outright, token_key_bound_to_a_covering_group, token_transfer_key,
};
use dash_sdk::platform::contract_groups::ContractGroupMembershipsForContract;
use dash_sdk::platform::Fetch;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use dpp::address_funds::AddressWitness;
use dpp::data_contract::accessors::v0::DataContractV0Getters;
use dpp::data_contract::{DataContract, TokenContractPosition};
use dpp::identity::signer::Signer;
use dpp::identity::{Identity, IdentityPublicKey, KeyType, Purpose, SecurityLevel};
use dpp::platform_value::BinaryData;
use dpp::prelude::Identifier;
use dpp::state_transition::batch_transition::batched_transition::token_transition_action_type::TokenTransitionActionType;
use dpp::state_transition::batch_transition::BatchTransitionV1;
use dpp::ProtocolError;

use crate::broadcaster::TransactionBroadcaster;
use crate::error::PlatformWalletError;
use crate::wallet::identity::network::IdentityWallet;

/// The security levels a token key may have: consensus takes only CRITICAL for a batch with a
/// token transition.
const TOKEN_SIGNING_LEVELS: [SecurityLevel; 1] = [SecurityLevel::CRITICAL];

/// The purposes a key may have to sign a token `action`, as consensus rules them
/// ([`BatchTransitionV1::signing_key_purposes`]): every token operation the wallet sends is a
/// batch holding that one transition, so a transfer or claim may also take a TRANSFER key.
/// AUTHENTICATION comes first.
fn token_signing_purposes(action: TokenTransitionActionType) -> &'static [Purpose] {
    BatchTransitionV1::signing_key_purposes(Some(action))
}

/// Check a key the caller chose to sign a token `action` on the token at `position` of
/// `data_contract` by the rules [`IdentityWallet::token_resolve_signing_key`] applies, except
/// that any key type Platform verifies is accepted and a group-bound key is left to Platform,
/// so a key Platform would refuse fails before any request. Contract bounds limit only an
/// AUTHENTICATION key.
pub(super) fn check_token_signing_key(
    key: &IdentityPublicKey,
    signer: &impl Signer<IdentityPublicKey>,
    data_contract: &DataContract,
    position: TokenContractPosition,
    action: TokenTransitionActionType,
) -> Result<(), dash_sdk::Error> {
    check_signing_key(
        key,
        signer,
        token_signing_purposes(action),
        &TOKEN_SIGNING_LEVELS,
        &PLATFORM_SIGNING_KEY_TYPES,
        SigningScope::Token {
            contract_id: data_contract.id(),
            position,
        },
    )
}

/// The host's signer for a managed token operation, noting when it confirms it can sign the
/// chosen key: [`check_token_signing_key`] asks it last, so a failure before that is the
/// check's refusal (a key that expired since selection, say) and nothing was sent.
pub(super) struct KeyCheckWitness<'a, S> {
    signer: &'a S,
    key_checked: AtomicBool,
}

impl<'a, S> KeyCheckWitness<'a, S> {
    pub(super) fn new(signer: &'a S) -> Self {
        Self {
            signer,
            key_checked: AtomicBool::new(false),
        }
    }

    /// The failure of token `operation` as the host sees it: a refusal before dispatch until
    /// the key check passed, the SDK's own class after.
    pub(super) fn failure(
        &self,
        operation: &'static str,
        error: dash_sdk::Error,
    ) -> PlatformWalletError {
        let error = PlatformWalletError::token_operation_failed(operation, error);
        if self.key_checked.load(Ordering::Relaxed) {
            error
        } else {
            error.before_dispatch()
        }
    }
}

impl<S> std::fmt::Debug for KeyCheckWitness<'_, S> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("KeyCheckWitness")
    }
}

#[async_trait::async_trait]
impl<S: Signer<IdentityPublicKey>> Signer<IdentityPublicKey> for KeyCheckWitness<'_, S> {
    async fn sign(
        &self,
        key: &IdentityPublicKey,
        data: &[u8],
    ) -> Result<BinaryData, ProtocolError> {
        self.signer.sign(key, data).await
    }

    async fn sign_create_witness(
        &self,
        key: &IdentityPublicKey,
        data: &[u8],
    ) -> Result<AddressWitness, ProtocolError> {
        self.signer.sign_create_witness(key, data).await
    }

    fn can_sign_with(&self, key: &IdentityPublicKey) -> bool {
        let available = self.signer.can_sign_with(key);
        if available {
            self.key_checked.store(true, Ordering::Relaxed);
        }
        available
    }
}

impl<B: TransactionBroadcaster + ?Sized> IdentityWallet<B> {
    /// Resolve the signing key for token state
    /// transitions — used by the `_with_external_signer` variants
    /// where the caller brings the `Signer` and we just need to pick
    /// which on-chain key id to sign with.
    ///
    /// Key selection is a fixed canonical policy: `Purpose::AUTHENTICATION`
    /// at `SecurityLevel::CRITICAL`, of a type in `WALLET_SIGNING_KEY_TYPES`, without
    /// contract bounds or with bounds DPP allows for the token at
    /// `token_contract_position` of `token_contract_id`; failing those, a key
    /// bound to a contract group Platform records as holding the token or its
    /// whole contract (read, proved, only when no other key can sign and the
    /// identity has such a key); for a lone transfer or claim, when no AUTHENTICATION key
    /// qualifies, a CRITICAL TRANSFER key, which consensus also takes for one. No qualifying
    /// key is `NoUsableSigningKey`.
    ///
    /// The key types an emergency switch stops (`Sdk::stopped_key_types`) are left out of
    /// all three steps first, so a key of another type signs whichever step finds it; only
    /// when no such key can sign are the steps run over every type, and the refusal of a key
    /// of a stopped type is then Platform's to give.
    /// The FFI token functions ignore the `signing_key_id` they take and
    /// call this path: the key chosen here signs, and Drive validates it.
    pub(crate) async fn token_resolve_signing_key(
        &self,
        identity_id: &Identifier,
        token_contract_id: Identifier,
        token_contract_position: TokenContractPosition,
        signer: &impl Signer<IdentityPublicKey>,
        action: TokenTransitionActionType,
    ) -> Result<IdentityPublicKey, PlatformWalletError> {
        let wm = self.core.wallet_manager.read().await;
        let info = wm
            .get_wallet_info(&self.core.wallet_id)
            .ok_or_else(|| PlatformWalletError::WalletNotFound(hex::encode(self.core.wallet_id)))?;

        let identity = info
            .identity_manager
            .identity(identity_id)
            .map(|m| m.identity.clone())
            .ok_or(PlatformWalletError::IdentityNotFound(*identity_id))?;
        drop(wm);

        let stopped = self.core.sdk.stopped_key_types();
        let working_key_types: Vec<KeyType> = WALLET_SIGNING_KEY_TYPES
            .into_iter()
            .filter(|key_type| !stopped.contains(*key_type))
            .collect();
        // Each pass is boxed: every token operation holds this choice in its own future, and
        // two passes inline, each with the read of the contract's groups, overflow a test
        // thread's stack in a debug build.
        let mut chosen = Box::pin(self.token_signing_key_of_types(
            &identity,
            token_contract_id,
            token_contract_position,
            signer,
            action,
            &working_key_types,
        ))
        .await;
        // A read that failed ends the choice; a signer that can sign with no key of a working
        // type, or an identity without one, does not.
        let none_of_a_working_type = match &chosen {
            Ok(key) => key.is_none(),
            Err(failure) => !failure.could_not_find_out(),
        };
        // Only when a type the wallet signs with was left out: with only another type
        // stopped (BLS, say), the first pass already ran over every type.
        let left_a_type_out = working_key_types.len() != WALLET_SIGNING_KEY_TYPES.len();
        if none_of_a_working_type && left_a_type_out {
            chosen = Box::pin(self.token_signing_key_of_types(
                &identity,
                token_contract_id,
                token_contract_position,
                signer,
                action,
                &WALLET_SIGNING_KEY_TYPES,
            ))
            .await;
        }
        chosen?.ok_or_else(|| PlatformWalletError::NoUsableSigningKey {
            identity_id: *identity_id,
            purposes: token_signing_purposes(action).to_vec(),
            security_levels: TOKEN_SIGNING_LEVELS.to_vec(),
            key_types: WALLET_SIGNING_KEY_TYPES.to_vec(),
            transition: format!("a token transition of contract {token_contract_id}"),
        })
    }

    /// The three steps of [`Self::token_resolve_signing_key`] among the keys of `identity` of
    /// one of `key_types`. `Ok(None)` when no key of those types qualifies; the
    /// signer-unavailable error when keys qualify and the signer can sign with none; the
    /// refusal before dispatch when the token contract's groups could not be read.
    async fn token_signing_key_of_types(
        &self,
        identity: &Identity,
        token_contract_id: Identifier,
        token_contract_position: TokenContractPosition,
        signer: &impl Signer<IdentityPublicKey>,
        action: TokenTransitionActionType,
        key_types: &[KeyType],
    ) -> Result<Option<IdentityPublicKey>, PlatformWalletError> {
        // A key Platform authorizes outright is chosen without asking Platform anything.
        let outright = token_key_authorized_outright(
            identity,
            signer,
            token_contract_id,
            token_contract_position,
            &TOKEN_SIGNING_LEVELS,
            key_types,
        );
        let chosen = match outright {
            Ok(Some(key)) => Ok(Some(key)),
            // None can sign: a key bound to a contract group may, if its group holds the token
            // or its whole contract. Platform records which, and the wallet reads it, proved,
            // before it offers such a key. A failed read refuses the operation before anything
            // is built or signed.
            // The signer is asked only about the group-bound keys then; the first step's
            // answer is kept for when none of them signs either.
            outright
                if has_group_bound_authentication_key(
                    identity,
                    &TOKEN_SIGNING_LEVELS,
                    key_types,
                ) =>
            {
                let memberships =
                    ContractGroupMembershipsForContract::fetch(&self.core.sdk, token_contract_id)
                        .await
                        .map_err(|e| PlatformWalletError::Sdk(e).before_dispatch())?
                        .unwrap_or_default();
                token_key_after_group_fallback(
                    outright,
                    token_key_bound_to_a_covering_group(
                        identity,
                        signer,
                        token_contract_id,
                        token_contract_position,
                        &memberships,
                        &TOKEN_SIGNING_LEVELS,
                        key_types,
                    ),
                )
            }
            outright => outright,
        };
        // A lone transfer or claim also takes a TRANSFER key, when no AUTHENTICATION key
        // qualifies.
        let chosen = match chosen {
            Ok(None) if token_signing_purposes(action).contains(&Purpose::TRANSFER) => {
                token_transfer_key(identity, signer, &TOKEN_SIGNING_LEVELS, key_types)
            }
            chosen => chosen,
        };
        Ok(chosen?.cloned())
    }

    /// Fetch a data contract by id from Platform.
    pub(super) async fn token_fetch_data_contract(
        &self,
        contract_id: Identifier,
    ) -> Result<Arc<DataContract>, PlatformWalletError> {
        use dash_sdk::platform::ContextProvider;

        let contract = DataContract::fetch(&self.core.sdk, contract_id)
            .await
            .map_err(|e| PlatformWalletError::TokenError(format!("Fetch contract failed: {}", e)))?
            .ok_or_else(|| {
                PlatformWalletError::TokenError(format!(
                    "Data contract {} not found on Platform",
                    contract_id
                ))
            })?;
        let contract = Arc::new(contract);
        // Register the fetched contract with the SDK context provider so the
        // returned-proof verification after a token state-transition broadcast
        // can resolve it. Mirrors document.rs's
        // `register_contract_for_proof_verification`, done here at the shared
        // token fetch point so every write path (mint / burn / transfer /
        // purchase / freeze / …) is covered. The mobile
        // `TrustedHttpContextProvider` never fetches contracts itself, so
        // without this the returned-proof verification fails with "unknown
        // contract" even though the token write already landed on-chain.
        if let Some(provider) = self.core.sdk.context_provider() {
            provider.register_data_contract(Arc::clone(&contract));
        }
        Ok(contract)
    }
}

#[cfg(test)]
mod signing_tests;
