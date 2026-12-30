//! Fee share operations on `IdentityWallet` (protocol version 16): hand shares of a
//! contract's fee shares on, offer them for sale, withdraw the offer, and buy from another
//! identity's offer.
//!
//! They are made the way the wallet's token operations are. The contract is fetched and
//! registered for the proof check before anything is signed. The signing key is chosen by
//! dpp's rules for a fee share item: a CRITICAL key of a purpose the action takes
//! (`BatchTransitionV1::share_item_signing_key_purposes`), whose contract bounds cover the
//! contract's fee shares (`ContractBounds::check_fee_share_operation`). The signer's next
//! nonce for the contract is taken by rs-sdk, which gives it back when the item is not signed.
//!
//! The network is shown to run protocol version 16 first, which raises the version of an SDK
//! that has not heard from the network yet: dpp refuses every fee share item as not active at
//! an older one. Then dpp's structure rules for the item are asked, so what they refuse is
//! reported as not sent, with dpp's consensus error.
//!
//! Every failure up to the signer returning a signature is reported as not sent: a refusal by
//! the wallet, a contract that cannot be read, a nonce that cannot be fetched, a signer that
//! does not sign. A transition nobody signed cannot have been sent. Once a signature was
//! returned, a failure leaves the operation's result unknown, and it is reported as such:
//! nothing here reads a balance to decide that a purchase did not happen. The balances a
//! result proves are kept as the proof's block confirms them.

use std::sync::Arc;

use dash_sdk::platform::transition::fee_shares::{
    fee_shares_requirement, ContractFeeShareOfferState, ContractFeeSharePurchaseState,
    ContractFeeShareTransferState, FeeShareItemState, FeeSharePurchaseTransitionBuilder,
    FeeShareSetPriceTransitionBuilder, FeeShareTransferTransitionBuilder, ShareTransition,
};
use dash_sdk::platform::{ContextProvider, Fetch};
use dpp::fee::Credits;
use dpp::identity::signer::Signer;
use dpp::identity::{IdentityPublicKey, KeyType, Purpose, SecurityLevel};
use dpp::prelude::{DataContract, Identifier};
use dpp::state_transition::batch_transition::batched_transition::share_transition::ShareTransitionV0Methods;
use dpp::state_transition::batch_transition::BatchTransitionV1;

use super::key_selection::{
    check_signing_key, SigningScope, PLATFORM_SIGNING_KEY_TYPES, WALLET_SIGNING_KEY_TYPES,
};
use super::signing_key::{usable_signing_key_of_purposes, SigningAttempts};
use crate::broadcaster::TransactionBroadcaster;
use crate::error::{preserve_signer_key_unavailable_or, PlatformWalletError};
use crate::wallet::identity::network::IdentityWallet;
use crate::write_evidence::{split_typed_wait, WaitResult, WriteEvidence, WriteStep, Written};
use crate::WalletResult;

/// The one level a batch carrying a fee share item is signed at.
const FEE_SHARE_SIGNING_LEVELS: [SecurityLevel; 1] = [SecurityLevel::CRITICAL];

/// The purposes of the keys that sign a batch of the one item `item`, as dpp answers.
fn fee_share_signing_purposes(item: &ShareTransition) -> &'static [Purpose] {
    BatchTransitionV1::share_item_signing_key_purposes(item)
}

/// Refuses `key` unless Platform would take it for a batch of the one item `item`, and
/// `signer` can sign with it: the check an operation makes last, right before the SDK call.
fn check_fee_share_signing_key(
    key: &IdentityPublicKey,
    signer: &impl Signer<IdentityPublicKey>,
    item: &ShareTransition,
    contract_id: Identifier,
) -> Result<(), dash_sdk::Error> {
    check_signing_key(
        key,
        signer,
        fee_share_signing_purposes(item),
        &FEE_SHARE_SIGNING_LEVELS,
        &PLATFORM_SIGNING_KEY_TYPES,
        SigningScope::FeeShares { contract_id },
    )
}

/// A fee share item to send, as the builder of its kind.
#[derive(Debug, Clone)]
enum FeeShareSend {
    Transfer(FeeShareTransferTransitionBuilder),
    SetPrice(FeeShareSetPriceTransitionBuilder),
    Purchase(FeeSharePurchaseTransitionBuilder),
}

impl FeeShareSend {
    /// The item, without its nonce: what the key's purposes follow from.
    fn item(&self) -> ShareTransition {
        match self {
            Self::Transfer(builder) => builder.item(0),
            Self::SetPrice(builder) => builder.item(0),
            Self::Purchase(builder) => builder.item(0),
        }
    }

    fn contract_id(&self) -> Identifier {
        match self {
            Self::Transfer(builder) => builder.contract_id(),
            Self::SetPrice(builder) => builder.contract_id(),
            Self::Purchase(builder) => builder.contract_id(),
        }
    }

    fn signer_id(&self) -> Identifier {
        match self {
            Self::Transfer(builder) => builder.owner_id(),
            Self::SetPrice(builder) => builder.owner_id(),
            Self::Purchase(builder) => builder.owner_id(),
        }
    }

    /// The step the item this sends is in the evidence of its write, read off the builder
    /// that makes the item: an offer and its withdrawal share a builder, and the step follows
    /// the offer the builder holds.
    fn step(&self) -> WriteStep {
        match self {
            Self::Transfer(_) => WriteStep::FeeShareTransfer,
            Self::SetPrice(builder) => match builder.offer {
                Some(_) => WriteStep::FeeShareOffer,
                None => WriteStep::FeeShareOfferWithdrawal,
            },
            Self::Purchase(_) => WriteStep::FeeSharePurchase,
        }
    }
}

/// What a sent item's wait returned: the state its proof shows, and the rest of what the wait
/// established, the block it is of and the signer's balance there among it.
struct FeeShareSent {
    state: FeeShareItemState,
    wait: WaitResult,
}

/// `written` as the state of the one kind of item its write sent, which `of_kind` picks.
fn state_of_kind<T>(
    written: Written<FeeShareItemState>,
    of_kind: impl FnOnce(FeeShareItemState) -> Result<T, FeeShareItemState>,
) -> WalletResult<Written<T>> {
    let Written { value, evidence } = written;
    match of_kind(value) {
        Ok(value) => Ok(Written { value, evidence }),
        Err(other) => Err(unexpected_state(other)),
    }
}

/// A proof that is not of the kind of item sent: rs-sdk refuses one before it gets here.
fn unexpected_state(state: FeeShareItemState) -> PlatformWalletError {
    PlatformWalletError::Sdk(dash_sdk::Error::InvalidProvedResponse(format!(
        "the state of another kind of fee share item was returned: {state:?}"
    )))
}

impl<B: TransactionBroadcaster + ?Sized> IdentityWallet<B> {
    /// Hand `shares` of the fee shares `from_identity_id` holds of `contract_id` to
    /// `to_identity_id`, signed by a key of the sender the external `signer` holds, and return
    /// the state the proof shows: the holdings of both and the sender's offer.
    ///
    /// The sender keeps what the shares earned until now. The state is the affected state at
    /// the proof's block, not evidence that the transfer executed. What the wait for the
    /// transfer established comes back beside it ([`WriteStep::FeeShareTransfer`]).
    ///
    /// # Errors
    /// * [`PlatformWalletError::ContractNotFound`] and failed reads before anything is signed,
    ///   as not sent;
    /// * [`PlatformWalletError::NoUsableSigningKey`] when the sender has no CRITICAL
    ///   authentication or transfer key the signer can sign with;
    /// * a refusal by dpp's rules (no shares, a transfer to the sender) before a nonce is
    ///   taken, as not sent;
    /// * [`PlatformWalletError::Sdk`] for what Platform refuses, with its consensus error:
    ///   more shares than the sender holds or than its release rule has freed, a recipient
    ///   that is no identity, a contract that declares no fee shares or is locked.
    pub async fn fee_share_transfer_with_external_signer<S: Signer<IdentityPublicKey>>(
        &self,
        from_identity_id: Identifier,
        contract_id: Identifier,
        to_identity_id: Identifier,
        shares: u32,
        signer: &S,
    ) -> WalletResult<Written<ContractFeeShareTransferState>> {
        let send = FeeShareSend::Transfer(FeeShareTransferTransitionBuilder::new(
            contract_id,
            from_identity_id,
            to_identity_id,
            shares,
        ));
        state_of_kind(
            self.send_fee_share_item(send, signer).await?,
            |state| match state {
                FeeShareItemState::Transfer(state) => Ok(state),
                other => Err(other),
            },
        )
    }

    /// Offer `shares` of the fee shares `seller_identity_id` holds of `contract_id` for sale
    /// at `price_per_share` credits each, in place of the offer it has, and return the state
    /// the proof shows: the seller's offer.
    ///
    /// The offered shares stay in the seller's holding and keep earning. The state is the
    /// affected state at the proof's block, not evidence that the offer was set. What the wait
    /// for the offer established comes back beside it ([`WriteStep::FeeShareOffer`]).
    ///
    /// # Errors
    /// As [`Self::fee_share_transfer_with_external_signer`], with dpp refusing no shares and
    /// no price, and Platform more shares than the seller holds free.
    pub async fn fee_share_offer_with_external_signer<S: Signer<IdentityPublicKey>>(
        &self,
        seller_identity_id: Identifier,
        contract_id: Identifier,
        shares: u32,
        price_per_share: Credits,
        signer: &S,
    ) -> WalletResult<Written<ContractFeeShareOfferState>> {
        let send = FeeShareSend::SetPrice(FeeShareSetPriceTransitionBuilder::offer(
            contract_id,
            seller_identity_id,
            shares,
            price_per_share,
        ));
        state_of_kind(
            self.send_fee_share_item(send, signer).await?,
            |state| match state {
                FeeShareItemState::Offer(state) => Ok(state),
                other => Err(other),
            },
        )
    }

    /// Withdraw the offer `seller_identity_id` has of the fee shares of `contract_id`, and
    /// return the state the proof shows: no offer, once the withdrawal executed. What the wait
    /// for the withdrawal established comes back beside it
    /// ([`WriteStep::FeeShareOfferWithdrawal`]).
    ///
    /// # Errors
    /// As [`Self::fee_share_transfer_with_external_signer`], with Platform refusing the
    /// withdrawal of an offer the seller does not have.
    pub async fn fee_share_withdraw_offer_with_external_signer<S: Signer<IdentityPublicKey>>(
        &self,
        seller_identity_id: Identifier,
        contract_id: Identifier,
        signer: &S,
    ) -> WalletResult<Written<ContractFeeShareOfferState>> {
        let send = FeeShareSend::SetPrice(FeeShareSetPriceTransitionBuilder::withdraw(
            contract_id,
            seller_identity_id,
        ));
        state_of_kind(
            self.send_fee_share_item(send, signer).await?,
            |state| match state {
                FeeShareItemState::Offer(state) => Ok(state),
                other => Err(other),
            },
        )
    }

    /// Buy `shares` of the fee shares `seller_identity_id` offers of `contract_id`, for
    /// `buyer_identity_id` and for at most `total_agreed_price` credits in all, and return the
    /// state the proof shows: the holdings and the balances of both, and the seller's offer.
    ///
    /// `total_agreed_price` is the caller's own limit: the wallet does not read the offer to
    /// fill it in. Platform charges the seller's price when that comes to less, and refuses
    /// the purchase when it comes to more.
    ///
    /// The state is the affected state at the proof's block, not evidence that the purchase
    /// executed, and does not say what was charged. A failure after the purchase was sent
    /// leaves it open whether the buyer paid: it is reported as possibly sent
    /// ([`PlatformWalletError::payment_delivery`]), and the wallet reads no balance to decide
    /// otherwise.
    ///
    /// The balances of the buyer and, when this wallet holds it, of the seller are kept as
    /// the proof's block confirms them. What the wait for the purchase established comes back
    /// beside the state ([`WriteStep::FeeSharePurchase`]).
    ///
    /// # Errors
    /// As [`Self::fee_share_transfer_with_external_signer`], with dpp refusing no shares, a
    /// purchase from the buyer itself and a total below one credit a share, and Platform a
    /// seller without an offer, an offer of fewer shares, and a price above the total agreed.
    pub async fn fee_share_purchase_with_external_signer<S: Signer<IdentityPublicKey>>(
        &self,
        buyer_identity_id: Identifier,
        contract_id: Identifier,
        seller_identity_id: Identifier,
        shares: u32,
        total_agreed_price: Credits,
        signer: &S,
    ) -> WalletResult<Written<ContractFeeSharePurchaseState>> {
        let send = FeeShareSend::Purchase(FeeSharePurchaseTransitionBuilder::new(
            contract_id,
            buyer_identity_id,
            seller_identity_id,
            shares,
            total_agreed_price,
        ));
        state_of_kind(
            self.send_fee_share_item(send, signer).await?,
            |state| match state {
                FeeShareItemState::Purchase(state) => Ok(state),
                other => Err(other),
            },
        )
    }

    /// Sends a batch of the one fee share item `send` builds: fetches and registers the
    /// contract, picks a key by dpp's rules, checks it right before the SDK call, and passes
    /// a key the signer turns out not to hold over for the next one. The balances the proof
    /// of the item shows are kept as its block confirms them, and the state comes back with
    /// what the item's wait established.
    async fn send_fee_share_item<S: Signer<IdentityPublicKey>>(
        &self,
        send: FeeShareSend,
        signer: &S,
    ) -> WalletResult<Written<FeeShareItemState>> {
        let (identity_id, contract_id, item) = (send.signer_id(), send.contract_id(), send.item());
        let step = send.step();
        // A wallet's first write may be this one, with an SDK that still holds a version from
        // before protocol version 16, at which dpp refuses every fee share item as not
        // active: the network is asked for its version first, which raises the SDK's. A
        // network below 16, and an SDK pinned below it, are refused here, unsent.
        self.core
            .sdk
            .ensure_protocol_requirement(fee_shares_requirement())
            .await
            .map_err(|error| PlatformWalletError::Sdk(error).before_dispatch())?;
        // dpp's rules for the item do not depend on its nonce: they are asked next, so what
        // they refuse is known not to have been sent. rs-sdk asks them again before it signs.
        let rules = item
            .validate_structure(identity_id, self.core.sdk.version())
            .map_err(|error| PlatformWalletError::Sdk(error.into()).before_dispatch())?;
        if !rules.is_valid() {
            return Err(PlatformWalletError::Sdk(rules.into()).before_dispatch());
        }
        self.fee_share_fetch_data_contract(contract_id).await?;
        let attempts = &SigningAttempts::new(signer);
        let (item, send) = (&item, &send);
        let sent = attempts
            .sign_with_a_usable_key(
                || self.fee_share_resolve_signing_key(&identity_id, contract_id, item, attempts),
                |signing_key| async move {
                    self.fee_share_send_signed_with(send.clone(), item, &signing_key, attempts)
                        .await
                        // Not sent while the signer has returned no signature: a key the
                        // check refused, a nonce that could not be fetched and a signer that
                        // did not sign all end before anything is broadcast. After a
                        // signature the SDK broadcasts, so the failure is kept as it is,
                        // which leaves the item's result open.
                        .map_err(|error| {
                            attempts.before_dispatch_unless_signed(
                                preserve_signer_key_unavailable_or(error, PlatformWalletError::Sdk),
                            )
                        })
                },
            )
            .await?;
        Ok(self.settle_fee_share_item(identity_id, step, sent).await)
    }

    /// Keeps the balances the wait of a sent item proved
    /// ([`Self::persist_fee_share_balances`]), and hands back the state its proof shows with
    /// what that wait established, as `step`.
    async fn settle_fee_share_item(
        &self,
        signer_id: Identifier,
        step: WriteStep,
        sent: FeeShareSent,
    ) -> Written<FeeShareItemState> {
        self.persist_fee_share_balances(signer_id, &sent).await;
        Written {
            value: sent.state,
            evidence: WriteEvidence::waited(step, sent.wait),
        }
    }

    /// Checks `signing_key` for the item, the signer last, and makes the SDK call of the
    /// item's kind.
    async fn fee_share_send_signed_with(
        &self,
        send: FeeShareSend,
        item: &ShareTransition,
        signing_key: &IdentityPublicKey,
        signer: &impl Signer<IdentityPublicKey>,
    ) -> Result<FeeShareSent, dash_sdk::Error> {
        check_fee_share_signing_key(signing_key, signer, item, send.contract_id())?;
        let sdk = &self.core.sdk;
        Ok(match send {
            FeeShareSend::Transfer(builder) => {
                let (state, wait) = split_typed_wait(
                    sdk.fee_share_transfer_with_wait_result(builder, signing_key, signer)
                        .await?,
                );
                FeeShareSent {
                    state: FeeShareItemState::Transfer(state),
                    wait,
                }
            }
            FeeShareSend::SetPrice(builder) => {
                let (state, wait) = split_typed_wait(
                    sdk.fee_share_set_price_with_wait_result(builder, signing_key, signer)
                        .await?,
                );
                FeeShareSent {
                    state: FeeShareItemState::Offer(state),
                    wait,
                }
            }
            FeeShareSend::Purchase(builder) => {
                let (state, wait) = split_typed_wait(
                    sdk.fee_share_purchase_with_wait_result(builder, signing_key, signer)
                        .await?,
                );
                FeeShareSent {
                    state: FeeShareItemState::Purchase(state),
                    wait,
                }
            }
        })
    }

    /// Keeps the credit balances the proof of a sent item shows, as its block confirms them:
    /// the signer's, and for a purchase the seller's when this wallet holds it. An identity
    /// the wallet does not hold is left alone.
    async fn persist_fee_share_balances(&self, signer_id: Identifier, sent: &FeeShareSent) {
        let mut balances = vec![(signer_id, sent.wait.owner_balance)];
        if let FeeShareItemState::Purchase(state) = &sent.state {
            balances.push((state.buyer_id, Some(state.buyer_balance)));
            balances.push((state.seller_id, state.seller_balance));
        }
        for (identity_id, balance) in balances {
            self.persist_proven_owner_balance(&identity_id, balance, sent.wait.metadata.clone())
                .await;
        }
    }

    /// The key of `identity_id` that signs a batch of the one item `item`: a CRITICAL key of
    /// a purpose dpp names for the item that the signer can sign with, in the wallet's order
    /// across purposes ([`usable_signing_key_of_purposes`]).
    async fn fee_share_resolve_signing_key(
        &self,
        identity_id: &Identifier,
        contract_id: Identifier,
        item: &ShareTransition,
        signer: &impl Signer<IdentityPublicKey>,
    ) -> WalletResult<IdentityPublicKey> {
        // Chosen before the item is signed, or again after the signer refused a key: either
        // way nothing was sent.
        let identity = {
            let info = self
                .core
                .ledger()
                .read()
                .await
                .map_err(PlatformWalletError::before_dispatch)?;
            info.identity_manager
                .identity(identity_id)
                .map(|managed| managed.identity.clone())
                .ok_or(PlatformWalletError::IdentityNotFound(*identity_id))?
        };
        let purposes = fee_share_signing_purposes(item);
        let stopped = self.core.sdk.stopped_key_types();
        let key_types: Vec<KeyType> = WALLET_SIGNING_KEY_TYPES.to_vec();
        // The wallet's order across purposes: a working key of a later purpose signs before
        // a key of an earlier one whose type a switch stops.
        match usable_signing_key_of_purposes(
            &identity,
            signer,
            purposes,
            &FEE_SHARE_SIGNING_LEVELS,
            &key_types,
            SigningScope::FeeShares { contract_id },
            &stopped,
        ) {
            Ok(Some(key)) => Ok(key.clone()),
            Ok(None) => Err(PlatformWalletError::NoUsableSigningKey {
                identity_id: *identity_id,
                purposes: purposes.to_vec(),
                security_levels: FEE_SHARE_SIGNING_LEVELS.to_vec(),
                key_types,
                transition: format!("a fee share transition of contract {contract_id}"),
            }),
            Err(error) => Err(PlatformWalletError::Sdk(error).before_dispatch()),
        }
    }

    /// The contract a fee share operation reads before it signs anything, registered with the
    /// SDK's context provider, which the proof of the operation is checked with. A failed
    /// read or a missing contract is refused before dispatch.
    async fn fee_share_fetch_data_contract(
        &self,
        contract_id: Identifier,
    ) -> WalletResult<Arc<DataContract>> {
        let contract = DataContract::fetch(&self.core.sdk, contract_id)
            .await
            .map_err(PlatformWalletError::Sdk)
            .and_then(|contract| {
                contract.ok_or(PlatformWalletError::ContractNotFound { contract_id })
            })
            .map_err(PlatformWalletError::before_dispatch)?;
        let contract = Arc::new(contract);
        if let Some(provider) = self.core.sdk.context_provider() {
            provider.register_data_contract(Arc::clone(&contract));
        }
        Ok(contract)
    }
}

#[cfg(test)]
mod tests;
