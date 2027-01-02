//! Act on a contract with code (protocol version 17): call it, give it something, store its
//! code, deploy and manage its versions, cancel its jobs, and propose that the network acts
//! against it.
//!
//! ```ignore
//! let call = ContractCall::new("count.add", vec![], max_fee);
//! let result = identity
//!     .call_smart_contract(&sdk, contract_id, call, None, signer, None)
//!     .await?;
//! println!("{:?}", result.returned);
//! ```

use crate::platform::transition::broadcast::{
    BroadcastStateTransition, StateTransitionWaitResult, TypedWaitResult,
};
use crate::platform::transition::put_settings::PutSettings;
use crate::platform::transition::validation::ensure_valid_state_transition_structure;
use crate::platform::transition::waitable::Waitable;
use crate::{Error, Sdk};
use dpp::consensus::state::smart_contract::ContractCallFailedError;
use dpp::consensus::ConsensusError;
use dpp::fee::Credits;
use dpp::identity::accessors::IdentityGettersV0;
use dpp::identity::contract_bounds::{BatchedTransitionBoundsCheck, ContractBounds};
use dpp::identity::identity_public_key::accessors::v0::IdentityPublicKeyGettersV0;
use dpp::identity::identity_public_key::accessors::v1::IdentityPublicKeyGettersV1;
use dpp::identity::signer::Signer;
use dpp::identity::{Identity, IdentityPublicKey, KeyID, Purpose};
use dpp::platform_value::{Identifier, Value};
use dpp::prelude::TimestampMillis;
#[cfg(feature = "serde")]
use dpp::serialization::{json_safe_option_u64, json_safe_u64};
use dpp::smart_contract::abi::value::Value as ContractValue;
use dpp::smart_contract::action::{ContractMethodCall, SmartContractAction};
use dpp::smart_contract::asset::{ContractAmount, ContractRight};
use dpp::smart_contract::outcome::SmartContractActionOutcome;
use dpp::smart_contract::receipt::{ContractCallOutcome, ContractReceipt};
#[cfg(feature = "serde")]
use dpp::smart_contract::value::to_json;
use dpp::smart_contract::value::{decode_returned, encode_arguments};
use dpp::smart_contract::ComputationUnits;
use dpp::state_transition::proof_result::StateTransitionProofGuarantee::ExecutionProved;
use dpp::state_transition::proof_result::StateTransitionProofResult;
use dpp::state_transition::smart_contract_transition::methods::SmartContractTransitionMethodsV0;
use dpp::state_transition::smart_contract_transition::SmartContractTransition;
use dpp::version::feature_initial_protocol_versions::SMART_CONTRACT_INITIAL_PROTOCOL_VERSION;
use dpp::version::PlatformVersion;
use dpp::ProtocolError;
#[cfg(feature = "serde")]
use serde::Deserialize;
#[cfg(feature = "serde")]
use serde_json::{json, Value as JsonValue};
use std::cmp::Reverse;

/// A call of a contract's method, as an application makes it.
#[derive(Debug, Clone, PartialEq)]
#[cfg_attr(
    feature = "serde",
    derive(Deserialize),
    serde(rename_all = "camelCase", deny_unknown_fields)
)]
pub struct ContractCall {
    /// The method.
    pub method: String,
    /// The version to call, while it is supported. `None` calls the active one.
    #[cfg_attr(feature = "serde", serde(default))]
    pub version: Option<u32>,
    /// The arguments, in the order the method takes them. [`encode_arguments`] says how to
    /// write an identifier or a float where the source of the values has none.
    #[cfg_attr(feature = "serde", serde(default))]
    pub arguments: Vec<Value>,
    /// What is given to the contract with the call.
    #[cfg_attr(feature = "serde", serde(default))]
    pub deposits: Vec<ContractAmount>,
    /// What the contract may do on the signer's behalf.
    #[cfg_attr(feature = "serde", serde(default))]
    pub rights: Vec<ContractRight>,
    /// The most computation units the call may use. `None` allows as many as the network does.
    #[cfg_attr(feature = "serde", serde(default, with = "json_safe_option_u64"))]
    pub max_units: Option<ComputationUnits>,
    /// The most the call may cost, beside its deposits. The signer must hold it.
    #[cfg_attr(feature = "serde", serde(with = "json_safe_u64"))]
    pub max_fee: Credits,
}

impl ContractCall {
    /// A call of the active version that gives the contract nothing.
    pub fn new(method: impl Into<String>, arguments: Vec<Value>, max_fee: Credits) -> Self {
        Self {
            method: method.into(),
            version: None,
            arguments,
            deposits: vec![],
            rights: vec![],
            max_units: None,
            max_fee,
        }
    }

    /// The action that makes the call.
    pub fn into_action(
        self,
        platform_version: &PlatformVersion,
    ) -> Result<SmartContractAction, Error> {
        let limits = platform_version.system_limits.smart_contracts.as_ref();
        let max_units = self
            .max_units
            .or(limits.map(|limits| limits.call.max_units))
            .ok_or_else(|| {
                Error::Generic("the network has no smart contracts at this version".to_string())
            })?;
        let arguments =
            encode_arguments(self.arguments).map_err(|error| Error::Generic(error.to_string()))?;
        Ok(SmartContractAction::Call(ContractMethodCall {
            method: self.method,
            version: self.version,
            arguments,
            deposits: self.deposits,
            rights: self.rights,
            max_units,
            max_fee: self.max_fee,
        }))
    }
}

/// What a call that succeeded left.
#[derive(Debug, Clone, PartialEq)]
pub struct ContractCallResult {
    /// What the method returned. `None` when no receipt tells: the contract keeps none, or the
    /// value is too long for one, which then has its hash.
    pub returned: Option<ContractValue>,
    /// The id of the call's receipt.
    pub receipt_id: Identifier,
    /// The receipt, for a contract that keeps them.
    pub receipt: Option<ContractReceipt>,
}

#[cfg(feature = "serde")]
impl ContractCallResult {
    /// The result as JSON: `{"returned", "receiptId", "receipt"}`, with what the method
    /// returned as [`to_json`] writes it.
    pub fn into_json(self) -> JsonValue {
        json!({
            "returned": self.returned.map(to_json),
            "receiptId": self.receipt_id,
            "receipt": self.receipt,
        })
    }
}

impl TryFrom<SmartContractActionOutcome> for ContractCallResult {
    type Error = Error;

    fn try_from(outcome: SmartContractActionOutcome) -> Result<Self, Self::Error> {
        let SmartContractActionOutcome::Called {
            receipt_id,
            receipt,
        } = outcome
        else {
            return Err(Error::Generic(format!(
                "expected the outcome of a call, got {outcome:?}"
            )));
        };
        let returned = receipt
            .as_ref()
            .and_then(ContractReceipt::returned_bytes)
            .map(decode_returned)
            .transpose()
            .map_err(|error| Error::Generic(error.to_string()))?;
        Ok(Self {
            returned,
            receipt_id,
            receipt,
        })
    }
}

/// What a proof shows of an action on a contract.
#[derive(Debug, Clone, PartialEq)]
pub struct SmartContractActionResult {
    /// The contract.
    pub contract_id: Identifier,
    /// What the action left.
    pub outcome: SmartContractActionOutcome,
}

impl TryFrom<StateTransitionProofResult> for SmartContractActionResult {
    type Error = Error;

    fn try_from(value: StateTransitionProofResult) -> Result<Self, Self::Error> {
        match value {
            StateTransitionProofResult::VerifiedSmartContractAction(contract_id, outcome) => {
                Ok(Self {
                    contract_id,
                    outcome,
                })
            }
            other => Err(Error::Generic(format!(
                "expected the proof result of an action on a contract, got {other}"
            ))),
        }
    }
}

impl Sdk {
    /// The action that makes `call`, with the limits of the network's protocol version where
    /// the call leaves them open.
    pub async fn smart_contract_call_action(
        &self,
        call: ContractCall,
    ) -> Result<SmartContractAction, Error> {
        self.require_protocol_version(SMART_CONTRACT_INITIAL_PROTOCOL_VERSION, "smart contracts")
            .await?;
        call.into_action(self.version())
    }
}

/// An identity that acts on contracts with code.
#[async_trait::async_trait]
pub trait ActOnSmartContract: Waitable {
    /// Does `action` on the contract `contract_id`, signed by this identity, and resolves once
    /// what it left is proved.
    ///
    /// Without `signing_key_to_use`, the weakest authentication key that may sign the action and
    /// that the signer holds is used: of the high level for a call that hands the contract nothing,
    /// if there is one, and of the critical level otherwise. A key with a budget or an expiry is
    /// used only if there is none without, and one bound to the contract only if there is none
    /// without bounds, for a call that hands over no token.
    ///
    /// A call that fails in the contract is an error, and is charged for.
    async fn act_on_smart_contract<S: Signer<IdentityPublicKey> + Send>(
        &self,
        sdk: &Sdk,
        contract_id: Identifier,
        action: SmartContractAction,
        signing_key_to_use: Option<&IdentityPublicKey>,
        signer: S,
        settings: Option<PutSettings>,
    ) -> Result<SmartContractActionResult, Error>;

    /// [`Self::act_on_smart_contract`] that returns what the action left with the guarantee,
    /// the owner's balance, the metadata, the receipt and the state before the transition's
    /// block.
    async fn act_on_smart_contract_with_wait_result<S: Signer<IdentityPublicKey> + Send>(
        &self,
        sdk: &Sdk,
        contract_id: Identifier,
        action: SmartContractAction,
        signing_key_to_use: Option<&IdentityPublicKey>,
        signer: S,
        settings: Option<PutSettings>,
    ) -> Result<TypedWaitResult<SmartContractActionResult>, Error>;

    /// Calls a method of the contract `contract_id`. See [`Self::act_on_smart_contract`].
    async fn call_smart_contract<S: Signer<IdentityPublicKey> + Send>(
        &self,
        sdk: &Sdk,
        contract_id: Identifier,
        call: ContractCall,
        signing_key_to_use: Option<&IdentityPublicKey>,
        signer: S,
        settings: Option<PutSettings>,
    ) -> Result<ContractCallResult, Error>;

    /// [`Self::call_smart_contract`] that returns the result of the call with what the wait
    /// established.
    async fn call_smart_contract_with_wait_result<S: Signer<IdentityPublicKey> + Send>(
        &self,
        sdk: &Sdk,
        contract_id: Identifier,
        call: ContractCall,
        signing_key_to_use: Option<&IdentityPublicKey>,
        signer: S,
        settings: Option<PutSettings>,
    ) -> Result<TypedWaitResult<ContractCallResult>, Error>;
}

#[async_trait::async_trait]
impl ActOnSmartContract for Identity {
    async fn act_on_smart_contract<S: Signer<IdentityPublicKey> + Send>(
        &self,
        sdk: &Sdk,
        contract_id: Identifier,
        action: SmartContractAction,
        signing_key_to_use: Option<&IdentityPublicKey>,
        signer: S,
        settings: Option<PutSettings>,
    ) -> Result<SmartContractActionResult, Error> {
        self.act_on_smart_contract_with_wait_result(
            sdk,
            contract_id,
            action,
            signing_key_to_use,
            signer,
            settings,
        )
        .await
        .map(|waited| waited.value)
    }

    async fn act_on_smart_contract_with_wait_result<S: Signer<IdentityPublicKey> + Send>(
        &self,
        sdk: &Sdk,
        contract_id: Identifier,
        action: SmartContractAction,
        signing_key_to_use: Option<&IdentityPublicKey>,
        signer: S,
        settings: Option<PutSettings>,
    ) -> Result<TypedWaitResult<SmartContractActionResult>, Error> {
        sdk.require_protocol_version(SMART_CONTRACT_INITIAL_PROTOCOL_VERSION, "smart contracts")
            .await?;
        let signing_key_id = match signing_key_to_use {
            Some(key) => key.id(),
            None => {
                let now = sdk.verified_block_time_ms();
                signing_key(self, contract_id, &action, &signer, now)?
            }
        };
        let user_fee_increase = settings
            .and_then(|settings| settings.user_fee_increase)
            .unwrap_or_default();
        let (action, signer) = (&action, &signer);
        let state_transition = sdk
            .sign_with_identity_contract_nonce(
                self.id(),
                contract_id,
                settings,
                |identity_contract_nonce| async move {
                    let state_transition = SmartContractTransition::try_from_identity_with_signer(
                        self,
                        &signing_key_id,
                        contract_id,
                        action.clone(),
                        identity_contract_nonce,
                        user_fee_increase,
                        signer,
                        sdk.version(),
                        None,
                    )
                    .await?;
                    ensure_valid_state_transition_structure(&state_transition, sdk.version())?;
                    Ok(state_transition)
                },
            )
            .await?;
        // Not signed and sent again when another client used its nonce (`Sdk::sign_and_send`): that
        // client may have acted on this contract, no read tells whether the action still does what
        // it was signed for, and one that fails is charged for.
        let wait = state_transition
            .broadcast_and_wait_for_outcome(sdk, ExecutionProved, settings)
            .await?;
        require_succeeded(wait)?
            .into_typed()
            .map_err(Error::into_unconfirmed)
    }

    async fn call_smart_contract<S: Signer<IdentityPublicKey> + Send>(
        &self,
        sdk: &Sdk,
        contract_id: Identifier,
        call: ContractCall,
        signing_key_to_use: Option<&IdentityPublicKey>,
        signer: S,
        settings: Option<PutSettings>,
    ) -> Result<ContractCallResult, Error> {
        self.call_smart_contract_with_wait_result(
            sdk,
            contract_id,
            call,
            signing_key_to_use,
            signer,
            settings,
        )
        .await
        .map(|waited| waited.value)
    }

    async fn call_smart_contract_with_wait_result<S: Signer<IdentityPublicKey> + Send>(
        &self,
        sdk: &Sdk,
        contract_id: Identifier,
        call: ContractCall,
        signing_key_to_use: Option<&IdentityPublicKey>,
        signer: S,
        settings: Option<PutSettings>,
    ) -> Result<TypedWaitResult<ContractCallResult>, Error> {
        let action = sdk.smart_contract_call_action(call).await?;
        self.act_on_smart_contract_with_wait_result(
            sdk,
            contract_id,
            action,
            signing_key_to_use,
            signer,
            settings,
        )
        .await?
        .try_map(|result| ContractCallResult::try_from(result.outcome))
        .map_err(Error::into_unconfirmed)
    }
}

/// Refuses the result of a call whose own receipt says that it failed. The wait proved that a block
/// holds this very transition and did not refuse it. The state does not: the receipt of another
/// call with the same nonce looks the same.
fn require_succeeded(wait: StateTransitionWaitResult) -> Result<StateTransitionWaitResult, Error> {
    let StateTransitionProofResult::VerifiedSmartContractAction(
        contract_id,
        SmartContractActionOutcome::Called {
            receipt: Some(receipt),
            ..
        },
    ) = wait.outcome.result()
    else {
        return Ok(wait);
    };
    let receipt = receipt.v0();
    match &receipt.outcome {
        ContractCallOutcome::Succeeded { .. } => Ok(wait),
        ContractCallOutcome::Failed { failure } => {
            let failed =
                ContractCallFailedError::new(*contract_id, receipt.method.clone(), failure.clone());
            Err(ProtocolError::from(ConsensusError::from(failed)).into())
        }
    }
}

/// The key that signs `action` when the caller names none. At the time `now`, if it is known, the
/// key has not expired. Platform refuses a change of the contract's code by a key with a budget or
/// an expiry, so such a key is never chosen for one.
fn signing_key<S: Signer<IdentityPublicKey>>(
    identity: &Identity,
    contract_id: Identifier,
    action: &SmartContractAction,
    signer: &S,
    now: Option<TimestampMillis>,
) -> Result<KeyID, Error> {
    let hands_over_no_token =
        matches!(action, SmartContractAction::Call(call) if call.tokens().is_empty());
    let cover_it = |bounds: &ContractBounds| {
        hands_over_no_token
            && bounds.check_contract_call(contract_id) == BatchedTransitionBoundsCheck::Allowed
    };
    identity
        .public_keys()
        .values()
        .filter(|key| {
            key.purpose() == Purpose::AUTHENTICATION
                && action
                    .signing_security_levels()
                    .contains(&key.security_level())
                && key.disabled_at().is_none()
                && !now.is_some_and(|now| key.is_expired_at(now))
                && !(action.changes_code() && key.has_limits())
                && key.contract_bounds().is_none_or(cover_it)
                && signer.can_sign_with(key)
        })
        .min_by_key(|key| {
            (
                key.has_limits(),
                key.contract_bounds().is_some(),
                Reverse(key.security_level()),
                key.id(),
            )
        })
        .map(|key| key.id())
        .ok_or_else(|| {
            Error::Generic(
                "the signer holds no authentication key of this identity that may sign the action"
                    .to_string(),
            )
        })
}

#[cfg(all(test, feature = "serde"))]
mod tests {
    use super::*;
    use crate::platform::transition::batch::VerifiedTransactionReceipt;
    use crate::platform::transition::broadcast::StateBeforeBlockVerification;
    use dapi_grpc::platform::v0::ResponseMetadata;
    use dpp::address_funds::AddressWitness;
    use dpp::consensus::state::state_error::StateError;
    use dpp::identity::identity_public_key::v0::IdentityPublicKeyV0;
    use dpp::identity::v0::IdentityV0;
    use dpp::identity::SecurityLevel;
    use dpp::platform_value::string_encoding::Encoding;
    use dpp::platform_value::BinaryData;
    use dpp::smart_contract::abi::codec::{decode, encode};
    use dpp::smart_contract::asset::ContractAsset;
    use dpp::smart_contract::receipt::{
        ContractCallFailure, ContractInvocation, ContractReceiptV0, ReturnedValue,
    };
    use dpp::state_transition::proof_result::StateTransitionProofOutcome;

    #[test]
    fn should_make_a_call_of_what_an_application_writes() {
        let platform_version = PlatformVersion::latest();
        let recipient = Identifier::new([3; 32]);
        let call: ContractCall = serde_json::from_value(json!({
            "method": "pot.pay",
            "arguments": [{ "$identifier": recipient }, 5],
            "maxFee": "20000000000000000",
        }))
        .expect("expected a call");
        let action = call
            .into_action(platform_version)
            .expect("expected an action");
        let SmartContractAction::Call(call) = action else {
            panic!("expected a call");
        };
        assert_eq!(call.max_fee, 20_000_000_000_000_000);
        let limits = platform_version.system_limits.smart_contracts.as_ref();
        assert_eq!(
            Some(call.max_units),
            limits.map(|limits| limits.call.max_units)
        );
        assert_eq!(
            decode::<Vec<ContractValue>>(call.arguments.as_slice()),
            Ok(vec![
                ContractValue::Identifier(recipient.to_buffer()),
                ContractValue::U64(5)
            ])
        );
    }

    /// Holds the ids of the keys it can sign with, and signs nothing.
    #[derive(Debug)]
    struct KeyIdSigner<'a>(&'a [KeyID]);

    #[async_trait::async_trait]
    impl Signer<IdentityPublicKey> for KeyIdSigner<'_> {
        async fn sign(
            &self,
            _key: &IdentityPublicKey,
            _data: &[u8],
        ) -> Result<BinaryData, ProtocolError> {
            Err(ProtocolError::Generic("nothing is signed".to_string()))
        }

        async fn sign_create_witness(
            &self,
            _key: &IdentityPublicKey,
            _data: &[u8],
        ) -> Result<AddressWitness, ProtocolError> {
            Err(ProtocolError::Generic("nothing is signed".to_string()))
        }

        fn can_sign_with(&self, key: &IdentityPublicKey) -> bool {
            self.0.contains(&key.id())
        }
    }

    #[test]
    fn should_choose_the_weakest_key_and_a_bound_one_only_if_there_is_no_other() {
        let contract_id = Identifier::new([7; 32]);
        let bound_to = |id| Some(ContractBounds::SingleContract { id });
        let keys = [
            (1, SecurityLevel::HIGH, bound_to(contract_id)),
            (2, SecurityLevel::CRITICAL, bound_to(contract_id)),
            (3, SecurityLevel::CRITICAL, None),
            (4, SecurityLevel::HIGH, None),
            (5, SecurityLevel::HIGH, bound_to(Identifier::new([8; 32]))),
        ];
        let public_keys = keys.map(|(id, security_level, contract_bounds)| {
            let key: IdentityPublicKey = IdentityPublicKeyV0 {
                id,
                purpose: Purpose::AUTHENTICATION,
                security_level,
                contract_bounds,
                ..Default::default()
            }
            .into();
            (id, key)
        });
        let identity: Identity = IdentityV0 {
            id: Identifier::new([1; 32]),
            public_keys: public_keys.into_iter().collect(),
            balance: 0,
            revision: 0,
        }
        .into();
        let call = |asset: Option<ContractAsset>| {
            let deposits = asset.map(|asset| ContractAmount { asset, amount: 5 });
            ContractCall {
                deposits: deposits.into_iter().collect(),
                ..ContractCall::new("count.add", vec![], 1)
            }
            .into_action(PlatformVersion::latest())
            .expect("expected an action")
        };
        let token = ContractAsset::Token {
            token_id: Identifier::new([4; 32]),
        };
        let cancel = SmartContractAction::CancelPendingVersion { version: 2 };
        for (action, held, expected) in [
            (call(None), &[1, 2, 3, 4, 5][..], Some(4)),
            (call(None), &[1, 2, 3, 5], Some(3)),
            (call(None), &[1, 2, 5], Some(1)),
            (call(None), &[5], None),
            (call(Some(ContractAsset::Credits)), &[1, 2, 4, 5], Some(2)),
            (call(Some(token)), &[1, 2, 5], None),
            (cancel, &[1, 2, 4, 5], None),
        ] {
            let chosen = signing_key(&identity, contract_id, &action, &KeyIdSigner(held), None);
            assert_eq!(chosen.ok(), expected, "{action:?} {held:?}");
        }
    }

    #[test]
    fn should_pass_over_an_expired_key_and_one_with_limits() {
        const NOW: TimestampMillis = 1_000;
        let contract_id = Identifier::new([7; 32]);
        let key = |id, contract_bounds, budget, expires_at| {
            let key = IdentityPublicKeyV0 {
                id,
                purpose: Purpose::AUTHENTICATION,
                security_level: SecurityLevel::HIGH,
                contract_bounds,
                ..Default::default()
            };
            (
                id,
                IdentityPublicKey::from(key).with_limits(budget, expires_at),
            )
        };
        let bound = || Some(ContractBounds::SingleContract { id: contract_id });
        for (keys, expected) in [
            (
                [
                    key(1, bound(), None, Some(NOW)),
                    key(2, bound(), None, Some(NOW + 1)),
                ],
                2,
            ),
            (
                [key(1, bound(), Some(5), None), key(2, bound(), None, None)],
                2,
            ),
            (
                [key(1, None, Some(5), None), key(2, bound(), None, None)],
                2,
            ),
        ] {
            let identity: Identity = IdentityV0 {
                id: Identifier::new([1; 32]),
                public_keys: keys.into_iter().collect(),
                balance: 0,
                revision: 0,
            }
            .into();
            let action = ContractCall::new("count.add", vec![], 1)
                .into_action(PlatformVersion::latest())
                .expect("expected an action");
            let signer = KeyIdSigner(&[1, 2]);
            let chosen = signing_key(&identity, contract_id, &action, &signer, Some(NOW));
            assert_eq!(chosen.ok(), Some(expected), "{:?}", identity.public_keys());
        }
    }

    #[test]
    fn should_not_choose_a_key_with_limits_to_change_code() {
        let contract_id = Identifier::new([7; 32]);
        let critical = |id, budget, expires_at| {
            let key = IdentityPublicKeyV0 {
                id,
                purpose: Purpose::AUTHENTICATION,
                security_level: SecurityLevel::CRITICAL,
                ..Default::default()
            };
            (
                id,
                IdentityPublicKey::from(key).with_limits(budget, expires_at),
            )
        };
        let identity: Identity = IdentityV0 {
            id: Identifier::new([1; 32]),
            public_keys: [
                critical(1, Some(5), None),
                critical(2, None, Some(u64::MAX)),
                critical(3, None, None),
            ]
            .into_iter()
            .collect(),
            balance: 0,
            revision: 0,
        }
        .into();
        let cancel = SmartContractAction::CancelPendingVersion { version: 2 };
        let call = ContractCall::new("count.add", vec![], 1)
            .into_action(PlatformVersion::latest())
            .expect("expected an action");
        for (action, held, expected) in [
            (&cancel, &[1, 2, 3][..], Some(3)),
            (&cancel, &[1, 2], None),
            (&call, &[1, 2], Some(1)),
        ] {
            let chosen = signing_key(&identity, contract_id, action, &KeyIdSigner(held), Some(1));
            assert_eq!(chosen.ok(), expected, "{action:?} {held:?}");
        }
    }

    fn receipt(outcome: ContractCallOutcome) -> ContractReceipt {
        ContractReceipt::V0(ContractReceiptV0 {
            invocation: ContractInvocation::Transaction {
                identity_id: Identifier::new([1; 32]),
                nonce: 1,
            },
            version: 1,
            method: "count.add".to_string(),
            outcome,
            units: 5,
            fee: 6,
            block_height: 7,
            block_time_ms: 8,
            core_block_height: 9,
            expires_at_ms: None,
        })
    }

    #[test]
    fn should_not_take_a_call_that_failed_for_done() {
        let result = |outcome: Option<ContractCallOutcome>| {
            let called = StateTransitionProofResult::VerifiedSmartContractAction(
                Identifier::new([2; 32]),
                SmartContractActionOutcome::Called {
                    receipt_id: Identifier::new([9; 32]),
                    receipt: outcome.map(receipt),
                },
            );
            require_succeeded(StateTransitionWaitResult {
                outcome: StateTransitionProofOutcome::affected_state(called),
                metadata: ResponseMetadata::default(),
                receipt: Some(VerifiedTransactionReceipt {
                    block_height: 7,
                    code: 0,
                    gas_used: 9,
                }),
                state_before_block: StateBeforeBlockVerification::NotInResponse,
            })
        };
        let succeeded = || ContractCallOutcome::Succeeded {
            returned: ReturnedValue::Bytes {
                bytes: vec![].into(),
            },
        };
        let failed = || ContractCallOutcome::Failed {
            failure: ContractCallFailure::Trapped,
        };
        assert!(result(Some(succeeded())).is_ok());
        assert!(result(None).is_ok());
        let refused = result(Some(failed())).expect_err("expected the failure of the call");
        assert!(
            matches!(
                &refused,
                Error::Protocol(ProtocolError::ConsensusError(error)) if matches!(
                    &**error,
                    ConsensusError::StateError(StateError::ContractCallFailedError(error))
                        if *error.failure() == ContractCallFailure::Trapped
                )
            ),
            "{refused:?}"
        );
    }

    #[test]
    fn should_read_what_a_call_returned_from_its_receipt() {
        let receipt_id = Identifier::new([9; 32]);
        let returned = ContractValue::U64(7);
        let bytes = encode(&returned).expect("expected to encode");
        let receipt = receipt(ContractCallOutcome::Succeeded {
            returned: ReturnedValue::Bytes {
                bytes: bytes.into(),
            },
        });
        let result = |receipt| {
            ContractCallResult::try_from(SmartContractActionOutcome::Called {
                receipt_id,
                receipt,
            })
            .expect("expected a result")
        };
        let json = result(Some(receipt.clone())).into_json();
        assert_eq!(json["returned"], 7);
        assert_eq!(json["receiptId"], receipt_id.to_string(Encoding::Base58));
        assert_eq!(json["receipt"]["method"], "count.add");
        assert_eq!(result(Some(receipt)).returned, Some(returned));
        assert_eq!(result(None).returned, None);
    }
}
