//! ProUpRegTx (provider update registrar) orchestration.
//!
//! Rotates a masternode's operator and/or voting key to fresh wallet keys,
//! authorized by the immutable owner key. The payload commits to the
//! funding inputs (`inputs_hash`) and carries a 65-byte compact recoverable
//! ECDSA signature by the owner key over `base_payload_hash()` — Core's
//! `CHashSigner` convention, pinned by the real testnet vector in
//! dashcore's `provider_update_registrar` tests — so the build order is the
//! same as the update-service path: select and reserve inputs → write
//! `inputs_hash` → compact-sign the payload → ECDSA-sign the inputs →
//! broadcast, riding key-wallet's payload-finalizer seam.
//!
//! Consensus consequence callers must plan for: when the operator key
//! changes, Core RESETS the entry's service fields and PoSe-bans the node
//! until the NEW operator broadcasts a ProUpServTx. Rotating the operator
//! key is therefore a two-stage flow; stage two is the explicit-values
//! update-service in this crate's sibling module. A voting-only (or
//! payout-only) update has no such reset.
//!
//! Version-3 (ExtAddr) entries are refused. The payload built here is
//! version 2, and Core applies one to a version-3 state by replacing its
//! DIP-0026 payout list with a single payout to `script_payout`; the
//! masternode list carries no payouts, so the existing shares cannot be
//! restated. An operator rotation could not restore the entry's endpoint
//! map either.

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

/// What a registrar update lets the caller change. `None` keeps the
/// entry's current value (the payload always carries a full field set, so
/// "keep" means "copy from the live list entry").
#[derive(Debug, Clone)]
pub struct MasternodeUpdateRegistrarParams {
    /// ProRegTx hash of the masternode to update, in WIRE order.
    pub pro_tx_hash: [u8; 32],
    /// Wallet `ProviderOperatorKeys` index for the NEW operator key, or
    /// `None` to keep the current operator key. Changing the operator key
    /// PoSe-bans the node with its service fields reset until a
    /// ProUpServTx from the new key reactivates it.
    pub new_operator_key_index: Option<u32>,
    /// Wallet `ProviderVotingKeys` index for the NEW voting key, or `None`
    /// to keep the current voting key.
    pub new_voting_key_index: Option<u32>,
    /// Owner payout address. Always required: the payload REPLACES the
    /// payout script on-chain, so the caller must confirm it explicitly —
    /// an empty script is refused outright.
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
/// broadcast, for hosts that show the transaction first. The returned
/// transaction holds its funding inputs reserved; broadcast it with
/// [`broadcast_special_transaction_guarded`] or abandon it with
/// `CoreWallet::abandon_transaction`.
pub async fn prepare_masternode_update_registrar<S: TransactionSigner + ?Sized + Sync>(
    wallet: &PlatformWallet,
    spv: &SpvRuntime,
    params: MasternodeUpdateRegistrarParams,
    owner: OwnerSecret,
    signer: &S,
) -> Result<SignedCoreTransaction, PlatformWalletError> {
    // The payload restates the operator key, the voting key and the payout
    // of the entry it reads here, so a list behind the chain could put a
    // since-replaced operator key back (Core then resets and bans the node)
    // or hide that the entry is version 3 by now. Only a list that follows
    // the chain is read.
    let summaries = spv
        .current_masternode_list_summaries()
        .await
        .ok_or(PlatformWalletError::MasternodeListUnavailable)?;

    // The owner key is immutable — set at registration, never rotatable —
    // so the ProRegTx's keyIDOwner is the authority the supplied secret is
    // verified against (the masternode list does not carry it). The full
    // transaction is fetched because an internal collateral is one of its
    // own outputs.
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

/// The assembly step as the async orchestrator must run it: on the
/// blocking pool. The assembly derives wallet keys, and
/// [`PlatformWallet::derive_provider_key_at_index`] takes the
/// wallet-manager lock via tokio's `blocking_read`, which panics when
/// called on an async worker thread — exactly where the FFI's
/// `block_on_worker` polls this future. The owner secret rides through and
/// comes back so the caller can keep signing with it.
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

/// Everything between the network reads and the funding build: resolve the
/// live entry, verify the owner secret, resolve every payload field, run
/// the consensus preflights, and assemble the placeholder payload. Split
/// out so the whole wiring is testable without SPV or DAPI — the public
/// orchestrator adds only the three fetches around it.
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

    // Resolve the payload's full field set: chosen fresh wallet keys where
    // the caller rotates, the live entry's values where it keeps.
    let operator_public_key = match params.new_operator_key_index {
        Some(index) => {
            // Candidate discovery derives up to 256 indices, but the
            // managed provider pool — and with it the ownership scan that
            // later attributes an observed operator key back to a wallet
            // index — only tracks up to its `highest_generated` watermark
            // (floored at the default window). A beyond-window key would
            // sign and broadcast fine and then never be recognized as the
            // wallet's own, defeating the point of rotating into a wallet
            // key. Refuse before any funding.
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
            // Voting ownership joins against the managed pool's ACTUAL
            // entries — key-wallet's voting matcher walks the pool's
            // address index, and hosts join persisted address rows; there
            // is no derive-and-compare scan like the operator side. An
            // unregistered index would sign and broadcast fine and then
            // always show as an external voting key. Refuse before
            // funding.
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

    // Consensus rejects a payout paid to the owner key or the payload's
    // (final) voting key (`bad-protx-payee-reuse`) — refuse before funding.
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

/// The collateral UTXO's scriptPubKey. A null collateral txid means the
/// collateral is internal — an output of the ProRegTx itself; otherwise it
/// is an output of a separately fetched transaction, txid-bound before
/// anything is read from it. The script at that outpoint is immutable
/// history, and the entry's presence in the live list proves the outpoint
/// is unspent.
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

/// Output `vout`'s scriptPubKey, refusing an out-of-range index.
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

/// Core resolves the masternode's collateral UTXO and rejects a ProUpRegTx
/// whose final voting key (or the immutable owner key) is the collateral's
/// key destination (`bad-protx-collateral-reuse`) — the rule keeping the
/// collateral key off an online voting server. `ExtractDestination` maps
/// both a P2PKH collateral and a valid P2PK one to a `PKHash` — the latter
/// by hashing the public key in its original (compressed or uncompressed)
/// script serialization — so both forms are extracted here. Candidate
/// discovery joins wallet keys against DML voting fields only, so a key
/// whose address once funded this node's collateral looks unused there;
/// this is the check that stops it before funding. From v3 (ExtAddr)
/// entries Core also rejects a payout script equal to the collateral script
/// (`bad-protx-payee-reuse`); this payload is version 2, so that arm
/// applies exactly when the ENTRY is v3 — Core gates on `max(entry version,
/// payload version)`, and an entry advertises extended net info exactly
/// when it is v3+.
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
        // The owner key is immutable, so its collision has no remedy the
        // caller can apply — unlike the voting key, which can be re-chosen.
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

/// Refuse an owner secret whose public key hash does not match the
/// ProRegTx's immutable `keyIDOwner`, before any signing or network work.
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

/// The payout rule for a registrar update: the payload replaces the owner
/// payout script on-chain, so the address is always required and confirmed
/// by the caller — never defaulted, never empty.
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

/// Refuse a candidate operator key already registered to any masternode
/// other than `target` — operator keys are consensus-unique across the
/// list, so such a duplicate would make the ProUpRegTx invalid. The target
/// itself is exempt: both of Core's `CheckProUpRegTx` duplicate-key checks
/// exclude the node being updated, so re-asserting its own current key
/// (say, on a retry) is valid. The list may hold either serialization of a
/// key, so both forms are checked.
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

/// Refuse keeping a legacy-serialized operator key that another masternode
/// holds under either serialization. A version-2 payload moves a version-1
/// entry to the basic scheme, and from V24 Core checks the re-encoded key
/// against every other masternode on that migration, not only on a key
/// change (`bad-protx-dup-key`). The check runs before V24 as well, so
/// such a pair is refused here slightly earlier than Core would.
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

/// The masternode other than `target` that holds an operator key, matched
/// under either serialization.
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

/// Consensus rejects a P2PKH payout paid to the owner key or the payload's
/// final voting key (`bad-protx-payee-reuse`). Both hashes are known before
/// funding — the immutable owner hash from the ProRegTx, the voting hash
/// from the payload being built — so a doomed transaction is refused here.
/// (P2SH payouts carry a script hash, not a key id, and cannot collide.)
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

/// A kept (not rotated) operator key re-enters a version-2 payload, which
/// Core deserializes under the BASIC scheme — but a version-1 (pre-v19)
/// list entry carries the key in the LEGACY serialization. The two
/// serializations of one point differ only in flag bits (legacy bytes can
/// even parse "successfully" under the basic scheme as a different
/// reading), so the entry's version — not the bytes — decides: a legacy
/// key is parsed under Legacy and reserialized to basic; a basic key is
/// validated and passed through.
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

/// Compact recoverable ECDSA over `base_payload_hash`, in Core's
/// `CHashSigner` form: `[27 + recovery_id + (compressed ? 4 : 0)] ‖ r ‖ s`
/// (65 bytes) — the hash is signed directly, with no message prefix. The
/// real testnet ProUpRegTx vector's signature starts `0x1f` = 31 =
/// 27 + 0 + 4, confirming the convention. rust-dashcore's
/// [`EcdsaRecSignature`] writes that header; signing gives the compressed
/// form, which is restated for an uncompressed owner key.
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

/// The funding builder for a ProUpRegTx: the placeholder payload, the
/// finalizer that commits it to the selected inputs and owner-signs it,
/// and one zero-value data output.
///
/// A ProUpRegTx moves no value, so without that output a selection whose
/// surplus is below the dust limit (all of it booked as fee, no change
/// output) leaves the transaction with no outputs, which consensus refuses
/// (`bad-txns-vout-empty`). Same reason and same output as the
/// update-service builder.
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

/// The payload finalizer: write `inputs_hash` over the selected inputs and
/// the owner's compact signature.
///
/// Refuses a transaction without outputs before signing anything.
/// key-wallet releases the build's reservation on any finalizer error, so
/// the refusal leaves the selected inputs spendable.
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

/// Fund and finalize the ProUpRegTx: input selection reserves the funding
/// inputs, the payload finalizer writes `inputs_hash` and the owner's
/// compact signature, and only then are the inputs ECDSA-signed, since
/// their sighashes cover the finished payload. Stops at the signed
/// transaction; the caller broadcasts or abandons it.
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
