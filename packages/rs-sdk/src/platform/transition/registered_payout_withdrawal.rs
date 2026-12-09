//! Explicit preview, preparation, submission, and proof verification for registered masternode
//! payout withdrawals (`IdentityCreditWithdrawalTransition::V2`).
//!
//! Unlike legacy `TransferPreferred` withdrawals (V0/V1), a registered payout withdrawal is
//! signed strictly by an enabled `OWNER` key, commits to the enrolled Core payout policy via its
//! 32-byte `SHA256d` digest, prices the exact serialized Asset Unlock transaction size, and
//! proves execution through the deterministically addressed `withdrawal` document created in
//! state.

use crate::platform::identity_withdrawals::{IdentityWithdrawal, WithdrawalPayout};
use crate::platform::masternode_payout_policy::MasternodePayoutPolicy;
use crate::platform::transition::broadcast::BroadcastStateTransition;
use crate::platform::transition::put_settings::PutSettings;
use crate::platform::transition::validation::ensure_valid_state_transition_structure;
use crate::platform::Fetch;
use crate::{Error, Sdk};
use dapi_grpc::platform::v0::ResponseMetadata;
use dpp::balances::credits::CREDITS_PER_DUFF;
use dpp::consensus::state::identity::registered_payout_withdrawal_error::RegisteredPayoutWithdrawalRefusal;
use dpp::consensus::state::state_error::StateError;
use dpp::consensus::ConsensusError;
use dpp::dashcore::{Address, Network, ScriptBuf};
use dpp::document::Document;
use dpp::fee::Credits;
use dpp::identity::accessors::IdentityGettersV0;
use dpp::identity::identity_public_key::accessors::v0::IdentityPublicKeyGettersV0;
use dpp::identity::signer::Signer;
use dpp::identity::{Identity, IdentityPublicKey, Purpose};
use dpp::prelude::{Identifier, IdentityNonce, UserFeeIncrease};
use dpp::serialization::PlatformSerializable;
use dpp::state_transition::identity_credit_withdrawal_transition::v2::IdentityCreditWithdrawalTransitionV2;
use dpp::state_transition::identity_credit_withdrawal_transition::{
    IdentityCreditWithdrawalTransition, MIN_CORE_FEE_PER_BYTE,
};
use dpp::state_transition::proof_result::StateTransitionProofResult;
use dpp::state_transition::{GetDataContractSecurityLevelRequirementFn, StateTransition};
use dpp::system_data_contracts::withdrawals_contract;
use dpp::system_data_contracts::withdrawals_contract::v3::document_types::withdrawal;
use dpp::version::PlatformVersion;
use dpp::withdrawal::payout_policy::{encode_outputs, PayoutError, PayoutPolicy};
use dpp::ProtocolError;

/// One recipient output in a [`RegisteredPayoutPreview`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RegisteredPayoutPreviewOutput {
    /// Core output script receiving this share.
    pub output_script: ScriptBuf,
    /// Core address of `output_script` on the target network.
    pub destination: Option<Address>,
    /// Policy share in basis points (`100..=10000`).
    pub share_bps: u16,
    /// Exact net payout in duffs computed by the shared DPP split rule.
    pub amount_duffs: u64,
}

/// Consensus-exact preview of a registered masternode payout withdrawal before signing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RegisteredPayoutPreview {
    /// Canonical masternode owner identity ID (`pro_tx_hash.to_byte_array()`).
    pub owner_id: Identifier,
    /// Ordered enrolled policy used for this preview.
    pub policy: PayoutPolicy,
    /// 32-byte `SHA256d` commitment bound into `IdentityCreditWithdrawalTransition::V2`.
    pub policy_commitment: [u8; 32],
    /// Gross credit amount debited from the owner identity (before Platform execution fees).
    pub gross_amount_credits: Credits,
    /// Signed Core fee rate in duffs per byte.
    pub core_fee_per_byte: u32,
    /// Exact serialized byte size of the fully qualified Asset Unlock transaction.
    pub asset_unlock_size: u32,
    /// Exact fixed Core fee deducted from the gross duffs (`asset_unlock_size * core_fee_per_byte`).
    pub core_fee_duffs: u32,
    /// Total net duffs distributed across `outputs` (`gross_amount_credits / 1000 - core_fee_duffs`).
    pub net_amount_duffs: u64,
    /// Ordered recipient outputs with exact duff amounts.
    pub outputs: Vec<RegisteredPayoutPreviewOutput>,
    /// Canonical encoded frozen `outputs` blob stored in the `withdrawal` document.
    pub encoded_outputs: Vec<u8>,
}

impl RegisteredPayoutPreview {
    /// Computes a consensus-exact preview for `policy` using the shared DPP calculator.
    pub fn new(
        owner_id: Identifier,
        policy: &PayoutPolicy,
        gross_amount_credits: Credits,
        core_fee_per_byte: u32,
        network: Network,
        platform_version: &PlatformVersion,
    ) -> Result<Self, PayoutError> {
        let calculated = policy.calculate_withdrawal(
            gross_amount_credits,
            core_fee_per_byte,
            platform_version,
        )?;
        let asset_unlock_size = policy.asset_unlock_size()?;
        let net_amount_duffs = (gross_amount_credits / CREDITS_PER_DUFF)
            .checked_sub(u64::from(calculated.core_fee_duffs))
            .ok_or(PayoutError::FeeConsumesGross {
                fee_duffs: calculated.core_fee_duffs,
            })?;
        let encoded_outputs = encode_outputs(&calculated.outputs, net_amount_duffs)?;
        let policy_commitment = policy.commitment(&owner_id);
        let outputs = policy
            .entries()
            .iter()
            .zip(calculated.outputs)
            .map(|(entry, tx_out)| {
                let destination = Address::from_script(&tx_out.script_pubkey, network).ok();
                RegisteredPayoutPreviewOutput {
                    output_script: tx_out.script_pubkey,
                    destination,
                    share_bps: entry.share_bps,
                    amount_duffs: tx_out.value,
                }
            })
            .collect();

        Ok(Self {
            owner_id,
            policy: policy.clone(),
            policy_commitment,
            gross_amount_credits,
            core_fee_per_byte,
            asset_unlock_size,
            core_fee_duffs: calculated.core_fee_duffs,
            net_amount_duffs,
            outputs,
            encoded_outputs,
        })
    }

    /// Verifies that a proved `withdrawal` row matches this preview's exact commitment, fee,
    /// and ordered outputs, regardless of how far its queue status has advanced.
    pub fn verify_withdrawal(
        &self,
        withdrawal: &IdentityWithdrawal,
        expected_document_id: Identifier,
    ) -> Result<(), Error> {
        if withdrawal.id != expected_document_id {
            return Err(Error::InvalidProvedResponse(format!(
                "registered withdrawal document id mismatch: expected {expected_document_id}, got {}",
                withdrawal.id
            )));
        }
        if withdrawal.owner_id != self.owner_id {
            return Err(Error::InvalidProvedResponse(format!(
                "registered withdrawal owner mismatch: expected {}, got {}",
                self.owner_id, withdrawal.owner_id
            )));
        }
        if withdrawal.amount != self.gross_amount_credits {
            return Err(Error::InvalidProvedResponse(format!(
                "registered withdrawal gross amount mismatch: expected {}, got {}",
                self.gross_amount_credits, withdrawal.amount
            )));
        }
        if withdrawal.core_fee_per_byte != self.core_fee_per_byte {
            return Err(Error::InvalidProvedResponse(format!(
                "registered withdrawal core fee rate mismatch: expected {}, got {}",
                self.core_fee_per_byte, withdrawal.core_fee_per_byte
            )));
        }
        let WithdrawalPayout::RegisteredPayout(details) = &withdrawal.payout else {
            return Err(Error::InvalidProvedResponse(
                "proved withdrawal document is not a registered payout".to_string(),
            ));
        };
        if details.policy_commitment != self.policy_commitment {
            return Err(Error::InvalidProvedResponse(
                "registered withdrawal policy commitment does not match preview".to_string(),
            ));
        }
        if details.core_fee_duffs != self.core_fee_duffs {
            return Err(Error::InvalidProvedResponse(format!(
                "registered withdrawal core fee mismatch: preview {}, actual {}",
                self.core_fee_duffs, details.core_fee_duffs
            )));
        }
        let outputs_match = details.outputs.len() == self.outputs.len()
            && details
                .outputs
                .iter()
                .zip(&self.outputs)
                .all(|(actual, expected)| {
                    actual.output_script == expected.output_script
                        && actual.amount_duffs == expected.amount_duffs
                });
        if !outputs_match {
            return Err(Error::InvalidProvedResponse(
                "registered withdrawal outputs do not match preview".to_string(),
            ));
        }
        Ok(())
    }
}

/// Deterministic `withdrawal` document ID for a registered payout withdrawal (`V2`).
///
/// Uses `Document::generate_document_id_v1` directly (matching Drive's transformer and proof
/// verifier) with the signed `policy_commitment` as entropy and the signed identity `nonce`.
pub fn registered_payout_withdrawal_document_id(
    identity_id: &Identifier,
    policy_commitment: &[u8; 32],
    nonce: IdentityNonce,
) -> Identifier {
    Document::generate_document_id_v1(
        &withdrawals_contract::ID,
        identity_id,
        withdrawal::NAME,
        policy_commitment,
        nonce,
    )
}

/// A signed `IdentityCreditWithdrawalTransition::V2` ready to persist before first broadcast
/// and submit or reconcile safely after timeouts.
#[derive(Debug, Clone, PartialEq)]
pub struct PreparedRegisteredPayoutWithdrawal {
    /// Consensus-exact preview bound to this signed transition.
    pub preview: RegisteredPayoutPreview,
    /// Signed `IdentityCreditWithdrawalTransition::V2` wrapped as a `StateTransition`.
    pub state_transition: StateTransition,
    /// Serialized wire bytes of `state_transition` for persistence and idempotent rebroadcast.
    pub signed_transition_bytes: Vec<u8>,
    /// SHA-256 hash of `signed_transition_bytes`.
    pub transition_hash: [u8; 32],
    /// Expected deterministic `withdrawal` document ID created on execution.
    pub expected_document_id: Identifier,
    /// Signed identity nonce.
    pub nonce: IdentityNonce,
}

impl PreparedRegisteredPayoutWithdrawal {
    /// Wraps an already-signed V2 `state_transition` with its matching `preview`, computing the
    /// exact wire bytes, transition hash, and deterministic document ID.
    pub fn from_signed_transition(
        preview: RegisteredPayoutPreview,
        state_transition: StateTransition,
    ) -> Result<Self, Error> {
        let StateTransition::IdentityCreditWithdrawal(IdentityCreditWithdrawalTransition::V2(
            ref inner,
        )) = state_transition
        else {
            return Err(Error::Generic(
                "expected a signed IdentityCreditWithdrawalTransition::V2".to_string(),
            ));
        };
        if inner.identity_id != preview.owner_id
            || inner.amount != preview.gross_amount_credits
            || inner.core_fee_per_byte != preview.core_fee_per_byte
            || inner.policy_commitment != preview.policy_commitment
        {
            return Err(Error::Generic(
                "signed V2 withdrawal transition does not match its preview".to_string(),
            ));
        }
        let nonce = inner.nonce;
        let expected_document_id = registered_payout_withdrawal_document_id(
            &inner.identity_id,
            &inner.policy_commitment,
            nonce,
        );
        let signed_transition_bytes = state_transition.serialize_to_bytes()?;
        let transition_hash = state_transition.transaction_id()?;

        Ok(Self {
            preview,
            state_transition,
            signed_transition_bytes,
            transition_hash,
            expected_document_id,
            nonce,
        })
    }

    /// Decodes and verifies a strict execution proof result against this prepared withdrawal's
    /// expected document ID, policy commitment, exact Core fee, and frozen outputs.
    pub fn verify_proof_result(
        &self,
        result: StateTransitionProofResult,
        network: Network,
    ) -> Result<IdentityWithdrawal, Error> {
        let StateTransitionProofResult::VerifiedDocuments(mut documents) = result else {
            return Err(Error::InvalidProvedResponse(format!(
                "expected VerifiedDocuments for registered payout withdrawal, got {result}"
            )));
        };
        let document = documents
            .remove(&self.expected_document_id)
            .flatten()
            .ok_or_else(|| {
                Error::InvalidProvedResponse(format!(
                    "execution proof omitted registered withdrawal {}",
                    self.expected_document_id
                ))
            })?;
        let withdrawal = IdentityWithdrawal::try_from_document(&document, network)?;
        self.preview
            .verify_withdrawal(&withdrawal, self.expected_document_id)?;
        Ok(withdrawal)
    }

    /// Broadcasts this prepared transition and waits for its strict execution proof, verifying
    /// that the proved `withdrawal` document matches the preview's commitment, Core fee, and
    /// outputs.
    pub async fn submit(
        &self,
        sdk: &Sdk,
        settings: Option<PutSettings>,
    ) -> Result<(IdentityWithdrawal, ResponseMetadata), Error> {
        let (result, metadata) = self
            .state_transition
            .broadcast_and_wait_with_metadata::<StateTransitionProofResult>(sdk, settings)
            .await?;
        let withdrawal = self.verify_proof_result(result, sdk.network)?;
        Ok((withdrawal, metadata))
    }
}

/// Builds a preview and signs an `IdentityCreditWithdrawalTransition::V2` with an enabled
/// `OWNER` key on `identity`, without touching the network.
#[allow(clippy::too_many_arguments)]
pub async fn prepare_registered_payout_withdrawal<S: Signer<IdentityPublicKey> + Send + Sync>(
    identity: &Identity,
    policy: &PayoutPolicy,
    gross_amount_credits: Credits,
    core_fee_per_byte: u32,
    user_fee_increase: UserFeeIncrease,
    nonce: IdentityNonce,
    signing_owner_key: Option<&IdentityPublicKey>,
    signer: &S,
    network: Network,
    platform_version: &PlatformVersion,
) -> Result<PreparedRegisteredPayoutWithdrawal, Error> {
    let preview = RegisteredPayoutPreview::new(
        identity.id(),
        policy,
        gross_amount_credits,
        core_fee_per_byte,
        network,
        platform_version,
    )
    .map_err(|e| Error::InvalidRequest(e.to_string()))?;

    let owner_key = select_enabled_owner_key(identity, signing_owner_key, signer)?;

    let mut transition: StateTransition = IdentityCreditWithdrawalTransitionV2 {
        identity_id: identity.id(),
        nonce,
        amount: gross_amount_credits,
        policy_commitment: preview.policy_commitment,
        core_fee_per_byte,
        user_fee_increase,
        signature_public_key_id: 0,
        signature: Default::default(),
    }
    .into();

    transition
        .sign_external(
            owner_key,
            signer,
            None::<GetDataContractSecurityLevelRequirementFn>,
        )
        .await?;
    ensure_valid_state_transition_structure(&transition, platform_version)?;

    PreparedRegisteredPayoutWithdrawal::from_signed_transition(preview, transition)
}

fn select_enabled_owner_key<'a, S: Signer<IdentityPublicKey>>(
    identity: &'a Identity,
    explicit: Option<&'a IdentityPublicKey>,
    signer: &S,
) -> Result<&'a IdentityPublicKey, Error> {
    match explicit {
        Some(key) => {
            if key.purpose() != Purpose::OWNER {
                return Err(Error::Protocol(
                    ProtocolError::DesiredKeyWithTypePurposeSecurityLevelMissing(
                        "registered payout withdrawals must be signed by an OWNER key".to_string(),
                    ),
                ));
            }
            if key.disabled_at().is_some() {
                return Err(Error::Protocol(
                    ProtocolError::DesiredKeyWithTypePurposeSecurityLevelMissing(
                        "specified OWNER key is disabled".to_string(),
                    ),
                ));
            }
            if !signer.can_sign_with(key) {
                return Err(Error::Protocol(
                    ProtocolError::DesiredKeyWithTypePurposeSecurityLevelMissing(
                        "specified OWNER key cannot be used for signing".to_string(),
                    ),
                ));
            }
            Ok(key)
        }
        None => identity
            .public_keys()
            .values()
            .find(|key| {
                key.purpose() == Purpose::OWNER
                    && key.disabled_at().is_none()
                    && signer.can_sign_with(key)
            })
            .ok_or_else(|| {
                Error::Protocol(
                    ProtocolError::DesiredKeyWithTypePurposeSecurityLevelMissing(
                        "no enabled OWNER key available for registered payout withdrawal"
                            .to_string(),
                    ),
                )
            }),
    }
}

/// Extracts the typed [`RegisteredPayoutWithdrawalRefusal`] if `error` carries one, unwrapping
/// SDK broadcast and retry envelopes.
pub fn registered_payout_refusal(error: &Error) -> Option<&RegisteredPayoutWithdrawalRefusal> {
    match error {
        Error::Protocol(ProtocolError::ConsensusError(consensus)) => match consensus.as_ref() {
            ConsensusError::StateError(StateError::RegisteredPayoutWithdrawalError(err)) => {
                Some(err.reason())
            }
            _ => None,
        },
        Error::StateTransitionBroadcastError(broadcast_err) => {
            match broadcast_err.cause.as_ref()? {
                ConsensusError::StateError(StateError::RegisteredPayoutWithdrawalError(err)) => {
                    Some(err.reason())
                }
                _ => None,
            }
        }
        Error::StateTransitionResultUnconfirmed(inner)
        | Error::NoAvailableAddressesToRetry(inner) => registered_payout_refusal(inner),
        _ => None,
    }
}

/// Whether `error` reports that the signed payout policy commitment no longer matches the
/// masternode's current enrolled policy.
pub fn is_stale_policy_error(error: &Error) -> bool {
    matches!(
        registered_payout_refusal(error),
        Some(RegisteredPayoutWithdrawalRefusal::StalePolicy)
    )
}

impl Sdk {
    /// Fetches the masternode's enrolled payout policy (proved) and computes a consensus-exact
    /// preview for withdrawing `gross_amount_credits`.
    pub async fn preview_registered_payout_withdrawal(
        &self,
        owner_id: Identifier,
        gross_amount_credits: Credits,
        core_fee_per_byte: Option<u32>,
    ) -> Result<RegisteredPayoutPreview, Error> {
        let policy = MasternodePayoutPolicy::fetch(self, owner_id)
            .await?
            .and_then(|enrolled| enrolled.0)
            .ok_or_else(|| {
                Error::InvalidRequest(format!(
                    "masternode owner {owner_id} is not enrolled for registered payouts"
                ))
            })?;
        RegisteredPayoutPreview::new(
            owner_id,
            &policy,
            gross_amount_credits,
            core_fee_per_byte.unwrap_or(MIN_CORE_FEE_PER_BYTE),
            self.network,
            self.version(),
        )
        .map_err(|e| Error::InvalidRequest(e.to_string()))
    }

    /// Fetches the enrolled policy and next identity nonce, previews, and signs a registered
    /// masternode payout withdrawal (`IdentityCreditWithdrawalTransition::V2`) without
    /// broadcasting it. Callers should persist `signed_transition_bytes`, `expected_document_id`,
    /// and `transition_hash` before calling [`PreparedRegisteredPayoutWithdrawal::submit`].
    #[allow(clippy::too_many_arguments)]
    pub async fn prepare_registered_payout_withdrawal_from_identity<
        S: Signer<IdentityPublicKey> + Send + Sync,
    >(
        &self,
        identity: &Identity,
        gross_amount_credits: Credits,
        core_fee_per_byte: Option<u32>,
        signing_owner_key: Option<&IdentityPublicKey>,
        signer: &S,
        settings: Option<PutSettings>,
    ) -> Result<PreparedRegisteredPayoutWithdrawal, Error> {
        let policy = MasternodePayoutPolicy::fetch(self, identity.id())
            .await?
            .and_then(|enrolled| enrolled.0)
            .ok_or_else(|| {
                Error::InvalidRequest(format!(
                    "masternode owner {} is not enrolled for registered payouts",
                    identity.id()
                ))
            })?;
        let nonce = self
            .get_identity_nonce(identity.id(), true, settings)
            .await?;
        let user_fee_increase = settings
            .and_then(|settings| settings.user_fee_increase)
            .unwrap_or_default();
        prepare_registered_payout_withdrawal(
            identity,
            &policy,
            gross_amount_credits,
            core_fee_per_byte.unwrap_or(MIN_CORE_FEE_PER_BYTE),
            user_fee_increase,
            nonce,
            signing_owner_key,
            signer,
            self.network,
            self.version(),
        )
        .await
    }

    /// Prepares, broadcasts, and verifies a registered masternode payout withdrawal in one call.
    #[allow(clippy::too_many_arguments)]
    pub async fn submit_registered_payout_withdrawal<S: Signer<IdentityPublicKey> + Send + Sync>(
        &self,
        identity: &Identity,
        gross_amount_credits: Credits,
        core_fee_per_byte: Option<u32>,
        signing_owner_key: Option<&IdentityPublicKey>,
        signer: &S,
        settings: Option<PutSettings>,
    ) -> Result<(IdentityWithdrawal, ResponseMetadata), Error> {
        let prepared = self
            .prepare_registered_payout_withdrawal_from_identity(
                identity,
                gross_amount_credits,
                core_fee_per_byte,
                signing_owner_key,
                signer,
                settings,
            )
            .await?;
        prepared.submit(self, settings).await
    }
}

#[cfg(all(test, feature = "mocks"))]
mod tests {
    use super::*;
    use crate::error::StateTransitionBroadcastError;
    use crate::sdk::AddressList;
    use crate::SdkBuilder;
    use async_trait::async_trait;
    use dash_context_provider::MockContextProvider;
    use dpp::address_funds::AddressWitness;
    use dpp::consensus::state::identity::registered_payout_withdrawal_error::RegisteredPayoutWithdrawalError;
    use dpp::dashcore::crypto::ecdsa::EcdsaSecretKey;
    use dpp::dashcore::hashes::hash160;
    use dpp::dashcore::signer;
    use dpp::dashcore::{PubkeyHash, ScriptHash, TxOut};
    use dpp::document::DocumentV0;
    use dpp::identity::identity_public_key::v0::IdentityPublicKeyV0;
    use dpp::identity::v0::IdentityV0;
    use dpp::identity::{KeyType, SecurityLevel};
    use dpp::platform_value::{platform_value, BinaryData, Value};
    use dpp::system_data_contracts::withdrawals_contract::WithdrawalStatus;
    use dpp::withdrawal::payout_policy::PayoutPolicyEntry;
    use std::collections::BTreeMap;

    #[derive(Debug)]
    struct TestOwnerSigner {
        secret: EcdsaSecretKey,
        hash: [u8; 20],
    }

    impl TestOwnerSigner {
        fn new(seed: u8) -> Self {
            let secret = EcdsaSecretKey::from_bytes(&[seed; 32]).expect("valid secret key");
            let pubkey = secret.public_key().to_compressed();
            let hash = hash160::Hash::hash(&pubkey).to_byte_array();
            Self { secret, hash }
        }
    }

    #[async_trait]
    impl Signer<IdentityPublicKey> for TestOwnerSigner {
        async fn sign(
            &self,
            key: &IdentityPublicKey,
            data: &[u8],
        ) -> Result<BinaryData, ProtocolError> {
            if !self.can_sign_with(key) {
                return Err(ProtocolError::Generic("wrong key".to_string()));
            }
            let sig = signer::sign(data, self.secret.to_bytes().as_ref())
                .map_err(|e| ProtocolError::Generic(e.to_string()))?;
            Ok(BinaryData::new(sig.to_vec()))
        }

        async fn sign_create_witness(
            &self,
            _key: &IdentityPublicKey,
            _data: &[u8],
        ) -> Result<AddressWitness, ProtocolError> {
            Err(ProtocolError::Generic("unused".to_string()))
        }

        fn can_sign_with(&self, key: &IdentityPublicKey) -> bool {
            key.key_type() == KeyType::ECDSA_HASH160 && key.data().as_slice() == self.hash
        }
    }

    fn golden_owner_id() -> Identifier {
        Identifier::new(std::array::from_fn(|i| i as u8))
    }

    fn golden_policy() -> PayoutPolicy {
        PayoutPolicy::new(vec![
            PayoutPolicyEntry {
                script: ScriptBuf::new_p2pkh(&PubkeyHash::from_byte_array([0x11; 20])),
                share_bps: 6_000,
            },
            PayoutPolicyEntry {
                script: ScriptBuf::new_p2sh(&ScriptHash::from_byte_array([0x11; 20])),
                share_bps: 4_000,
            },
        ])
        .expect("valid golden policy")
    }

    fn owner_identity(
        owner_id: Identifier,
        owner_key_id: u32,
        owner_hash: [u8; 20],
        owner_disabled: bool,
        transfer_hash: Option<[u8; 20]>,
    ) -> Identity {
        let mut public_keys = BTreeMap::new();
        if let Some(hash) = transfer_hash {
            public_keys.insert(
                0,
                IdentityPublicKey::V0(IdentityPublicKeyV0 {
                    id: 0,
                    purpose: Purpose::TRANSFER,
                    security_level: SecurityLevel::CRITICAL,
                    contract_bounds: None,
                    key_type: KeyType::ECDSA_HASH160,
                    read_only: false,
                    data: BinaryData::new(hash.to_vec()),
                    disabled_at: None,
                }),
            );
        }
        public_keys.insert(
            owner_key_id,
            IdentityPublicKey::V0(IdentityPublicKeyV0 {
                id: owner_key_id,
                purpose: Purpose::OWNER,
                security_level: SecurityLevel::CRITICAL,
                contract_bounds: None,
                key_type: KeyType::ECDSA_HASH160,
                read_only: false,
                data: BinaryData::new(owner_hash.to_vec()),
                disabled_at: owner_disabled.then_some(1_700_000_000_000),
            }),
        );
        IdentityV0 {
            id: owner_id,
            public_keys,
            balance: 500_000_000,
            revision: 0,
        }
        .into()
    }

    fn proved_withdrawal_document(
        prepared: &PreparedRegisteredPayoutWithdrawal,
        status: u8,
        core_fee_override: Option<u32>,
        outputs_override: Option<Vec<u8>>,
    ) -> Document {
        let first_script = prepared.preview.outputs[0].output_script.to_bytes();
        DocumentV0 {
            id: prepared.expected_document_id,
            owner_id: prepared.preview.owner_id,
            properties: platform_value!({
                "amount": prepared.preview.gross_amount_credits,
                "coreFeePerByte": prepared.preview.core_fee_per_byte,
                "pooling": 0u8,
                "outputScript": Value::Bytes(first_script),
                "status": status,
                "kind": 1u8,
                "policyCommitment": Value::Bytes(prepared.preview.policy_commitment.to_vec()),
                "coreFee": core_fee_override.unwrap_or(prepared.preview.core_fee_duffs),
                "outputs": Value::Bytes(
                    outputs_override.unwrap_or_else(|| prepared.preview.encoded_outputs.clone())
                ),
            })
            .into_btree_string_map()
            .expect("map"),
            revision: Some(1),
            created_at: Some(1_700_000_000_000),
            updated_at: Some(1_700_000_100_000),
            ..Default::default()
        }
        .into()
    }

    #[tokio::test]
    async fn should_preview_and_prepare_v2_withdrawal_matching_consensus_exact_fee_and_split() {
        let signer = TestOwnerSigner::new(0x42);
        let owner_id = golden_owner_id();
        let policy = golden_policy();
        // Use a non-default OWNER key ID (7) to confirm key selection never assumes ID 1.
        let identity = owner_identity(owner_id, 7, signer.hash, false, None);
        let version = PlatformVersion::latest();
        let gross_credits = 100_000_000; // 100,000 duffs
        let rate = 3; // Fibonacci
        let nonce = 11;

        let prepared = prepare_registered_payout_withdrawal(
            &identity,
            &policy,
            gross_credits,
            rate,
            0,
            nonce,
            None,
            &signer,
            Network::Testnet,
            version,
        )
        .await
        .expect("prepares valid V2 withdrawal");

        // Exact golden commitment digest and Asset Unlock size: 156 + 34 (P2PKH) + 32 (P2SH) = 222.
        assert_eq!(
            hex::encode(prepared.preview.policy_commitment),
            "08d614cc25376289bc29025fe577e18f7e49abbb91d11301e5278107b52fccc6"
        );
        assert_eq!(prepared.preview.asset_unlock_size, 222);
        assert_eq!(prepared.preview.core_fee_duffs, 222 * rate);
        assert_eq!(
            prepared.preview.net_amount_duffs,
            100_000 - u64::from(222 * rate)
        );
        assert_eq!(
            prepared.expected_document_id,
            Document::generate_document_id_v1(
                &withdrawals_contract::ID,
                &owner_id,
                withdrawal::NAME,
                &prepared.preview.policy_commitment,
                nonce,
            )
        );
        assert_eq!(
            prepared.signed_transition_bytes,
            prepared
                .state_transition
                .serialize_to_bytes()
                .expect("serializes")
        );
        assert_eq!(
            prepared.transition_hash,
            prepared.state_transition.transaction_id().expect("hashes")
        );

        let StateTransition::IdentityCreditWithdrawal(IdentityCreditWithdrawalTransition::V2(
            ref inner,
        )) = prepared.state_transition
        else {
            panic!("expected V2 transition");
        };
        assert_eq!(inner.signature_public_key_id, 7);
        assert_eq!(inner.nonce, nonce);
        assert_eq!(inner.amount, gross_credits);
        assert_eq!(inner.core_fee_per_byte, rate);
        assert_eq!(inner.policy_commitment, prepared.preview.policy_commitment);
    }

    #[tokio::test]
    async fn should_reject_transfer_key_and_disabled_owner_key_during_prepare() {
        let signer = TestOwnerSigner::new(0x43);
        let owner_id = golden_owner_id();
        let policy = golden_policy();
        let version = PlatformVersion::latest();

        // Disabled OWNER key must be refused.
        let disabled_owner = owner_identity(owner_id, 1, signer.hash, true, None);
        let err = prepare_registered_payout_withdrawal(
            &disabled_owner,
            &policy,
            100_000_000,
            1,
            0,
            1,
            None,
            &signer,
            Network::Testnet,
            version,
        )
        .await
        .expect_err("disabled OWNER key must fail");
        assert!(matches!(err, Error::Protocol(_)), "{err:?}");

        // TRANSFER key passed explicitly must be refused even if signable.
        let with_transfer = owner_identity(owner_id, 1, [0x99; 20], false, Some(signer.hash));
        let transfer_key = with_transfer.public_keys().get(&0).expect("transfer key");
        let err = prepare_registered_payout_withdrawal(
            &with_transfer,
            &policy,
            100_000_000,
            1,
            0,
            1,
            Some(transfer_key),
            &signer,
            Network::Testnet,
            version,
        )
        .await
        .expect_err("TRANSFER key must be rejected for V2");
        assert!(err.to_string().contains("OWNER"), "{err}");
    }

    #[tokio::test]
    async fn should_verify_proved_document_across_non_queued_statuses_and_reject_fee_mismatch() {
        let signer = TestOwnerSigner::new(0x44);
        let owner_id = golden_owner_id();
        let policy = golden_policy();
        let identity = owner_identity(owner_id, 1, signer.hash, false, None);
        let prepared = prepare_registered_payout_withdrawal(
            &identity,
            &policy,
            100_000_000,
            2,
            0,
            5,
            None,
            &signer,
            Network::Testnet,
            PlatformVersion::latest(),
        )
        .await
        .expect("prepares");

        // Execution proof succeeds even when status already advanced to POOLED / BROADCASTED / COMPLETE.
        for (status_code, expected_status) in [
            (0u8, WithdrawalStatus::QUEUED),
            (1u8, WithdrawalStatus::POOLED),
            (2u8, WithdrawalStatus::BROADCASTED),
            (3u8, WithdrawalStatus::COMPLETE),
        ] {
            let doc = proved_withdrawal_document(&prepared, status_code, None, None);
            let proof_result = StateTransitionProofResult::VerifiedDocuments(BTreeMap::from([(
                prepared.expected_document_id,
                Some(doc),
            )]));
            let verified = prepared
                .verify_proof_result(proof_result, Network::Testnet)
                .expect("accepts matching proved withdrawal at any status");
            assert_eq!(verified.status, expected_status);
            assert_eq!(
                verified
                    .registered_payout()
                    .expect("registered")
                    .core_fee_duffs,
                prepared.preview.core_fee_duffs
            );
        }

        // Preview vs actual fee mismatch is caught even if outputs sum to the altered net amount.
        let tampered_fee = prepared.preview.core_fee_duffs + 1;
        let mut tampered_outputs: Vec<TxOut> = prepared
            .preview
            .outputs
            .iter()
            .map(|o| TxOut {
                value: o.amount_duffs,
                script_pubkey: o.output_script.clone(),
            })
            .collect();
        tampered_outputs[0].value -= 1;
        let tampered_blob =
            encode_outputs(&tampered_outputs, prepared.preview.net_amount_duffs - 1)
                .expect("valid tampered blob");
        let bad_fee_doc =
            proved_withdrawal_document(&prepared, 0, Some(tampered_fee), Some(tampered_blob));
        let bad_result = StateTransitionProofResult::VerifiedDocuments(BTreeMap::from([(
            prepared.expected_document_id,
            Some(bad_fee_doc),
        )]));
        let err = prepared
            .verify_proof_result(bad_result, Network::Testnet)
            .expect_err("preview vs actual fee mismatch must be rejected");
        assert!(err.to_string().contains("core fee mismatch"), "{err}");
    }

    #[test]
    fn should_classify_stale_policy_consensus_errors_through_sdk_envelopes() {
        let stale = ConsensusError::from(RegisteredPayoutWithdrawalError::new(
            golden_owner_id(),
            RegisteredPayoutWithdrawalRefusal::StalePolicy,
        ));
        let direct = Error::Protocol(ProtocolError::ConsensusError(Box::new(stale.clone())));
        assert!(is_stale_policy_error(&direct));

        let broadcast = Error::StateTransitionBroadcastError(StateTransitionBroadcastError {
            code: 40000,
            message: "stale policy".to_string(),
            cause: Some(stale),
        });
        assert!(is_stale_policy_error(&broadcast));
        assert!(is_stale_policy_error(&broadcast.into_unconfirmed()));

        let not_enrolled = Error::Protocol(ProtocolError::ConsensusError(Box::new(
            ConsensusError::from(RegisteredPayoutWithdrawalError::new(
                golden_owner_id(),
                RegisteredPayoutWithdrawalRefusal::NotEnrolled,
            )),
        )));
        assert!(!is_stale_policy_error(&not_enrolled));
        assert_eq!(
            registered_payout_refusal(&not_enrolled),
            Some(&RegisteredPayoutWithdrawalRefusal::NotEnrolled)
        );
    }

    #[tokio::test]
    async fn should_refuse_broadcasting_v2_withdrawal_below_protocol_version_16() {
        let signer = TestOwnerSigner::new(0x45);
        let owner_id = golden_owner_id();
        let policy = golden_policy();
        let identity = owner_identity(owner_id, 1, signer.hash, false, None);
        let prepared = prepare_registered_payout_withdrawal(
            &identity,
            &policy,
            100_000_000,
            1,
            0,
            1,
            None,
            &signer,
            Network::Testnet,
            PlatformVersion::latest(),
        )
        .await
        .expect("prepares");

        let pv15_sdk = SdkBuilder::new(AddressList::new())
            .with_version(PlatformVersion::get(15).expect("PV15"))
            .with_context_provider(MockContextProvider::new())
            .build()
            .expect("PV15 sdk");
        let err = prepared
            .state_transition
            .broadcast(&pv15_sdk, None)
            .await
            .expect_err("V2 withdrawal must be refused below PV16");
        assert!(
            matches!(err, Error::ProtocolVersionNotActive { required: 16, .. }),
            "{err:?}"
        );
    }
}
