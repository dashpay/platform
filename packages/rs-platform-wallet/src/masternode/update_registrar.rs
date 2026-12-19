//! ProUpRegTx (provider update registrar) orchestration.

use dashcore::blockdata::script::ScriptBuf;
use dashcore::blockdata::transaction::special_transaction::provider_update_registrar::ProviderUpdateRegistrarPayload;
use dashcore::blockdata::transaction::special_transaction::{
    SpecialTransactionBasePayloadEncodable, TransactionPayload,
};
use dashcore::bls_sig_utils::{BLSPublicKey, BlsScheme};
use dashcore::crypto::ecdsa::{EcdsaRecSignature, EcdsaSecretKey};
use dashcore::hashes::hash160;
use dashcore::{Network, PubkeyHash, Transaction, Txid};
use key_wallet::wallet::managed_wallet_info::transaction_builder::{
    BuilderError, TransactionBuilder, TransactionSigner,
};
use zeroize::Zeroizing;

use super::list::{operator_key_holder, MasternodeListSummary};
use super::locator::{ecdsa_key_id, p2pkh_script_hash};
use dashcore::blockdata::transaction::special_transaction::provider_registration::ProviderRegistrationPayload;

use super::update_service::{
    broadcast_special_transaction_guarded, display_hex, fetch_registration_transaction,
    fetch_transaction_checked, payout_script_for_address, registration_payload,
};
use crate::broadcaster::TransactionBroadcaster;
use crate::error::PlatformWalletError;
use crate::spv::SpvRuntime;
use crate::wallet::core::core_transaction_builder;
use crate::wallet::core::{CoreWallet, SignedCoreTransaction, SEND_FUNDING_SOURCES};
use crate::wallet::platform_wallet::PlatformWallet;
use crate::wallet::provider_key_at_index::ProviderKeyKind;

/// What a registrar update lets the caller change. `None` keeps the entry's current value (the
/// payload always carries a full field set, so "keep" means "copy from the live list entry").
#[derive(Debug, Clone)]
pub struct MasternodeUpdateRegistrarParams {
    /// ProRegTx hash of the masternode to update, in WIRE order.
    pub pro_tx_hash: [u8; 32],
    /// Wallet `ProviderOperatorKeys` index for the NEW operator key, or
    /// `None` to keep the current operator key.
    pub new_operator_key_index: Option<u32>,
    /// Wallet `ProviderVotingKeys` index for the NEW voting key, or `None`
    /// to keep the current voting key.
    pub new_voting_key_index: Option<u32>,
    /// Owner payout address. Always required: the payload REPLACES the payout script on-chain, so
    /// the caller must confirm it explicitly — an empty script is refused outright.
    pub payout_address: String,
}

/// The owner's secp256k1 secret plus whether its public key is the
/// compressed form — the compact-signature header byte encodes it, and a
/// wrong flag makes recovery resolve to a different key id.
pub struct OwnerSecret {
    pub secret: Zeroizing<[u8; 32]>,
    pub compressed: bool,
}

/// Build, owner-sign, fund, input-sign, and broadcast a ProUpRegTx — the
/// transaction Core produces for `protx update_registrar`.
pub async fn execute_masternode_update_registrar<S: TransactionSigner + ?Sized + Sync>(
    wallet: &PlatformWallet,
    spv: &SpvRuntime,
    params: MasternodeUpdateRegistrarParams,
    owner: OwnerSecret,
    signer: &S,
) -> Result<Txid, PlatformWalletError> {
    let signed = prepare_masternode_update_registrar(wallet, spv, params, owner, signer).await?;
    broadcast_special_transaction_guarded(wallet.core(), &signed).await
}

/// Everything [`execute_masternode_update_registrar`] does except the
/// broadcast, for hosts that show the transaction first.
pub async fn prepare_masternode_update_registrar<S: TransactionSigner + ?Sized + Sync>(
    wallet: &PlatformWallet,
    spv: &SpvRuntime,
    params: MasternodeUpdateRegistrarParams,
    owner: OwnerSecret,
    signer: &S,
) -> Result<SignedCoreTransaction, PlatformWalletError> {
    let summaries = spv
        .current_masternode_list_summaries()
        .await
        .ok_or(PlatformWalletError::MasternodeListUnavailable)?;

    let registration_tx = fetch_registration_transaction(wallet, &params.pro_tx_hash).await?;
    let registration = registration_payload(&registration_tx)?.clone();
    let collateral_script =
        resolve_collateral_script(wallet, &registration_tx, &registration).await?;

    let (placeholder, owner) = assemble_update_registrar_placeholder_from_async(
        wallet.clone(),
        summaries,
        registration,
        collateral_script,
        params,
        owner,
    )
    .await?;

    build_sign_update_registrar(wallet.core(), placeholder, owner, signer).await
}

/// The assembly step as the async orchestrator must run it: on the blocking pool. The assembly
/// derives wallet keys, and [`PlatformWallet::derive_provider_key_at_index`] takes the
/// wallet-manager lock via tokio's `blocking_read`, which panics when called on an async worker
/// thread — exactly where the FFI's `block_on_worker` polls this future. The owner secret rides
/// through and comes back so the caller can keep signing with it.
async fn assemble_update_registrar_placeholder_from_async(
    wallet: PlatformWallet,
    summaries: Vec<MasternodeListSummary>,
    registration: ProviderRegistrationPayload,
    collateral_script: ScriptBuf,
    params: MasternodeUpdateRegistrarParams,
    owner: OwnerSecret,
) -> Result<(ProviderUpdateRegistrarPayload, OwnerSecret), PlatformWalletError> {
    tokio::task::spawn_blocking(move || {
        let placeholder = assemble_update_registrar_placeholder(
            &wallet,
            &summaries,
            &registration,
            &collateral_script,
            &params,
            &owner,
        )?;
        Ok((placeholder, owner))
    })
    .await
    .map_err(|join_error| {
        PlatformWalletError::KeyDerivation(format!(
            "the registrar assembly task did not complete: {join_error}"
        ))
    })?
}

pub(crate) fn assemble_update_registrar_placeholder(
    wallet: &PlatformWallet,
    summaries: &[MasternodeListSummary],
    registration: &ProviderRegistrationPayload,
    collateral_script: &ScriptBuf,
    params: &MasternodeUpdateRegistrarParams,
    owner: &OwnerSecret,
) -> Result<ProviderUpdateRegistrarPayload, PlatformWalletError> {
    if params.new_operator_key_index.is_none() && params.new_voting_key_index.is_none() {
        return Err(PlatformWalletError::InvalidParameter(
            "nothing to rotate: neither a new operator key nor a new voting key was chosen"
                .to_string(),
        ));
    }

    let entry = summaries
        .iter()
        .find(|entry| entry.pro_tx_hash == params.pro_tx_hash)
        .ok_or_else(|| {
            PlatformWalletError::InvalidParameter(format!(
                "masternode {} is not in the masternode list",
                display_hex(&params.pro_tx_hash)
            ))
        })?;

    // A version-3 entry is refused whatever the update changes. The
    // payload built below is version 2, and Core applies one to a
    // version-3 state as `LegacyPayoutAsList(scriptPayout)`: the entry's
    // DIP-0026 payout list becomes a single payout. The list entry carries
    // no payouts, so the existing shares cannot be restated here. Rotating
    // the operator key also erases the service values, and stage two
    // re-asserts a single address per service, which cannot restore the
    // endpoint map. Fail closed.
    if entry.has_extended_net_info {
        return Err(PlatformWalletError::InvalidParameter(
            "this masternode is registered at version 3 (extended network info); the update \
             this wallet builds would replace its payout list with a single payout, and an \
             operator rotation would discard its endpoint map, so its keys cannot be rotated \
             from this wallet yet"
                .to_string(),
        ));
    }

    verify_owner_secret(&registration.owner_key_hash, owner)?;

    let script_payout = resolve_owner_payout_script(&params.payout_address, wallet.network())?;

    let operator_public_key = match params.new_operator_key_index {
        Some(index) => {
            let tracked = wallet.provider_operator_tracked_window()?;
            if index >= tracked {
                return Err(PlatformWalletError::InvalidParameter(format!(
                    "operator key index {index} is outside the wallet's tracked provider \
                     pool (indices 0..{tracked}): the key would derive, but the wallet \
                     could never recognize it as its own afterwards — pick a lower index"
                )));
            }
            let derived = wallet.derive_provider_key_at_index(
                ProviderKeyKind::Operator,
                index,
                None,
                false,
            )?;
            let (bytes, legacy) = derived.operator_key_forms().ok_or_else(|| {
                PlatformWalletError::KeyDerivation(
                    "derived operator public key is not 48 bytes".to_string(),
                )
            })?;
            ensure_operator_key_unused(summaries, &params.pro_tx_hash, &bytes, legacy.as_ref())?;
            bytes
        }
        None => {
            let kept = normalize_operator_key_to_basic(
                &entry.operator_public_key,
                entry.operator_key_is_legacy,
            )?;
            if entry.operator_key_is_legacy {
                ensure_kept_legacy_operator_key_unused(
                    summaries,
                    &params.pro_tx_hash,
                    &kept,
                    &entry.operator_public_key,
                )?;
            }
            kept
        }
    };
    let voting_key_hash = match params.new_voting_key_index {
        Some(index) => {
            let tracked = wallet.provider_voting_tracked_window()?;
            if index >= tracked {
                return Err(PlatformWalletError::InvalidParameter(format!(
                    "voting key index {index} is outside the wallet's registered \
                     provider-voting pool (indices 0..{tracked}): the wallet could never \
                     recognize the rotated key as its own afterwards — pick a lower index"
                )));
            }
            let derived =
                wallet.derive_provider_key_at_index(ProviderKeyKind::Voting, index, None, false)?;
            hash160::Hash::hash(&derived.public_key_bytes).to_byte_array()
        }
        None => entry.voting_key_id,
    };

    ensure_payout_not_reusing_keys(
        &script_payout,
        &registration.owner_key_hash,
        &voting_key_hash,
    )?;
    ensure_collateral_not_reused(
        collateral_script,
        &registration.owner_key_hash,
        &voting_key_hash,
        &script_payout,
        entry.has_extended_net_info,
    )?;

    Ok(ProviderUpdateRegistrarPayload::new(
        Txid::from_byte_array(params.pro_tx_hash),
        0, // provider_mode — 0 is the only defined mode
        BLSPublicKey::from(operator_public_key),
        PubkeyHash::from_byte_array(voting_key_hash),
        script_payout,
        dashcore::hash_types::InputsHash::all_zeros(),
        Vec::new(),
    ))
}

async fn resolve_collateral_script(
    wallet: &PlatformWallet,
    registration_tx: &dashcore::Transaction,
    registration: &ProviderRegistrationPayload,
) -> Result<ScriptBuf, PlatformWalletError> {
    let outpoint = registration.collateral_outpoint;
    if outpoint.txid == Txid::all_zeros() {
        collateral_output_script(registration_tx, outpoint.vout)
    } else {
        let external = fetch_transaction_checked(
            wallet,
            &outpoint.txid.to_byte_array(),
            "collateral transaction",
        )
        .await?;
        collateral_output_script(&external, outpoint.vout)
    }
}

pub(crate) fn collateral_output_script(
    transaction: &dashcore::Transaction,
    vout: u32,
) -> Result<ScriptBuf, PlatformWalletError> {
    transaction
        .output
        .get(vout as usize)
        .map(|output| output.script_pubkey.clone())
        .ok_or_else(|| {
            PlatformWalletError::InvalidIdentityData(format!(
                "the collateral outpoint index {vout} is out of range for its transaction"
            ))
        })
}

pub(crate) fn ensure_collateral_not_reused(
    collateral_script: &ScriptBuf,
    owner_key_hash: &PubkeyHash,
    final_voting_key_hash: &[u8; 20],
    script_payout: &ScriptBuf,
    entry_is_v3: bool,
) -> Result<(), PlatformWalletError> {
    let collateral_key = p2pkh_script_hash(collateral_script.as_bytes()).or_else(|| {
        collateral_script
            .p2pk_public_key()
            .map(|public_key| public_key.pubkey_hash().to_byte_array())
    });
    if let Some(collateral_key) = collateral_key {
        if collateral_key == owner_key_hash.to_byte_array() {
            return Err(PlatformWalletError::InvalidParameter(
                "the masternode's immutable owner key is its collateral address — consensus \
                 rejects reusing the collateral key (`bad-protx-collateral-reuse`), so this \
                 masternode cannot be updated with a ProUpRegTx"
                    .to_string(),
            ));
        }
        if collateral_key == *final_voting_key_hash {
            return Err(PlatformWalletError::InvalidParameter(
                "the chosen voting key is the masternode's collateral address — consensus \
                 rejects reusing the collateral key (`bad-protx-collateral-reuse`); pick a \
                 different voting key"
                    .to_string(),
            ));
        }
    }
    if entry_is_v3 && script_payout == collateral_script {
        return Err(PlatformWalletError::InvalidParameter(
            "the payout address is the masternode's collateral address — consensus rejects \
             paying the payout to the collateral (`bad-protx-payee-reuse`); pick a different \
             payout address"
                .to_string(),
        ));
    }
    Ok(())
}

pub(crate) fn verify_owner_secret(
    expected_owner_key_hash: &PubkeyHash,
    owner: &OwnerSecret,
) -> Result<(), PlatformWalletError> {
    let key_id = ecdsa_key_id(&owner.secret, owner.compressed).ok_or_else(invalid_owner_secret)?;
    if key_id != expected_owner_key_hash.to_byte_array() {
        return Err(PlatformWalletError::InvalidParameter(
            "the owner key does not match this masternode's registered owner key".to_string(),
        ));
    }
    Ok(())
}

/// The owner's secret as a key, refusing bytes that are not a secp256k1
/// scalar. The key erases itself when dropped; the `Zeroizing` on
/// [`OwnerSecret::secret`] covers only the caller's bytes.
fn owner_secret_key(owner: &OwnerSecret) -> Result<EcdsaSecretKey, PlatformWalletError> {
    EcdsaSecretKey::from_bytes(&owner.secret).map_err(|_| invalid_owner_secret())
}

fn invalid_owner_secret() -> PlatformWalletError {
    PlatformWalletError::InvalidParameter(
        "the owner key is not a valid secp256k1 private key".to_string(),
    )
}

/// The payout rule for a registrar update: the payload replaces the owner payout script on-chain,
/// so the address is always required and confirmed by the caller — never defaulted, never empty.
pub(crate) fn resolve_owner_payout_script(
    payout_address: &str,
    network: Network,
) -> Result<ScriptBuf, PlatformWalletError> {
    let trimmed = payout_address.trim();
    if trimmed.is_empty() {
        return Err(PlatformWalletError::InvalidParameter(
            "the payout address is required: the update replaces the payout script on-chain, \
             and an empty script would clear it"
                .to_string(),
        ));
    }
    payout_script_for_address(trimmed, network, "payout address")
}

pub(crate) fn ensure_operator_key_unused(
    summaries: &[MasternodeListSummary],
    target: &[u8; 32],
    candidate: &[u8; 48],
    candidate_legacy: Option<&[u8; 48]>,
) -> Result<(), PlatformWalletError> {
    if let Some(entry) = other_operator_key_holder(summaries, target, candidate, candidate_legacy) {
        return Err(PlatformWalletError::InvalidParameter(format!(
            "the chosen operator key is already used by masternode {} — operator keys must \
             be unique; pick an unused key",
            display_hex(&entry.pro_tx_hash)
        )));
    }
    Ok(())
}

pub(crate) fn ensure_kept_legacy_operator_key_unused(
    summaries: &[MasternodeListSummary],
    target: &[u8; 32],
    kept_basic: &[u8; 48],
    kept_legacy: &[u8; 48],
) -> Result<(), PlatformWalletError> {
    if let Some(entry) = other_operator_key_holder(summaries, target, kept_basic, Some(kept_legacy))
    {
        return Err(PlatformWalletError::InvalidParameter(format!(
            "the masternode's current operator key is also registered to masternode {}; this \
             update moves the key to the basic BLS scheme, where it must be unique — rotate \
             to a fresh operator key instead of keeping it",
            display_hex(&entry.pro_tx_hash)
        )));
    }
    Ok(())
}

fn other_operator_key_holder<'a>(
    summaries: &'a [MasternodeListSummary],
    target: &[u8; 32],
    key: &[u8; 48],
    key_legacy: Option<&[u8; 48]>,
) -> Option<&'a MasternodeListSummary> {
    operator_key_holder(
        summaries
            .iter()
            .filter(|entry| entry.pro_tx_hash != *target),
        key,
        key_legacy,
    )
}

pub(crate) fn ensure_payout_not_reusing_keys(
    script_payout: &ScriptBuf,
    owner_key_hash: &PubkeyHash,
    final_voting_key_hash: &[u8; 20],
) -> Result<(), PlatformWalletError> {
    let Some(payee) = p2pkh_script_hash(script_payout.as_bytes()) else {
        return Ok(());
    };
    if payee == owner_key_hash.to_byte_array() {
        return Err(PlatformWalletError::InvalidParameter(
            "the payout address is the masternode's owner address — consensus rejects paying \
             the payout to the owner key; pick a different payout address"
                .to_string(),
        ));
    }
    if payee == *final_voting_key_hash {
        return Err(PlatformWalletError::InvalidParameter(
            "the payout address is the masternode's voting address — consensus rejects paying \
             the payout to the voting key; pick a different payout address"
                .to_string(),
        ));
    }
    Ok(())
}

pub(crate) fn normalize_operator_key_to_basic(
    bytes: &[u8; 48],
    is_legacy: bool,
) -> Result<[u8; 48], PlatformWalletError> {
    let scheme = if is_legacy {
        BlsScheme::Legacy
    } else {
        BlsScheme::Modern
    };
    BLSPublicKey::from(*bytes)
        .as_scheme(scheme)
        .reencode(BlsScheme::Modern)
        .map(|key| *key.as_ref())
        .map_err(|_| {
            PlatformWalletError::InvalidParameter(
                "the masternode's current operator key could not be parsed in the entry's BLS \
                 serialization"
                    .to_string(),
            )
        })
}

pub(crate) fn owner_compact_signature(
    payload: &ProviderUpdateRegistrarPayload,
    owner: &OwnerSecret,
) -> Result<Vec<u8>, PlatformWalletError> {
    let digest = payload.base_payload_hash().to_byte_array();
    let signature = owner_secret_key(owner)?.sign_recoverable(&digest);
    let signature = if owner.compressed {
        signature
    } else {
        signature
            .signature()
            .and_then(|plain| EcdsaRecSignature::from_parts(plain, signature.recovery_id()?, false))
            .map_err(|e| {
                PlatformWalletError::TransactionBuild(format!(
                    "the owner signature could not be written for an uncompressed key: {e}"
                ))
            })?
    };
    let bytes: &[u8] = signature.as_ref();
    Ok(bytes.to_vec())
}

pub(crate) fn update_registrar_builder(
    placeholder: ProviderUpdateRegistrarPayload,
    owner: OwnerSecret,
) -> Result<TransactionBuilder, PlatformWalletError> {
    Ok(core_transaction_builder()
        .add_op_return(&[])
        .map_err(|e| PlatformWalletError::TransactionBuild(e.to_string()))?
        .set_special_payload(TransactionPayload::ProviderUpdateRegistrarPayloadType(
            placeholder,
        ))
        .set_payload_finalizer(move |unsigned| finalize_update_registrar_payload(unsigned, &owner)))
}

pub(crate) fn finalize_update_registrar_payload(
    unsigned: &Transaction,
    owner: &OwnerSecret,
) -> Result<TransactionPayload, BuilderError> {
    if unsigned.output.is_empty() {
        return Err(BuilderError::InvalidData(
            "the assembled ProUpRegTx has no outputs, which the network refuses".into(),
        ));
    }
    let Some(TransactionPayload::ProviderUpdateRegistrarPayloadType(placeholder)) =
        &unsigned.special_transaction_payload
    else {
        return Err(BuilderError::InvalidData(
            "the ProUpRegTx placeholder payload is missing from the assembled transaction".into(),
        ));
    };
    let mut finalized = placeholder.clone();
    finalized.inputs_hash = unsigned.hash_inputs();
    finalized.payload_sig = owner_compact_signature(&finalized, owner)
        .map_err(|e| BuilderError::SigningFailed(e.to_string()))?;
    Ok(TransactionPayload::ProviderUpdateRegistrarPayloadType(
        finalized,
    ))
}

pub(crate) async fn build_sign_update_registrar<B, S>(
    core: &CoreWallet<B>,
    placeholder: ProviderUpdateRegistrarPayload,
    owner: OwnerSecret,
    signer: &S,
) -> Result<SignedCoreTransaction, PlatformWalletError>
where
    B: TransactionBroadcaster + ?Sized,
    S: TransactionSigner + ?Sized + Sync,
{
    let builder = update_registrar_builder(placeholder, owner)?;
    core.finalize_transaction(builder, &SEND_FUNDING_SOURCES, 0, signer)
        .await
}

#[cfg(test)]
mod tests;

#[cfg(test)]
mod review_tests;
