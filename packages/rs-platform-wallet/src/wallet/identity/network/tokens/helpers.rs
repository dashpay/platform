//! Shared lookups for token state-transition methods on
//! [`IdentityWallet`]. All token actions need to (a) fetch the data
//! contract by id and (b) resolve the CRITICAL signing key on the actor
//! identity, so those steps live here rather than being copy-pasted
//! across each action file.

use super::super::key_selection::{
    check_signing_key, SigningScope, PLATFORM_SIGNING_KEY_TYPES, WALLET_SIGNING_KEY_TYPES,
};
use super::super::signing_key::SelectionFailure;
use super::super::{
    has_group_bound_authentication_key, token_key_after_group_fallback,
    token_key_authorized_outright, token_key_bound_to_a_covering_group, token_transfer_key,
};
use crate::WalletResult;
use dash_sdk::platform::contract_groups::ContractGroupMembershipsForContract;
use dash_sdk::platform::transition::broadcast::TypedWaitResult;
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
use crate::write_evidence::{WriteStep, Written};

const TOKEN_SIGNING_LEVELS: [SecurityLevel; 1] = [SecurityLevel::CRITICAL];

fn token_signing_purposes(action: TokenTransitionActionType) -> &'static [Purpose] {
    BatchTransitionV1::signing_key_purposes(Some(action))
}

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
/// check's refusal (a key that expired since selection, say) and nothing was sent. Each token
/// operation runs that check after its own preparation, right before the SDK call.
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
    /// Ends a token write whose wait answered `waited`: brings the credit balance of
    /// `payer_id`, the identity that paid for it, up to date when it succeeded
    /// ([`Self::refresh_balance_after_operation`]), and hands back the write's result with
    /// what that wait established, as `step`.
    pub(super) async fn settle_token_write<T>(
        &self,
        payer_id: &Identifier,
        step: WriteStep,
        waited: Result<TypedWaitResult<T>, dash_sdk::Error>,
    ) -> Result<Written<T>, dash_sdk::Error> {
        self.refresh_balance_after_operation(payer_id, waited.is_ok())
            .await;
        waited.map(|waited| Written::waited(step, waited))
    }

    pub(crate) async fn token_resolve_signing_key(
        &self,
        identity_id: &Identifier,
        token_contract_id: Identifier,
        token_contract_position: TokenContractPosition,
        signer: &impl Signer<IdentityPublicKey>,
        action: TokenTransitionActionType,
    ) -> WalletResult<IdentityPublicKey> {
        // Chosen before the transition is signed, or again after the signer refused a key: either
        // way nothing was sent.
        let info = self
            .core
            .ledger()
            .read()
            .await
            .map_err(PlatformWalletError::before_dispatch)?;

        let identity = info
            .identity_manager
            .identity(identity_id)
            .map(|m| m.identity.clone())
            .ok_or(PlatformWalletError::IdentityNotFound(*identity_id))?;
        drop(info);

        let stopped = self.core.sdk.stopped_key_types();
        let working_key_types: Vec<KeyType> = WALLET_SIGNING_KEY_TYPES
            .into_iter()
            .filter(|key_type| !stopped.contains(*key_type))
            .collect();
        let mut chosen = Box::pin(self.token_signing_key_of_types(
            &identity,
            token_contract_id,
            token_contract_position,
            signer,
            action,
            &working_key_types,
        ))
        .await;
        let none_of_a_working_type = match &chosen {
            Ok(key) => key.is_none(),
            Err(failure) => !failure.could_not_find_out(),
        };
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

    async fn token_signing_key_of_types(
        &self,
        identity: &Identity,
        token_contract_id: Identifier,
        token_contract_position: TokenContractPosition,
        signer: &impl Signer<IdentityPublicKey>,
        action: TokenTransitionActionType,
        key_types: &[KeyType],
    ) -> WalletResult<Option<IdentityPublicKey>> {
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
        let chosen = match chosen {
            Ok(None) if token_signing_purposes(action).contains(&Purpose::TRANSFER) => {
                token_transfer_key(identity, signer, &TOKEN_SIGNING_LEVELS, key_types)
            }
            chosen => chosen,
        };
        Ok(chosen?.cloned())
    }

    /// The token contract a token write reads before it signs anything, so a failed read (the SDK
    /// error kept) or a missing contract is refused before dispatch (`NotSent`).
    pub(super) async fn token_fetch_data_contract(
        &self,
        contract_id: Identifier,
    ) -> WalletResult<Arc<DataContract>> {
        use dash_sdk::platform::ContextProvider;

        let contract = DataContract::fetch(&self.core.sdk, contract_id)
            .await
            .map_err(PlatformWalletError::Sdk)
            .and_then(|contract| {
                contract.ok_or_else(|| {
                    PlatformWalletError::TokenError(format!(
                        "Data contract {} not found on Platform",
                        contract_id
                    ))
                })
            })
            .map_err(PlatformWalletError::before_dispatch)?;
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

#[cfg(test)]
mod evidence_tests;
