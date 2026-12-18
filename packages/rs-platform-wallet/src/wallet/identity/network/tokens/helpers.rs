//! Shared lookups for token state-transition methods on
//! [`IdentityWallet`]. All token actions need to (a) fetch the data
//! contract by id and (b) resolve the CRITICAL signing key on the actor
//! identity ([`SigningRequirement::token`]), so those steps live here
//! rather than being copy-pasted across each action file.

use super::super::{Selection, SigningRequirement};
use crate::WalletResult;
use dash_sdk::platform::contract_groups::ContractGroupMembershipsForContract;
use dash_sdk::platform::emergency_switches::{EmergencySwitchSnapshot, StoppedKeyTypes};
use dash_sdk::platform::Fetch;
use std::future::Future;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use dpp::address_funds::AddressWitness;
use dpp::data_contract::accessors::v0::DataContractV0Getters;
use dpp::data_contract::{DataContract, TokenContractPosition};
use dpp::identity::signer::Signer;
use dpp::identity::{Identity, IdentityPublicKey};
use dpp::platform_value::BinaryData;
use dpp::prelude::Identifier;
use dpp::state_transition::batch_transition::batched_transition::token_transition_action_type::TokenTransitionActionType;
use dpp::ProtocolError;

use crate::broadcaster::TransactionBroadcaster;
use crate::error::PlatformWalletError;
use crate::wallet::identity::network::IdentityWallet;

/// [`SigningRequirement::check`] of `key` for a token `action`, held to `switches`, the read
/// made for a key the caller chose ([`switches_for_check`](super::super::switches_for_check));
/// `None` for a key the wallet chose,
/// which takes a key of a stopped type only when no other can sign and leaves its refusal to
/// Platform.
pub(super) fn check_token_signing_key(
    key: &IdentityPublicKey,
    signer: &impl Signer<IdentityPublicKey>,
    data_contract: &DataContract,
    position: TokenContractPosition,
    action: TokenTransitionActionType,
    switches: Option<&EmergencySwitchSnapshot>,
) -> Result<(), dash_sdk::Error> {
    SigningRequirement::token(data_contract.id(), position, action).check(key, signer, switches)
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

/// The automatic choice of `requirement`, reading the token contract's groups with
/// `read_groups` each time the choice stops for them. A failed read is refused as made before
/// anything was dispatched.
async fn choose_token_key<'k, Fut>(
    requirement: &SigningRequirement<'_>,
    identity: &'k Identity,
    signer: &impl Signer<IdentityPublicKey>,
    stopped: &StoppedKeyTypes,
    mut read_groups: impl FnMut() -> Fut,
) -> Result<Option<&'k IdentityPublicKey>, PlatformWalletError>
where
    Fut: Future<Output = Result<Option<ContractGroupMembershipsForContract>, dash_sdk::Error>>,
{
    let mut selection = requirement.begin_selection(identity, signer, stopped);
    loop {
        match selection {
            Selection::Done(chosen) => return Ok(chosen?),
            Selection::NeedsContractGroups(step) => {
                let memberships = read_groups()
                    .await
                    .map_err(|e| PlatformWalletError::Sdk(e).before_dispatch())?
                    .unwrap_or_default();
                selection =
                    requirement.finish_selection(identity, signer, step, &memberships, stopped);
            }
        }
    }
}

impl<B: TransactionBroadcaster + ?Sized> IdentityWallet<B> {
    pub(crate) async fn token_resolve_signing_key(
        &self,
        identity_id: &Identifier,
        token_contract_id: Identifier,
        token_contract_position: TokenContractPosition,
        signer: &impl Signer<IdentityPublicKey>,
        action: TokenTransitionActionType,
    ) -> WalletResult<IdentityPublicKey> {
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
        let requirement =
            SigningRequirement::token(token_contract_id, token_contract_position, action);
        let read_groups =
            || ContractGroupMembershipsForContract::fetch(&self.core.sdk, token_contract_id);
        let signing_key = choose_token_key(&requirement, &identity, signer, &stopped, read_groups)
            .await?
            .ok_or_else(|| {
                requirement.no_usable_key(
                    *identity_id,
                    &format!("a token transition of contract {token_contract_id}"),
                )
            })?
            .clone();

        Ok(signing_key)
    }

    pub(super) async fn token_fetch_data_contract(
        &self,
        contract_id: Identifier,
    ) -> WalletResult<Arc<DataContract>> {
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
