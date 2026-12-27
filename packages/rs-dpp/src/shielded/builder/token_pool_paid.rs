use super::pricing::{PoolSpend, Quote, SpendAmount};
use crate::state_transition::split_form::StateTransitionForm;
use grovedb_commitment_tree::{
    Anchor, Builder, BundleType, DashMemo, Flags, FullViewingKey, NoteValue, PaymentAddress, Scope,
    SpendAuthorizingKey,
};

use crate::address_funds::OrchardAddress;
use crate::balances::credits::TokenAmount;
use crate::data_contract::TokenContractPosition;
use crate::fee::Credits;
use crate::shielded::{
    compute_platform_sighash, compute_token_purchase_from_shielded_pool_fee,
    compute_token_shielded_transfer_with_shielded_fee_fee,
    compute_token_unshield_with_shielded_fee_fee, token_pool_fee_bundle_extra_sighash_data,
    token_pool_paid_fee_binding_extra_sighash_data,
    token_purchase_from_shielded_pool_extra_sighash_data,
    token_shielded_transfer_with_shielded_fee_extra_sighash_data,
    token_unshield_with_shielded_fee_extra_sighash_data, TOKEN_PURCHASE_FROM_SHIELDED_POOL_TYPE,
    TOKEN_SHIELDED_TRANSFER_WITH_SHIELDED_FEE_TYPE, TOKEN_UNSHIELD_WITH_SHIELDED_FEE_TYPE,
};
use crate::state_transition::split_form::RawStateTransition;
use crate::state_transition::token_purchase_from_shielded_pool_transition::methods::TokenPurchaseFromShieldedPoolTransitionMethodsV0;
use crate::state_transition::token_purchase_from_shielded_pool_transition::TokenPurchaseFromShieldedPoolTransition;
use crate::state_transition::token_shielded_transfer_with_shielded_fee_transition::methods::TokenShieldedTransferWithShieldedFeeTransitionMethodsV0;
use crate::state_transition::token_shielded_transfer_with_shielded_fee_transition::TokenShieldedTransferWithShieldedFeeTransition;
use crate::state_transition::token_unshield_with_shielded_fee_transition::methods::TokenUnshieldWithShieldedFeeTransitionMethodsV0;
use crate::state_transition::token_unshield_with_shielded_fee_transition::v0::TokenUnshieldWithShieldedFeeTransitionV0;
use crate::state_transition::token_unshield_with_shielded_fee_transition::TokenUnshieldWithShieldedFeeTransition;
use crate::state_transition::StateTransition;
use crate::ProtocolError;
use platform_value::Identifier;
use platform_version::version::PlatformVersion;

use super::split_form::{prove_and_sign_split, token_and_fee_bundles, UnprovenBundle};
use super::{
    serialize_authorized_bundle, spend_builder, OrchardProver, SerializedBundle, SpendableNote,
};

/// The credit pool side of an identity-less token pool transition: the wallet's credit pool
/// notes to spend, where the change goes, and the keys that authorize the spend.
pub struct ShieldedFeePayer<'a> {
    /// Credit pool notes to spend, with their Merkle paths.
    pub spends: Vec<SpendableNote>,
    /// Orchard address for the change note in the credit pool.
    pub change_address: &'a OrchardAddress,
    /// Full viewing key of the credit pool notes.
    pub fvk: &'a FullViewingKey,
    /// Spend authorizing key of the credit pool notes.
    pub ask: &'a SpendAuthorizingKey,
    /// Sinsemilla root of the credit pool's note commitment tree.
    pub anchor: Anchor,
}

/// The wallet's notes in a token's shielded pool and the keys that spend them.
pub struct TokenPoolSpender<'a> {
    /// Token pool notes to spend, with their Merkle paths.
    pub spends: Vec<SpendableNote>,
    /// Orchard address for the change note in the token pool.
    pub change_address: &'a OrchardAddress,
    /// Full viewing key of the token pool notes.
    pub fvk: &'a FullViewingKey,
    /// Spend authorizing key of the token pool notes.
    pub ask: &'a SpendAuthorizingKey,
    /// Sinsemilla root of the token pool's note commitment tree.
    pub anchor: Anchor,
}

fn total_value(spends: &[SpendableNote]) -> Result<u64, ProtocolError> {
    spends
        .iter()
        .try_fold(0u64, |total, spend| {
            total.checked_add(spend.note.value().inner())
        })
        .ok_or_else(|| {
            ProtocolError::ShieldedBuildError("total spendable value overflows u64".to_string())
        })
}

/// Builds, unproven, the token bundle `token_builder` describes and a credit pool fee bundle
/// that spends `payer.spends`, and returns both with the credits that leave the credit pool.
///
/// `compute_credits_leaving` computes what leaves the credit pool — the fee, plus the price for a
/// purchase — from the token bundle's action count and the fee bundle's. The fee bundle has
/// `max(payer.spends.len(), 2)` actions, the count the fee is computed for; the remainder of
/// the payer's notes returns to `payer.change_address`. `token_signing_keys` sign the token
/// bundle's spends and `payer.ask` the fee bundle's.
fn build_with_fee_bundle(
    token_builder: Builder<DashMemo>,
    token_signing_keys: &[SpendAuthorizingKey],
    payer: ShieldedFeePayer<'_>,
    compute_credits_leaving: impl FnOnce(usize, usize) -> Result<Quote, ProtocolError>,
) -> Result<(UnprovenBundle, UnprovenBundle, Quote), ProtocolError> {
    let token_unproven = UnprovenBundle::build(token_builder, token_signing_keys)?;

    let fee_actions = payer.spends.len().max(2);
    let quote = compute_credits_leaving(token_unproven.action_count(), fee_actions)?;
    let credits_leaving = quote.gross;
    let total_spent = total_value(&payer.spends)?;
    if credits_leaving > total_spent {
        return Err(ProtocolError::ShieldedBuildError(format!(
            "credits leaving the pool {} exceed the total spendable value {}",
            credits_leaving, total_spent
        )));
    }
    let fee_value_balance = i64::try_from(credits_leaving).map_err(|_| {
        ProtocolError::ShieldedBuildError(format!(
            "credits leaving the pool {} exceed the maximum value balance",
            credits_leaving
        ))
    })?;
    let fee_builder = spend_builder(
        payer.spends,
        payer.change_address,
        total_spent - credits_leaving,
        [0u8; 36],
        payer.fvk,
        payer.anchor,
    )?;
    let fee_unproven = UnprovenBundle::build(fee_builder, std::slice::from_ref(payer.ask))?;
    if fee_unproven.value_balance() != fee_value_balance {
        return Err(ProtocolError::ShieldedBuildError(format!(
            "fee bundle value balance {} does not equal the credits leaving the pool {}",
            fee_unproven.value_balance(),
            credits_leaving
        )));
    }
    if fee_unproven.action_count() != fee_actions {
        return Err(ProtocolError::ShieldedBuildError(format!(
            "fee bundle has {} actions, the fee was computed for {}",
            fee_unproven.action_count(),
            fee_actions
        )));
    }
    Ok((token_unproven, fee_unproven, quote))
}

/// Proves and signs the token bundle `token_builder` builds and a credit pool fee bundle that
/// spends `payer.spends`, so that each binds the other: the token bundle's sighash data is its
/// kind's layout `token_extra_sighash_data` with the fee binding of `platform_version` applied
/// (the fee bundle's commitment), and the fee bundle's is the fee layout over the token bundle's
/// signed actions. Returns both bundles and the credits that leave the credit pool.
///
/// The fee bundle therefore exists, unproven, before the token bundle is signed, and is proven
/// and signed after it. Its commitment covers its effecting data only, which proving and signing
/// leave as they are; the signed fee bundle is checked against it all the same.
///
/// The bundles and the credits leaving are those of [`build_with_fee_bundle`].
#[allow(clippy::too_many_arguments)]
fn prove_and_sign_with_fee_bundle<P: OrchardProver>(
    state_transition_type: u8,
    token_id: &Identifier,
    token_builder: Builder<DashMemo>,
    token_signing_keys: &[SpendAuthorizingKey],
    token_extra_sighash_data: Vec<u8>,
    payer: ShieldedFeePayer<'_>,
    compute_credits_leaving: impl FnOnce(usize, usize) -> Result<Quote, ProtocolError>,
    prover: &P,
    platform_version: &PlatformVersion,
) -> Result<(SerializedBundle, SerializedBundle, Quote), ProtocolError> {
    let (token_unproven, fee_unproven, quote) = build_with_fee_bundle(
        token_builder,
        token_signing_keys,
        payer,
        compute_credits_leaving,
    )?;
    let fee_bundle_commitment = fee_unproven.commitment();

    let token_extra_sighash_data = token_pool_paid_fee_binding_extra_sighash_data(
        token_extra_sighash_data,
        &fee_bundle_commitment,
        platform_version,
    )?;
    let token_commitment = token_unproven.commitment();
    let token_bundle = token_unproven.prove(prover)?(compute_platform_sighash(
        &token_commitment,
        &token_extra_sighash_data,
    ))?;
    let token_sb = serialize_authorized_bundle(&token_bundle);

    let fee_extra_sighash_data = token_pool_fee_bundle_extra_sighash_data(
        state_transition_type,
        &token_id.to_buffer(),
        &token_sb.actions,
        platform_version,
    )?;
    let fee_bundle = fee_unproven.prove(prover)?(compute_platform_sighash(
        &fee_bundle_commitment,
        &fee_extra_sighash_data,
    ))?;
    if <[u8; 32]>::from(fee_bundle.commitment()) != fee_bundle_commitment {
        return Err(ProtocolError::ShieldedBuildError(
            "the fee bundle changed after the token bundle bound its commitment".to_string(),
        ));
    }
    Ok((token_sb, serialize_authorized_bundle(&fee_bundle), quote))
}

/// Builds a `TokenShieldedTransferWithShieldedFee`: pays `transfer_amount` of the token to
/// `recipient` inside the token's shielded pool (value balance zero) and the fee out of the
/// credit shielded pool. No identity is involved. Returns the transition and the fee paid.
///
/// Build for the network's current protocol version: from protocol version 15 the token bundle
/// binds the fee bundle's commitment, which earlier versions do not expect, and the reverse.
#[allow(clippy::too_many_arguments)]
pub fn build_token_shielded_transfer_with_shielded_fee_transition<P: OrchardProver>(
    token_id: Identifier,
    data_contract_id: Identifier,
    token_contract_position: TokenContractPosition,
    spender: TokenPoolSpender<'_>,
    recipient: &OrchardAddress,
    transfer_amount: TokenAmount,
    memo: [u8; 36],
    fee_payer: ShieldedFeePayer<'_>,
    prover: &P,
    platform_version: &PlatformVersion,
) -> Result<(StateTransition, Credits), ProtocolError> {
    let ask = spender.ask;
    let builder = token_transfer_builder(spender, recipient, transfer_amount, memo)?;
    let token_extra = token_shielded_transfer_with_shielded_fee_extra_sighash_data(
        &token_id.to_buffer(),
        platform_version,
    )?;
    let (token_sb, fee_sb, quote) = prove_and_sign_with_fee_bundle(
        TOKEN_SHIELDED_TRANSFER_WITH_SHIELDED_FEE_TYPE,
        &token_id,
        builder,
        std::slice::from_ref(ask),
        token_extra,
        fee_payer,
        |token_actions, fee_actions| {
            let flat = compute_token_shielded_transfer_with_shielded_fee_fee(
                token_actions,
                fee_actions,
                platform_version,
            )?;
            PoolSpend::TokenTransfer {
                actions: token_actions,
                position: token_contract_position,
            }
            .quote(
                fee_actions,
                flat,
                SpendAmount::Net(0),
                StateTransitionForm::Legacy,
                platform_version,
            )
        },
        prover,
        platform_version,
    )?;
    let transition = token_transfer_transition(
        data_contract_id,
        token_contract_position,
        token_id,
        token_sb,
        fee_sb,
        quote.gross,
        platform_version,
    )?;
    quote.verify_legacy(&transition)?;
    Ok((transition, quote.fee))
}

/// Builds the split form of a `TokenShieldedTransferWithShieldedFee`: the transaction and its
/// witness, with the token bundle signed over the split sighash of bundle index 0 and the fee
/// bundle over that of bundle index 1 ([`split_bundle_sighash`]). Both digests cover the signed
/// part, which holds both bundles' effecting data and both proof hashes, so the two bundles are
/// bound to each other through it. The parameters, the outputs and the fee are those of
/// [`build_token_shielded_transfer_with_shielded_fee_transition`]. Returns the pair and the fee
/// paid. The split form must be available at `platform_version`; that is checked before proving.
///
/// [`split_bundle_sighash`]: crate::shielded::split_bundle_sighash
#[allow(clippy::too_many_arguments)]
pub fn build_split_token_shielded_transfer_with_shielded_fee_transition<P: OrchardProver>(
    token_id: Identifier,
    data_contract_id: Identifier,
    token_contract_position: TokenContractPosition,
    spender: TokenPoolSpender<'_>,
    recipient: &OrchardAddress,
    transfer_amount: TokenAmount,
    memo: [u8; 36],
    fee_payer: ShieldedFeePayer<'_>,
    prover: &P,
    platform_version: &PlatformVersion,
) -> Result<(RawStateTransition, Credits), ProtocolError> {
    let ask = spender.ask;
    let builder = token_transfer_builder(spender, recipient, transfer_amount, memo)?;
    let (token_bundle, fee_bundle, quote) = build_with_fee_bundle(
        builder,
        std::slice::from_ref(ask),
        fee_payer,
        |token_actions, fee_actions| {
            let flat = compute_token_shielded_transfer_with_shielded_fee_fee(
                token_actions,
                fee_actions,
                platform_version,
            )?;
            PoolSpend::TokenTransfer {
                actions: token_actions,
                position: token_contract_position,
            }
            .quote(
                fee_actions,
                flat,
                SpendAmount::Net(0),
                StateTransitionForm::Split,
                platform_version,
            )
        },
    )?;
    let raw = prove_and_sign_split(
        vec![token_bundle, fee_bundle],
        prover,
        |bundles| {
            let (token_sb, fee_sb) = token_and_fee_bundles(bundles)?;
            token_transfer_transition(
                data_contract_id,
                token_contract_position,
                token_id,
                token_sb,
                fee_sb,
                quote.gross,
                platform_version,
            )
        },
        platform_version,
    )?;
    quote.verify_split(&raw, platform_version)?;
    Ok((raw, quote.fee))
}

/// The token bundle builder of a token shielded transfer: spends `spender.spends`, pays
/// `transfer_amount` to `recipient` and returns the change to `spender.change_address`.
fn token_transfer_builder(
    spender: TokenPoolSpender<'_>,
    recipient: &OrchardAddress,
    transfer_amount: TokenAmount,
    memo: [u8; 36],
) -> Result<Builder<DashMemo>, ProtocolError> {
    if transfer_amount == 0 {
        return Err(ProtocolError::ShieldedBuildError(
            "token shielded transfer amount must be greater than zero".to_string(),
        ));
    }
    let total_spent = total_value(&spender.spends)?;
    if transfer_amount > total_spent {
        return Err(ProtocolError::ShieldedBuildError(format!(
            "token shielded transfer amount {} exceeds total spendable value {}",
            transfer_amount, total_spent
        )));
    }
    let change_amount = total_spent - transfer_amount;
    let mut builder = Builder::<DashMemo>::new(BundleType::DEFAULT, spender.anchor);
    for spend in spender.spends {
        builder
            .add_spend(spender.fvk.clone(), spend.note, spend.merkle_path)
            .map_err(|e| {
                ProtocolError::ShieldedBuildError(format!("failed to add spend: {:?}", e))
            })?;
    }
    let sender_ovk = spender.fvk.to_ovk(Scope::External);
    builder
        .add_output(
            Some(sender_ovk.clone()),
            PaymentAddress::from(recipient),
            NoteValue::from_raw(transfer_amount),
            memo,
        )
        .map_err(|e| ProtocolError::ShieldedBuildError(format!("failed to add output: {:?}", e)))?;
    if change_amount > 0 {
        builder
            .add_output(
                Some(sender_ovk),
                PaymentAddress::from(spender.change_address),
                NoteValue::from_raw(change_amount),
                [0u8; 36],
            )
            .map_err(|e| {
                ProtocolError::ShieldedBuildError(format!("failed to add change output: {:?}", e))
            })?;
    }
    Ok(builder)
}

/// The token shielded transfer of the two serialized bundles, whose token bundle must move no
/// value out of the token pool.
pub(super) fn token_transfer_transition(
    data_contract_id: Identifier,
    token_contract_position: TokenContractPosition,
    token_id: Identifier,
    token_sb: SerializedBundle,
    fee_sb: SerializedBundle,
    fee: Credits,
    platform_version: &PlatformVersion,
) -> Result<StateTransition, ProtocolError> {
    if token_sb.value_balance != 0 {
        return Err(ProtocolError::ShieldedBuildError(format!(
            "token shielded transfer bundle value balance must be zero, got {}",
            token_sb.value_balance
        )));
    }
    TokenShieldedTransferWithShieldedFeeTransition::try_from_bundles(
        data_contract_id,
        token_contract_position,
        token_id,
        token_sb.actions,
        token_sb.anchor,
        token_sb.proof,
        token_sb.binding_signature,
        fee_sb.actions,
        fee_sb.anchor,
        fee_sb.proof,
        fee_sb.binding_signature,
        fee,
        platform_version,
    )
}

/// Builds a `TokenUnshieldWithShieldedFee`: `amount` of the token leaves the token's shielded
/// pool into `recipient_id`'s balance, the fee is paid out of the credit shielded pool. Returns
/// the transition and the fee paid.
///
/// Build for the network's current protocol version: from protocol version 15 the token bundle
/// binds the fee bundle's commitment, which earlier versions do not expect, and the reverse.
#[allow(clippy::too_many_arguments)]
pub fn build_token_unshield_with_shielded_fee_transition<P: OrchardProver>(
    token_id: Identifier,
    data_contract_id: Identifier,
    token_contract_position: TokenContractPosition,
    spender: TokenPoolSpender<'_>,
    recipient_id: Identifier,
    amount: TokenAmount,
    memo: [u8; 36],
    fee_payer: ShieldedFeePayer<'_>,
    prover: &P,
    platform_version: &PlatformVersion,
) -> Result<(StateTransition, Credits), ProtocolError> {
    let change_amount = token_unshield_change(&spender.spends, amount)?;
    let token_extra = token_unshield_with_shielded_fee_extra_sighash_data(
        &token_id.to_buffer(),
        &recipient_id.to_buffer(),
        amount,
        platform_version,
    )?;
    let builder = spend_builder(
        spender.spends,
        spender.change_address,
        change_amount,
        memo,
        spender.fvk,
        spender.anchor,
    )?;
    let (token_sb, fee_sb, quote) = prove_and_sign_with_fee_bundle(
        TOKEN_UNSHIELD_WITH_SHIELDED_FEE_TYPE,
        &token_id,
        builder,
        std::slice::from_ref(spender.ask),
        token_extra,
        fee_payer,
        |token_actions, fee_actions| {
            let flat = compute_token_unshield_with_shielded_fee_fee(
                token_actions,
                fee_actions,
                platform_version,
            )?;
            PoolSpend::TokenUnshield {
                actions: token_actions,
                position: token_contract_position,
                amount,
            }
            .quote(
                fee_actions,
                flat,
                SpendAmount::Net(0),
                StateTransitionForm::Legacy,
                platform_version,
            )
        },
        prover,
        platform_version,
    )?;
    let transition = token_unshield_transition(
        data_contract_id,
        token_contract_position,
        token_id,
        recipient_id,
        amount,
        token_sb,
        fee_sb,
        quote.gross,
        platform_version,
    )?;
    quote.verify_legacy(&transition)?;
    Ok((transition, quote.fee))
}

/// Builds the split form of a `TokenUnshieldWithShieldedFee`: the transaction and its witness,
/// with the token bundle signed over the split sighash of bundle index 0 and the fee bundle over
/// that of bundle index 1 ([`split_bundle_sighash`]); the recipient and the amount are bound
/// through the signed part. The parameters, the outputs and the fee are those of
/// [`build_token_unshield_with_shielded_fee_transition`]. Returns the pair and the fee paid. The
/// split form must be available at `platform_version`; that is checked before proving.
///
/// [`split_bundle_sighash`]: crate::shielded::split_bundle_sighash
#[allow(clippy::too_many_arguments)]
pub fn build_split_token_unshield_with_shielded_fee_transition<P: OrchardProver>(
    token_id: Identifier,
    data_contract_id: Identifier,
    token_contract_position: TokenContractPosition,
    spender: TokenPoolSpender<'_>,
    recipient_id: Identifier,
    amount: TokenAmount,
    memo: [u8; 36],
    fee_payer: ShieldedFeePayer<'_>,
    prover: &P,
    platform_version: &PlatformVersion,
) -> Result<(RawStateTransition, Credits), ProtocolError> {
    let change_amount = token_unshield_change(&spender.spends, amount)?;
    let builder = spend_builder(
        spender.spends,
        spender.change_address,
        change_amount,
        memo,
        spender.fvk,
        spender.anchor,
    )?;
    let (token_bundle, fee_bundle, quote) = build_with_fee_bundle(
        builder,
        std::slice::from_ref(spender.ask),
        fee_payer,
        |token_actions, fee_actions| {
            let flat = compute_token_unshield_with_shielded_fee_fee(
                token_actions,
                fee_actions,
                platform_version,
            )?;
            PoolSpend::TokenUnshield {
                actions: token_actions,
                position: token_contract_position,
                amount,
            }
            .quote(
                fee_actions,
                flat,
                SpendAmount::Net(0),
                StateTransitionForm::Split,
                platform_version,
            )
        },
    )?;
    let raw = prove_and_sign_split(
        vec![token_bundle, fee_bundle],
        prover,
        |bundles| {
            let (token_sb, fee_sb) = token_and_fee_bundles(bundles)?;
            token_unshield_transition(
                data_contract_id,
                token_contract_position,
                token_id,
                recipient_id,
                amount,
                token_sb,
                fee_sb,
                quote.gross,
                platform_version,
            )
        },
        platform_version,
    )?;
    quote.verify_split(&raw, platform_version)?;
    Ok((raw, quote.fee))
}

/// Checks a token unshield of `amount` from `spends` and returns the change that stays in the
/// token pool.
fn token_unshield_change(
    spends: &[SpendableNote],
    amount: TokenAmount,
) -> Result<u64, ProtocolError> {
    if amount == 0 {
        return Err(ProtocolError::ShieldedBuildError(
            "token unshield amount must be greater than zero".to_string(),
        ));
    }
    if !TokenUnshieldWithShieldedFeeTransitionV0::is_valid_amount(amount) {
        return Err(ProtocolError::ShieldedBuildError(format!(
            "token unshield amount {amount} is above the most one transition moves"
        )));
    }
    let total_spent = total_value(spends)?;
    if amount > total_spent {
        return Err(ProtocolError::ShieldedBuildError(format!(
            "token unshield amount {} exceeds total spendable value {}",
            amount, total_spent
        )));
    }
    Ok(total_spent - amount)
}

/// The token unshield of the two serialized bundles, whose token bundle must move exactly
/// `amount` out of the token pool.
#[allow(clippy::too_many_arguments)]
pub(super) fn token_unshield_transition(
    data_contract_id: Identifier,
    token_contract_position: TokenContractPosition,
    token_id: Identifier,
    recipient_id: Identifier,
    amount: TokenAmount,
    token_sb: SerializedBundle,
    fee_sb: SerializedBundle,
    fee: Credits,
    platform_version: &PlatformVersion,
) -> Result<StateTransition, ProtocolError> {
    if token_sb.value_balance != amount as i64 {
        return Err(ProtocolError::ShieldedBuildError(format!(
            "token unshield bundle value balance {} does not equal the amount {}",
            token_sb.value_balance, amount
        )));
    }
    TokenUnshieldWithShieldedFeeTransition::try_from_bundles(
        data_contract_id,
        token_contract_position,
        token_id,
        recipient_id,
        amount,
        token_sb.actions,
        token_sb.anchor,
        token_sb.proof,
        token_sb.binding_signature,
        fee_sb.actions,
        fee_sb.anchor,
        fee_sb.proof,
        fee_sb.binding_signature,
        fee,
        platform_version,
    )
}

/// Builds a `TokenPurchaseFromShieldedPool`: `token_count` tokens are bought at
/// `total_agreed_price` credits (which must match the token's direct purchase price) paid out
/// of the credit shielded pool together with the fee, and minted into a note for `recipient`
/// in the token's shielded pool. Returns the transition and the fee paid.
///
/// Build for the network's current protocol version: from protocol version 15 the token bundle
/// binds the fee bundle's commitment, which earlier versions do not expect, and the reverse.
#[allow(clippy::too_many_arguments)]
pub fn build_token_purchase_from_shielded_pool_transition<P: OrchardProver>(
    token_id: Identifier,
    data_contract_id: Identifier,
    token_contract_position: TokenContractPosition,
    recipient: &OrchardAddress,
    recipient_fvk: &FullViewingKey,
    token_count: TokenAmount,
    total_agreed_price: Credits,
    memo: [u8; 36],
    fee_payer: ShieldedFeePayer<'_>,
    prover: &P,
    platform_version: &PlatformVersion,
) -> Result<(StateTransition, Credits), ProtocolError> {
    check_purchase_count(token_count)?;
    // Orchard pads an outputs-only bundle with dummy spends, which it signs with throwaway keys,
    // and signs its value balance with the binding signature; both sign this sighash, which binds
    // the token id, the count, the price and, where the protocol version binds it, the fee
    // bundle's commitment.
    let token_extra = token_purchase_from_shielded_pool_extra_sighash_data(
        &token_id.to_buffer(),
        token_count,
        total_agreed_price,
        platform_version,
    )?;
    let builder = purchase_token_builder(recipient, recipient_fvk, token_count, memo)?;
    let (token_sb, fee_sb, quote) = prove_and_sign_with_fee_bundle(
        TOKEN_PURCHASE_FROM_SHIELDED_POOL_TYPE,
        &token_id,
        builder,
        &[],
        token_extra,
        fee_payer,
        |token_actions, fee_actions| {
            let flat = compute_token_purchase_from_shielded_pool_fee(
                token_actions,
                fee_actions,
                platform_version,
            )?;
            PoolSpend::Purchase {
                actions: token_actions,
                position: token_contract_position,
                count: token_count,
                price: total_agreed_price,
            }
            .quote(
                fee_actions,
                flat,
                SpendAmount::Net(total_agreed_price),
                StateTransitionForm::Legacy,
                platform_version,
            )
        },
        prover,
        platform_version,
    )?;
    let transition = purchase_transition(
        data_contract_id,
        token_contract_position,
        token_id,
        token_count,
        total_agreed_price,
        token_sb,
        fee_sb,
        quote.gross,
        platform_version,
    )?;
    quote.verify_legacy(&transition)?;
    Ok((transition, quote.fee))
}

/// Builds the split form of a `TokenPurchaseFromShieldedPool`: the transaction and its
/// witness, with the token bundle signed over the split sighash of bundle index 0 and the fee
/// bundle over that of bundle index 1 ([`split_bundle_sighash`]); the token id, the count and
/// the price are bound through the signed part. The parameters, the outputs and the fee are
/// those of [`build_token_purchase_from_shielded_pool_transition`]. Returns the pair and the fee
/// paid. The split form must be available at `platform_version`; that is checked before
/// proving.
///
/// [`split_bundle_sighash`]: crate::shielded::split_bundle_sighash
#[allow(clippy::too_many_arguments)]
pub fn build_split_token_purchase_from_shielded_pool_transition<P: OrchardProver>(
    token_id: Identifier,
    data_contract_id: Identifier,
    token_contract_position: TokenContractPosition,
    recipient: &OrchardAddress,
    recipient_fvk: &FullViewingKey,
    token_count: TokenAmount,
    total_agreed_price: Credits,
    memo: [u8; 36],
    fee_payer: ShieldedFeePayer<'_>,
    prover: &P,
    platform_version: &PlatformVersion,
) -> Result<(RawStateTransition, Credits), ProtocolError> {
    check_purchase_count(token_count)?;
    let builder = purchase_token_builder(recipient, recipient_fvk, token_count, memo)?;
    let (token_bundle, fee_bundle, quote) =
        build_with_fee_bundle(builder, &[], fee_payer, |token_actions, fee_actions| {
            let flat = compute_token_purchase_from_shielded_pool_fee(
                token_actions,
                fee_actions,
                platform_version,
            )?;
            PoolSpend::Purchase {
                actions: token_actions,
                position: token_contract_position,
                count: token_count,
                price: total_agreed_price,
            }
            .quote(
                fee_actions,
                flat,
                SpendAmount::Net(total_agreed_price),
                StateTransitionForm::Split,
                platform_version,
            )
        })?;

    let raw = prove_and_sign_split(
        vec![token_bundle, fee_bundle],
        prover,
        |bundles| {
            let (token_sb, fee_sb) = token_and_fee_bundles(bundles)?;
            purchase_transition(
                data_contract_id,
                token_contract_position,
                token_id,
                token_count,
                total_agreed_price,
                token_sb,
                fee_sb,
                quote.gross,
                platform_version,
            )
        },
        platform_version,
    )?;
    quote.verify_split(&raw, platform_version)?;
    Ok((raw, quote.fee))
}

fn check_purchase_count(token_count: TokenAmount) -> Result<(), ProtocolError> {
    if token_count == 0 {
        return Err(ProtocolError::ShieldedBuildError(
            "token purchase count must be greater than zero".to_string(),
        ));
    }
    if token_count > i64::MAX as u64 {
        return Err(ProtocolError::ShieldedBuildError(format!(
            "token purchase count {} exceeds maximum allowed value {}",
            token_count,
            i64::MAX as u64
        )));
    }
    Ok(())
}

/// The outputs-only token bundle builder of a purchase: one note of `token_count` for
/// `recipient`.
fn purchase_token_builder(
    recipient: &OrchardAddress,
    recipient_fvk: &FullViewingKey,
    token_count: TokenAmount,
    memo: [u8; 36],
) -> Result<Builder<DashMemo>, ProtocolError> {
    let mut builder = Builder::<DashMemo>::new(
        BundleType::Transactional {
            flags: Flags::SPENDS_DISABLED,
            bundle_required: false,
        },
        Anchor::empty_tree(),
    );
    builder
        .add_output(
            Some(recipient_fvk.to_ovk(Scope::External)),
            PaymentAddress::from(recipient),
            NoteValue::from_raw(token_count),
            memo,
        )
        .map_err(|e| ProtocolError::ShieldedBuildError(format!("failed to add output: {:?}", e)))?;
    Ok(builder)
}

/// Assemble a purchase whose credit bundle pays both the agreed price and the fee.
#[allow(clippy::too_many_arguments)]
pub(super) fn purchase_transition(
    data_contract_id: Identifier,
    token_contract_position: TokenContractPosition,
    token_id: Identifier,
    token_count: TokenAmount,
    total_agreed_price: Credits,
    token_sb: SerializedBundle,
    fee_sb: SerializedBundle,
    credits_leaving: Credits,
    platform_version: &PlatformVersion,
) -> Result<StateTransition, ProtocolError> {
    if token_sb.value_balance != -(token_count as i64) {
        return Err(ProtocolError::ShieldedBuildError(format!(
            "token purchase bundle value balance {} does not equal minus the token count {}",
            token_sb.value_balance, token_count
        )));
    }
    TokenPurchaseFromShieldedPoolTransition::try_from_bundles(
        data_contract_id,
        token_contract_position,
        token_id,
        token_count,
        total_agreed_price,
        token_sb.actions,
        token_sb.anchor,
        token_sb.proof,
        token_sb.binding_signature,
        fee_sb.actions,
        fee_sb.anchor,
        fee_sb.proof,
        fee_sb.binding_signature,
        credits_leaving,
        platform_version,
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::shielded::builder::test_helpers::{
        test_orchard_address, test_spendable_note, TestProver,
    };
    use grovedb_commitment_tree::SpendingKey;

    fn keys() -> (FullViewingKey, SpendAuthorizingKey) {
        let sk = SpendingKey::from_bytes([42u8; 32]).expect("valid spending key bytes");
        (FullViewingKey::from(&sk), SpendAuthorizingKey::from(&sk))
    }

    #[test]
    fn rejects_a_transfer_above_the_spendable_token_value() {
        let (fvk, ask) = keys();
        let address = test_orchard_address();
        let err = build_token_shielded_transfer_with_shielded_fee_transition(
            Identifier::from([1u8; 32]),
            Identifier::from([2u8; 32]),
            0,
            TokenPoolSpender {
                spends: vec![test_spendable_note(100)],
                change_address: &address,
                fvk: &fvk,
                ask: &ask,
                anchor: Anchor::empty_tree(),
            },
            &address,
            1_000,
            [0u8; 36],
            ShieldedFeePayer {
                spends: vec![test_spendable_note(1_000_000_000)],
                change_address: &address,
                fvk: &fvk,
                ask: &ask,
                anchor: Anchor::empty_tree(),
            },
            &TestProver,
            PlatformVersion::latest(),
        )
        .expect_err("overspend must be rejected")
        .to_string();
        assert!(
            err.contains("exceeds total spendable value"),
            "unexpected error: {err}"
        );
    }

    #[test]
    fn rejects_a_zero_unshield_amount() {
        let (fvk, ask) = keys();
        let address = test_orchard_address();
        let err = build_token_unshield_with_shielded_fee_transition(
            Identifier::from([1u8; 32]),
            Identifier::from([2u8; 32]),
            0,
            TokenPoolSpender {
                spends: vec![test_spendable_note(100)],
                change_address: &address,
                fvk: &fvk,
                ask: &ask,
                anchor: Anchor::empty_tree(),
            },
            Identifier::from([3u8; 32]),
            0,
            [0u8; 36],
            ShieldedFeePayer {
                spends: vec![test_spendable_note(1_000_000_000)],
                change_address: &address,
                fvk: &fvk,
                ask: &ask,
                anchor: Anchor::empty_tree(),
            },
            &TestProver,
            PlatformVersion::latest(),
        )
        .expect_err("zero amount must be rejected")
        .to_string();
        assert!(err.contains("greater than zero"), "unexpected error: {err}");
    }

    #[test]
    fn rejects_an_unshield_amount_above_the_transition_limit_before_proving() {
        use crate::data_contract::associated_token::token_perpetual_distribution::distribution_function::MAX_DISTRIBUTION_PARAM;

        let (fvk, ask) = keys();
        let address = test_orchard_address();
        let err = build_token_unshield_with_shielded_fee_transition(
            Identifier::from([1u8; 32]),
            Identifier::from([2u8; 32]),
            0,
            TokenPoolSpender {
                spends: vec![test_spendable_note(100)],
                change_address: &address,
                fvk: &fvk,
                ask: &ask,
                anchor: Anchor::empty_tree(),
            },
            Identifier::from([3u8; 32]),
            MAX_DISTRIBUTION_PARAM + 1,
            [0u8; 36],
            ShieldedFeePayer {
                spends: vec![test_spendable_note(1_000_000_000)],
                change_address: &address,
                fvk: &fvk,
                ask: &ask,
                anchor: Anchor::empty_tree(),
            },
            &TestProver,
            PlatformVersion::latest(),
        )
        .expect_err("an amount above the limit must be rejected before proving")
        .to_string();
        assert!(
            err.contains("above the most one transition moves"),
            "unexpected error: {err}"
        );
    }

    #[test]
    fn rejects_a_purchase_count_outside_the_value_balance_range() {
        let (fvk, ask) = keys();
        let address = test_orchard_address();
        let err = build_token_purchase_from_shielded_pool_transition(
            Identifier::from([1u8; 32]),
            Identifier::from([2u8; 32]),
            0,
            &address,
            &fvk,
            1u64 << 63,
            1_000,
            [0u8; 36],
            ShieldedFeePayer {
                spends: vec![test_spendable_note(1_000_000_000)],
                change_address: &address,
                fvk: &fvk,
                ask: &ask,
                anchor: Anchor::empty_tree(),
            },
            &TestProver,
            PlatformVersion::latest(),
        )
        .expect_err("a count that cannot be negated as i64 must be rejected before proving")
        .to_string();
        assert!(
            err.contains("exceeds maximum allowed value"),
            "unexpected error: {err}"
        );
    }

    #[test]
    fn rejects_a_purchase_the_fee_notes_cannot_pay() {
        let (fvk, ask) = keys();
        let address = test_orchard_address();
        let err = build_token_purchase_from_shielded_pool_transition(
            Identifier::from([1u8; 32]),
            Identifier::from([2u8; 32]),
            0,
            &address,
            &fvk,
            5,
            1_000,
            [0u8; 36],
            ShieldedFeePayer {
                spends: vec![test_spendable_note(10)],
                change_address: &address,
                fvk: &fvk,
                ask: &ask,
                anchor: Anchor::empty_tree(),
            },
            &TestProver,
            PlatformVersion::latest(),
        )
        .expect_err("the fee notes cannot cover price plus fee")
        .to_string();
        assert!(
            err.contains("exceed the total spendable value"),
            "unexpected error: {err}"
        );
    }
}
