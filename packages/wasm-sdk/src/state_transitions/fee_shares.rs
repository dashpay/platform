//! Hand on and sell the fee shares of a data contract (protocol version 16).
//!
//! A contract may divide its owner fee pot into shares (`config.feeShares`). A holder hands
//! shares to another identity (`contractTransferFeeShares`), offers some of them for sale at a
//! price for each or withdraws that offer (`contractOfferFeeShares`,
//! `contractWithdrawFeeShareOffer`), and anyone buys from an offer
//! (`contractPurchaseFeeShares`). What the shares earned is claimed with `contractClaimFees`,
//! and the holdings and the offers are read with the queries of
//! [`contract_fee_shares`](crate::queries::contract_fee_shares).
//!
//! Each binding reads its options, hands them to the Rust SDK's builder of that item and gives
//! back what the SDK's wait returned. The SDK asks the network for protocol version 16, holds
//! the item to dpp's rules and only then takes a nonce and signs: nothing of that is repeated
//! here.

use super::wait_result::StateTransitionWaitResultWasm;
use crate::error::WasmSdkError;
use crate::sdk::WasmSdk;
use crate::settings::PutSettingsInput;
use dash_sdk::dpp::identity::IdentityPublicKey;
use dash_sdk::dpp::platform_value::Identifier;
use dash_sdk::dpp::state_transition::proof_result::StateTransitionProofResult;
use dash_sdk::platform::transition::broadcast::TypedWaitResult;
use dash_sdk::platform::transition::fee_shares::{
    ContractFeeShareOfferState, ContractFeeSharePurchaseState, ContractFeeShareTransferState,
    FeeSharePurchaseTransitionBuilder, FeeShareSetPriceTransitionBuilder,
    FeeShareTransferTransitionBuilder,
};
use dash_sdk::platform::transition::put_settings::PutSettings;
use wasm_bindgen::prelude::*;
use wasm_dpp2::utils::{
    try_from_options, try_from_options_optional, try_from_options_with, try_to_u32, try_to_u64,
};
use wasm_dpp2::{IdentifierWasm, IdentityPublicKeyWasm, IdentitySignerWasm};

#[wasm_bindgen(typescript_custom_section)]
const CONTRACT_FEE_SHARE_WRITES_TS: &'static str = r#"
/** What every write of a contract's fee shares takes. */
export interface ContractFeeShareWriteOptions {
  /** The contract whose fee shares the write acts on. */
  contractId: IdentifierLike;
  /**
   * The key that signs, of the identity that acts: a CRITICAL authentication key. A transfer
   * also takes a CRITICAL transfer key.
   */
  identityKey: IdentityPublicKey;
  /** Signer holding the private key of `identityKey`. */
  signer: IdentitySigner;
  /** Optional broadcast settings. */
  settings?: PutSettings;
}

/** Options for handing fee shares of a contract to another identity. */
export interface ContractTransferFeeSharesOptions extends ContractFeeShareWriteOptions {
  /** The identity that holds the shares and signs. */
  senderId: IdentifierLike;
  /** The identity that receives them. It must exist. */
  recipientId: IdentifierLike;
  /** How many shares move. */
  shares: number;
}

/** Options for offering fee shares of a contract for sale. */
export interface ContractOfferFeeSharesOptions extends ContractFeeShareWriteOptions {
  /** The identity that holds the shares and signs. */
  sellerId: IdentifierLike;
  /** How many of its shares it offers. */
  shares: number;
  /** The credits a buyer pays for one share. */
  pricePerShare: bigint;
}

/** Options for withdrawing the offer an identity has of a contract's fee shares. */
export interface ContractWithdrawFeeShareOfferOptions extends ContractFeeShareWriteOptions {
  /** The identity whose offer is withdrawn, and that signs. */
  sellerId: IdentifierLike;
}

/** Options for buying fee shares of a contract from another identity's offer. */
export interface ContractPurchaseFeeSharesOptions extends ContractFeeShareWriteOptions {
  /** The identity that buys and signs. */
  buyerId: IdentifierLike;
  /** The identity whose offer it buys from. */
  sellerId: IdentifierLike;
  /** How many of the offered shares it buys. Any part of an offer may be bought. */
  shares: number;
  /**
   * The most credits the buyer agrees to pay for the shares, in all: for an offer read at
   * `pricePerShare`, `BigInt(shares) * pricePerShare`. It is the buyer's own limit: nothing
   * fills it in from what a node says the offer is. The seller's price is charged when it
   * comes to less, and the purchase is refused, with a fee, when it comes to more.
   */
  totalAgreedPrice: bigint;
}

/**
 * The state a write of fee shares affects, of whichever kind: what the Rust SDK calls
 * `FeeShareItemState`.
 */
export type FeeShareItemState =
  | VerifiedContractFeeShareTransfer
  | VerifiedContractFeeShareOffer
  | VerifiedContractFeeSharePurchase;

/**
 * What a write of a contract's fee shares resolves to: the `StateTransitionWaitResult` of its
 * wait, with `result` named for the state it is.
 *
 * `result` is the state the proof shows for the keys the write names, at the block
 * `metadata.height`. It is the affected state, not evidence that the write executed: a later
 * transition changes the same keys again, and none of them names a nonce. Whether the write
 * executed is what `executionProved` says, from the `receipt` of its transaction. What its
 * block moved is the difference between `result` and `stateBeforeBlock.verified`, when the
 * node proved the state before the block. No field says what a purchase charged.
 */
export type ContractFeeShareWriteResult<State extends FeeShareItemState> =
  Omit<StateTransitionWaitResult, 'result'> & { readonly result: State };

/** What `contractTransferFeeShares` resolves to. */
export type ContractTransferFeeSharesResult = ContractFeeShareWriteResult<VerifiedContractFeeShareTransfer>;

/** What `contractOfferFeeShares` and `contractWithdrawFeeShareOffer` resolve to. */
export type ContractFeeShareOfferResult = ContractFeeShareWriteResult<VerifiedContractFeeShareOffer>;

/** What `contractPurchaseFeeShares` resolves to. */
export type ContractPurchaseFeeSharesResult = ContractFeeShareWriteResult<VerifiedContractFeeSharePurchase>;
"#;

#[wasm_bindgen]
extern "C" {
    #[wasm_bindgen(typescript_type = "ContractTransferFeeSharesOptions")]
    pub type ContractTransferFeeSharesOptionsJs;

    #[wasm_bindgen(typescript_type = "ContractOfferFeeSharesOptions")]
    pub type ContractOfferFeeSharesOptionsJs;

    #[wasm_bindgen(typescript_type = "ContractWithdrawFeeShareOfferOptions")]
    pub type ContractWithdrawFeeShareOfferOptionsJs;

    #[wasm_bindgen(typescript_type = "ContractPurchaseFeeSharesOptions")]
    pub type ContractPurchaseFeeSharesOptionsJs;
}

/// What every write of fee shares reads from its options: the contract, who signs and how
/// the transition is sent.
struct FeeShareWrite {
    contract_id: Identifier,
    identity_key: IdentityPublicKey,
    signer: IdentitySignerWasm,
    settings: Option<PutSettings>,
}

impl FeeShareWrite {
    fn read(options: &JsValue) -> Result<Self, WasmSdkError> {
        if !options.is_object() {
            return Err(WasmSdkError::invalid_argument("Options object is required"));
        }
        Ok(Self {
            contract_id: identifier(options, "contractId")?,
            identity_key: IdentityPublicKeyWasm::try_from_options(options, "identityKey")?.into(),
            signer: IdentitySignerWasm::try_from_options(options, "signer")?,
            settings: try_from_options_optional::<PutSettingsInput>(options, "settings")?
                .map(Into::into),
        })
    }
}

fn identifier(options: &JsValue, name: &str) -> Result<Identifier, WasmSdkError> {
    Ok(try_from_options::<IdentifierWasm>(options, name)?.into())
}

fn shares(options: &JsValue) -> Result<u32, WasmSdkError> {
    Ok(try_from_options_with(options, "shares", |v| {
        try_to_u32(v, "shares")
    })?)
}

/// `$builder` with the settings of `$write`. A user fee increase and the options a transition
/// is created with travel in the settings in JavaScript, and each on the builder in Rust: the
/// builder signs with its own, not with the ones its settings carry.
macro_rules! with_write_settings {
    ($builder:expr, $write:expr) => {{
        let mut builder = $builder;
        if let Some(settings) = $write.settings {
            builder = builder.with_settings(settings);
            if let Some(user_fee_increase) = settings.user_fee_increase {
                builder = builder.with_user_fee_increase(user_fee_increase);
            }
            if let Some(creation_options) = settings.state_transition_creation_options {
                builder = builder.with_state_transition_creation_options(creation_options);
            }
        }
        builder
    }};
}

/// The options of a transfer, read: who signs and the builder the Rust SDK sends.
fn transfer_from_options(
    options: &JsValue,
) -> Result<(FeeShareWrite, FeeShareTransferTransitionBuilder), WasmSdkError> {
    let write = FeeShareWrite::read(options)?;
    let builder = FeeShareTransferTransitionBuilder::new(
        write.contract_id,
        identifier(options, "senderId")?,
        identifier(options, "recipientId")?,
        shares(options)?,
    );
    let builder = with_write_settings!(builder, write);
    Ok((write, builder))
}

/// The options of an offer, read.
fn offer_from_options(
    options: &JsValue,
) -> Result<(FeeShareWrite, FeeShareSetPriceTransitionBuilder), WasmSdkError> {
    let write = FeeShareWrite::read(options)?;
    let builder = FeeShareSetPriceTransitionBuilder::offer(
        write.contract_id,
        identifier(options, "sellerId")?,
        shares(options)?,
        try_from_options_with(options, "pricePerShare", |v| try_to_u64(v, "pricePerShare"))?,
    );
    let builder = with_write_settings!(builder, write);
    Ok((write, builder))
}

/// The options of the withdrawal of an offer, read.
fn withdrawal_from_options(
    options: &JsValue,
) -> Result<(FeeShareWrite, FeeShareSetPriceTransitionBuilder), WasmSdkError> {
    let write = FeeShareWrite::read(options)?;
    let builder = FeeShareSetPriceTransitionBuilder::withdraw(
        write.contract_id,
        identifier(options, "sellerId")?,
    );
    let builder = with_write_settings!(builder, write);
    Ok((write, builder))
}

/// The options of a purchase, read. The total is the caller's: it is required, and nothing
/// here derives it.
fn purchase_from_options(
    options: &JsValue,
) -> Result<(FeeShareWrite, FeeSharePurchaseTransitionBuilder), WasmSdkError> {
    let write = FeeShareWrite::read(options)?;
    let builder = FeeSharePurchaseTransitionBuilder::new(
        write.contract_id,
        identifier(options, "buyerId")?,
        identifier(options, "sellerId")?,
        shares(options)?,
        try_from_options_with(options, "totalAgreedPrice", |v| {
            try_to_u64(v, "totalAgreedPrice")
        })?,
    );
    let builder = with_write_settings!(builder, write);
    Ok((write, builder))
}

impl WasmSdk {
    /// Puts the contract of a write in this SDK's contract cache, and in the store a later
    /// page load starts from, unless it is there. The verifier of a fee share item's proof
    /// reads it only for a contract the context provider resolves, and whatever copy is
    /// cached will do, since the keys of the proof follow from the item and its signer alone.
    ///
    /// The rule itself is the Rust SDK's: it resolves the contract before it takes a nonce,
    /// and refuses one that does not exist. Filling the cache first only means it finds the
    /// contract there, fetched once and kept. A contract that does not exist ends the write
    /// here, with nothing sent.
    async fn resolve_fee_share_contract(&self, write: &FeeShareWrite) -> Result<(), WasmSdkError> {
        self.get_or_fetch_contract(write.contract_id).await?;
        Ok(())
    }

    /// Sends a transfer through the Rust SDK and gives back what its wait returned. A
    /// failure keeps the SDK's own classification: what was not signed was not sent, and
    /// what was sent and not proved is unconfirmed.
    async fn send_fee_share_transfer(
        &self,
        write: &FeeShareWrite,
        builder: FeeShareTransferTransitionBuilder,
    ) -> Result<TypedWaitResult<ContractFeeShareTransferState>, WasmSdkError> {
        self.resolve_fee_share_contract(write).await?;
        Ok(self
            .inner_sdk()
            .fee_share_transfer_with_wait_result(builder, &write.identity_key, &write.signer)
            .await?)
    }

    /// Sends the setting of an offer or its withdrawal, which are one item of a batch, as
    /// [`Self::send_fee_share_transfer`] sends a transfer.
    async fn send_fee_share_set_price(
        &self,
        write: &FeeShareWrite,
        builder: FeeShareSetPriceTransitionBuilder,
    ) -> Result<TypedWaitResult<ContractFeeShareOfferState>, WasmSdkError> {
        self.resolve_fee_share_contract(write).await?;
        Ok(self
            .inner_sdk()
            .fee_share_set_price_with_wait_result(builder, &write.identity_key, &write.signer)
            .await?)
    }

    /// Sends a purchase, as [`Self::send_fee_share_transfer`] sends a transfer.
    async fn send_fee_share_purchase(
        &self,
        write: &FeeShareWrite,
        builder: FeeSharePurchaseTransitionBuilder,
    ) -> Result<TypedWaitResult<ContractFeeSharePurchaseState>, WasmSdkError> {
        self.resolve_fee_share_contract(write).await?;
        Ok(self
            .inner_sdk()
            .fee_share_purchase_with_wait_result(builder, &write.identity_key, &write.signer)
            .await?)
    }
}

#[wasm_bindgen]
impl WasmSdk {
    /// Hands fee shares of a contract from the signer to another identity (protocol version
    /// 16). The sender keeps what the shares earned up to the transfer, to claim whenever it
    /// likes. Platform refuses, with a fee, more shares than the sender holds or than its
    /// release rule has freed, a recipient that is no identity, and a contract that declares
    /// no fee shares or is locked.
    ///
    /// @param options - The contract, the sender, the recipient, the `shares`, the key and the signer
    /// @returns The wait's result. `result` is the state the proof shows: the holdings of both
    /// identities and the sender's offer, which a transfer lowers when it leaves the sender
    /// with fewer free shares than it offers. It is the affected state: `executionProved`
    /// says whether the transfer executed
    #[wasm_bindgen(
        js_name = "contractTransferFeeShares",
        unchecked_return_type = "ContractTransferFeeSharesResult"
    )]
    pub async fn contract_transfer_fee_shares(
        &self,
        options: ContractTransferFeeSharesOptionsJs,
    ) -> Result<StateTransitionWaitResultWasm, WasmSdkError> {
        let (write, builder) = transfer_from_options(&options)?;
        StateTransitionWaitResultWasm::from_typed(
            self.send_fee_share_transfer(&write, builder).await?,
            StateTransitionProofResult::VerifiedContractFeeShareTransfer,
        )
    }

    /// Offers some of the signer's fee shares of a contract for sale at a price for each
    /// (protocol version 16), in place of the offer it has: a seller has one offer for a
    /// contract. The offered shares stay in the seller's holding and keep earning. Platform
    /// refuses, with a fee, more shares than the seller holds or than its release rule has
    /// freed.
    ///
    /// @param options - The contract, the seller, the `shares`, the `pricePerShare`, the key and the signer
    /// @returns The wait's result. `result` is the state the proof shows: the seller's offer.
    /// It is the affected state: `executionProved` says whether the offer was set
    #[wasm_bindgen(
        js_name = "contractOfferFeeShares",
        unchecked_return_type = "ContractFeeShareOfferResult"
    )]
    pub async fn contract_offer_fee_shares(
        &self,
        options: ContractOfferFeeSharesOptionsJs,
    ) -> Result<StateTransitionWaitResultWasm, WasmSdkError> {
        let (write, builder) = offer_from_options(&options)?;
        StateTransitionWaitResultWasm::from_typed(
            self.send_fee_share_set_price(&write, builder).await?,
            StateTransitionProofResult::VerifiedContractFeeShareOffer,
        )
    }

    /// Withdraws the offer the signer has of a contract's fee shares (protocol version 16).
    /// Platform refuses it, with a fee, when the signer has none.
    ///
    /// @param options - The contract, the seller, the key and the signer
    /// @returns The wait's result. `result` is the state the proof shows: the seller's offer,
    /// absent once it is withdrawn. It is the affected state: `executionProved` says whether
    /// the withdrawal executed
    #[wasm_bindgen(
        js_name = "contractWithdrawFeeShareOffer",
        unchecked_return_type = "ContractFeeShareOfferResult"
    )]
    pub async fn contract_withdraw_fee_share_offer(
        &self,
        options: ContractWithdrawFeeShareOfferOptionsJs,
    ) -> Result<StateTransitionWaitResultWasm, WasmSdkError> {
        let (write, builder) = withdrawal_from_options(&options)?;
        StateTransitionWaitResultWasm::from_typed(
            self.send_fee_share_set_price(&write, builder).await?,
            StateTransitionProofResult::VerifiedContractFeeShareOffer,
        )
    }

    /// Buys fee shares of a contract from another identity's offer (protocol version 16), for
    /// no more than the total the buyer names. Platform charges the shares at the seller's
    /// price when that comes to less, and refuses the purchase, with a fee, when it comes to
    /// more, when the seller has no offer, or when the offer covers fewer shares. Read the
    /// offer first with `getContractFeeShareOffer`, decide, and pass the total.
    ///
    /// @param options - The contract, the buyer, the seller, the `shares`, the `totalAgreedPrice`, the key and the signer
    /// @returns The wait's result. `result` is the state the proof shows: the holdings and the
    /// credit balances of the buyer and of the seller, and the seller's offer. It is the
    /// affected state and does not say what was charged: `executionProved` says whether the
    /// purchase executed, and `stateBeforeBlock.verified`, when the node proved it, is the
    /// state its block started from
    #[wasm_bindgen(
        js_name = "contractPurchaseFeeShares",
        unchecked_return_type = "ContractPurchaseFeeSharesResult"
    )]
    pub async fn contract_purchase_fee_shares(
        &self,
        options: ContractPurchaseFeeSharesOptionsJs,
    ) -> Result<StateTransitionWaitResultWasm, WasmSdkError> {
        let (write, builder) = purchase_from_options(&options)?;
        StateTransitionWaitResultWasm::from_typed(
            self.send_fee_share_purchase(&write, builder).await?,
            StateTransitionProofResult::VerifiedContractFeeSharePurchase,
        )
    }
}

/// The mocked network of these tests runs the whole broadcast and wait of the Rust SDK, whose
/// futures are too deep for the stack a debug wasm test module has, so they run on the host.
#[cfg(all(
    test,
    feature = "mocks",
    feature = "dashpay-contract",
    not(target_arch = "wasm32")
))]
mod send_tests;

#[cfg(all(test, target_arch = "wasm32", feature = "dashpay-contract"))]
mod tests;
