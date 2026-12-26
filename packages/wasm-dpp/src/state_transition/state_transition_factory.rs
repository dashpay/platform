use crate::batch_transition::BatchTransitionWasm;
use crate::data_contract::{DataContractCreateTransitionWasm, DataContractUpdateTransitionWasm};
use crate::errors::from_dpp_err;
use crate::identity::state_transition::{
    IdentityCreateTransitionWasm, IdentityCreditTransferTransitionWasm,
    IdentityCreditWithdrawalTransitionWasm, IdentityTopUpTransitionWasm,
    IdentityUpdateTransitionWasm,
};
use crate::state_transition::errors::invalid_state_transition_error::InvalidStateTransitionErrorWasm;
use crate::state_transition::errors::state_transition_is_not_active_error::StateTransitionIsNotActiveErrorWasm;
use crate::voting::state_transition::masternode_vote_transition::MasternodeVoteTransitionWasm;
use dpp::state_transition::errors::StateTransitionError;
use dpp::state_transition::state_transition_factory::StateTransitionFactory;
use dpp::state_transition::StateTransition;
use dpp::ProtocolError;
use wasm_bindgen::{prelude::wasm_bindgen, JsValue};

#[wasm_bindgen(js_name = StateTransitionFactory)]
pub struct StateTransitionFactoryWasm(StateTransitionFactory);

impl From<StateTransitionFactory> for StateTransitionFactoryWasm {
    fn from(factory: StateTransitionFactory) -> Self {
        Self(factory)
    }
}

impl From<&StateTransitionFactory> for StateTransitionFactoryWasm {
    fn from(factory: &StateTransitionFactory) -> Self {
        Self(factory.to_owned())
    }
}

impl StateTransitionFactoryWasm {
    pub fn state_transition_wasm_from_factory_result(
        result: Result<StateTransition, ProtocolError>,
    ) -> Result<JsValue, JsValue> {
        match result {
            Ok(state_transition) => match state_transition {
                StateTransition::DataContractCreate(st) => {
                    Ok(DataContractCreateTransitionWasm::from(st).into())
                }
                StateTransition::DataContractUpdate(st) => {
                    Ok(DataContractUpdateTransitionWasm::from(st).into())
                }
                StateTransition::IdentityCreate(st) => {
                    Ok(IdentityCreateTransitionWasm::from(st).into())
                }
                StateTransition::IdentityUpdate(st) => {
                    Ok(IdentityUpdateTransitionWasm::from(st).into())
                }
                StateTransition::IdentityTopUp(st) => {
                    Ok(IdentityTopUpTransitionWasm::from(st).into())
                }
                StateTransition::IdentityCreditTransfer(st) => {
                    Ok(IdentityCreditTransferTransitionWasm::from(st).into())
                }
                StateTransition::IdentityCreditWithdrawal(st) => {
                    Ok(IdentityCreditWithdrawalTransitionWasm::from(st).into())
                }
                StateTransition::Batch(st) => Ok(BatchTransitionWasm::from(st).into()),
                StateTransition::MasternodeVote(st) => {
                    Ok(MasternodeVoteTransitionWasm::from(st).into())
                }
                StateTransition::IdentityCreditTransferToAddresses(st) => {
                    serde_wasm_bindgen::to_value(&st).map_err(|e| JsValue::from(e.to_string()))
                }
                StateTransition::IdentityCreateFromAddresses(st) => {
                    serde_wasm_bindgen::to_value(&st).map_err(|e| JsValue::from(e.to_string()))
                }
                StateTransition::IdentityTopUpFromAddresses(st) => {
                    serde_wasm_bindgen::to_value(&st).map_err(|e| JsValue::from(e.to_string()))
                }
                StateTransition::AddressFundsTransfer(st) => {
                    serde_wasm_bindgen::to_value(&st).map_err(|e| JsValue::from(e.to_string()))
                }
                StateTransition::AddressFundingFromAssetLock(st) => {
                    serde_wasm_bindgen::to_value(&st).map_err(|e| JsValue::from(e.to_string()))
                }
                StateTransition::AddressCreditWithdrawal(st) => {
                    serde_wasm_bindgen::to_value(&st).map_err(|e| JsValue::from(e.to_string()))
                }
                StateTransition::Shield(_)
                | StateTransition::ShieldedTransfer(_)
                | StateTransition::Unshield(_)
                | StateTransition::ShieldFromAssetLock(_)
                | StateTransition::ShieldedWithdrawal(_)
                | StateTransition::IdentityCreateFromShieldedPool(_)
                | StateTransition::ShieldFromIdentity(_)
                | StateTransition::TokenShieldedTransferWithShieldedFee(_)
                | StateTransition::TokenUnshieldWithShieldedFee(_)
                | StateTransition::TokenPurchaseFromShieldedPool(_)
                | StateTransition::PrivateDocumentCreateFromShieldedPool(_)
                | StateTransition::IdentityTopUpFromShieldedPool(_) => Err(JsValue::from_str(
                    "shielded transitions are not yet supported in wasm-dpp StateTransitionFactory",
                )),
                StateTransition::IdentityKeyLimitsUpdate(_) => Err(JsValue::from_str(
                    "identity key limits update transitions are not supported in wasm-dpp StateTransitionFactory; use wasm-dpp2",
                )),
                StateTransition::ContractUserModeration(_) => Err(JsValue::from_str(
                    "contract user moderation transitions are not supported in wasm-dpp StateTransitionFactory; use wasm-dpp2",
                )),
                StateTransition::ContractFeeClaim(_) => Err(JsValue::from_str(
                    "contract fee claim transitions are not supported in wasm-dpp StateTransitionFactory; use wasm-dpp2",
                )),
                StateTransition::SmartContract(_) => Err(JsValue::from_str(
                    "smart contract transitions are not supported in wasm-dpp StateTransitionFactory; use wasm-dpp2",
                )),
            },
            Err(dpp::ProtocolError::StateTransitionError(e)) => match e {
                StateTransitionError::InvalidStateTransitionError {
                    errors,
                    raw_state_transition,
                } => Err(InvalidStateTransitionErrorWasm::new(
                    errors,
                    serde_wasm_bindgen::to_value(&raw_state_transition)?,
                )
                .into()),
                StateTransitionError::StateTransitionIsNotActiveError {
                    state_transition_type,
                    active_version_range,
                    current_protocol_version,
                } => Err(StateTransitionIsNotActiveErrorWasm::new(
                    state_transition_type,
                    active_version_range,
                    current_protocol_version,
                )
                .into()),
            },
            Err(other) => Err(from_dpp_err(other)),
        }
    }
}

#[wasm_bindgen(js_class = StateTransitionFactory)]
impl StateTransitionFactoryWasm {
    // #[wasm_bindgen(constructor)]
    // pub fn new(
    //     state_repository: ExternalStateRepositoryLike,
    //     bls_adapter: JsBlsAdapter,
    // ) -> Result<StateTransitionFactoryWasm, JsValue> {
    //     let state_repository_wrapper =
    //         Arc::new(ExternalStateRepositoryLikeWrapper::new(state_repository));
    //     let protocol_version_validator = Arc::new(ProtocolVersionValidator::default());
    //
    //     let adapter = BlsAdapter(bls_adapter);
    //
    //     let pk_validator =
    //         Arc::new(PublicKeysValidator::new(adapter.clone()).map_err(from_dpp_init_error)?);
    //     let pk_sig_validator = Arc::new(PublicKeysSignaturesValidator::new(adapter.clone()));
    //
    //     let asset_lock_tx_validator = Arc::new(AssetLockTransactionValidator::new(
    //         state_repository_wrapper.clone(),
    //     ));
    //
    //     let asset_lock_validator = Arc::new(AssetLockProofValidator::new(
    //         InstantAssetLockProofStructureValidator::new(
    //             state_repository_wrapper.clone(),
    //             asset_lock_tx_validator.clone(),
    //         )
    //         .map_err(from_dpp_init_error)?,
    //         ChainAssetLockProofStructureValidator::new(
    //             state_repository_wrapper.clone(),
    //             asset_lock_tx_validator,
    //         )
    //         .map_err(from_dpp_init_error)?,
    //     ));
    //
    //     let state_transition_basic_validator = StateTransitionBasicValidator::new(
    //         state_repository_wrapper.clone(),
    //         StateTransitionByTypeValidator::new(
    //             DataContractCreateTransitionBasicValidator::new(protocol_version_validator.clone())
    //                 .with_js_error()?,
    //             DataContractUpdateTransitionBasicValidator::new(
    //                 state_repository_wrapper.clone(),
    //                 protocol_version_validator.clone(),
    //             )
    //             .map_err(from_dpp_init_error)?,
    //             IdentityCreateTransitionBasicValidator::new(
    //                 protocol_version_validator.deref().clone(),
    //                 pk_validator.clone(),
    //                 pk_validator.clone(),
    //                 asset_lock_validator.clone(),
    //                 adapter,
    //                 pk_sig_validator.clone(),
    //             )
    //             .map_err(from_dpp_init_error)?,
    //             ValidateIdentityUpdateTransitionBasic::new(
    //                 ProtocolVersionValidator::default(),
    //                 pk_validator,
    //                 pk_sig_validator,
    //             )
    //             .with_js_error()?,
    //             IdentityTopUpTransitionBasicValidator::new(
    //                 ProtocolVersionValidator::default(),
    //                 asset_lock_validator,
    //             )
    //             .map_err(from_dpp_init_error)?,
    //             IdentityCreditWithdrawalTransitionBasicValidator::new(
    //                 protocol_version_validator.clone(),
    //             )
    //             .map_err(from_dpp_init_error)?,
    //             DocumentBatchTransitionBasicValidator::new(
    //                 state_repository_wrapper.clone(),
    //                 protocol_version_validator.clone(),
    //             ),
    //             IdentityCreditTransferTransitionBasicValidator::new(
    //                 ProtocolVersionValidator::default(),
    //             )
    //             .map_err(from_dpp_init_error)?,
    //         ),
    //     );
    //
    //     let factory = StateTransitionFactory::new(
    //         state_repository_wrapper,
    //         Arc::new(state_transition_basic_validator),
    //     );
    //
    //     Ok(factory.into())
    // }
    //
    // #[wasm_bindgen(js_name=createFromObject)]
    // pub async fn create_from_object(
    //     &self,
    //     state_transition_object: JsValue,
    //     options: JsValue,
    // ) -> Result<JsValue, JsValue> {
    //     let options: FromObjectOptions = if options.is_object() {
    //         with_js_error!(serde_wasm_bindgen::from_value(options))?
    //     } else {
    //         Default::default()
    //     };
    //
    //     let raw_state_transition: Value = state_transition_object.with_serde_to_platform_value()?;
    //
    //     let result = self
    //         .0
    //         .create_from_object(
    //             raw_state_transition,
    //             Some(StateTransitionFactoryOptions {
    //                 skip_validation: options.skip_validation.unwrap_or(false),
    //             }),
    //         )
    //         .await;
    //
    //     Self::state_transition_wasm_from_factory_result(result)
    // }

    #[wasm_bindgen(js_name=createFromBuffer)]
    pub async fn create_from_buffer(
        &self,
        buffer: Vec<u8>,
        _options: JsValue,
    ) -> Result<JsValue, JsValue> {
        // let options: FromObjectOptions = if options.is_object() {
        //     with_js_error!(serde_wasm_bindgen::from_value(options))?
        // } else {
        //     Default::default()
        // };

        let result = self.0.create_from_buffer(&buffer);

        Self::state_transition_wasm_from_factory_result(result)
    }
}
