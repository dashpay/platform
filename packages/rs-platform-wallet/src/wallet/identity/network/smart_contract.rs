//! Act on contracts with code on `IdentityWallet` (protocol version 17).

use super::contract::contract_signing_key;
use super::key_selection::SigningScope;
use super::signing_key::{SignerRef, SigningAttempts};
use super::IdentityWallet;
use crate::{PlatformWalletError, WalletResult};
use dash_sdk::platform::transition::smart_contract::{
    ActOnSmartContract, ContractCall, ContractCallResult,
};
use dpp::identity::signer::Signer;
use dpp::identity::{Identity, IdentityPublicKey};
use dpp::prelude::Identifier;
use dpp::smart_contract::action::SmartContractAction;
use dpp::smart_contract::outcome::SmartContractActionOutcome;

impl IdentityWallet {
    /// Calls a method of `contract_id`, signed and paid for by `identity_id`, an identity this
    /// wallet holds, and returns what the call left, as its proof shows it.
    ///
    /// See [`Self::act_on_smart_contract_with_signer`], which this is one kind of.
    pub async fn call_smart_contract_with_signer<S>(
        &self,
        identity_id: &Identifier,
        contract_id: &Identifier,
        call: ContractCall,
        signer: &S,
    ) -> WalletResult<ContractCallResult>
    where
        S: Signer<IdentityPublicKey> + Send + Sync,
    {
        let action = self
            .core
            .sdk
            .smart_contract_call_action(call)
            .await
            .map_err(|error| PlatformWalletError::from(error).before_dispatch())?;
        let outcome = self
            .act_on_smart_contract_with_signer(identity_id, contract_id, action, signer)
            .await?;
        Ok(outcome.try_into()?)
    }

    /// Does `action` on `contract_id`, signed and paid for by `identity_id`, an identity this
    /// wallet holds, and returns what it left, as its proof shows it.
    ///
    /// Signs with the weakest authentication key that may sign the action and that `signer`
    /// holds: a HIGH one for a call that hands the contract nothing, a CRITICAL one for anything
    /// else. One bound to the contract signs only a call that hands over no token. One with a
    /// budget or an expiry signs only if there is no other, and never what changes the contract's
    /// code. The signer is called with the wallet manager lock released. The balance the wallet
    /// keeps of the identity is the one before the action until it is read again: the proof does
    /// not show it.
    ///
    /// # Errors
    /// * [`PlatformWalletError::IdentityNotFound`] when this wallet holds no signing identity
    ///   `identity_id`;
    /// * [`PlatformWalletError::NoUsableSigningKey`] when the identity has no key that may sign
    ///   the action;
    /// * [`PlatformWalletError::Sdk`] for SDK and Platform failures. Platform's refusals keep
    ///   their consensus error. A call that fails in the contract is one of them, and is charged
    ///   for.
    ///
    /// Every failure before `signer` returned a signature is
    /// [`PaymentDelivery::NotSent`](crate::PaymentDelivery::NotSent).
    pub async fn act_on_smart_contract_with_signer<S>(
        &self,
        identity_id: &Identifier,
        contract_id: &Identifier,
        action: SmartContractAction,
        signer: &S,
    ) -> WalletResult<SmartContractActionOutcome>
    where
        S: Signer<IdentityPublicKey> + Send + Sync,
    {
        let attempts = SigningAttempts::new(signer);
        let (attempts, action) = (&attempts, &action);
        let scope = match action {
            SmartContractAction::Call(call) if call.tokens().is_empty() => {
                SigningScope::ContractCall {
                    contract_id: *contract_id,
                }
            }
            action if action.changes_code() => SigningScope::ContractWrite,
            _ => SigningScope::NonBatch,
        };
        let signing_key = |identity: &Identity| {
            contract_signing_key(
                identity,
                attempts,
                action.signing_security_levels(),
                scope,
                action.name(),
                &self.core.sdk.stopped_key_types(),
            )
        };
        self.sign_with_a_key_of(
            identity_id,
            attempts,
            signing_key,
            |identity, key| async move {
                let result = identity
                    .act_on_smart_contract(
                        &self.core.sdk,
                        *contract_id,
                        action.clone(),
                        Some(&key),
                        SignerRef(attempts),
                        None,
                    )
                    .await?;
                Ok(result.outcome)
            },
        )
        .await
        .map_err(|error| attempts.before_dispatch_unless_signed(error))
    }
}

#[cfg(test)]
mod tests;
