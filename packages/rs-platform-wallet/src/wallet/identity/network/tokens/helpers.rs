//! Shared lookups for token state-transition methods on
//! [`IdentityWallet`]. All token actions need to (a) fetch the data
//! contract by id and (b) resolve the canonical AUTHENTICATION /
//! CRITICAL / ECDSA_SECP256K1 signing key on the actor identity,
//! so those steps live here rather than being copy-pasted across each
//! action file.

use super::super::signing_key::AvailableSigningKey;
use std::sync::Arc;

use dpp::data_contract::DataContract;
use dpp::identity::signer::Signer;
use dpp::identity::{IdentityPublicKey, KeyType, Purpose, SecurityLevel};
use dpp::prelude::Identifier;

use crate::broadcaster::TransactionBroadcaster;
use crate::error::PlatformWalletError;
use crate::wallet::identity::network::IdentityWallet;

impl<B: TransactionBroadcaster + ?Sized> IdentityWallet<B> {
    pub(super) async fn token_resolve_signing_key(
        &self,
        identity_id: &Identifier,
        signer: &impl Signer<IdentityPublicKey>,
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

        let signing_key = identity
            .available_signing_key(
                signer,
                Purpose::AUTHENTICATION,
                &[SecurityLevel::CRITICAL],
                &[KeyType::ECDSA_SECP256K1],
                false,
            )?
            .ok_or_else(|| {
                PlatformWalletError::InvalidIdentityData(format!(
                    "No AUTHENTICATION ECDSA_SECP256K1 key at CRITICAL security level on identity {} — \
                     identities registered before this fix may need an IdentityUpdate to add a CRITICAL key, \
                     or re-registration",
                    identity_id
                ))
            })?
            .clone();

        Ok(signing_key)
    }

    pub(super) async fn token_fetch_data_contract(
        &self,
        contract_id: Identifier,
    ) -> Result<Arc<DataContract>, PlatformWalletError> {
        use dash_sdk::platform::{ContextProvider, Fetch};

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
mod signing_tests {
    use super::*;
    use crate::wallet::identity::network::signing_key::tests::{
        lock_checking_signer, wallet_with_signing_keys,
    };

    #[tokio::test]
    async fn should_check_token_key_availability_outside_wallet_lock() {
        let wallet = wallet_with_signing_keys().await;
        let signer = lock_checking_signer(wallet.identity());
        let error = wallet
            .identity()
            .token_resolve_signing_key(&Identifier::default(), &signer)
            .await
            .unwrap_err();
        assert!(error.to_string().contains("available to signer"), "{error}");
    }
}
