use crate::core::private_key::PrivateKeyWasm;
use crate::enums::keys::key_type::KeyTypeWasm;
use crate::enums::keys::purpose::PurposeWasm;
use crate::enums::keys::security_level::SecurityLevelWasm;
use crate::error::{WasmDppError, WasmDppResult};
use crate::identifier::{IdentifierLikeJs, IdentifierWasm};
use crate::identity::public_key::IdentityPublicKeyWasm;
use crate::impl_wasm_type_info;
use crate::mock_bls::MockBLS;
use dpp::data_contract::serialized_version::DataContractInSerializationFormat;
use dpp::identity::{KeyID, KeyType};
use dpp::platform_value::BinaryData;
use dpp::platform_value::string_encoding::{Encoding, decode, encode};
use dpp::prelude::Identifier;
use dpp::prelude::{IdentityNonce, UserFeeIncrease};
use dpp::serialization::{PlatformDeserializableUntrusted, PlatformSerializable, Signable};
use dpp::state_transition::StateTransition::{
    Batch, ContractFeeClaim, ContractUserModeration, DataContractCreate, DataContractUpdate,
    IdentityCreditTransfer, IdentityCreditWithdrawal, IdentityKeyLimitsUpdate, IdentityUpdate,
    MasternodeVote, ShieldFromIdentity, SmartContract,
};
use dpp::state_transition::batch_transition::BatchTransition;
use dpp::state_transition::batch_transition::methods::v0::DocumentsBatchTransitionMethodsV0;
use dpp::state_transition::contract_fee_claim_transition::accessors::ContractFeeClaimTransitionAccessorsV0;
use dpp::state_transition::contract_user_moderation_transition::accessors::ContractUserModerationTransitionAccessorsV0;
use dpp::state_transition::data_contract_create_transition::DataContractCreateTransition;
use dpp::state_transition::data_contract_create_transition::accessors::DataContractCreateTransitionAccessorsV0;
use dpp::state_transition::data_contract_update_transition::DataContractUpdateTransition;
use dpp::state_transition::data_contract_update_transition::accessors::DataContractUpdateTransitionAccessorsV0;
use dpp::state_transition::identity_credit_transfer_to_addresses_transition::accessors::IdentityCreditTransferToAddressesTransitionAccessorsV0;
use dpp::state_transition::identity_credit_transfer_transition::accessors::IdentityCreditTransferTransitionAccessorsV0;
use dpp::state_transition::identity_credit_withdrawal_transition::accessors::IdentityCreditWithdrawalTransitionAccessorsV0;
use dpp::state_transition::identity_key_limits_update_transition::accessors::IdentityKeyLimitsUpdateTransitionAccessorsV0;
use dpp::state_transition::identity_topup_from_addresses_transition::accessors::IdentityTopUpFromAddressesTransitionAccessorsV0;
use dpp::state_transition::identity_topup_transition::accessors::IdentityTopUpTransitionAccessorsV0;
use dpp::state_transition::identity_update_transition::accessors::IdentityUpdateTransitionAccessorsV0;
use dpp::state_transition::masternode_vote_transition::MasternodeVoteTransition;
use dpp::state_transition::masternode_vote_transition::accessors::MasternodeVoteTransitionAccessorsV0;
use dpp::state_transition::shield_from_identity_transition::accessors::ShieldFromIdentityTransitionAccessorsV0;
use dpp::state_transition::smart_contract_transition::accessors::SmartContractTransitionAccessorsV0;
use dpp::state_transition::split_form::{StateTransitionForm, StateTransitionInForm};
use dpp::state_transition::{
    StateTransition, StateTransitionIdentitySigned, StateTransitionSigningOptions,
};
use dpp::util::hash::hash_single;
use wasm_bindgen::JsValue;
use wasm_bindgen::prelude::wasm_bindgen;
use zeroize::Zeroizing;

/// A state transition, with the form its signature was made for (see [`StateTransitionInForm`]).
/// Whoever takes a transition out of a
/// [`RawStateTransition`](dpp::state_transition::split_form::RawStateTransition) says its form
/// with [`Self::in_form`].
#[derive(Clone)]
#[wasm_bindgen(js_name = "StateTransition")]
pub struct StateTransitionWasm(StateTransitionInForm);

/// A transition that carries its signature inside, or is not signed yet.
impl From<StateTransition> for StateTransitionWasm {
    fn from(transition: StateTransition) -> Self {
        Self::in_form(transition, StateTransitionForm::Legacy)
    }
}

impl From<StateTransitionInForm> for StateTransitionWasm {
    fn from(transition: StateTransitionInForm) -> Self {
        StateTransitionWasm(transition)
    }
}

impl From<StateTransitionWasm> for StateTransition {
    fn from(transition: StateTransitionWasm) -> Self {
        transition.0.into_transition()
    }
}

impl From<&StateTransitionWasm> for StateTransition {
    fn from(transition: &StateTransitionWasm) -> Self {
        transition.0.transition().clone()
    }
}

impl StateTransitionWasm {
    /// `transition` as it was read from, or signed for, a transaction of this `form`.
    pub fn in_form(transition: StateTransition, form: StateTransitionForm) -> Self {
        StateTransitionInForm::new(transition, form).into()
    }

    /// The transition, for a call that sends its bytes or takes their hash for its id. Refused
    /// when its signature travels beside it: those bytes are then not the ones that are sent.
    pub fn with_signature_inside(&self) -> WasmDppResult<&StateTransition> {
        self.0.signed_inside().ok_or_else(|| {
            WasmDppError::invalid_argument(
                "the signature of this state transition travels beside it, so its own bytes are \
                 not the ones that are sent and their hash is not the id the network knows it \
                 by. Of a batch, use the RawStateTransition that is sent, the last of `await \
                 intent.attempts()`, and its id(). A subscription event gives the id as \
                 stateTransitionHash",
            )
        })
    }

    fn replace(&mut self, transition: StateTransition) {
        self.0.update(|current| *current = transition)
    }
}

#[wasm_bindgen(js_class = StateTransition)]
impl StateTransitionWasm {
    #[wasm_bindgen(js_name = "sign")]
    pub fn sign(
        &mut self,
        #[wasm_bindgen(js_name = "privateKey")] private_key: &PrivateKeyWasm,
        #[wasm_bindgen(js_name = "publicKey")] public_key: &IdentityPublicKeyWasm,
    ) -> WasmDppResult<Vec<u8>> {
        self.0.update(|transition| {
            transition
                .sign(
                    &public_key.clone().into(),
                    private_key.to_bytes().as_slice(),
                    &MockBLS {},
                )
                .map_err(WasmDppError::from)
        })?;

        if self.0.transition().signature().is_none() {
            return Err(WasmDppError::generic(
                "Signature was not set after signing the state transition; this is a bug",
            ));
        }

        if self.0.transition().signature_public_key_id().is_none() {
            return Err(WasmDppError::generic(
                "Signature public key ID was not set after signing the state transition; this is a bug",
            ));
        }

        Ok(self.0.transition().serialize_to_bytes()?)
    }

    /// Signs the transition for `publicKey` with the private key's bytes, for every key type a
    /// private key signs for: the 32 byte seed of an ML_DSA_44, ML_DSA_65, ML_DSA_65_HASH256 or
    /// SLH_DSA_SHA2_128S key, which need not be a valid ECDSA private key as a `PrivateKey`
    /// must, or the 32 byte private key of an ECDSA key (held compressed or uncompressed), the
    /// 48 byte scalar of an ECDSA_P384 key, or the 80 bytes (an ML-DSA-65 seed, then a P-384
    /// scalar) of an ML_DSA_65_ECDSA_P384 or ML_DSA_65_ECDSA_P384_HASH256 key. A
    /// private key that is not the key's is refused, and so is a BLS key, which these bindings
    /// do not sign. Returns the serialized signed transition, as `sign` does. The copy of the
    /// private key passed in is wiped before this returns; the caller's array stays the
    /// caller's to clear.
    #[wasm_bindgen(js_name = "signWithPrivateKeyBytes")]
    pub fn sign_with_private_key_bytes(
        &mut self,
        #[wasm_bindgen(js_name = "privateKey")] private_key: Vec<u8>,
        #[wasm_bindgen(js_name = "publicKey")] public_key: &IdentityPublicKeyWasm,
    ) -> WasmDppResult<Vec<u8>> {
        let private_key = Zeroizing::new(private_key);
        self.0.update(|transition| {
            transition
                .sign(&public_key.clone().into(), &private_key, &MockBLS {})
                .map_err(WasmDppError::from)
        })?;
        Ok(self.0.transition().serialize_to_bytes()?)
    }

    #[wasm_bindgen(js_name = "signByPrivateKey")]
    pub fn sign_by_private_key(
        &mut self,
        #[wasm_bindgen(js_name = "privateKey")] private_key: &PrivateKeyWasm,
        #[wasm_bindgen(js_name = "keyId")] key_id: Option<KeyID>,
        #[wasm_bindgen(js_name = "keyType")] key_type: JsValue,
    ) -> WasmDppResult<Vec<u8>> {
        let key_type = if key_type.is_undefined() {
            KeyTypeWasm::ECDSA_SECP256K1
        } else {
            KeyTypeWasm::try_from(key_type)?
        };

        self.0.update(|transition| {
            transition
                .sign_by_private_key(
                    private_key.to_bytes().as_slice(),
                    KeyType::from(key_type),
                    &MockBLS {},
                )
                .map_err(WasmDppError::from)
        })?;

        if let Some(key_id) = key_id {
            self.0
                .update(|transition| transition.set_signature_public_key_id(key_id));
        }

        Ok(self.0.transition().serialize_to_bytes()?)
    }

    #[wasm_bindgen(js_name = "verifyPublicKey")]
    pub fn verify_public_key(
        &self,
        #[wasm_bindgen(js_name = "publicKey")] public_key: &IdentityPublicKeyWasm,
        #[wasm_bindgen(js_name = "allowSigningWithAnySecurityLevel")]
        allow_signing_with_any_security_level: Option<bool>,
        #[wasm_bindgen(js_name = "allowSigningWithAnyPurpose")]
        allow_signing_with_any_purpose: Option<bool>,
    ) -> WasmDppResult<()> {
        let allow_signing_with_any_security_level =
            allow_signing_with_any_security_level.unwrap_or(false);
        let allow_signing_with_any_purpose = allow_signing_with_any_purpose.unwrap_or(false);

        match self.0.transition() {
            DataContractCreate(st) => {
                st.verify_public_key_level_and_purpose(
                    &public_key.clone().into(),
                    StateTransitionSigningOptions {
                        allow_signing_with_any_security_level,
                        allow_signing_with_any_purpose,
                    },
                )?;

                st.verify_public_key_is_enabled(&public_key.clone().into())?;
            }
            DataContractUpdate(st) => {
                st.verify_public_key_level_and_purpose(
                    &public_key.clone().into(),
                    StateTransitionSigningOptions {
                        allow_signing_with_any_security_level,
                        allow_signing_with_any_purpose,
                    },
                )?;

                st.verify_public_key_is_enabled(&public_key.clone().into())?;
            }
            Batch(st) => {
                st.verify_public_key_level_and_purpose(
                    &public_key.clone().into(),
                    StateTransitionSigningOptions {
                        allow_signing_with_any_security_level,
                        allow_signing_with_any_purpose,
                    },
                )?;

                st.verify_public_key_is_enabled(&public_key.clone().into())?;
            }
            IdentityCreditWithdrawal(st) => {
                st.verify_public_key_level_and_purpose(
                    &public_key.clone().into(),
                    StateTransitionSigningOptions {
                        allow_signing_with_any_security_level,
                        allow_signing_with_any_purpose,
                    },
                )?;

                st.verify_public_key_is_enabled(&public_key.clone().into())?;
            }
            IdentityUpdate(st) => {
                st.verify_public_key_level_and_purpose(
                    &public_key.clone().into(),
                    StateTransitionSigningOptions {
                        allow_signing_with_any_security_level,
                        allow_signing_with_any_purpose,
                    },
                )?;

                st.verify_public_key_is_enabled(&public_key.clone().into())?;
            }
            IdentityKeyLimitsUpdate(st) => {
                st.verify_public_key_level_and_purpose(
                    &public_key.clone().into(),
                    StateTransitionSigningOptions {
                        allow_signing_with_any_security_level,
                        allow_signing_with_any_purpose,
                    },
                )?;

                st.verify_public_key_is_enabled(&public_key.clone().into())?;
            }
            ContractUserModeration(st) => {
                st.verify_public_key_level_and_purpose(
                    &public_key.clone().into(),
                    StateTransitionSigningOptions {
                        allow_signing_with_any_security_level,
                        allow_signing_with_any_purpose,
                    },
                )?;

                st.verify_public_key_is_enabled(&public_key.clone().into())?;
            }
            ContractFeeClaim(st) => {
                st.verify_public_key_level_and_purpose(
                    &public_key.clone().into(),
                    StateTransitionSigningOptions {
                        allow_signing_with_any_security_level,
                        allow_signing_with_any_purpose,
                    },
                )?;

                st.verify_public_key_is_enabled(&public_key.clone().into())?;
            }
            SmartContract(st) => {
                st.verify_public_key_level_and_purpose(
                    &public_key.clone().into(),
                    StateTransitionSigningOptions {
                        allow_signing_with_any_security_level,
                        allow_signing_with_any_purpose,
                    },
                )?;

                st.verify_public_key_is_enabled(&public_key.clone().into())?;
            }
            IdentityCreditTransfer(st) => {
                st.verify_public_key_level_and_purpose(
                    &public_key.clone().into(),
                    StateTransitionSigningOptions {
                        allow_signing_with_any_security_level,
                        allow_signing_with_any_purpose,
                    },
                )?;

                st.verify_public_key_is_enabled(&public_key.clone().into())?;
            }
            MasternodeVote(st) => {
                st.verify_public_key_level_and_purpose(
                    &public_key.clone().into(),
                    StateTransitionSigningOptions {
                        allow_signing_with_any_security_level,
                        allow_signing_with_any_purpose,
                    },
                )?;

                st.verify_public_key_is_enabled(&public_key.clone().into())?;
            }
            ShieldFromIdentity(st) => {
                st.verify_public_key_level_and_purpose(
                    &public_key.clone().into(),
                    StateTransitionSigningOptions {
                        allow_signing_with_any_security_level,
                        allow_signing_with_any_purpose,
                    },
                )?;

                st.verify_public_key_is_enabled(&public_key.clone().into())?;
            }
            _ => {}
        }

        Ok(())
    }

    #[wasm_bindgen(js_name = "toBytes")]
    pub fn to_bytes(&self) -> WasmDppResult<Vec<u8>> {
        Ok(self.0.transition().serialize_to_bytes()?)
    }

    #[wasm_bindgen(js_name = "toHex")]
    pub fn to_hex(&self) -> WasmDppResult<String> {
        let bytes = self.0.transition().serialize_to_bytes()?;
        Ok(encode(bytes.as_slice(), Encoding::Hex))
    }

    #[wasm_bindgen(js_name = "toBase64")]
    pub fn to_base64(&self) -> WasmDppResult<String> {
        let bytes = self.0.transition().serialize_to_bytes()?;
        Ok(encode(bytes.as_slice(), Encoding::Base64))
    }

    #[wasm_bindgen(js_name = "fromBytes")]
    pub fn from_bytes(bytes: Vec<u8>) -> WasmDppResult<StateTransitionWasm> {
        let st = StateTransition::deserialize_from_bytes_untrusted(bytes.as_slice())?;

        Ok(st.into())
    }

    #[wasm_bindgen(js_name = "fromHex")]
    pub fn from_hex(hex: String) -> WasmDppResult<StateTransitionWasm> {
        let bytes =
            decode(&hex, Encoding::Hex).map_err(|e| WasmDppError::serialization(e.to_string()))?;

        let st = StateTransition::deserialize_from_bytes_untrusted(bytes.as_slice())?;

        Ok(st.into())
    }

    #[wasm_bindgen(js_name = "fromBase64")]
    pub fn from_base64(base64: String) -> WasmDppResult<StateTransitionWasm> {
        let bytes = decode(&base64, Encoding::Base64)
            .map_err(|e| WasmDppError::serialization(e.to_string()))?;

        let st = StateTransition::deserialize_from_bytes_untrusted(bytes.as_slice())?;

        Ok(st.into())
    }

    #[wasm_bindgen(js_name = "getSignableBytes")]
    pub fn get_signable_bytes(&self) -> WasmDppResult<Vec<u8>> {
        Ok(self.0.transition().signable_bytes()?)
    }

    /// The SHA-256 of the transition, as hex.
    ///
    /// `hash(false)` hashes `toBytes()`. For a signed transition sent as those bytes, by
    /// `broadcastStateTransition` or `broadcastAndWait`, it is the id the network knows it by,
    /// the one `waitForStateTransitionResult` looks up.
    ///
    /// From protocol version 16 `sdk.batch` and `signIdentityTransition` send the signature
    /// beside the transition, so the network hashes other bytes. Take the id from
    /// `RawStateTransition.id()` of the attempt that is sent, and for a subscription event from
    /// `stateTransitionHash`. `hash(false)` throws an `InvalidArgument` error on such a
    /// transition when the SDK handed it out (`BatchIntent.transition`, the `stateTransition` of
    /// an event). Only that object knows: a copy made with `fromBytes`, or through a typed class
    /// (`BatchTransition.fromStateTransition(t).toStateTransition()`), gives a hash no node knows.
    ///
    /// `hash(true)` hashes the signable bytes. It is never the id.
    #[wasm_bindgen(js_name = "hash")]
    pub fn get_hash(
        &self,
        #[wasm_bindgen(js_name = "skipSignature")] skip_signature: bool,
    ) -> WasmDppResult<String> {
        let hash = if skip_signature {
            hash_single(self.0.transition().signable_bytes()?)
        } else {
            self.with_signature_inside()?.transaction_id()?
        };

        Ok(hex::encode(hash))
    }

    #[wasm_bindgen(getter = "actionType")]
    pub fn action_type(&self) -> String {
        self.0.transition().name()
    }

    #[wasm_bindgen(getter = "actionTypeNumber")]
    pub fn action_type_number(&self) -> u8 {
        use StateTransition::*;
        match self.0.transition() {
            DataContractCreate(_) => 0,
            Batch(_) => 1,
            IdentityCreate(_) => 2,
            IdentityTopUp(_) => 3,
            DataContractUpdate(_) => 4,
            IdentityUpdate(_) => 5,
            IdentityCreditWithdrawal(_) => 6,
            IdentityCreditTransfer(_) => 7,
            MasternodeVote(_) => 8,
            IdentityCreditTransferToAddresses(_) => 9,
            IdentityCreateFromAddresses(_) => 10,
            IdentityTopUpFromAddresses(_) => 11,
            AddressFundsTransfer(_) => 12,
            AddressFundingFromAssetLock(_) => 13,
            AddressCreditWithdrawal(_) => 14,
            Shield(_) => 15,
            ShieldedTransfer(_) => 16,
            Unshield(_) => 17,
            ShieldFromAssetLock(_) => 18,
            ShieldedWithdrawal(_) => 19,
            IdentityCreateFromShieldedPool(_) => 20,
            ShieldFromIdentity(_) => 21,
            IdentityTopUpFromShieldedPool(_) => 22,
            IdentityKeyLimitsUpdate(_) => 23,
            ContractUserModeration(_) => 24,
            ContractFeeClaim(_) => 25,
            TokenShieldedTransferWithShieldedFee(_) => 26,
            TokenUnshieldWithShieldedFee(_) => 27,
            TokenPurchaseFromShieldedPool(_) => 28,
            PrivateDocumentCreateFromShieldedPool(_) => 29,
            SmartContract(_) => 30,
        }
    }

    #[wasm_bindgen(getter = "ownerId")]
    pub fn owner_id(&self) -> Option<IdentifierWasm> {
        self.0.transition().owner_id().map(Into::into)
    }

    #[wasm_bindgen(getter = "signature")]
    pub fn signature(&self) -> Option<Vec<u8>> {
        self.0.transition().signature().map(BinaryData::to_vec)
    }

    #[wasm_bindgen(getter = "signaturePublicKeyId")]
    pub fn signature_public_key_id(&self) -> Option<KeyID> {
        self.0.transition().signature_public_key_id()
    }

    #[wasm_bindgen(getter = "userFeeIncrease")]
    pub fn user_fee_increase(&self) -> UserFeeIncrease {
        self.0.transition().user_fee_increase()
    }

    #[wasm_bindgen(getter = "purposeRequirement")]
    pub fn purpose_requirement(&self) -> Option<Vec<String>> {
        let requirements = self.0.transition().purpose_requirement();

        requirements.map(|req| {
            req.iter()
                .map(|purpose| PurposeWasm::from(*purpose))
                .map(String::from)
                .collect()
        })
    }

    #[wasm_bindgen(js_name = "getKeyLevelRequirement")]
    pub fn get_key_level_requirement(
        &self,
        purpose: &JsValue,
    ) -> WasmDppResult<Option<Vec<String>>> {
        let purpose = PurposeWasm::try_from(purpose.clone())?;

        let requirements = self
            .0
            .transition()
            .security_level_requirement(purpose.into());

        match requirements {
            None => Ok(None),
            Some(req) => Ok(Some(
                req.iter()
                    .map(|security_level| SecurityLevelWasm::from(*security_level))
                    .map(String::from)
                    .collect(),
            )),
        }
    }

    /// For a batch, only a singleton has a scalar nonce. Read other nonces from its transitions.
    #[wasm_bindgen(getter = "identityContractNonce")]
    pub fn identity_contract_nonce(&self) -> Option<IdentityNonce> {
        use StateTransition::*;
        match self.0.transition() {
            DataContractCreate(_) => None,
            DataContractUpdate(contract_update) => Some(contract_update.identity_contract_nonce()),
            ContractUserModeration(st) => Some(st.identity_contract_nonce()),
            ContractFeeClaim(st) => Some(st.identity_contract_nonce()),
            SmartContract(st) => Some(st.identity_contract_nonce()),
            Batch(batch) => batch.identity_contract_nonce(),
            StateTransition::IdentityCreate(_) => None,
            IdentityTopUp(_) => None,
            IdentityCreditWithdrawal(_) => None,
            IdentityUpdate(_) => None,
            IdentityKeyLimitsUpdate(_) => None,
            IdentityCreditTransfer(_) => None,
            MasternodeVote(_) => None,
            IdentityCreditTransferToAddresses(_)
            | ShieldFromIdentity(_)
            | IdentityCreateFromAddresses(_)
            | IdentityTopUpFromAddresses(_)
            | AddressFundsTransfer(_)
            | AddressFundingFromAssetLock(_)
            | AddressCreditWithdrawal(_) => None,
            Shield(_)
            | ShieldedTransfer(_)
            | Unshield(_)
            | ShieldFromAssetLock(_)
            | ShieldedWithdrawal(_)
            | IdentityCreateFromShieldedPool(_)
            | TokenShieldedTransferWithShieldedFee(_)
            | TokenUnshieldWithShieldedFee(_)
            | TokenPurchaseFromShieldedPool(_)
            | PrivateDocumentCreateFromShieldedPool(_)
            | IdentityTopUpFromShieldedPool(_) => None,
        }
    }

    #[wasm_bindgen(getter = "identityNonce")]
    pub fn identity_nonce(&self) -> Option<IdentityNonce> {
        use StateTransition::*;
        match self.0.transition() {
            DataContractCreate(contract_create) => Some(contract_create.identity_nonce()),
            DataContractUpdate(_) => None,
            Batch(_) => None,
            StateTransition::IdentityCreate(_) => None,
            IdentityTopUp(_) => None,
            IdentityCreditWithdrawal(withdrawal) => Some(withdrawal.nonce()),
            IdentityUpdate(identity_update) => Some(identity_update.nonce()),
            IdentityKeyLimitsUpdate(st) => Some(st.nonce()),
            ContractUserModeration(_) => None,
            ContractFeeClaim(_) => None,
            SmartContract(_) => None,
            IdentityCreditTransfer(credit_transfer) => Some(credit_transfer.nonce()),
            MasternodeVote(mn_vote) => Some(mn_vote.nonce()),
            IdentityCreditTransferToAddresses(ct) => Some(ct.nonce()),
            ShieldFromIdentity(st) => Some(st.nonce()),
            IdentityCreateFromAddresses(_) => None,
            IdentityTopUpFromAddresses(_) => None,
            AddressFundsTransfer(_)
            | AddressFundingFromAssetLock(_)
            | AddressCreditWithdrawal(_) => None,
            Shield(_)
            | ShieldedTransfer(_)
            | Unshield(_)
            | ShieldFromAssetLock(_)
            | ShieldedWithdrawal(_)
            | IdentityCreateFromShieldedPool(_)
            | TokenShieldedTransferWithShieldedFee(_)
            | TokenUnshieldWithShieldedFee(_)
            | TokenPurchaseFromShieldedPool(_)
            | PrivateDocumentCreateFromShieldedPool(_)
            | IdentityTopUpFromShieldedPool(_) => None,
        }
    }

    #[wasm_bindgen(setter = "signature")]
    pub fn set_signature(&mut self, signature: Vec<u8>) -> bool {
        self.0
            .update(|transition| transition.set_signature(BinaryData::from(signature)))
    }

    #[wasm_bindgen(setter = "signaturePublicKeyId")]
    pub fn set_signature_public_key_id(
        &mut self,
        #[wasm_bindgen(js_name = "keyId")] key_id: KeyID,
    ) {
        self.0
            .update(|transition| transition.set_signature_public_key_id(key_id))
    }

    #[wasm_bindgen(setter = "userFeeIncrease")]
    pub fn set_user_fee_increase(
        &mut self,
        #[wasm_bindgen(js_name = "userFeeIncrease")] user_fee_increase: UserFeeIncrease,
    ) {
        self.0
            .update(|transition| transition.set_user_fee_increase(user_fee_increase))
    }

    #[wasm_bindgen(js_name = "setOwnerId")]
    pub fn set_owner_id(
        &mut self,
        #[wasm_bindgen(js_name = "ownerId")] owner_id: IdentifierLikeJs,
    ) -> WasmDppResult<()> {
        use dpp::state_transition::StateTransition::*;
        let owner_id: Identifier = owner_id.try_into()?;

        match self.0.transition().clone() {
            DataContractCreate(mut contract_create) => {
                let new_contract = match contract_create.data_contract().clone() {
                    DataContractInSerializationFormat::V0(mut v0) => {
                        v0.owner_id = owner_id;

                        DataContractInSerializationFormat::V0(v0)
                    }
                    DataContractInSerializationFormat::V1(mut v1) => {
                        v1.owner_id = owner_id;

                        DataContractInSerializationFormat::V1(v1)
                    }
                    DataContractInSerializationFormat::V2(mut v2) => {
                        v2.base.owner_id = owner_id;

                        DataContractInSerializationFormat::V2(v2)
                    }
                    DataContractInSerializationFormat::V3(mut v3) => {
                        v3.owner_id = owner_id;

                        DataContractInSerializationFormat::V3(v3)
                    }
                };

                contract_create.set_data_contract(new_contract);

                self.replace(DataContractCreate(contract_create));
            }
            DataContractUpdate(mut contract_update) => {
                let new_contract = match contract_update.data_contract().clone() {
                    DataContractInSerializationFormat::V0(mut v0) => {
                        v0.owner_id = owner_id;

                        DataContractInSerializationFormat::V0(v0)
                    }
                    DataContractInSerializationFormat::V1(mut v1) => {
                        v1.owner_id = owner_id;

                        DataContractInSerializationFormat::V1(v1)
                    }
                    DataContractInSerializationFormat::V2(mut v2) => {
                        v2.base.owner_id = owner_id;

                        DataContractInSerializationFormat::V2(v2)
                    }
                    DataContractInSerializationFormat::V3(mut v3) => {
                        v3.owner_id = owner_id;

                        DataContractInSerializationFormat::V3(v3)
                    }
                };

                contract_update.set_data_contract(new_contract);

                self.replace(DataContractUpdate(contract_update));
            }
            Batch(mut batch) => {
                batch = match batch {
                    BatchTransition::V0(mut v0) => {
                        v0.owner_id = owner_id;

                        BatchTransition::V0(v0)
                    }
                    BatchTransition::V1(mut v1) => {
                        v1.owner_id = owner_id;

                        BatchTransition::V1(v1)
                    }
                };

                self.replace(Batch(batch));
            }
            StateTransition::IdentityCreate(_) => {
                return Err(WasmDppError::invalid_argument(
                    "Cannot set owner for identity create transition",
                ));
            }
            IdentityTopUp(mut top_up) => {
                top_up.set_identity_id(owner_id);

                self.replace(IdentityTopUp(top_up));
            }
            IdentityCreditWithdrawal(mut withdrawal) => {
                withdrawal.set_identity_id(owner_id);

                self.replace(IdentityCreditWithdrawal(withdrawal));
            }
            IdentityUpdate(mut identity_update) => {
                identity_update.set_identity_id(owner_id);

                self.replace(IdentityUpdate(identity_update));
            }
            IdentityKeyLimitsUpdate(mut st) => {
                st.set_identity_id(owner_id);

                self.replace(IdentityKeyLimitsUpdate(st));
            }
            ContractUserModeration(mut st) => {
                st.set_owner_id(owner_id);

                self.replace(ContractUserModeration(st));
            }
            ContractFeeClaim(mut st) => {
                st.set_owner_id(owner_id);

                self.replace(ContractFeeClaim(st));
            }
            SmartContract(mut st) => {
                st.set_owner_id(owner_id);

                self.replace(SmartContract(st));
            }
            IdentityCreditTransfer(mut credit_transfer) => {
                credit_transfer.set_identity_id(owner_id);

                self.replace(IdentityCreditTransfer(credit_transfer));
            }
            MasternodeVote(mut mn_vote) => {
                mn_vote.set_voter_identity_id(owner_id);

                self.replace(MasternodeVote(mn_vote));
            }

            IdentityCreditTransferToAddresses(mut ct) => {
                ct.set_identity_id(owner_id);
                self.replace(IdentityCreditTransferToAddresses(ct));
            }
            ShieldFromIdentity(mut st) => {
                st.set_identity_id(owner_id);
                self.replace(ShieldFromIdentity(st));
            }
            IdentityCreateFromAddresses(_) => {
                return Err(WasmDppError::invalid_argument(
                    "Cannot set owner for identity create transition",
                ));
            }
            IdentityTopUpFromAddresses(mut top_up) => {
                top_up.set_identity_id(owner_id);
                self.replace(IdentityTopUpFromAddresses(top_up));
            }
            AddressFundsTransfer(_)
            | AddressFundingFromAssetLock(_)
            | AddressCreditWithdrawal(_) => {
                // NOOP - address funds transfer has no owner id
                return Err(WasmDppError::invalid_argument(
                    "Cannot set owner for address funds transfer transition",
                ));
            }
            Shield(_)
            | ShieldedTransfer(_)
            | Unshield(_)
            | ShieldFromAssetLock(_)
            | ShieldedWithdrawal(_)
            | IdentityCreateFromShieldedPool(_)
            | TokenShieldedTransferWithShieldedFee(_)
            | TokenUnshieldWithShieldedFee(_)
            | TokenPurchaseFromShieldedPool(_)
            | PrivateDocumentCreateFromShieldedPool(_)
            | IdentityTopUpFromShieldedPool(_) => {
                return Err(WasmDppError::invalid_argument(
                    "Cannot set owner for shielded transition",
                ));
            }
        };

        Ok(())
    }

    #[wasm_bindgen(js_name = "setIdentityContractNonce")]
    pub fn set_identity_contract_nonce(&mut self, nonce: &js_sys::BigInt) -> WasmDppResult<()> {
        use crate::utils::try_to_u64;
        let nonce: IdentityNonce = try_to_u64(nonce, "identityContractNonce")?;
        use StateTransition::*;
        let transition = match self.0.transition().clone() {
            DataContractCreate(_) => {
                return Err(WasmDppError::invalid_argument(
                    "Cannot set identity contract nonce for Data Contract Create",
                ));
            }
            DataContractUpdate(contract_update) => match contract_update {
                DataContractUpdateTransition::V0(mut v0) => {
                    v0.identity_contract_nonce = nonce;

                    DataContractUpdateTransition::V0(v0).into()
                }
            },
            Batch(mut batch) => {
                batch.try_set_identity_contract_nonce(nonce)?;

                batch.into()
            }
            ContractUserModeration(mut st) => {
                st.set_identity_contract_nonce(nonce);

                st.into()
            }
            ContractFeeClaim(mut st) => {
                st.set_identity_contract_nonce(nonce);

                st.into()
            }
            SmartContract(mut st) => {
                st.set_identity_contract_nonce(nonce);

                st.into()
            }
            StateTransition::IdentityCreate(_) => {
                return Err(WasmDppError::invalid_argument(
                    "Cannot set identity contract nonce for Identity Create",
                ));
            }
            IdentityTopUp(_) => {
                return Err(WasmDppError::invalid_argument(
                    "Cannot set identity contract nonce for Identity Top Up",
                ));
            }
            IdentityCreditWithdrawal(_) => {
                return Err(WasmDppError::invalid_argument(
                    "Cannot set identity contract nonce for Identity Credit Withdrawal",
                ));
            }
            IdentityUpdate(_) => {
                return Err(WasmDppError::invalid_argument(
                    "Cannot set identity contract nonce for Identity Update",
                ));
            }
            IdentityKeyLimitsUpdate(_) => {
                return Err(WasmDppError::invalid_argument(
                    "Cannot set identity contract nonce for Identity Key Limits Update",
                ));
            }
            IdentityCreditTransfer(_) => {
                return Err(WasmDppError::invalid_argument(
                    "Cannot set identity contract nonce for Identity Credit Transfer",
                ));
            }
            MasternodeVote(_) => {
                return Err(WasmDppError::invalid_argument(
                    "Cannot set identity contract nonce for Masternode Vote",
                ));
            }
            IdentityCreditTransferToAddresses(_)
            | ShieldFromIdentity(_)
            | IdentityCreateFromAddresses(_)
            | IdentityTopUpFromAddresses(_)
            | AddressFundsTransfer(_)
            | AddressFundingFromAssetLock(_)
            | AddressCreditWithdrawal(_) => {
                return Err(WasmDppError::invalid_argument(
                    "Cannot set identity contract nonce for address-related transition types",
                ));
            }
            Shield(_)
            | ShieldedTransfer(_)
            | Unshield(_)
            | ShieldFromAssetLock(_)
            | ShieldedWithdrawal(_)
            | IdentityCreateFromShieldedPool(_)
            | TokenShieldedTransferWithShieldedFee(_)
            | TokenUnshieldWithShieldedFee(_)
            | TokenPurchaseFromShieldedPool(_)
            | PrivateDocumentCreateFromShieldedPool(_)
            | IdentityTopUpFromShieldedPool(_) => {
                return Err(WasmDppError::invalid_argument(
                    "Cannot set identity contract nonce for shielded transition",
                ));
            }
        };
        self.replace(transition);

        Ok(())
    }

    #[wasm_bindgen(js_name = "setIdentityNonce")]
    pub fn set_identity_nonce(&mut self, nonce: &js_sys::BigInt) -> WasmDppResult<()> {
        use crate::utils::try_to_u64;
        let nonce: IdentityNonce = try_to_u64(nonce, "identityNonce")?;
        use StateTransition::*;
        let transition = match self.0.transition().clone() {
            DataContractCreate(mut contract_create) => {
                contract_create = match contract_create {
                    DataContractCreateTransition::V0(mut v0) => {
                        v0.identity_nonce = nonce;
                        v0.into()
                    }
                    DataContractCreateTransition::V1(mut v1) => {
                        v1.identity_nonce = nonce;
                        v1.into()
                    }
                };

                contract_create.into()
            }
            DataContractUpdate(_) => {
                return Err(WasmDppError::invalid_argument(
                    "Cannot set identity nonce for Data Contract Update",
                ));
            }
            Batch(_) => {
                return Err(WasmDppError::invalid_argument(
                    "Cannot set identity nonce for Batch",
                ));
            }
            StateTransition::IdentityCreate(_) => {
                return Err(WasmDppError::invalid_argument(
                    "Cannot set identity nonce for Identity Create",
                ));
            }
            IdentityTopUp(_) => {
                return Err(WasmDppError::invalid_argument(
                    "Cannot set identity nonce for Identity Top Up",
                ));
            }
            IdentityCreditWithdrawal(mut withdrawal) => {
                withdrawal.set_nonce(nonce);

                withdrawal.into()
            }
            IdentityUpdate(mut identity_update) => {
                identity_update.set_nonce(nonce);

                identity_update.into()
            }
            IdentityKeyLimitsUpdate(mut st) => {
                st.set_nonce(nonce);

                st.into()
            }
            ContractUserModeration(_) => {
                return Err(WasmDppError::invalid_argument(
                    "Cannot set identity nonce for Contract User Moderation",
                ));
            }
            ContractFeeClaim(_) => {
                return Err(WasmDppError::invalid_argument(
                    "Cannot set identity nonce for Contract Fee Claim",
                ));
            }
            SmartContract(_) => {
                return Err(WasmDppError::invalid_argument(
                    "Cannot set identity nonce for Smart Contract",
                ));
            }
            IdentityCreditTransfer(mut credit_transfer) => {
                credit_transfer.set_nonce(nonce);

                credit_transfer.into()
            }
            MasternodeVote(mut mn_vote) => {
                mn_vote = match mn_vote {
                    MasternodeVoteTransition::V0(mut v0) => {
                        v0.nonce = nonce;

                        v0.into()
                    }
                };

                mn_vote.into()
            }
            IdentityCreditTransferToAddresses(mut transfer) => {
                transfer.set_nonce(nonce);
                transfer.into()
            }
            ShieldFromIdentity(mut st) => {
                st.set_nonce(nonce);
                st.into()
            }
            IdentityCreateFromAddresses(_) => {
                return Err(WasmDppError::invalid_argument(
                    "Cannot set identity nonce for Identity Create From Addresses",
                ));
            }
            IdentityTopUpFromAddresses(_) => {
                return Err(WasmDppError::invalid_argument(
                    "Cannot set identity nonce for Identity Top Up From Addresses",
                ));
            }
            AddressFundsTransfer(_)
            | AddressFundingFromAssetLock(_)
            | AddressCreditWithdrawal(_) => {
                return Err(WasmDppError::invalid_argument(
                    "Cannot set identity nonce for address-related transition types",
                ));
            }
            Shield(_)
            | ShieldedTransfer(_)
            | Unshield(_)
            | ShieldFromAssetLock(_)
            | ShieldedWithdrawal(_)
            | IdentityCreateFromShieldedPool(_)
            | TokenShieldedTransferWithShieldedFee(_)
            | TokenUnshieldWithShieldedFee(_)
            | TokenPurchaseFromShieldedPool(_)
            | PrivateDocumentCreateFromShieldedPool(_)
            | IdentityTopUpFromShieldedPool(_) => {
                return Err(WasmDppError::invalid_argument(
                    "Cannot set identity nonce for shielded transition",
                ));
            }
        };
        self.replace(transition);

        Ok(())
    }
}

impl_wasm_type_info!(StateTransitionWasm, StateTransition);

#[cfg(test)]
mod batch_nonce_tests {
    use super::*;
    use dpp::state_transition::batch_transition::BatchTransitionV1;
    use dpp::state_transition::batch_transition::batched_transition::DocumentTransition;
    use dpp::state_transition::batch_transition::batched_transition::document_transition::DocumentTransitionV0Methods;
    use dpp::state_transition::batch_transition::document_delete_transition::v0::DocumentDeleteTransitionV0;

    #[test]
    fn should_only_expose_a_singleton_batch_nonce() {
        let mut batch = BatchTransitionV1::default();
        for nonce in 1..=2 {
            let mut item = DocumentTransition::Delete(DocumentDeleteTransitionV0::default().into());
            item.set_identity_contract_nonce(nonce);
            batch.transitions.push(item.into());
            let transition =
                StateTransitionWasm::from(StateTransition::Batch(batch.clone().into()));
            assert_eq!(
                transition.identity_contract_nonce(),
                (nonce == 1).then_some(1)
            );
        }
    }
}

#[cfg(test)]
mod sign_with_private_key_bytes_tests {
    use super::*;
    use dpp::identity::identity_public_key::accessors::v0::IdentityPublicKeyGettersV0;
    use dpp::identity::identity_public_key::v0::IdentityPublicKeyV0;
    use dpp::identity::{IdentityPublicKey, Purpose, SecurityLevel};
    use dpp::state_transition::identity_update_transition::v0::IdentityUpdateTransitionV0;
    use dpp::util::ml_dsa_65;

    fn identity_update() -> StateTransitionWasm {
        StateTransition::from(IdentityUpdateTransitionV0 {
            signature: Default::default(),
            signature_public_key_id: 0,
            identity_id: Identifier::from([3; 32]),
            revision: 2,
            nonce: 1,
            add_public_keys: vec![],
            disable_public_keys: vec![],
            user_fee_increase: 0,
        })
        .into()
    }

    fn master_key(key_type: KeyType, data: Vec<u8>) -> IdentityPublicKey {
        IdentityPublicKeyV0 {
            id: 4,
            purpose: Purpose::AUTHENTICATION,
            security_level: SecurityLevel::MASTER,
            contract_bounds: None,
            key_type,
            read_only: false,
            data: data.into(),
            disabled_at: None,
        }
        .into()
    }

    /// A seed that is no valid secp256k1 private key (all 0xFF is above the curve order)
    /// crosses the binding and signs the transition with its ML_DSA_65 key: the returned bytes
    /// carry a 3,309 byte signature over the transition's signable bytes and the key's id.
    #[test]
    fn should_sign_a_transition_with_a_post_quantum_seed() {
        let seed = [0xFF; 32];
        let key = master_key(KeyType::ML_DSA_65, ml_dsa_65::public_key_from_seed(&seed));
        let mut transition = identity_update();
        let signable = StateTransition::from(&transition)
            .signable_bytes()
            .expect("expected signable bytes");
        let bytes = transition
            .sign_with_private_key_bytes(seed.to_vec(), &key.clone().into())
            .expect("expected the transition to be signed");

        let signed = StateTransition::deserialize_from_bytes_untrusted(&bytes)
            .expect("expected a transition");
        assert_eq!(signed.signature_public_key_id(), Some(4));
        let signature = signed.signature().expect("expected a signature");
        assert_eq!(signature.len(), ml_dsa_65::SIGNATURE_SIZE);
        ml_dsa_65::verify_data_signature(&signable, signature.as_slice(), key.data().as_slice())
            .expect("expected the signature to verify");
    }

    /// A BLS key, which these bindings do not sign, gives an error and not a trap.
    #[test]
    fn should_refuse_a_bls_key_with_an_error() {
        let key = master_key(KeyType::BLS12_381, vec![1; 48]);
        let mut transition = identity_update();
        assert!(
            transition
                .sign_with_private_key_bytes(vec![1; 32], &key.into())
                .is_err()
        );
    }
}

#[cfg(test)]
mod hash_tests {
    use super::*;
    use dpp::dashcore::{Network, PrivateKey};
    use dpp::identity::identity_public_key::v0::IdentityPublicKeyV0;
    use dpp::identity::{IdentityPublicKey, Purpose, SecurityLevel};
    use dpp::state_transition::GetDataContractSecurityLevelRequirementFn;
    use dpp::state_transition::address_funds_transfer_transition::v0::AddressFundsTransferTransitionV0;
    use dpp::state_transition::identity_credit_transfer_transition::v0::IdentityCreditTransferTransitionV0;
    use dpp::state_transition::split_form::{
        DecodedStateTransition, RawStateTransition, SplitStateTransition,
    };
    use dpp::version::PlatformVersion;

    const PRIVATE_KEY: [u8; 32] = [7; 32];

    fn transfer() -> StateTransition {
        IdentityCreditTransferTransitionV0 {
            identity_id: Identifier::from([3; 32]),
            recipient_id: Identifier::from([4; 32]),
            amount: 1_000,
            nonce: 1,
            ..Default::default()
        }
        .into()
    }

    fn transfer_key(key_type: KeyType) -> IdentityPublicKey {
        IdentityPublicKeyV0 {
            id: 4,
            purpose: Purpose::TRANSFER,
            security_level: SecurityLevel::CRITICAL,
            contract_bounds: None,
            key_type,
            read_only: false,
            data: key_type
                .public_key_data_from_private_key_data(&PRIVATE_KEY, Network::Testnet)
                .expect("expected the public key")
                .into(),
            disabled_at: None,
        }
        .into()
    }

    /// The pair that is sent at protocol version 16, and its transition as a reader of the pair
    /// gets it.
    fn signed_beside(key_type: KeyType) -> (RawStateTransition, StateTransitionWasm) {
        let version = PlatformVersion::get(16).expect("expected protocol version 16");
        let mut transition = transfer();
        transition
            .sign_by_private_key_split(
                &transfer_key(key_type),
                &PRIVATE_KEY,
                None::<GetDataContractSecurityLevelRequirementFn>,
                StateTransitionSigningOptions::default(),
                version,
            )
            .expect("expected the transition to be signed");
        let raw = RawStateTransition::split(&transition, Some(key_type), version)
            .expect("expected a pair");
        let DecodedStateTransition::Split(SplitStateTransition::V0(joined)) = raw
            .decode(Some(key_type), version)
            .expect("expected the pair to decode")
        else {
            panic!("expected a split transition")
        };
        let transition = StateTransitionWasm::in_form(joined.transition, raw.form());
        (raw, transition)
    }

    #[test]
    fn should_give_the_id_of_the_sent_bytes_when_the_signature_is_inside() {
        for key_type in [KeyType::ECDSA_SECP256K1, KeyType::ML_DSA_44] {
            let mut transition = StateTransitionWasm::from(transfer());
            let sent = transition
                .sign_with_private_key_bytes(PRIVATE_KEY.to_vec(), &transfer_key(key_type).into())
                .expect("expected the transition to be signed");
            let sent = RawStateTransition {
                transaction: sent,
                witness: None,
            };
            assert_eq!(
                transition.get_hash(false).expect("expected the id"),
                hex::encode(sent.id()),
                "{key_type}"
            );
        }
    }

    #[test]
    fn should_refuse_to_give_an_id_when_the_signature_travels_beside() {
        for key_type in [KeyType::ECDSA_SECP256K1, KeyType::ML_DSA_44] {
            let (sent, transition) = signed_beside(key_type);
            // What the hash used to be: not the id of the bytes that are sent.
            let joined = StateTransition::from(&transition);
            assert_ne!(joined.transaction_id().expect("expected a hash"), sent.id());

            let error = transition
                .get_hash(false)
                .expect_err("expected no id from the transition alone");
            assert_eq!(error.name(), "InvalidArgument", "{key_type}");
            assert!(error.message().contains("RawStateTransition"), "{error}");
            assert!(transition.clone().get_hash(false).is_err());
            transition
                .get_hash(true)
                .expect("expected the hash of the signable bytes");
        }
    }

    /// The bytes that would now be sent, and whether the hash is their id.
    fn assert_gives_the_id_of_its_bytes(transition: &StateTransitionWasm) {
        let sent = transition.to_bytes().expect("expected bytes");
        assert_eq!(
            transition.get_hash(false).expect("expected the id"),
            hex::encode(hash_single(sent))
        );
    }

    /// `signByPrivateKey` takes a JavaScript value, so it is covered on wasm32, in wasm-sdk.
    #[test]
    fn should_give_the_id_again_once_the_signature_is_replaced_by_one_inside() {
        let (_, mut transition) = signed_beside(KeyType::ML_DSA_44);
        transition
            .sign_with_private_key_bytes(
                PRIVATE_KEY.to_vec(),
                &transfer_key(KeyType::ML_DSA_44).into(),
            )
            .expect("expected the transition to be signed");
        assert_gives_the_id_of_its_bytes(&transition);

        let (_, mut transition) = signed_beside(KeyType::ECDSA_SECP256K1);
        let private_key = PrivateKey::from_byte_array(&PRIVATE_KEY, Network::Testnet)
            .expect("expected a private key")
            .into();
        transition
            .sign(&private_key, &transfer_key(KeyType::ECDSA_SECP256K1).into())
            .expect("expected the transition to be signed");
        assert_gives_the_id_of_its_bytes(&transition);

        let (_, mut transition) = signed_beside(KeyType::ECDSA_SECP256K1);
        assert!(transition.set_signature(vec![9; 65]));
        assert_gives_the_id_of_its_bytes(&transition);
    }

    #[test]
    fn should_still_refuse_to_give_an_id_when_no_signature_was_replaced() {
        // Signing with a private key that is not the key's.
        let (_, mut transition) = signed_beside(KeyType::ML_DSA_44);
        transition
            .sign_with_private_key_bytes(vec![8; 32], &transfer_key(KeyType::ML_DSA_44).into())
            .expect_err("expected another key's private key to be refused");
        assert!(transition.get_hash(false).is_err());

        // Writing back the signature it has.
        let signature = transition.signature().expect("expected a signature");
        assert!(transition.set_signature(signature));
        assert!(transition.get_hash(false).is_err());

        // A kind authorized by its inputs has no signature field to set.
        let mut transition = StateTransitionWasm::in_form(
            StateTransition::AddressFundsTransfer(
                AddressFundsTransferTransitionV0::default().into(),
            ),
            StateTransitionForm::Split,
        );
        assert!(!transition.set_signature(vec![9; 65]));
        assert!(transition.get_hash(false).is_err());
    }
}
