//! Withdraw credits from an identity.

use std::future::ready;

use dash_sdk::platform::identity_withdrawals::IdentityWithdrawal;
use dash_sdk::platform::transition::put_settings::PutSettings;
use dash_sdk::platform::transition::withdraw_from_identity::{
    WithdrawFromIdentity, WithdrawFromIdentityWithMetadata,
};
use dashcore::Address as DashAddress;
use dpp::consensus::ConsensusError;
use dpp::identity::core_script::CoreScript;
use dpp::identity::identity_public_key::accessors::v0::IdentityPublicKeyGettersV0;
use dpp::identity::signer::Signer;
use dpp::identity::{Identity, IdentityPublicKey, KeyType, Purpose};
use dpp::prelude::Identifier;
use dpp::state_transition::identity_credit_withdrawal_transition::methods::validate_withdrawal_output_script;

use crate::error::{promote_identity_insufficient_balance_or, PlatformWalletError};

use super::key_selection::{
    check_signing_key_eligibility, SigningScope, PLATFORM_SIGNING_KEY_TYPES,
};
use super::signing_key::{
    credit_signing_key, wallet_credit_signing_key, SigningAttempts, CREDIT_SIGNING_LEVELS,
};
use super::tx_pipeline::SignerRef;
use super::*;

impl IdentityWallet {
    /// Withdraw credits from a wallet identity to `to_address` using an external signer,
    /// persisting the confirmed remaining balance.
    pub async fn withdraw_credits_with_external_signer<S>(
        &self,
        identity_id: &Identifier,
        amount: u64,
        to_address: &DashAddress,
        signer: &S,
        settings: Option<PutSettings>,
    ) -> Result<(), PlatformWalletError>
    where
        S: Signer<IdentityPublicKey> + Send + Sync,
    {
        let identity = self.clone_identity(identity_id).await?;
        let signer = &SigningAttempts::new(signer);
        let identity = &identity;
        let stopped = &self.sdk.stopped_key_types();
        let (new_balance, metadata) = signer
            .sign_with_a_usable_key(
                || {
                    ready(
                        wallet_credit_signing_key(identity, signer, "a credit withdrawal", stopped)
                            .cloned(),
                    )
                },
                |signing_key| async move {
                    identity
                        .withdraw_with_metadata(
                            &self.sdk,
                            Some(to_address.clone()),
                            amount,
                            None,
                            Some(&signing_key),
                            SignerRef(signer),
                            settings,
                        )
                        .await
                        .map_err(|e| {
                            promote_identity_insufficient_balance_or(e, |e| {
                                PlatformWalletError::InvalidIdentityData(format!(
                                    "Failed to withdraw credits: {e}"
                                ))
                            })
                        })
                },
            )
            .await?;

        self.persist_confirmed_balance_for(identity_id, new_balance, metadata)
            .await?;
        Ok(())
    }

    /// Fetch all withdrawals of `identity_id` to Core, most recently updated first.
    pub async fn identity_withdrawals(
        &self,
        identity_id: &Identifier,
    ) -> Result<Vec<IdentityWithdrawal>, PlatformWalletError> {
        Ok(self
            .sdk
            .fetch_all_identity_withdrawals(*identity_id)
            .await?)
    }

    /// Withdraw credits using an externally-provided `Identity` and `Signer`, returning the
    /// remaining balance.
    #[allow(clippy::too_many_arguments)]
    pub async fn withdraw_credits_with_signer<S: Signer<IdentityPublicKey> + Send>(
        &self,
        identity: &Identity,
        to_address: Option<DashAddress>,
        amount: u64,
        signing_withdrawal_key_to_use: Option<&IdentityPublicKey>,
        signer: S,
        settings: Option<PutSettings>,
    ) -> Result<u64, dash_sdk::Error> {
        check_withdrawal_destination(to_address.as_ref(), signing_withdrawal_key_to_use)?;

        let allow_owner = signing_withdrawal_key_to_use.is_some() || to_address.is_none();
        let signer = &SigningAttempts::new(&signer);
        let to_address = &to_address;
        let stopped = &self.sdk.stopped_key_types();
        signer
            .sign_with_a_usable_key(
                || {
                    ready(
                        credit_signing_key(
                            identity,
                            signing_withdrawal_key_to_use,
                            signer,
                            allow_owner,
                            stopped,
                        )
                        .cloned(),
                    )
                },
                |signing_key| async move {
                    identity
                        .withdraw(
                            &self.sdk,
                            to_address.clone(),
                            amount,
                            Some(1),
                            Some(&signing_key),
                            SignerRef(signer),
                            settings,
                        )
                        .await
                },
            )
            .await
    }
}

/// Refuse an explicit OWNER key with a destination before expiry or signer availability.
pub(crate) fn check_withdrawal_destination(
    to_address: Option<&DashAddress>,
    signing_key: Option<&IdentityPublicKey>,
) -> Result<(), dash_sdk::Error> {
    if let Some((address, key)) = to_address.zip(signing_key) {
        check_signing_key_eligibility(
            key,
            &[Purpose::TRANSFER, Purpose::OWNER],
            &CREDIT_SIGNING_LEVELS,
            &PLATFORM_SIGNING_KEY_TYPES,
            SigningScope::NonBatch,
        )?;
        let output_script = CoreScript::new(address.script_pubkey());
        validate_withdrawal_output_script(key, Some(&output_script))
            .map_err(ConsensusError::from)?;
    }
    Ok(())
}

/// Select the OWNER `ECDSA_HASH160` key matching `owner_key_hash160`.
pub fn select_owner_withdrawal_key<'a, I>(
    identity_keys: I,
    owner_key_hash160: &[u8; 20],
) -> Option<&'a IdentityPublicKey>
where
    I: IntoIterator<Item = &'a IdentityPublicKey>,
{
    select_hash160_key(identity_keys, Purpose::OWNER, owner_key_hash160)
}

/// Select the TRANSFER `ECDSA_HASH160` key matching `payout_key_hash160`.
pub fn select_transfer_withdrawal_key<'a, I>(
    identity_keys: I,
    payout_key_hash160: &[u8; 20],
) -> Option<&'a IdentityPublicKey>
where
    I: IntoIterator<Item = &'a IdentityPublicKey>,
{
    select_hash160_key(identity_keys, Purpose::TRANSFER, payout_key_hash160)
}

fn select_hash160_key<'a, I>(
    identity_keys: I,
    purpose: Purpose,
    key_hash160: &[u8; 20],
) -> Option<&'a IdentityPublicKey>
where
    I: IntoIterator<Item = &'a IdentityPublicKey>,
{
    identity_keys.into_iter().find(|key| {
        key.purpose() == purpose
            && key.key_type() == KeyType::ECDSA_HASH160
            && key.data().as_slice() == key_hash160.as_slice()
    })
}

#[cfg(test)]
mod masternode_withdrawal_tests {
    use super::{select_owner_withdrawal_key, select_transfer_withdrawal_key};
    use dpp::identity::identity_public_key::accessors::v0::IdentityPublicKeyGettersV0;
    use dpp::identity::identity_public_key::v0::IdentityPublicKeyV0;
    use dpp::identity::{IdentityPublicKey, KeyType, Purpose, SecurityLevel};
    use dpp::platform_value::BinaryData;

    fn make_key(id: u32, purpose: Purpose, key_type: KeyType, data: Vec<u8>) -> IdentityPublicKey {
        IdentityPublicKey::V0(IdentityPublicKeyV0 {
            id,
            purpose,
            security_level: SecurityLevel::CRITICAL,
            contract_bounds: None,
            key_type,
            read_only: false,
            data: BinaryData::new(data),
            disabled_at: None,
        })
    }

    #[test]
    fn selects_matching_owner_and_transfer_hash160_keys_only() {
        let h1 = [0x11u8; 20];
        let h2 = [0x22u8; 20];
        let keys = [
            make_key(0, Purpose::TRANSFER, KeyType::ECDSA_HASH160, h1.to_vec()),
            make_key(1, Purpose::OWNER, KeyType::ECDSA_SECP256K1, h1.to_vec()),
            make_key(2, Purpose::OWNER, KeyType::ECDSA_HASH160, h2.to_vec()),
            make_key(3, Purpose::OWNER, KeyType::ECDSA_HASH160, h1.to_vec()),
            make_key(4, Purpose::TRANSFER, KeyType::ECDSA_SECP256K1, h2.to_vec()),
        ];

        assert_eq!(
            select_owner_withdrawal_key(keys.iter(), &h1).map(|k| k.id()),
            Some(3)
        );
        assert_eq!(
            select_transfer_withdrawal_key(keys.iter(), &h1).map(|k| k.id()),
            Some(0)
        );
        assert!(select_owner_withdrawal_key(keys.iter(), &[0x44u8; 20]).is_none());
        assert!(select_transfer_withdrawal_key(keys.iter(), &h2).is_none());
    }
}
