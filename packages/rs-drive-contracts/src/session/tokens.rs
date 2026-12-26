//! What a contract does as the issuer of its tokens.

use super::assets::{check_amount, Holder};
use super::token_configuration::{change_item, pricing_schedule};
use super::{Interrupt, Session};
use dashvm::abi::context::Asset;
use dashvm::abi::host::{HostResponse, Recipient, StoragePayer, TokenAction};
use dashvm::abi::{Bucket, Id, MAIN_BUCKET};
use dpp::data_contract::accessors::v1::DataContractV1Getters;
use dpp::data_contract::associated_token::token_configuration::accessors::v0::TokenConfigurationV0Getters;
use dpp::data_contract::associated_token::token_distribution_rules::accessors::v0::TokenDistributionRulesV0Getters;
use dpp::data_contract::TokenContractPosition;
use dpp::fee::fee_result::FeeResult;
use dpp::prelude::Identifier;
use dpp::smart_contract::refusal::ContractRequestRefusal as Refusal;
use dpp::state_transition::batch_transition::batched_transition::{
    BatchedTransition, TokenTransition,
};
use dpp::state_transition::batch_transition::token_base_transition::v0::TokenBaseTransitionV0;
use dpp::state_transition::batch_transition::token_base_transition::TokenBaseTransition;
use dpp::state_transition::batch_transition::token_burn_transition::TokenBurnTransitionV0;
use dpp::state_transition::batch_transition::token_config_update_transition::TokenConfigUpdateTransitionV0;
use dpp::state_transition::batch_transition::token_destroy_frozen_funds_transition::TokenDestroyFrozenFundsTransitionV0;
use dpp::state_transition::batch_transition::token_emergency_action_transition::TokenEmergencyActionTransitionV0;
use dpp::state_transition::batch_transition::token_freeze_transition::TokenFreezeTransitionV0;
use dpp::state_transition::batch_transition::token_mint_transition::TokenMintTransitionV0;
use dpp::state_transition::batch_transition::token_set_price_for_direct_purchase_transition::TokenSetPriceForDirectPurchaseTransitionV0;
use dpp::state_transition::batch_transition::token_unfreeze_transition::TokenUnfreezeTransitionV0;
use dpp::state_transition::batch_transition::{
    TokenBurnTransition, TokenConfigUpdateTransition, TokenDestroyFrozenFundsTransition,
    TokenEmergencyActionTransition, TokenFreezeTransition, TokenMintTransition,
    TokenSetPriceForDirectPurchaseTransition, TokenUnfreezeTransition,
};
use dpp::tokens::emergency_action::TokenEmergencyAction;
use dpp::tokens::info::v0::IdentityTokenInfoV0Accessors;
use dpp::tokens::status::v0::TokenStatusV0Accessors;
use std::mem::take;

impl Session<'_, '_> {
    pub(super) fn issue_token(
        &mut self,
        position: TokenContractPosition,
        action: TokenAction,
    ) -> Result<HostResponse, Interrupt> {
        let own_id = self.own_id()?;
        let token_id = self
            .frame()?
            .contract
            .contract
            .token_id(position)
            .ok_or(Refusal::UnknownToken)?;
        let base = TokenBaseTransition::V0(TokenBaseTransitionV0 {
            // The rules a contract is judged by do not look at its nonce.
            identity_contract_nonce: 0,
            token_contract_position: position,
            data_contract_id: own_id,
            token_id,
            using_group_info: None,
        });
        match action {
            TokenAction::Mint { recipient, amount } => {
                self.mint(base, (position, token_id), recipient, amount)?;
            }
            TokenAction::Burn { bucket, amount } => {
                self.burn(base, token_id, &bucket, amount)?;
            }
            TokenAction::SetFrozen {
                identity_id,
                frozen,
            } => {
                let identity_id = Identifier::new(identity_id);
                self.issue(if frozen {
                    TokenTransition::Freeze(TokenFreezeTransition::V0(TokenFreezeTransitionV0 {
                        base,
                        identity_to_freeze_id: identity_id,
                        public_note: None,
                    }))
                } else {
                    TokenTransition::Unfreeze(TokenUnfreezeTransition::V0(
                        TokenUnfreezeTransitionV0 {
                            base,
                            frozen_identity_id: identity_id,
                            public_note: None,
                        },
                    ))
                })?;
            }
            TokenAction::DestroyFrozen { identity_id } => {
                self.issue(TokenTransition::DestroyFrozenFunds(
                    TokenDestroyFrozenFundsTransition::V0(TokenDestroyFrozenFundsTransitionV0 {
                        base,
                        frozen_identity_id: identity_id.into(),
                        public_note: None,
                    }),
                ))?;
            }
            TokenAction::SetPaused { paused } => {
                self.issue(TokenTransition::EmergencyAction(
                    TokenEmergencyActionTransition::V0(TokenEmergencyActionTransitionV0 {
                        base,
                        emergency_action: if paused {
                            TokenEmergencyAction::Pause
                        } else {
                            TokenEmergencyAction::Resume
                        },
                        public_note: None,
                    }),
                ))?;
            }
            TokenAction::SetPrice { price } => {
                self.issue(TokenTransition::SetPriceForDirectPurchase(
                    TokenSetPriceForDirectPurchaseTransition::V0(
                        TokenSetPriceForDirectPurchaseTransitionV0 {
                            base,
                            price: price.map(pricing_schedule).transpose()?,
                            public_note: None,
                        },
                    ),
                ))?;
            }
            TokenAction::Configure(change) => {
                self.require_active_version()?;
                self.issue(TokenTransition::ConfigUpdate(
                    TokenConfigUpdateTransition::V0(TokenConfigUpdateTransitionV0 {
                        base,
                        update_token_configuration_item: change_item(change),
                        public_note: None,
                    }),
                ))?;
                // The configuration is a part of the data contract, which is read again.
                self.contracts.remove(&own_id);
                self.frame_mut()?.contract = self.contract(own_id)?;
            }
        }
        Ok(HostResponse::Done)
    }

    /// New tokens reach an identity directly. A bucket receives them through the main one, the
    /// only holder of the contract the native rules know.
    fn mint(
        &mut self,
        base: TokenBaseTransition,
        (position, token_id): (TokenContractPosition, Identifier),
        recipient: Recipient,
        amount: u64,
    ) -> Result<(), Interrupt> {
        check_amount(amount)?;
        let own_id = self.own_id()?;
        let asset = Asset::Token(token_id.to_buffer());
        let recipient = self.recipient(recipient, &asset)?;
        let minted_to = match &recipient {
            Holder::Identity(identity_id) => *identity_id,
            Holder::Bucket { .. } => own_id,
        };
        let fixed = self
            .frame()?
            .contract
            .contract
            .tokens()
            .get(&position)
            .and_then(|token| {
                token
                    .distribution_rules()
                    .new_tokens_destination_identity()
                    .copied()
            });
        // The rules want the recipient left out where the token names it.
        let issued_to_identity_id = (fixed != Some(minted_to)).then_some(minted_to);
        self.issue(TokenTransition::Mint(TokenMintTransition::V0(
            TokenMintTransitionV0 {
                base,
                issued_to_identity_id,
                amount,
                public_note: None,
            },
        )))?;
        if matches!(recipient, Holder::Bucket { .. }) {
            self.transfer((own_id, MAIN_BUCKET), &asset, vec![(recipient, amount)])?;
        }
        Ok(())
    }

    fn burn(
        &mut self,
        base: TokenBaseTransition,
        token_id: Identifier,
        bucket: &Bucket,
        amount: u64,
    ) -> Result<(), Interrupt> {
        check_amount(amount)?;
        self.check_bucket(bucket)?;
        let own_id = self.own_id()?;
        let main = Holder::Bucket {
            contract_id: own_id,
            bucket: MAIN_BUCKET.to_string(),
        };
        if bucket != MAIN_BUCKET {
            let asset = Asset::Token(token_id.to_buffer());
            self.transfer((own_id, bucket), &asset, vec![(main, amount)])?;
        }
        self.issue(TokenTransition::Burn(TokenBurnTransition::V0(
            TokenBurnTransitionV0 {
                base,
                burn_amount: amount,
                public_note: None,
            },
        )))
    }

    fn issue(&mut self, transition: TokenTransition) -> Result<(), Interrupt> {
        self.act(BatchedTransition::Token(transition), StoragePayer::Call)
    }

    /// Does something the native rules judge, as the running contract.
    pub(super) fn act(
        &mut self,
        transition: BatchedTransition,
        storage_payer: StoragePayer,
    ) -> Result<(), Interrupt> {
        let entropy = self.next_entropy();
        self.act_with_entropy(transition, storage_payer, entropy)
    }

    pub(super) fn act_with_entropy(
        &mut self,
        transition: BatchedTransition,
        storage_payer: StoragePayer,
        entropy: [u8; 32],
    ) -> Result<(), Interrupt> {
        self.meter.count_write(&self.limits.call)?;
        let own_id = self.own_id()?;
        let left = self.meter.left();
        let native = self.env.native;
        let mut judged = native.act(own_id, transition, storage_payer, entropy, left)?;
        let storage = match storage_payer {
            StoragePayer::Call => FeeResult::default(),
            StoragePayer::Contract => FeeResult {
                storage_fee: take(&mut judged.fee.storage_fee),
                lifetime_storage_fees: take(&mut judged.fee.lifetime_storage_fees),
                ..Default::default()
            },
        };
        self.judged(Ok(judged))?;
        self.pay_for_storage(own_id, storage)
    }

    pub(super) fn token_supply(&mut self, token_id: Id) -> Result<HostResponse, Interrupt> {
        self.issuer(token_id.into())?;
        let env = self.env;
        let fetched = env.drive.fetch_token_total_supply_with_cost(
            token_id,
            &env.block_info,
            Some(env.transaction),
            env.platform_version,
        );
        Ok(HostResponse::Supply(self.priced(fetched)?.unwrap_or(0)))
    }

    pub(super) fn token_frozen(
        &mut self,
        token_id: Id,
        identity_id: Id,
    ) -> Result<HostResponse, Interrupt> {
        self.issuer(token_id.into())?;
        let env = self.env;
        let fetched = env.drive.fetch_identity_token_info_with_costs(
            token_id,
            identity_id,
            &env.block_info,
            true,
            Some(env.transaction),
            env.platform_version,
        );
        let info = self.priced(fetched)?;
        Ok(HostResponse::Flag(info.is_some_and(|info| info.frozen())))
    }

    pub(super) fn token_paused(&mut self, token_id: Id) -> Result<HostResponse, Interrupt> {
        self.issuer(token_id.into())?;
        let env = self.env;
        let fetched = env.drive.fetch_token_status_with_costs(
            token_id,
            &env.block_info,
            true,
            Some(env.transaction),
            env.platform_version,
        );
        let status = self.priced(fetched)?;
        Ok(HostResponse::Flag(
            status.is_some_and(|status| status.paused()),
        ))
    }
}
