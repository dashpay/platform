//! Shared special-transaction plumbing for masternode provider updates
//! (`ProUpServTx` and `ProUpRegTx`): payload finalization, funding/signing,
//! DAPI transaction verification, payout-script validation, and guarded broadcast.

use crate::broadcaster::TransactionBroadcaster;
use crate::error::PlatformWalletError;
use crate::wallet::core::{
    core_transaction_builder, CoreWallet, SignedCoreTransaction, SEND_FUNDING_SOURCES,
};
use crate::wallet::platform_wallet::PlatformWallet;
use dashcore::address::NetworkUnchecked;
use dashcore::blockdata::script::{Script, ScriptBuf};
use dashcore::blockdata::transaction::special_transaction::provider_registration::ProviderRegistrationPayload;
use dashcore::blockdata::transaction::special_transaction::TransactionPayload;
use dashcore::hash_types::InputsHash;
use dashcore::{Address as DashAddress, Network, Transaction, Txid};
use key_wallet::wallet::managed_wallet_info::transaction_builder::{
    BuilderError, TransactionSigner,
};

/// Trait abstracting a provider special-transaction payload that commits to
/// `inputs_hash` and carries a payload signature signed by a role key.
pub(crate) trait SpecialTxPayload: Sized + Clone + Send + 'static {
    /// Signing key material (zeroized on drop by the concrete type).
    type Secret: Send + Sync + 'static;

    /// Human-readable transaction name for error diagnostics (e.g. `"ProUpServTx"`).
    const TX_KIND: &'static str;
    fn into_transaction_payload(self) -> TransactionPayload;
    fn from_transaction_payload(payload: &TransactionPayload) -> Option<&Self>;
    fn set_inputs_hash(&mut self, inputs_hash: InputsHash);
    fn sign_payload(&mut self, secret: &Self::Secret) -> Result<(), BuilderError>;
}

/// Write `inputs_hash` over the selected inputs and sign the payload.
/// Refuses a transaction with no outputs before signing anything.
pub(crate) fn finalize_special_payload<P: SpecialTxPayload>(
    unsigned: &Transaction,
    secret: &P::Secret,
) -> Result<TransactionPayload, BuilderError> {
    if unsigned.output.is_empty() {
        return Err(BuilderError::InvalidData(format!(
            "the assembled {} has no outputs, which the network refuses",
            P::TX_KIND
        )));
    }
    let placeholder = unsigned
        .special_transaction_payload
        .as_ref()
        .and_then(P::from_transaction_payload)
        .ok_or_else(|| {
            BuilderError::InvalidData(format!(
                "the {} placeholder payload is missing from the assembled transaction",
                P::TX_KIND
            ))
        })?;
    let mut finalized = placeholder.clone();
    finalized.set_inputs_hash(unsigned.hash_inputs());
    finalized.sign_payload(secret)?;
    Ok(finalized.into_transaction_payload())
}

/// Select and reserve funding inputs, finalize and role-sign the special payload,
/// then ECDSA-sign the funding inputs. Caller must broadcast or abandon the result.
pub(crate) async fn build_and_sign_special_tx<P, B, S>(
    core: &CoreWallet<B>,
    placeholder: P,
    secret: P::Secret,
    signer: &S,
) -> Result<SignedCoreTransaction, PlatformWalletError>
where
    P: SpecialTxPayload,
    B: TransactionBroadcaster + ?Sized,
    S: TransactionSigner + ?Sized + Sync,
{
    let builder = core_transaction_builder()
        .add_op_return(&[])
        .map_err(|e| PlatformWalletError::TransactionBuild(e.to_string()))?
        .set_special_payload(placeholder.into_transaction_payload())
        .set_payload_finalizer(move |unsigned| finalize_special_payload::<P>(unsigned, &secret));
    core.finalize_transaction(builder, &SEND_FUNDING_SOURCES, 0, signer)
        .await
}

/// Broadcast a prepared masternode special transaction under the wallet generation's
/// lifecycle gate, abandoning it if the wallet was removed or re-created mid-flight.
pub async fn broadcast_special_transaction_guarded<B>(
    core: &CoreWallet<B>,
    signed: &SignedCoreTransaction,
) -> Result<Txid, PlatformWalletError>
where
    B: TransactionBroadcaster + ?Sized,
{
    let _lifecycle = core.generation_payment_guard().await;
    if !core.is_current_generation().await {
        core.abandon_transaction(signed).await;
        return Err(PlatformWalletError::WalletNotFound(
            "the wallet was removed (or re-created) while the transaction was being \
             prepared; it was NOT broadcast and its funding reservation was reconciled"
                .to_string(),
        ));
    }
    core.broadcast_finalized_transaction(signed).await
}

/// Wire-order transaction hash formatted in display (reversed) hex.
pub(crate) fn display_hex(pro_tx_hash: &[u8; 32]) -> String {
    Txid::from_byte_array(*pro_tx_hash).to_string()
}

/// Verify an unauthenticated DAPI `get_transaction` reply hashes to `txid_wire`.
pub(crate) fn require_requested_transaction(
    transaction: &Transaction,
    txid_wire: &[u8; 32],
    what: &str,
) -> Result<(), PlatformWalletError> {
    let expected = Txid::from_byte_array(*txid_wire);
    let actual = transaction.txid();
    if actual != expected {
        return Err(PlatformWalletError::InvalidIdentityData(format!(
            "DAPI returned transaction {actual} for requested {what} {expected}"
        )));
    }
    Ok(())
}

/// Fetch a Core transaction via DAPI and verify it hashes to `txid_wire`.
pub(crate) async fn fetch_transaction_checked(
    wallet: &PlatformWallet,
    txid_wire: &[u8; 32],
    what: &str,
) -> Result<Transaction, PlatformWalletError> {
    let display = display_hex(txid_wire);
    let fetched = wallet
        .sdk()
        .get_transaction(&display)
        .await?
        .ok_or_else(|| {
            PlatformWalletError::InvalidParameter(format!("{what} {display} was not found"))
        })?;
    let transaction = fetched.transaction;
    require_requested_transaction(&transaction, txid_wire, what)?;
    Ok(transaction)
}

/// Fetch a masternode's ProRegTx via DAPI, verified against `pro_tx_hash`.
pub(crate) async fn fetch_registration_tx_checked(
    wallet: &PlatformWallet,
    pro_tx_hash: &[u8; 32],
) -> Result<Transaction, PlatformWalletError> {
    fetch_transaction_checked(wallet, pro_tx_hash, "registration transaction").await
}

/// Extract the `ProviderRegistrationPayload` from a verified ProRegTx.
pub(crate) fn registration_payload(
    transaction: &Transaction,
) -> Result<&ProviderRegistrationPayload, PlatformWalletError> {
    match &transaction.special_transaction_payload {
        Some(TransactionPayload::ProviderRegistrationPayloadType(registration)) => Ok(registration),
        _ => Err(PlatformWalletError::InvalidParameter(format!(
            "transaction {} is not a provider registration transaction",
            transaction.txid()
        ))),
    }
}

/// Consensus accepts only P2PKH and P2SH payout scripts (`bad-protx-payee`).
pub(crate) fn require_standard_payout_script(script: &Script) -> Result<(), PlatformWalletError> {
    if script.is_p2pkh() || script.is_p2sh() {
        Ok(())
    } else {
        Err(PlatformWalletError::InvalidParameter(
            "the payout address must be a standard P2PKH or P2SH address — consensus rejects \
             every other payout script type"
                .to_string(),
        ))
    }
}

/// Parse `address`, verify it belongs to `network`, and ensure its script is P2PKH or P2SH.
pub(crate) fn resolve_payout_script(
    address: &str,
    network: Network,
    what: &str,
) -> Result<ScriptBuf, PlatformWalletError> {
    let address = address
        .parse::<DashAddress<NetworkUnchecked>>()
        .map_err(|e| {
            PlatformWalletError::InvalidParameter(format!(
                "{what} is not a valid Dash address: {e}"
            ))
        })?
        .require_network(network)
        .map_err(|e| {
            PlatformWalletError::InvalidParameter(format!("{what} is for another network: {e}"))
        })?;
    let script = address.script_pubkey();
    require_standard_payout_script(&script)?;
    Ok(script)
}
