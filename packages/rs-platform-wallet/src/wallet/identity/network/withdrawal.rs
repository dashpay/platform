//! Withdraw credits from an identity.

use std::future::ready;

use dashcore::Address as DashAddress;
use dpp::consensus::ConsensusError;
use dpp::identity::core_script::CoreScript;
use dpp::identity::signer::Signer;
use dpp::identity::Identity;
use dpp::identity::IdentityPublicKey;
use dpp::identity::Purpose;
use dpp::prelude::Identifier;
use dpp::state_transition::identity_credit_withdrawal_transition::methods::{
    validate_withdrawal_output_script, IdentityCreditWithdrawalTransitionMethodsV0,
    PreferredKeyPurposeForSigningWithdrawal,
};
use dpp::state_transition::identity_credit_withdrawal_transition::v1::IdentityCreditWithdrawalTransitionV1;
use dpp::state_transition::identity_credit_withdrawal_transition::IdentityCreditWithdrawalTransition;
use dpp::withdrawal::Pooling;

use dash_sdk::platform::identity_withdrawals::IdentityWithdrawal as IdentityWithdrawalDocument;
use dash_sdk::platform::transition::put_settings::PutSettings;
use dash_sdk::platform::transition::withdraw_from_identity::WithdrawFromIdentityWithWaitResult;
use dash_sdk::platform::transition::DEFAULT_WITHDRAWAL_CORE_FEE_PER_BYTE;

use crate::outbox::kind::IdentityWithdrawal;
use crate::write_evidence::{WriteStep, Written};
use crate::WalletResult;

use super::credit_spend::{legacy_form, CreditSpend, SignedCreditSpend};
use super::key_selection::{
    check_signing_key_eligibility, SigningScope, PLATFORM_SIGNING_KEY_TYPES,
};
use super::signing_key::{credit_signing_key, SignerRef, SigningAttempts, CREDIT_SIGNING_LEVELS};
use super::*;

impl IdentityWallet {
    /// Build and sign a withdrawal of `amount` credits of `identity_id` to `to_address`, and
    /// record it as a pending operation before the host is asked to sign
    /// ([`Self::sign_credit_spend`]).
    ///
    /// It pays the SDK's [`DEFAULT_WITHDRAWAL_CORE_FEE_PER_BYTE`].
    pub(crate) async fn sign_withdrawal<S>(
        &self,
        identity_id: &Identifier,
        amount: u64,
        to_address: &DashAddress,
        signer: &S,
        settings: Option<PutSettings>,
    ) -> WalletResult<SignedCreditSpend>
    where
        S: Signer<IdentityPublicKey> + Send + Sync,
    {
        let identity = &self.identity_snapshot(identity_id).await?;
        let signer = &SigningAttempts::new(signer);
        let output_script = &CoreScript::new(to_address.script_pubkey());
        let user_fee_increase = settings
            .and_then(|settings| settings.user_fee_increase)
            .unwrap_or_default();
        let unsigned =
            IdentityCreditWithdrawalTransition::V1(IdentityCreditWithdrawalTransitionV1 {
                identity_id: *identity_id,
                amount,
                core_fee_per_byte: DEFAULT_WITHDRAWAL_CORE_FEE_PER_BYTE,
                pooling: Pooling::Never,
                output_script: Some(output_script.clone()),
                nonce: 0,
                user_fee_increase,
                signature_public_key_id: 0,
                signature: Default::default(),
            });
        self.sign_credit_spend(
            CreditSpend::Withdrawal(IdentityWithdrawal {
                identity_id: *identity_id,
            }),
            identity,
            signer,
            settings,
            &unsigned,
            |signing_key, nonce, version| async move {
                let signed = IdentityCreditWithdrawalTransition::try_from_identity(
                    identity,
                    Some(output_script.clone()),
                    amount,
                    Pooling::Never,
                    DEFAULT_WITHDRAWAL_CORE_FEE_PER_BYTE,
                    user_fee_increase,
                    SignerRef(signer),
                    Some(&signing_key),
                    PreferredKeyPurposeForSigningWithdrawal::TransferPreferred,
                    nonce,
                    version,
                    None,
                )
                .await?;
                legacy_form(&signed, version)
            },
        )
        .await
    }

    /// Every withdrawal of `identity_id` to Core, each listed once, most recently updated
    /// first, read with proofs as the withdrawals system contract stood at one block height:
    /// each one's amount, destination, status, and the asset unlock transaction that carries
    /// it once Platform pooled it. A read whose pages keep coming back at different heights
    /// fails after a few walks and can be tried again; see
    /// [`Sdk::fetch_all_identity_withdrawals`](dash_sdk::Sdk::fetch_all_identity_withdrawals).
    pub async fn identity_withdrawals(
        &self,
        identity_id: &Identifier,
    ) -> WalletResult<Vec<IdentityWithdrawalDocument>> {
        Ok(self
            .core
            .sdk
            .fetch_all_identity_withdrawals(*identity_id)
            .await?)
    }

    /// Withdraw credits using an externally-provided identity and signer.
    #[allow(clippy::too_many_arguments)]
    pub async fn withdraw_credits_with_signer<S: Signer<IdentityPublicKey> + Send>(
        &self,
        identity: &Identity,
        to_address: Option<DashAddress>,
        amount: u64,
        signing_withdrawal_key_to_use: Option<&IdentityPublicKey>,
        signer: S,
        settings: Option<PutSettings>,
    ) -> Result<Written<u64>, dash_sdk::Error> {
        check_withdrawal_destination(to_address.as_ref(), signing_withdrawal_key_to_use)?;

        let allow_owner = signing_withdrawal_key_to_use.is_some() || to_address.is_none();
        let signer = &SigningAttempts::new(&signer);
        let to_address = &to_address;
        let stopped = &self.core.sdk.stopped_key_types();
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
                        .withdraw_with_wait_result(
                            &self.core.sdk,
                            to_address.clone(),
                            amount,
                            None, // core_fee_per_byte: the SDK's DEFAULT_WITHDRAWAL_CORE_FEE_PER_BYTE
                            Some(&signing_key),
                            SignerRef(signer),
                            settings,
                        )
                        .await
                },
            )
            .await
            .map(|waited| Written::waited(WriteStep::IdentityCreditWithdrawal, waited))
    }
}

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

/// Select the OWNER-purpose `IdentityPublicKey` on a masternode identity whose key material matches
/// `owner_key_hash160` — the hash160 of the wallet-derived provider owner key.
///
/// Match rule: enabled, purpose `OWNER`, key type `ECDSA_HASH160`, and 20-byte data equal to
/// `owner_key_hash160` (a masternode's owner key is registered as the hash160 in the ProRegTx).
/// Returns `None` when no such key exists — the caller **must not broadcast** in that case: signing
/// an identity-credit-withdrawal with a key the identity doesn't recognise produces an invalid
/// transition (rejected, but still a wasted attempt), so a distinct error is surfaced instead.
pub fn select_owner_withdrawal_key<'a, I>(
    identity_keys: I,
    owner_key_hash160: &[u8; 20],
) -> Option<&'a IdentityPublicKey>
where
    I: IntoIterator<Item = &'a IdentityPublicKey>,
{
    select_hash160_key(identity_keys, Purpose::OWNER, owner_key_hash160)
}

/// Select the TRANSFER-purpose `IdentityPublicKey` on a masternode identity whose key material
/// matches `payout_key_hash160` — the pubkey hash of the node's registered P2PKH payout script.
///
/// Same contract as [`select_owner_withdrawal_key`]: pure, and `None` means
/// "do not broadcast".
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
    use dpp::identity::identity_public_key::accessors::v0::IdentityPublicKeyGettersV0;
    use dpp::identity::KeyType;
    identity_keys.into_iter().find(|key| {
        !key.is_disabled()
            && key.purpose() == purpose
            && key.key_type() == KeyType::ECDSA_HASH160
            && key.data().as_slice() == key_hash160.as_slice()
    })
}

#[cfg(test)]
mod masternode_withdrawal_tests {
    use super::{select_owner_withdrawal_key, select_transfer_withdrawal_key};
    use dpp::identity::identity_public_key::accessors::v0::{
        IdentityPublicKeyGettersV0, IdentityPublicKeySettersV0,
    };
    use dpp::identity::identity_public_key::v0::IdentityPublicKeyV0;
    use dpp::identity::{IdentityPublicKey, KeyType, Purpose, SecurityLevel};

    fn make_key(id: u32, purpose: Purpose, key_type: KeyType, data: Vec<u8>) -> IdentityPublicKey {
        IdentityPublicKey::V0(IdentityPublicKeyV0 {
            id,
            purpose,
            security_level: SecurityLevel::CRITICAL,
            contract_bounds: None,
            key_type,
            read_only: false,
            data: dpp::platform_value::BinaryData::new(data),
            disabled_at: None,
        })
    }

    #[test]
    fn should_skip_disabled_masternode_signing_keys() {
        let hash = [7; 20];
        for purpose in [Purpose::OWNER, Purpose::TRANSFER] {
            let mut disabled = make_key(0, purpose, KeyType::ECDSA_HASH160, hash.to_vec());
            disabled.set_disabled_at(1);
            let enabled = make_key(1, purpose, KeyType::ECDSA_HASH160, hash.to_vec());
            let select = |keys| match purpose {
                Purpose::OWNER => select_owner_withdrawal_key(keys, &hash),
                _ => select_transfer_withdrawal_key(keys, &hash),
            };
            assert!(select(vec![&disabled]).is_none());
            assert_eq!(select(vec![&disabled, &enabled]), Some(&enabled));
        }
    }

    #[test]
    fn selects_the_matching_owner_hash160_key_over_decoys() {
        let owner_hash = [0x11u8; 20];
        let other_hash = [0x22u8; 20];
        let keys = [
            make_key(
                0,
                Purpose::TRANSFER,
                KeyType::ECDSA_HASH160,
                owner_hash.to_vec(),
            ),
            make_key(
                1,
                Purpose::OWNER,
                KeyType::ECDSA_SECP256K1,
                owner_hash.to_vec(),
            ),
            make_key(
                2,
                Purpose::OWNER,
                KeyType::ECDSA_HASH160,
                other_hash.to_vec(),
            ),
            make_key(
                3,
                Purpose::OWNER,
                KeyType::ECDSA_HASH160,
                owner_hash.to_vec(),
            ),
        ];

        let selected = select_owner_withdrawal_key(keys.iter(), &owner_hash);
        assert!(selected.is_some());
        assert_eq!(selected.unwrap().id(), 3);
    }

    #[test]
    fn returns_none_when_no_owner_key_matches() {
        let owner_hash = [0x11u8; 20];
        let keys = [
            make_key(
                0,
                Purpose::TRANSFER,
                KeyType::ECDSA_HASH160,
                owner_hash.to_vec(),
            ),
            make_key(
                1,
                Purpose::OWNER,
                KeyType::ECDSA_HASH160,
                [0x22u8; 20].to_vec(),
            ),
        ];
        assert!(select_owner_withdrawal_key(keys.iter(), &owner_hash).is_none());
    }

    #[test]
    fn transfer_selector_only_matches_transfer_hash160_keys() {
        let payout_hash = [0x33u8; 20];
        let keys = [
            make_key(
                0,
                Purpose::OWNER,
                KeyType::ECDSA_HASH160,
                payout_hash.to_vec(),
            ),
            make_key(
                1,
                Purpose::TRANSFER,
                KeyType::ECDSA_SECP256K1,
                payout_hash.to_vec(),
            ),
            make_key(
                2,
                Purpose::TRANSFER,
                KeyType::ECDSA_HASH160,
                payout_hash.to_vec(),
            ),
        ];
        let selected = select_transfer_withdrawal_key(keys.iter(), &payout_hash);
        assert_eq!(selected.map(|k| k.id()), Some(2));
        assert!(select_transfer_withdrawal_key(keys.iter(), &[0x44u8; 20]).is_none());
        assert_eq!(
            select_owner_withdrawal_key(keys.iter(), &payout_hash).map(|k| k.id()),
            Some(0)
        );
    }
}
