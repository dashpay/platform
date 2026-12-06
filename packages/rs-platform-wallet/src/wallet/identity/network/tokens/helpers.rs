//! Shared lookups for token state-transition methods on
//! [`IdentityWallet`]. All token actions need to (a) fetch the data
//! contract by id and (b) resolve the canonical AUTHENTICATION /
//! CRITICAL / ECDSA_SECP256K1 signing key on the actor identity,
//! so those steps live here rather than being copy-pasted across each
//! action file.
//!
//! `CRITICAL` is non-negotiable: rs-dpp's
//! `combined_security_level_requirement` collapses the allowed key
//! set for *any* batch containing a token transition to
//! `[SecurityLevel::CRITICAL]` only — MASTER, HIGH, and MEDIUM are
//! all rejected by Drive. See
//! `state_transitions/document/batch_transition/methods/v0/mod.rs:133-138`.

use super::super::{
    has_group_bound_authentication_key, token_key_after_group_fallback,
    token_key_authorized_outright, token_key_bound_to_a_covering_group, SIGNING_KEY_TYPES,
};
use dash_sdk::platform::contract_groups::ContractGroupMembershipsForContract;
use dash_sdk::platform::Fetch;
use std::sync::Arc;

use dpp::data_contract::{DataContract, TokenContractPosition};
use dpp::identity::signer::Signer;
use dpp::identity::{IdentityPublicKey, SecurityLevel};
use dpp::prelude::Identifier;

use crate::broadcaster::TransactionBroadcaster;
use crate::error::PlatformWalletError;
use crate::wallet::identity::network::IdentityWallet;

impl<B: TransactionBroadcaster + ?Sized> IdentityWallet<B> {
    /// Resolve the AUTHENTICATION signing key for token state
    /// transitions — used by the `_with_external_signer` variants
    /// where the caller brings the `Signer` and we just need to pick
    /// which on-chain key id to sign with.
    ///
    /// Key selection is a fixed canonical policy: `Purpose::AUTHENTICATION`
    /// at `SecurityLevel::CRITICAL`, of a type in `SIGNING_KEY_TYPES`, without
    /// contract bounds or with bounds DPP allows for the token at
    /// `token_contract_position` of `token_contract_id`; failing those, a key
    /// bound to a contract group Platform records as holding the token or its
    /// whole contract (read, proved, only when no other key can sign and the
    /// identity has such a key).
    /// Callers that pass a `signing_key_id` over FFI are advisory —
    /// this Rust path is authoritative and Drive validates the chosen
    /// key matches what the state transition needs.
    pub(crate) async fn token_resolve_signing_key(
        &self,
        identity_id: &Identifier,
        token_contract_id: Identifier,
        token_contract_position: TokenContractPosition,
        signer: &impl Signer<IdentityPublicKey>,
    ) -> Result<IdentityPublicKey, PlatformWalletError> {
        let wm = self.wallet_manager.read().await;
        let info = wm
            .get_wallet_info(&self.wallet_id)
            .ok_or_else(|| PlatformWalletError::WalletNotFound(hex::encode(self.wallet_id)))?;

        let identity = info
            .identity_manager
            .identity(identity_id)
            .map(|m| m.identity.clone())
            .ok_or(PlatformWalletError::IdentityNotFound(*identity_id))?;
        drop(wm);

        let levels = [SecurityLevel::CRITICAL];
        // A key Platform authorizes outright is chosen without asking Platform anything.
        let outright = token_key_authorized_outright(
            &identity,
            signer,
            token_contract_id,
            token_contract_position,
            &levels,
            &SIGNING_KEY_TYPES,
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
                if has_group_bound_authentication_key(&identity, &levels, &SIGNING_KEY_TYPES) =>
            {
                let memberships =
                    ContractGroupMembershipsForContract::fetch(&self.sdk, token_contract_id)
                        .await
                        .map_err(|e| PlatformWalletError::Sdk(e).before_dispatch())?
                        .unwrap_or_default();
                token_key_after_group_fallback(
                    outright,
                    token_key_bound_to_a_covering_group(
                        &identity,
                        signer,
                        token_contract_id,
                        token_contract_position,
                        &memberships,
                        &levels,
                        &SIGNING_KEY_TYPES,
                    ),
                )
            }
            outright => outright,
        };
        let signing_key = chosen?
            .ok_or_else(|| {
                PlatformWalletError::InvalidIdentityData(format!(
                    "No signable AUTHENTICATION key at CRITICAL security level on identity {} — \
                     identities registered before this fix may need an IdentityUpdate to add a CRITICAL key, \
                     or re-registration",
                    identity_id
                ))
            })?
            .clone();

        Ok(signing_key)
    }

    /// Fetch a data contract by id from Platform.
    pub(super) async fn token_fetch_data_contract(
        &self,
        contract_id: Identifier,
    ) -> Result<Arc<DataContract>, PlatformWalletError> {
        use dash_sdk::platform::ContextProvider;

        let contract = DataContract::fetch(&self.sdk, contract_id)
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
        if let Some(provider) = self.sdk.context_provider() {
            provider.register_data_contract(Arc::clone(&contract));
        }
        Ok(contract)
    }
}

#[cfg(test)]
mod signing_tests {
    use super::*;
    use crate::error::PaymentDelivery;
    use crate::wallet::identity::network::signing_key::tests::{
        lock_checking_signer, wallet_with_signing_keys, wallet_with_signing_keys_on, KeyFilter,
    };
    use crate::wallet::persister::NoPlatformPersistence;
    use dpp::identity::accessors::{IdentityGettersV0, IdentitySettersV0};
    use dpp::identity::identity_public_key::accessors::v0::IdentityPublicKeyGettersV0;
    use dpp::identity::identity_public_key::contract_bounds::ContractBounds;
    use dpp::identity::identity_public_key::v0::IdentityPublicKeyV0;
    use dpp::identity::{KeyType, Purpose};
    use std::collections::{BTreeMap, BTreeSet};

    /// A wallet on `sdk` whose identity holds, besides its unbound CRITICAL keys 1 and 2, key
    /// 3: a CRITICAL key bound to the contract group `group`.
    async fn wallet_with_group_bound_key(
        sdk: dash_sdk::Sdk,
        group: Identifier,
    ) -> Arc<crate::PlatformWallet> {
        let wallet = wallet_with_signing_keys_on(sdk, Arc::new(NoPlatformPersistence)).await;
        {
            let identity_wallet = wallet.identity();
            let mut wm = identity_wallet.wallet_manager.write().await;
            let managed = wm
                .get_wallet_info_mut(&identity_wallet.wallet_id)
                .unwrap()
                .identity_manager
                .managed_identity_mut(&Identifier::default())
                .unwrap();
            managed.identity.add_public_key(
                IdentityPublicKeyV0 {
                    id: 3,
                    purpose: Purpose::AUTHENTICATION,
                    security_level: SecurityLevel::CRITICAL,
                    key_type: KeyType::ECDSA_SECP256K1,
                    data: vec![3; KeyType::ECDSA_SECP256K1.default_size()].into(),
                    contract_bounds: Some(ContractBounds::ContractGroup { id: group }),
                    ..Default::default()
                }
                .into(),
            );
            managed.identity.set_revision(1);
        }
        wallet
    }

    /// A signable unbound key is chosen without reading the token contract's groups, though
    /// the identity also has a group-bound key: the mock SDK expects no read, so one would
    /// fail the choice.
    #[tokio::test]
    async fn should_choose_an_unbound_key_without_reading_the_contract_groups() {
        let sdk = dash_sdk::SdkBuilder::new_mock().build().unwrap();
        let wallet = wallet_with_group_bound_key(sdk, Identifier::from([0x77; 32])).await;
        let chosen = wallet
            .identity()
            .token_resolve_signing_key(
                &Identifier::default(),
                Identifier::from([0x31; 32]),
                0,
                &KeyFilter(|_: &IdentityPublicKey| true),
            )
            .await;
        assert_eq!(
            chosen.as_ref().ok().map(|key| key.id()),
            Some(1),
            "{chosen:?}"
        );
    }

    /// When only the group-bound key can sign and reading the contract groups fails, nothing
    /// was built or signed, and the error says so: the operation was not sent.
    #[tokio::test]
    async fn should_report_a_failed_contract_groups_read_as_not_sent() {
        let sdk = dash_sdk::SdkBuilder::new_mock().build().unwrap();
        let wallet = wallet_with_group_bound_key(sdk, Identifier::from([0x77; 32])).await;
        let error = wallet
            .identity()
            .token_resolve_signing_key(
                &Identifier::default(),
                Identifier::from([0x31; 32]),
                0,
                &KeyFilter(|key: &IdentityPublicKey| key.id() == 3),
            )
            .await
            .unwrap_err();
        assert_eq!(
            error.payment_delivery(),
            PaymentDelivery::NotSent,
            "{error:?}"
        );
    }

    #[tokio::test]
    async fn should_check_token_key_availability_outside_wallet_lock() {
        let wallet = wallet_with_signing_keys().await;
        let signer = lock_checking_signer(wallet.identity());
        let error = wallet
            .identity()
            .token_resolve_signing_key(&Identifier::default(), Identifier::default(), 0, &signer)
            .await
            .unwrap_err();
        assert!(error.to_string().contains("available to signer"), "{error}");
    }

    /// A key bound to a contract group signs a token operation only when Platform records that
    /// group as holding the token (or its whole contract): the memberships are read, proved,
    /// and a group-bound key of another group is not offered.
    #[tokio::test]
    async fn should_offer_a_group_bound_key_only_when_its_group_holds_the_token() {
        let token_contract_id = Identifier::from([0x31; 32]);
        let group = Identifier::from([0x77; 32]);
        let other_group = Identifier::from([0x78; 32]);
        for (memberships, expected) in [
            (
                ContractGroupMembershipsForContract {
                    tokens: BTreeMap::from([(0, BTreeSet::from([group]))]),
                    ..Default::default()
                },
                true,
            ),
            (
                ContractGroupMembershipsForContract {
                    contract: BTreeSet::from([group]),
                    ..Default::default()
                },
                true,
            ),
            (
                ContractGroupMembershipsForContract {
                    contract: BTreeSet::from([other_group]),
                    tokens: BTreeMap::from([(1, BTreeSet::from([group]))]),
                    ..Default::default()
                },
                false,
            ),
        ] {
            let mut sdk = dash_sdk::SdkBuilder::new_mock().build().unwrap();
            sdk.mock()
                .expect_fetch(token_contract_id, Some(memberships.clone()))
                .await
                .unwrap();
            let wallet = wallet_with_group_bound_key(sdk, group).await;
            // The signer holds only the group-bound key, and records what it is asked about.
            let asked = std::sync::Mutex::new(Vec::new());
            let signer = KeyFilter(|key: &IdentityPublicKey| {
                asked.lock().unwrap().push(key.id());
                key.id() == 3
            });
            let chosen = wallet
                .identity()
                .token_resolve_signing_key(&Identifier::default(), token_contract_id, 0, &signer)
                .await;
            assert_eq!(
                chosen.as_ref().ok().map(|key| key.id()),
                expected.then_some(3),
                "{memberships:?}: {chosen:?}"
            );
            // Each key once: the unbound keys 1 and 2, then the group-bound key only when its
            // group covers the token.
            let expected_asked: Vec<dpp::identity::KeyID> =
                if expected { vec![1, 2, 3] } else { vec![1, 2] };
            assert_eq!(*asked.lock().unwrap(), expected_asked, "{memberships:?}");
        }
    }
}
