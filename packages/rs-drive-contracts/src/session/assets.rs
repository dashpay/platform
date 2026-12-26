//! Credits and tokens: who holds them, and how they move.

use super::{Interrupt, Session};
use crate::native::TokenMove;
use dashvm::abi::context::{Amount, Asset};
use dashvm::abi::host::{HostResponse, Payment, Recipient};
use dashvm::abi::{Bucket, Id, MAIN_BUCKET};
use dpp::fee::fee_result::FeeResult;
use dpp::fee::Credits;
use dpp::prelude::Identifier;
use dpp::smart_contract::asset::is_valid_amount;
use dpp::smart_contract::holder::token_holder_id;
use dpp::smart_contract::refusal::ContractRequestRefusal as Refusal;
use dpp::tokens::contract_info::v0::TokenContractInfoV0Accessors;
use drive::util::batch::drive_op_batch::SmartContractOperationType;
use drive::util::batch::{DriveOperation, IdentityOperationType};
use std::collections::BTreeMap;

/// Who can hold something.
#[derive(Clone, PartialEq, Eq, PartialOrd, Ord)]
pub(super) enum Holder {
    Identity(Identifier),
    Bucket {
        contract_id: Identifier,
        bucket: Bucket,
    },
}

impl Session<'_, '_> {
    pub(super) fn bucket_balance(
        &mut self,
        contract_id: Option<Id>,
        bucket: &str,
        asset: Asset,
    ) -> Result<HostResponse, Interrupt> {
        self.check_bucket(bucket)?;
        let contract_id = match contract_id {
            Some(contract_id) => contract_id.into(),
            None => self.own_id()?,
        };
        let balance = match asset {
            Asset::Token(token_id) => {
                self.token_balance(token_id.into(), token_holder_id(contract_id, bucket))?
            }
            Asset::Credits => self.bucket_credits(contract_id, bucket)?,
        };
        Ok(HostResponse::Balance(balance))
    }

    pub(super) fn identity_balance(
        &mut self,
        identity_id: Id,
        asset: Asset,
    ) -> Result<HostResponse, Interrupt> {
        let balance = match asset {
            Asset::Token(token_id) => self.token_balance(token_id.into(), identity_id.into())?,
            Asset::Credits => self.identity_credits(identity_id.into())?.unwrap_or(0),
        };
        Ok(HostResponse::Balance(balance))
    }

    pub(super) fn pay(
        &mut self,
        bucket: Bucket,
        asset: Asset,
        payments: Vec<Payment>,
    ) -> Result<HostResponse, Interrupt> {
        self.check_bucket(&bucket)?;
        if payments.len() > usize::from(self.limits.call.max_payments) {
            return Err(Refusal::TooLong.into());
        }
        let own_id = self.own_id()?;
        let mut paid = Vec::with_capacity(payments.len());
        for Payment { recipient, amount } in payments {
            paid.push((self.recipient(recipient, &asset)?, amount));
        }
        self.transfer((own_id, &bucket), &asset, paid)?;
        Ok(HostResponse::Done)
    }

    pub(super) fn pull(
        &mut self,
        bucket: Bucket,
        amount: Amount,
    ) -> Result<HostResponse, Interrupt> {
        self.check_bucket(&bucket)?;
        self.use_right(&amount)?;
        let own_id = self.own_id()?;
        self.take_from_signer(own_id, &bucket, &amount)?;
        Ok(HostResponse::Done)
    }

    /// Moves something from the signer to a bucket of a contract the signer agreed to give it to.
    pub(crate) fn take_from_signer(
        &mut self,
        contract_id: Identifier,
        bucket: &str,
        amount: &Amount,
    ) -> Result<(), Interrupt> {
        check_amount(amount.amount)?;
        let signer = self.purpose.signer.ok_or(Refusal::NoRight)?;
        match amount.asset {
            Asset::Token(token_id) => self.move_tokens(TokenMove {
                token_id: token_id.into(),
                sender_id: signer.identity_id,
                recipient_id: token_holder_id(contract_id, bucket),
                amount: amount.amount,
            }),
            Asset::Credits => {
                let balance = self.identity_credits(signer.identity_id)?.unwrap_or(0);
                // The signer must still be able to pay for the call.
                if balance.saturating_sub(signer.reserved) < amount.amount {
                    return Err(Refusal::BalanceTooLow.into());
                }
                self.write(vec![
                    DriveOperation::IdentityOperation(
                        IdentityOperationType::RemoveFromIdentityBalance {
                            identity_id: signer.identity_id.to_buffer(),
                            balance_to_remove: amount.amount,
                        },
                    ),
                    DriveOperation::SmartContractOperation(
                        SmartContractOperationType::AddCredits {
                            contract_id,
                            bucket: bucket.to_string(),
                            amount: amount.amount,
                        },
                    ),
                ])?;
                self.taken = self.taken.saturating_add(amount.amount);
                Ok(())
            }
        }
    }

    /// Moves something out of a bucket.
    pub(super) fn transfer(
        &mut self,
        (contract_id, bucket): (Identifier, &str),
        asset: &Asset,
        payments: Vec<(Holder, u64)>,
    ) -> Result<(), Interrupt> {
        let token_id = match asset {
            Asset::Credits => return self.transfer_credits((contract_id, bucket), payments),
            Asset::Token(token_id) => Identifier::new(*token_id),
        };
        for (recipient, amount) in payments {
            let recipient_id = match recipient {
                Holder::Identity(identity_id) => identity_id,
                Holder::Bucket {
                    contract_id,
                    bucket,
                } => token_holder_id(contract_id, &bucket),
            };
            self.move_tokens(TokenMove {
                token_id,
                sender_id: token_holder_id(contract_id, bucket),
                recipient_id,
                amount,
            })?;
        }
        Ok(())
    }

    /// Moves credits out of a bucket in one write, in which every holder changes once.
    fn transfer_credits(
        &mut self,
        (contract_id, bucket): (Identifier, &str),
        payments: Vec<(Holder, Credits)>,
    ) -> Result<(), Interrupt> {
        let mut total: Credits = 0;
        let mut received = BTreeMap::<Holder, Credits>::new();
        for (recipient, amount) in payments {
            check_amount(amount)?;
            total = total.checked_add(amount).ok_or(Refusal::InvalidAmount)?;
            let sum = received.entry(recipient).or_default();
            // It is a part of the total.
            *sum = sum.saturating_add(amount);
        }
        if self.bucket_credits(contract_id, bucket)? < total {
            return Err(Refusal::BalanceTooLow.into());
        }
        let bucket = bucket.to_string();
        let kept = received
            .remove(&Holder::Bucket {
                contract_id,
                bucket: bucket.clone(),
            })
            .unwrap_or(0);
        if received.is_empty() {
            return Ok(());
        }
        for _ in 1..received.len() {
            self.meter.count_write(&self.limits.call)?;
        }
        let mut operations = vec![DriveOperation::SmartContractOperation(
            SmartContractOperationType::RemoveCredits {
                contract_id,
                bucket,
                amount: total.saturating_sub(kept),
            },
        )];
        operations.extend(
            received
                .into_iter()
                .map(|(recipient, amount)| match recipient {
                    Holder::Identity(identity_id) => DriveOperation::IdentityOperation(
                        IdentityOperationType::AddToIdentityBalance {
                            identity_id: identity_id.to_buffer(),
                            added_balance: amount,
                        },
                    ),
                    Holder::Bucket {
                        contract_id,
                        bucket,
                    } => DriveOperation::SmartContractOperation(
                        SmartContractOperationType::AddCredits {
                            contract_id,
                            bucket,
                            amount,
                        },
                    ),
                }),
        );
        self.write(operations)
    }

    /// Takes the price of storage a contract pays for out of its main bucket, where the refund will
    /// go.
    pub(super) fn pay_for_storage(
        &mut self,
        contract_id: Identifier,
        storage: FeeResult,
    ) -> Result<(), Interrupt> {
        let amount = storage.storage_fee;
        if amount == 0 {
            return Ok(());
        }
        if self.bucket_credits(contract_id, MAIN_BUCKET)? < amount {
            return Err(Refusal::BalanceTooLow.into());
        }
        self.write(vec![DriveOperation::SmartContractOperation(
            SmartContractOperationType::RemoveCredits {
                contract_id,
                bucket: MAIN_BUCKET.to_string(),
                amount,
            },
        )])?;
        self.storage_paid_by_contracts
            .checked_add_assign(storage)
            .map_err(|error| Interrupt::Fault(error.into()))
    }

    pub(super) fn move_tokens(&mut self, tokens: TokenMove) -> Result<(), Interrupt> {
        check_amount(tokens.amount)?;
        self.meter.count_write(&self.limits.call)?;
        let issuer_id = self.issuer(tokens.token_id)?;
        // The token rules know no transfer to oneself.
        if tokens.sender_id == tokens.recipient_id {
            return if self.token_balance(tokens.token_id, tokens.sender_id)? < tokens.amount {
                Err(Refusal::BalanceTooLow.into())
            } else {
                Ok(())
            };
        }
        // The rules of the token are in its contract.
        self.contract(issuer_id)?;
        let entropy = self.next_entropy();
        let judged = self.env.native.move_tokens(tokens, entropy);
        self.judged(judged)
    }

    /// Whom a payment reaches: an identity that exists, a bucket of this contract, or the bucket
    /// another contract takes such payments in.
    pub(super) fn recipient(
        &mut self,
        recipient: Recipient,
        asset: &Asset,
    ) -> Result<Holder, Interrupt> {
        match recipient {
            Recipient::Identity(identity_id) => {
                let identity_id = Identifier::new(identity_id);
                self.identity_credits(identity_id)?
                    .ok_or(Refusal::UnknownIdentity)?;
                Ok(Holder::Identity(identity_id))
            }
            Recipient::Contract {
                contract_id,
                bucket,
            } => {
                self.check_bucket(&bucket)?;
                let contract_id = Identifier::new(contract_id);
                if contract_id != self.own_id()? {
                    let target = self.active_version(contract_id)?;
                    let deposits = &target.manifest.policy().deposits;
                    if !deposits.take(asset) || deposits.bucket != bucket {
                        return Err(Refusal::DepositNotAccepted.into());
                    }
                }
                Ok(Holder::Bucket {
                    contract_id,
                    bucket,
                })
            }
        }
    }

    fn bucket_credits(
        &mut self,
        contract_id: Identifier,
        bucket: &str,
    ) -> Result<Credits, Interrupt> {
        self.read(|env, operations| {
            env.drive.fetch_contract_bucket_credits(
                contract_id,
                bucket,
                Some(env.transaction),
                operations,
                env.platform_version,
            )
        })
    }

    pub(super) fn identity_credits(
        &mut self,
        identity_id: Identifier,
    ) -> Result<Option<Credits>, Interrupt> {
        let env = self.env;
        let fetched = env.drive.fetch_identity_balance_with_costs(
            identity_id.to_buffer(),
            &env.block_info,
            true,
            Some(env.transaction),
            env.platform_version,
        );
        self.priced(fetched)
    }

    /// What a holder has of a token.
    fn token_balance(
        &mut self,
        token_id: Identifier,
        holder_id: Identifier,
    ) -> Result<u64, Interrupt> {
        self.issuer(token_id)?;
        let env = self.env;
        let fetched = env.drive.fetch_identity_token_balance_with_costs(
            token_id.to_buffer(),
            holder_id.to_buffer(),
            &env.block_info,
            true,
            Some(env.transaction),
            env.platform_version,
        );
        Ok(self.priced(fetched)?.unwrap_or(0))
    }

    /// The contract that issued a token.
    pub(super) fn issuer(&mut self, token_id: Identifier) -> Result<Identifier, Interrupt> {
        let env = self.env;
        let fetched = env.drive.fetch_token_contract_info_with_costs(
            token_id.to_buffer(),
            &env.block_info,
            true,
            Some(env.transaction),
            env.platform_version,
        );
        let info = self.priced(fetched)?.ok_or(Refusal::UnknownToken)?;
        Ok(info.contract_id())
    }
}

pub(super) fn check_amount(amount: u64) -> Result<(), Interrupt> {
    if !is_valid_amount(amount) {
        return Err(Refusal::InvalidAmount.into());
    }
    Ok(())
}
