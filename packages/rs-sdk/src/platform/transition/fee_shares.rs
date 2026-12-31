//! Hand on and sell the fee shares of a data contract (protocol version 16).
//!
//! A contract may divide its owner fee pot into shares (`config.feeShares`). A holder acts on
//! its shares with a `share` item of a batch, signed with a CRITICAL key:
//!
//! * [`FeeShareTransferTransitionBuilder`] and [`Sdk::fee_share_transfer`] hand shares to
//!   another identity;
//! * [`FeeShareSetPriceTransitionBuilder`] and [`Sdk::fee_share_set_price`] offer some of the
//!   signer's shares for sale at a price for each, in place of the offer it has, or withdraw
//!   that offer;
//! * [`FeeSharePurchaseTransitionBuilder`] and [`Sdk::fee_share_purchase`] buy shares from
//!   another identity's offer, for no more than a total the buyer names.
//!
//! Earnings are claimed with a claim of the `owner` pot
//! ([`ClaimContractFees`](super::contract_fee_claim::ClaimContractFees)), and the holdings and
//! the offers are read with the queries of
//! [`contract_fee_shares`](crate::platform::contract_fee_shares).
//!
//! # What a result is
//!
//! Each call returns the **state the proof shows** for the keys the item names, at the block
//! the proof is of: [`ContractFeeShareTransferState`], [`ContractFeeShareOfferState`] or
//! [`ContractFeeSharePurchaseState`]. That is the affected state, not evidence that the item
//! executed: a later item or block changes the same keys again, and none of them names a
//! nonce. Whether the item executed is what the receipt of its transaction says
//! ([`TypedWaitResult::is_execution_proved`], on the `_with_wait_result` forms), and what its
//! block moved is the difference to the state before that block
//! ([`TypedWaitResult::verified_state_before_block`]).
//!
//! # The price of a purchase is the buyer's choice
//!
//! A purchase names the most credits the buyer agrees to pay in all. The network charges the
//! seller's price when it is lower and refuses the purchase when it is higher. No call here
//! fills that total in from what a node says the offer is: read the offer
//! ([`Sdk::fetch_contract_fee_share_offer`]), decide, and pass the total, or name the most per
//! share with [`FeeSharePurchaseTransitionBuilder::at_most_per_share`].
//!
//! # Several items in one batch
//!
//! The same items go into a batch of several
//! ([`BatchItem::Share`](super::batch::BatchItem::Share), or by their inputs
//! [`BatchItemRequest`](super::batch::BatchItemRequest)): each is applied against the state
//! the items before it left, and the batch's result is the final state of every item's keys.
//!
//! ```ignore
//! let offer = sdk.fetch_contract_fee_share_offer(contract_id, seller_id).await?;
//! // The caller decides what it pays, from the offer it read or from anything else.
//! let purchase = FeeSharePurchaseTransitionBuilder::at_most_per_share(
//!     contract_id, buyer_id, seller_id, 50_000, 1_000,
//! )?;
//! let state = sdk.fee_share_purchase(purchase, &critical_key, &signer).await?;
//! println!("the buyer holds {:?}", state.buyer_holding);
//! ```

use crate::platform::transition::broadcast::{TypedWaitResult, BROADCAST_STATE_TRANSITION_METHOD};
use crate::platform::transition::contract_user_moderation::ensure_provider_resolves_contract;
use crate::platform::transition::put_settings::PutSettings;
use crate::platform::Identifier;
use crate::platform::ProtocolRequirement;
use crate::{Error, Sdk};
use dpp::data_contract::config::fee_shares::CONTRACT_FEE_SHARES_FEATURE_NAME;
pub use dpp::data_contract::config::fee_shares::{
    ContractFeeShareOffer, ContractFeeShareOfferState, ContractFeeSharePurchaseState,
    ContractFeeShareTransferState,
};
use dpp::data_contract::config::v3::DataContractConfigGettersV3;
use dpp::fee::Credits;
use dpp::identity::signer::Signer;
use dpp::identity::IdentityPublicKey;
use dpp::prelude::UserFeeIncrease;
use dpp::state_transition::batch_transition::accessors::DocumentsBatchTransitionAccessorsV0;
use dpp::state_transition::batch_transition::batched_transition::share_transition::ShareTransitionV0Methods;
use dpp::state_transition::batch_transition::batched_transition::BatchedTransitionRef;
pub use dpp::state_transition::batch_transition::batched_transition::ShareTransition;
use dpp::state_transition::batch_transition::methods::v1::DocumentsBatchTransitionMethodsV1;
use dpp::state_transition::batch_transition::methods::StateTransitionCreationOptions;
use dpp::state_transition::batch_transition::BatchTransition;
use dpp::state_transition::data_contract_create_transition::accessors::DataContractCreateTransitionAccessorsV0;
use dpp::state_transition::data_contract_update_transition::accessors::DataContractUpdateTransitionAccessorsV0;
use dpp::state_transition::proof_result::{
    StateTransitionProofGuarantee, StateTransitionProofResult,
};
use dpp::state_transition::StateTransition;
use dpp::version::feature_initial_protocol_versions::CONTRACT_FEE_SHARES_INITIAL_PROTOCOL_VERSION;
use std::future::Future;

/// What fee shares need of the network: every node takes a batch carrying a fee share item,
/// and a contract create or update whose config declares fee shares, from protocol version
/// 16. A node of an earlier release refuses the bytes as an invalid encoding, which a client
/// would take for the refusal of the transition itself, so neither is signed or broadcast
/// before a verified answer shows the network runs that version.
pub fn fee_shares_requirement() -> ProtocolRequirement {
    ProtocolRequirement {
        protocol_version: CONTRACT_FEE_SHARES_INITIAL_PROTOCOL_VERSION,
        method: BROADCAST_STATE_TRANSITION_METHOD,
        feature: Some(CONTRACT_FEE_SHARES_FEATURE_NAME),
    }
}

/// Whether `transition` needs fee shares of the network: a batch carrying a fee share item,
/// or a contract create or update whose config declares fee shares.
pub(crate) fn needs_fee_shares(transition: &StateTransition) -> bool {
    match transition {
        StateTransition::Batch(batch) => batch
            .transitions_iter()
            .any(|item| matches!(item, BatchedTransitionRef::Share(_))),
        StateTransition::DataContractCreate(create) => {
            create.data_contract().config().fee_shares().is_some()
        }
        StateTransition::DataContractUpdate(update) => {
            update.data_contract().config().fee_shares().is_some()
        }
        _ => false,
    }
}

/// What the three builders share: who signs, for which contract, and how the batch is made.
#[derive(Debug, Clone)]
struct FeeShareItemSettings {
    contract_id: Identifier,
    owner_id: Identifier,
    settings: Option<PutSettings>,
    user_fee_increase: Option<UserFeeIncrease>,
    state_transition_creation_options: Option<StateTransitionCreationOptions>,
}

impl FeeShareItemSettings {
    fn new(contract_id: Identifier, owner_id: Identifier) -> Self {
        Self {
            contract_id,
            owner_id,
            settings: None,
            user_fee_increase: None,
            state_transition_creation_options: None,
        }
    }

    /// Signs a batch of the one item `share` makes of the signer's next nonce for the
    /// contract.
    ///
    /// First the network is shown to run protocol version 16
    /// ([`Sdk::establish_protocol_requirement`]). An SDK that has not heard from the network
    /// yet holds an older version, at which dpp refuses every fee share item as not active:
    /// the question raises an unpinned SDK's version from the verified answer, so the item
    /// is judged and signed with the tables of the network it is sent to. An SDK pinned below
    /// 16, and a network below it, are refused here with
    /// [`Error::ProtocolVersionNotActive`], before anything is signed.
    ///
    /// Then the item has to pass dpp's structure rules, at that version: the number of
    /// shares, the price, the parties. The rules do not depend on the nonce, so they are
    /// asked before one is taken, and an item they refuse takes no nonce and is not signed.
    /// The refusal is dpp's consensus error, the one Platform would give without a fee.
    ///
    /// Last, the SDK's context provider has to resolve the contract, which the proof of the
    /// item is checked through: one that does not hold it is given the contract, fetched
    /// with a proof. A contract that does not exist is refused before a nonce is taken.
    async fn sign(
        self,
        sdk: &Sdk,
        identity_public_key: &IdentityPublicKey,
        signer: &impl Signer<IdentityPublicKey>,
        share: impl Fn(u64) -> ShareTransition,
    ) -> Result<StateTransition, Error> {
        let Self {
            contract_id,
            owner_id,
            settings,
            user_fee_increase,
            state_transition_creation_options,
        } = self;
        sdk.establish_protocol_requirement(
            fee_shares_requirement(),
            settings.map(|settings| settings.request_settings),
        )
        .await?;
        // Read after the network was asked: the version it raised an unpinned SDK to.
        let platform_version = sdk.version();
        let rules = share(0).validate_structure(owner_id, platform_version)?;
        if !rules.is_valid() {
            return Err(rules.into());
        }
        // The proof of the item is checked through the contract the context provider
        // resolves, although nothing is read from it. A provider that does not hold the
        // contract would leave an item the network executed, and its signer paid for,
        // unconfirmed. So the contract is resolved before a nonce is taken; a copy the
        // provider already holds will do. A contract that does not exist is refused here,
        // where Platform would refuse the item with a fee, and so is a provider that does
        // not resolve the contract after it was given it.
        ensure_provider_resolves_contract(
            sdk,
            contract_id,
            false,
            settings.map(|settings| settings.request_settings),
        )
        .await?;
        sdk.sign_with_identity_contract_nonce(
            owner_id,
            contract_id,
            settings,
            |identity_contract_nonce| async move {
                Ok(BatchTransition::new_share_transition(
                    share(identity_contract_nonce),
                    owner_id,
                    identity_public_key,
                    user_fee_increase.unwrap_or_default(),
                    signer,
                    platform_version,
                    state_transition_creation_options,
                )
                .await?)
            },
        )
        .await
    }
}

macro_rules! fee_share_builder_settings {
    ($builder:ident, $what:literal) => {
        impl $builder {
            #[doc = concat!("Adds a user fee increase to the ", $what, ".")]
            pub fn with_user_fee_increase(mut self, user_fee_increase: UserFeeIncrease) -> Self {
                self.item.user_fee_increase = Some(user_fee_increase);
                self
            }

            #[doc = concat!("Adds settings to the ", $what, ".")]
            pub fn with_settings(mut self, settings: PutSettings) -> Self {
                self.item.settings = Some(settings);
                self
            }

            #[doc = concat!("Adds state transition creation options to the ", $what, ".")]
            pub fn with_state_transition_creation_options(
                mut self,
                state_transition_creation_options: StateTransitionCreationOptions,
            ) -> Self {
                self.item.state_transition_creation_options =
                    Some(state_transition_creation_options);
                self
            }

            /// The contract whose fee shares the item acts on.
            pub fn contract_id(&self) -> Identifier {
                self.item.contract_id
            }

            /// The identity that signs the item.
            pub fn owner_id(&self) -> Identifier {
                self.item.owner_id
            }

            /// The settings the item is sent with.
            pub fn settings(&self) -> Option<PutSettings> {
                self.item.settings
            }
        }
    };
}

/// A builder of the transfer of fee shares of a contract from the signer to another identity.
#[derive(Debug, Clone)]
pub struct FeeShareTransferTransitionBuilder {
    item: FeeShareItemSettings,
    /// The identity that receives the shares.
    pub recipient_id: Identifier,
    /// How many shares move.
    pub shares: u32,
}

impl FeeShareTransferTransitionBuilder {
    /// Starts the transfer of `shares` fee shares of `contract_id` from `sender_id` to
    /// `recipient_id`.
    ///
    /// The sender keeps what the shares earned up to the transfer, to claim whenever it
    /// likes. Platform refuses, with a fee, more shares than the sender holds or than its
    /// release rule has freed, a recipient that is no identity, and a contract that declares
    /// no fee shares or is locked.
    pub fn new(
        contract_id: Identifier,
        sender_id: Identifier,
        recipient_id: Identifier,
        shares: u32,
    ) -> Self {
        Self {
            item: FeeShareItemSettings::new(contract_id, sender_id),
            recipient_id,
            shares,
        }
    }

    /// The item, at the nonce `identity_contract_nonce`: what a batch of several items takes
    /// with 0, for the batch to number.
    pub fn item(&self, identity_contract_nonce: u64) -> ShareTransition {
        ShareTransition::new_transfer(
            self.item.contract_id,
            identity_contract_nonce,
            self.recipient_id,
            self.shares,
        )
    }

    /// Signs the transfer with `identity_public_key`, a CRITICAL authentication or transfer
    /// key of the sender, at the SDK's protocol version, once the network was shown to run
    /// protocol version 16 and the item passed dpp's rules.
    pub async fn sign(
        self,
        sdk: &Sdk,
        identity_public_key: &IdentityPublicKey,
        signer: &impl Signer<IdentityPublicKey>,
    ) -> Result<StateTransition, Error> {
        let (contract_id, recipient_id, shares) =
            (self.item.contract_id, self.recipient_id, self.shares);
        self.item
            .sign(sdk, identity_public_key, signer, |nonce| {
                ShareTransition::new_transfer(contract_id, nonce, recipient_id, shares)
            })
            .await
    }
}

fee_share_builder_settings!(FeeShareTransferTransitionBuilder, "transfer of fee shares");

/// A builder of the setting of the signer's offer of fee shares for sale, or of its
/// withdrawal.
#[derive(Debug, Clone)]
pub struct FeeShareSetPriceTransitionBuilder {
    item: FeeShareItemSettings,
    /// The offer that takes the place of the one the signer has; `None` withdraws that one.
    pub offer: Option<ContractFeeShareOffer>,
}

impl FeeShareSetPriceTransitionBuilder {
    /// Starts the offer of `shares` of the fee shares `seller_id` holds of `contract_id`, at
    /// `price_per_share` credits each. It takes the place of the offer the seller has: a
    /// seller has one offer for a contract.
    ///
    /// The offered shares stay in the seller's holding and keep earning. Platform refuses,
    /// with a fee, more shares than the seller holds or than its release rule has freed.
    pub fn offer(
        contract_id: Identifier,
        seller_id: Identifier,
        shares: u32,
        price_per_share: Credits,
    ) -> Self {
        Self {
            item: FeeShareItemSettings::new(contract_id, seller_id),
            offer: Some(ContractFeeShareOffer {
                shares,
                price_per_share,
            }),
        }
    }

    /// Starts the withdrawal of the offer `seller_id` has of the fee shares of
    /// `contract_id`. Platform refuses it, with a fee, when the seller has none.
    pub fn withdraw(contract_id: Identifier, seller_id: Identifier) -> Self {
        Self {
            item: FeeShareItemSettings::new(contract_id, seller_id),
            offer: None,
        }
    }

    /// The item, at the nonce `identity_contract_nonce`: what a batch of several items takes
    /// with 0, for the batch to number.
    pub fn item(&self, identity_contract_nonce: u64) -> ShareTransition {
        ShareTransition::new_set_price(self.item.contract_id, identity_contract_nonce, self.offer)
    }

    /// Signs the item with `identity_public_key`, a CRITICAL authentication key of the
    /// seller, at the SDK's protocol version, once the network was shown to run protocol
    /// version 16 and the item passed dpp's rules.
    pub async fn sign(
        self,
        sdk: &Sdk,
        identity_public_key: &IdentityPublicKey,
        signer: &impl Signer<IdentityPublicKey>,
    ) -> Result<StateTransition, Error> {
        let (contract_id, offer) = (self.item.contract_id, self.offer);
        self.item
            .sign(sdk, identity_public_key, signer, |nonce| {
                ShareTransition::new_set_price(contract_id, nonce, offer)
            })
            .await
    }
}

fee_share_builder_settings!(
    FeeShareSetPriceTransitionBuilder,
    "setting of a price of fee shares"
);

/// A builder of the purchase of fee shares from another identity's offer.
#[derive(Debug, Clone)]
pub struct FeeSharePurchaseTransitionBuilder {
    item: FeeShareItemSettings,
    /// The identity whose offer the buyer buys from.
    pub seller_id: Identifier,
    /// How many of the offered shares the buyer buys.
    pub shares: u32,
    /// The most credits the buyer agrees to pay for the shares, in all.
    pub total_agreed_price: Credits,
}

impl FeeSharePurchaseTransitionBuilder {
    /// Starts the purchase by `buyer_id` of `shares` of the fee shares `seller_id` offers of
    /// `contract_id`, for at most `total_agreed_price` credits in all.
    ///
    /// The total is the buyer's own limit and nothing else sets it. Platform charges the
    /// shares at the seller's price when that comes to less, and refuses the purchase, with a
    /// fee, when it comes to more, when the seller has no offer, or when the offer covers
    /// fewer shares.
    pub fn new(
        contract_id: Identifier,
        buyer_id: Identifier,
        seller_id: Identifier,
        shares: u32,
        total_agreed_price: Credits,
    ) -> Self {
        Self {
            item: FeeShareItemSettings::new(contract_id, buyer_id),
            seller_id,
            shares,
            total_agreed_price,
        }
    }

    /// [`Self::new`] for a buyer that names the most it pays for one share: the total is
    /// `shares` at `max_price_per_share`, by dpp's arithmetic
    /// ([`ContractFeeShareOffer::price_of`]).
    ///
    /// `max_price_per_share` is the caller's limit. Pass the price of an offer the caller
    /// read and accepts, or any other number it chooses: this reads nothing from the network.
    ///
    /// # Errors
    /// [`Error::InvalidRequest`] when the shares at that price cost more credits than there
    /// are.
    pub fn at_most_per_share(
        contract_id: Identifier,
        buyer_id: Identifier,
        seller_id: Identifier,
        shares: u32,
        max_price_per_share: Credits,
    ) -> Result<Self, Error> {
        let total_agreed_price = ContractFeeShareOffer {
            shares,
            price_per_share: max_price_per_share,
        }
        .total_price()
        .ok_or_else(|| {
            Error::InvalidRequest(format!(
                "{shares} fee shares at {max_price_per_share} credits each cost more credits \
                 than there are"
            ))
        })?;
        Ok(Self::new(
            contract_id,
            buyer_id,
            seller_id,
            shares,
            total_agreed_price,
        ))
    }

    /// The item, at the nonce `identity_contract_nonce`: what a batch of several items takes
    /// with 0, for the batch to number.
    pub fn item(&self, identity_contract_nonce: u64) -> ShareTransition {
        ShareTransition::new_purchase(
            self.item.contract_id,
            identity_contract_nonce,
            self.seller_id,
            self.shares,
            self.total_agreed_price,
        )
    }

    /// Signs the purchase with `identity_public_key`, a CRITICAL authentication key of the
    /// buyer, at the SDK's protocol version, once the network was shown to run protocol
    /// version 16 and the item passed dpp's rules.
    pub async fn sign(
        self,
        sdk: &Sdk,
        identity_public_key: &IdentityPublicKey,
        signer: &impl Signer<IdentityPublicKey>,
    ) -> Result<StateTransition, Error> {
        let (contract_id, seller_id, shares, total_agreed_price) = (
            self.item.contract_id,
            self.seller_id,
            self.shares,
            self.total_agreed_price,
        );
        self.item
            .sign(sdk, identity_public_key, signer, |nonce| {
                ShareTransition::new_purchase(
                    contract_id,
                    nonce,
                    seller_id,
                    shares,
                    total_agreed_price,
                )
            })
            .await
    }
}

fee_share_builder_settings!(FeeSharePurchaseTransitionBuilder, "purchase of fee shares");

/// The state the proof of a batch of one transfer of fee shares shows.
pub fn fee_share_transfer_state(
    result: StateTransitionProofResult,
) -> Result<ContractFeeShareTransferState, Error> {
    match result {
        StateTransitionProofResult::VerifiedContractFeeShareTransfer(state) => Ok(state),
        other => Err(unexpected(other, "transfer")),
    }
}

/// The state the proof of a batch of one `setPrice` of fee shares shows.
pub fn fee_share_offer_state(
    result: StateTransitionProofResult,
) -> Result<ContractFeeShareOfferState, Error> {
    match result {
        StateTransitionProofResult::VerifiedContractFeeShareOffer(state) => Ok(state),
        other => Err(unexpected(other, "setPrice")),
    }
}

/// The state the proof of a batch of one purchase of fee shares shows.
pub fn fee_share_purchase_state(
    result: StateTransitionProofResult,
) -> Result<ContractFeeSharePurchaseState, Error> {
    match result {
        StateTransitionProofResult::VerifiedContractFeeSharePurchase(state) => Ok(state),
        other => Err(unexpected(other, "purchase")),
    }
}

fn unexpected(result: StateTransitionProofResult, action: &str) -> Error {
    Error::InvalidProvedResponse(format!(
        "expected the state of a fee share {action}, got {result}"
    ))
}

impl Sdk {
    /// Hands fee shares of a contract from the signer to another identity, and returns the
    /// state the proof shows: the holdings of both and the sender's offer, which a transfer
    /// lowers when it leaves the sender with fewer free shares than it offers.
    ///
    /// The state is the affected state at the proof's block, not evidence of execution: use
    /// [`Self::fee_share_transfer_with_wait_result`] for the receipt.
    pub async fn fee_share_transfer<S: Signer<IdentityPublicKey>>(
        &self,
        builder: FeeShareTransferTransitionBuilder,
        signing_key: &IdentityPublicKey,
        signer: &S,
    ) -> Result<ContractFeeShareTransferState, Error> {
        self.fee_share_transfer_with_wait_result(builder, signing_key, signer)
            .await
            .map(|waited| waited.value)
    }

    /// [`Sdk::fee_share_transfer`] that returns the state with what the wait established:
    /// the guarantee, the signer's balance, the metadata, the receipt and the state before
    /// the transition's block.
    pub async fn fee_share_transfer_with_wait_result<S: Signer<IdentityPublicKey>>(
        &self,
        builder: FeeShareTransferTransitionBuilder,
        signing_key: &IdentityPublicKey,
        signer: &S,
    ) -> Result<TypedWaitResult<ContractFeeShareTransferState>, Error> {
        let settings = builder.settings();
        self.fee_share_item_state(settings, fee_share_transfer_state, || {
            builder.clone().sign(self, signing_key, signer)
        })
        .await
    }

    /// Offers some of the signer's fee shares of a contract for sale, or withdraws its offer,
    /// and returns the state the proof shows: the signer's offer, `None` when it has none.
    ///
    /// The state is the affected state at the proof's block, not evidence of execution: use
    /// [`Self::fee_share_set_price_with_wait_result`] for the receipt.
    pub async fn fee_share_set_price<S: Signer<IdentityPublicKey>>(
        &self,
        builder: FeeShareSetPriceTransitionBuilder,
        signing_key: &IdentityPublicKey,
        signer: &S,
    ) -> Result<ContractFeeShareOfferState, Error> {
        self.fee_share_set_price_with_wait_result(builder, signing_key, signer)
            .await
            .map(|waited| waited.value)
    }

    /// [`Sdk::fee_share_set_price`] that returns the state with what the wait established.
    pub async fn fee_share_set_price_with_wait_result<S: Signer<IdentityPublicKey>>(
        &self,
        builder: FeeShareSetPriceTransitionBuilder,
        signing_key: &IdentityPublicKey,
        signer: &S,
    ) -> Result<TypedWaitResult<ContractFeeShareOfferState>, Error> {
        let settings = builder.settings();
        self.fee_share_item_state(settings, fee_share_offer_state, || {
            builder.clone().sign(self, signing_key, signer)
        })
        .await
    }

    /// Buys fee shares of a contract from another identity's offer, for no more than the
    /// total the builder names, and returns the state the proof shows: the holdings and the
    /// credit balances of the buyer and of the seller, and the seller's offer.
    ///
    /// The state is the affected state at the proof's block, not evidence of execution, and
    /// does not say what was charged: the buyer pays the seller's price, which may be less
    /// than it agreed to. Use [`Self::fee_share_purchase_with_wait_result`] for the receipt
    /// and the state before the block, whose difference to this one is what the block moved.
    pub async fn fee_share_purchase<S: Signer<IdentityPublicKey>>(
        &self,
        builder: FeeSharePurchaseTransitionBuilder,
        signing_key: &IdentityPublicKey,
        signer: &S,
    ) -> Result<ContractFeeSharePurchaseState, Error> {
        self.fee_share_purchase_with_wait_result(builder, signing_key, signer)
            .await
            .map(|waited| waited.value)
    }

    /// [`Sdk::fee_share_purchase`] that returns the state with what the wait established.
    pub async fn fee_share_purchase_with_wait_result<S: Signer<IdentityPublicKey>>(
        &self,
        builder: FeeSharePurchaseTransitionBuilder,
        signing_key: &IdentityPublicKey,
        signer: &S,
    ) -> Result<TypedWaitResult<ContractFeeSharePurchaseState>, Error> {
        let settings = builder.settings();
        self.fee_share_item_state(settings, fee_share_purchase_state, || {
            builder.clone().sign(self, signing_key, signer)
        })
        .await
    }

    /// Signs a batch of one fee share item, sends it and waits for the state it affects. The
    /// proof of such a batch shows state alone, so the wait accepts that, and the receipt
    /// beside it says whether the item executed.
    async fn fee_share_item_state<T, Signing>(
        &self,
        settings: Option<PutSettings>,
        read: fn(StateTransitionProofResult) -> Result<T, Error>,
        sign: impl Fn() -> Signing,
    ) -> Result<TypedWaitResult<T>, Error>
    where
        Signing: Future<Output = Result<StateTransition, Error>>,
    {
        self.sign_and_wait::<StateTransitionProofResult, _, _>(
            StateTransitionProofGuarantee::AffectedState,
            settings,
            sign,
        )
        .await?
        .try_map(read)
        // The item was sent: a proof of another kind leaves its result unconfirmed.
        .map_err(Error::into_unconfirmed)
    }
}

/// The state of a fee share item of any of the three kinds, read from the proof of a batch of
/// that one item, for a caller that holds the proof result and not the builder.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FeeShareItemState {
    /// The state a transfer affects.
    Transfer(ContractFeeShareTransferState),
    /// The state a `setPrice` affects.
    Offer(ContractFeeShareOfferState),
    /// The state a purchase affects.
    Purchase(ContractFeeSharePurchaseState),
}

impl TryFrom<StateTransitionProofResult> for FeeShareItemState {
    type Error = Error;

    fn try_from(result: StateTransitionProofResult) -> Result<Self, Self::Error> {
        match result {
            StateTransitionProofResult::VerifiedContractFeeShareTransfer(state) => {
                Ok(Self::Transfer(state))
            }
            StateTransitionProofResult::VerifiedContractFeeShareOffer(state) => {
                Ok(Self::Offer(state))
            }
            StateTransitionProofResult::VerifiedContractFeeSharePurchase(state) => {
                Ok(Self::Purchase(state))
            }
            other => Err(unexpected(other, "item")),
        }
    }
}

#[cfg(all(test, feature = "mocks"))]
mod tests;
