//! ProUpRegTx (provider update registrar) orchestration: rotates a masternode's
//! operator and/or voting key to tracked wallet keys, authorized by the owner key.

use super::list::{operator_key_holder, MasternodeListSummary};
use super::locator::{ecdsa_key_id, p2pkh_script_hash};
use super::special_tx::{
    broadcast_special_transaction_guarded, build_and_sign_special_tx, display_hex,
    fetch_registration_tx_checked, fetch_transaction_checked, registration_payload,
    resolve_payout_script, SpecialTxPayload,
};
use crate::error::PlatformWalletError;
use crate::spv::SpvRuntime;
use crate::wallet::core::SignedCoreTransaction;
use crate::wallet::platform_wallet::PlatformWallet;
use crate::wallet::provider_key_at_index::ProviderKeyKind;
use dashcore::blockdata::script::ScriptBuf;
use dashcore::blockdata::transaction::special_transaction::provider_registration::ProviderRegistrationPayload;
use dashcore::blockdata::transaction::special_transaction::provider_update_registrar::ProviderUpdateRegistrarPayload;
use dashcore::blockdata::transaction::special_transaction::{
    SpecialTransactionBasePayloadEncodable, TransactionPayload,
};
use dashcore::bls_sig_utils::{BLSPublicKey, BlsScheme};
use dashcore::crypto::ecdsa::{EcdsaRecSignature, EcdsaSecretKey};
use dashcore::hash_types::InputsHash;
use dashcore::hashes::hash160;
use dashcore::{Network, PubkeyHash, Transaction, Txid};
use key_wallet::wallet::managed_wallet_info::transaction_builder::{
    BuilderError, TransactionSigner,
};
use zeroize::Zeroizing;

/// Parameters for a registrar update (`None` keeps the live entry's current key).
#[derive(Debug, Clone)]
pub struct MasternodeUpdateRegistrarParams {
    /// ProRegTx hash in wire order.
    pub pro_tx_hash: [u8; 32],
    pub new_operator_key_index: Option<u32>,
    pub new_voting_key_index: Option<u32>,
    /// Owner payout address (required; replaces on-chain payout script).
    pub payout_address: String,
}

/// Owner secp256k1 secret plus its compression flag (determines compact-sig header).
pub struct OwnerSecret {
    pub secret: Zeroizing<[u8; 32]>,
    pub compressed: bool,
}

impl SpecialTxPayload for ProviderUpdateRegistrarPayload {
    type Secret = OwnerSecret;
    const TX_KIND: &'static str = "ProUpRegTx";
    fn into_transaction_payload(self) -> TransactionPayload {
        TransactionPayload::ProviderUpdateRegistrarPayloadType(self)
    }
    fn from_transaction_payload(payload: &TransactionPayload) -> Option<&Self> {
        match payload {
            TransactionPayload::ProviderUpdateRegistrarPayloadType(p) => Some(p),
            _ => None,
        }
    }
    fn set_inputs_hash(&mut self, inputs_hash: InputsHash) {
        self.inputs_hash = inputs_hash;
    }
    fn sign_payload(&mut self, owner: &Self::Secret) -> Result<(), BuilderError> {
        self.payload_sig = owner_compact_signature(self, owner)
            .map_err(|e| BuilderError::SigningFailed(e.to_string()))?;
        Ok(())
    }
}

/// Build, owner-sign, fund, input-sign, and broadcast a ProUpRegTx.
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

/// Prepare (fund and sign without broadcasting) a ProUpRegTx.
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
    let reg_tx = fetch_registration_tx_checked(wallet, &params.pro_tx_hash).await?;
    let registration = registration_payload(&reg_tx)?.clone();
    let outpoint = registration.collateral_outpoint;
    let collateral_script = if outpoint.txid == Txid::all_zeros() {
        collateral_output_script(&reg_tx, outpoint.vout)?
    } else {
        let external = fetch_transaction_checked(
            wallet,
            &outpoint.txid.to_byte_array(),
            "collateral transaction",
        )
        .await?;
        collateral_output_script(&external, outpoint.vout)?
    };
    let (placeholder, owner) = assemble_update_registrar_placeholder_from_async(
        wallet.clone(),
        summaries,
        registration,
        collateral_script,
        params,
        owner,
    )
    .await?;
    build_and_sign_special_tx(wallet.core(), placeholder, owner, signer).await
}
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
fn invalid(msg: impl Into<String>) -> PlatformWalletError {
    PlatformWalletError::InvalidParameter(msg.into())
}
fn assemble_update_registrar_placeholder(
    wallet: &PlatformWallet,
    summaries: &[MasternodeListSummary],
    registration: &ProviderRegistrationPayload,
    collateral_script: &ScriptBuf,
    params: &MasternodeUpdateRegistrarParams,
    owner: &OwnerSecret,
) -> Result<ProviderUpdateRegistrarPayload, PlatformWalletError> {
    if params.new_operator_key_index.is_none() && params.new_voting_key_index.is_none() {
        return Err(invalid(
            "nothing to rotate: choose a new operator or voting key",
        ));
    }
    let entry = summaries
        .iter()
        .find(|e| e.pro_tx_hash == params.pro_tx_hash)
        .ok_or_else(|| {
            invalid(format!(
                "masternode {} is not in the masternode list",
                display_hex(&params.pro_tx_hash)
            ))
        })?;
    if entry.has_extended_net_info {
        return Err(invalid(
            "masternode uses v3 extended network info and payout list; key rotation is unsupported here",
        ));
    }
    verify_owner_secret(&registration.owner_key_hash, owner)?;
    let script_payout = resolve_owner_payout_script(&params.payout_address, wallet.network())?;
    let operator_public_key = match params.new_operator_key_index {
        Some(index) => {
            let tracked = wallet.provider_operator_tracked_window()?;
            if index >= tracked {
                return Err(invalid(format!(
                    "operator key index {index} is outside tracked provider pool (0..{tracked})"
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
                    "derived operator public key is not 48 bytes".into(),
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
                let others = summaries
                    .iter()
                    .filter(|e| e.pro_tx_hash != params.pro_tx_hash);
                if let Some(other) =
                    operator_key_holder(others, &kept, Some(&entry.operator_public_key))
                {
                    return Err(invalid(format!(
                        "current operator key is shared with masternode {}; rotate to a fresh key",
                        display_hex(&other.pro_tx_hash)
                    )));
                }
            }
            kept
        }
    };
    let voting_key_hash = match params.new_voting_key_index {
        Some(index) => {
            let tracked = wallet.provider_voting_tracked_window()?;
            if index >= tracked {
                return Err(invalid(format!(
                    "voting key index {index} is outside registered provider-voting pool (0..{tracked})"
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
        0,
        BLSPublicKey::from(operator_public_key),
        PubkeyHash::from_byte_array(voting_key_hash),
        script_payout,
        InputsHash::all_zeros(),
        Vec::new(),
    ))
}
fn collateral_output_script(tx: &Transaction, vout: u32) -> Result<ScriptBuf, PlatformWalletError> {
    tx.output
        .get(vout as usize)
        .map(|o| o.script_pubkey.clone())
        .ok_or_else(|| {
            PlatformWalletError::InvalidIdentityData(format!(
                "collateral outpoint index {vout} is out of range for its transaction"
            ))
        })
}
fn ensure_collateral_not_reused(
    collateral_script: &ScriptBuf,
    owner_key_hash: &PubkeyHash,
    final_voting_key_hash: &[u8; 20],
    script_payout: &ScriptBuf,
    entry_is_v3: bool,
) -> Result<(), PlatformWalletError> {
    let col_key = p2pkh_script_hash(collateral_script.as_bytes()).or_else(|| {
        collateral_script
            .p2pk_public_key()
            .map(|pk| pk.pubkey_hash().to_byte_array())
    });
    if let Some(key) = col_key {
        if key == owner_key_hash.to_byte_array() {
            return Err(invalid(
                "owner key reuses collateral (`bad-protx-collateral-reuse`); cannot be updated",
            ));
        }
        if key == *final_voting_key_hash {
            return Err(invalid("voting key reuses collateral (`bad-protx-collateral-reuse`); pick a different voting key"));
        }
    }
    if entry_is_v3 && script_payout == collateral_script {
        return Err(invalid(
            "payout reuses collateral (`bad-protx-payee-reuse`); pick a different payout address",
        ));
    }
    Ok(())
}
fn verify_owner_secret(
    expected: &PubkeyHash,
    owner: &OwnerSecret,
) -> Result<(), PlatformWalletError> {
    let key_id = ecdsa_key_id(&owner.secret, owner.compressed)
        .ok_or_else(|| invalid("the owner key is not a valid secp256k1 private key"))?;
    if key_id != expected.to_byte_array() {
        return Err(invalid(
            "the owner key does not match this masternode's registered owner key",
        ));
    }
    Ok(())
}
fn resolve_owner_payout_script(addr: &str, net: Network) -> Result<ScriptBuf, PlatformWalletError> {
    let trimmed = addr.trim();
    if trimmed.is_empty() {
        return Err(invalid("payout address is required"));
    }
    resolve_payout_script(trimmed, net, "payout address")
}
fn ensure_operator_key_unused(
    summaries: &[MasternodeListSummary],
    target: &[u8; 32],
    candidate: &[u8; 48],
    candidate_legacy: Option<&[u8; 48]>,
) -> Result<(), PlatformWalletError> {
    let others = summaries.iter().filter(|e| e.pro_tx_hash != *target);
    if let Some(entry) = operator_key_holder(others, candidate, candidate_legacy) {
        return Err(invalid(format!(
            "operator key is already used by masternode {}; pick an unused key",
            display_hex(&entry.pro_tx_hash)
        )));
    }
    Ok(())
}
fn ensure_payout_not_reusing_keys(
    script_payout: &ScriptBuf,
    owner_key_hash: &PubkeyHash,
    final_voting_key_hash: &[u8; 20],
) -> Result<(), PlatformWalletError> {
    let Some(payee) = p2pkh_script_hash(script_payout.as_bytes()) else {
        return Ok(());
    };
    if payee == owner_key_hash.to_byte_array() {
        return Err(invalid(
            "payout address reuses the owner key; pick a different payout address",
        ));
    }
    if payee == *final_voting_key_hash {
        return Err(invalid(
            "payout address reuses the voting key; pick a different payout address",
        ));
    }
    Ok(())
}
fn normalize_operator_key_to_basic(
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
        .map(|k| *k.as_ref())
        .map_err(|_| invalid("the masternode's current operator key could not be parsed in the entry's BLS serialization"))
}
fn owner_compact_signature(
    payload: &ProviderUpdateRegistrarPayload,
    owner: &OwnerSecret,
) -> Result<Vec<u8>, PlatformWalletError> {
    let digest = payload.base_payload_hash().to_byte_array();
    let secret = EcdsaSecretKey::from_bytes(&owner.secret)
        .map_err(|_| invalid("the owner key is not a valid secp256k1 private key"))?;
    let sig = secret.sign_recoverable(&digest);
    let sig = if owner.compressed {
        sig
    } else {
        sig.signature()
            .and_then(|p| EcdsaRecSignature::from_parts(p, sig.recovery_id()?, false))
            .map_err(|e| {
                PlatformWalletError::TransactionBuild(format!(
                    "the owner signature could not be written for an uncompressed key: {e}"
                ))
            })?
    };
    let bytes: &[u8] = sig.as_ref();
    Ok(bytes.to_vec())
}

#[cfg(test)]
mod tests {
    use super::super::list::test_support::masternode;
    use super::super::locator::bls_public_keys;
    use super::super::special_tx::require_standard_payout_script;
    use super::super::test_fixtures::{
        assert_err_contains as err_has, assert_special_tx_funding_guards, funded_core_wallet,
        registration_payload_fixture,
    };
    use super::*;
    use crate::test_support::sync_test_platform_wallet;
    use dashcore::Address as DashAddress;
    use secp256k1::ecdsa::{RecoverableSignature, RecoveryId};
    use secp256k1::{Message, PublicKey as SecpPublicKey, SecretKey};
    use std::str::FromStr;

    const OWNER_SECRET: [u8; 32] = [7u8; 32];
    fn owner(compressed: bool) -> OwnerSecret {
        OwnerSecret {
            secret: Zeroizing::new(OWNER_SECRET),
            compressed,
        }
    }
    fn owner_key_hash() -> PubkeyHash {
        let pk = SecretKey::from_secret_bytes(OWNER_SECRET)
            .unwrap()
            .public_key();
        PubkeyHash::from_byte_array(hash160::Hash::hash(&pk.serialize()).to_byte_array())
    }
    fn reg_ph() -> ProviderUpdateRegistrarPayload {
        ProviderUpdateRegistrarPayload::new(
            Txid::from_byte_array([0x22; 32]),
            0,
            BLSPublicKey::from([4u8; 48]),
            PubkeyHash::from_byte_array([3u8; 20]),
            ScriptBuf::new_p2pkh(&PubkeyHash::from_byte_array([5u8; 20])),
            InputsHash::all_zeros(),
            Vec::new(),
        )
    }
    fn hex_arr<const N: usize>(s: &str) -> [u8; N] {
        hex::decode(s).unwrap().try_into().unwrap()
    }
    fn assert_recovers_owner(
        p: &ProviderUpdateRegistrarPayload,
        expected: PubkeyHash,
        compressed: bool,
    ) {
        let sig = &p.payload_sig;
        let base = if compressed { 31 } else { 27 };
        assert!(sig.len() == 65 && (base..=base + 3).contains(&sig[0]));
        let recid = RecoveryId::try_from(i32::from(sig[0] - base)).unwrap();
        let digest = Message::from_digest(p.base_payload_hash().to_byte_array());
        let rec = RecoverableSignature::from_compact(&sig[1..], recid)
            .unwrap()
            .recover_ecdsa(digest)
            .unwrap();
        let hash = if compressed {
            hash160::Hash::hash(&rec.serialize()).to_byte_array()
        } else {
            hash160::Hash::hash(&rec.serialize_uncompressed()).to_byte_array()
        };
        assert_eq!(hash, expected.to_byte_array());
    }

    #[test]
    fn should_hash_and_sign_pro_up_reg_for_compressed_and_uncompressed_owner_keys() {
        let payload = ProviderUpdateRegistrarPayload {
            version: 1,
            pro_tx_hash: Txid::from_str(
                "3dbb7de94e219e8f7eaea4f3c01cf97d77372e10152734c1959f17302369aa49",
            )
            .unwrap(),
            provider_mode: 0,
            operator_public_key: BLSPublicKey::from(hex_arr::<48>(
                "139b654f0b1c031e1cf2b934c2d895178875cfe7c6a4f6758f02bc66eea7fc292d0040701acbe31f5e14a911cb061a2f",
            )),
            voting_key_hash: PubkeyHash::from_byte_array(hex_arr::<20>(
                "6cc4a7bb877a80c11ae06b988d98305773f93b98",
            )),
            script_payout: ScriptBuf::new_p2pkh(&PubkeyHash::from_byte_array(hex_arr::<20>(
                "56bcf3cac49235537d6ce0fb3214d8850a6db777",
            ))),
            inputs_hash: InputsHash::from_str(
                "cf2b940faa8c46c7981f5bd082e5409bf08cffe3bccfa04093eb152f7a857f2d",
            )
            .unwrap(),
            payload_sig: Vec::new(),
            payouts: None,
        };
        assert_eq!(
            format!("{:x}", payload.base_payload_hash()),
            "85deffc85d2304f0305356e1dc8d02eecdb3220576abb370bc67be446c854296"
        );
        let pk = SecretKey::from_secret_bytes(OWNER_SECRET)
            .unwrap()
            .public_key();
        let uncomp = PubkeyHash::from_byte_array(
            hash160::Hash::hash(&pk.serialize_uncompressed()).to_byte_array(),
        );
        let zero = OwnerSecret {
            secret: Zeroizing::new([0; 32]),
            compressed: true,
        };
        assert!(verify_owner_secret(&owner_key_hash(), &owner(true)).is_ok());
        assert!(verify_owner_secret(&uncomp, &owner(false)).is_ok());
        assert!(verify_owner_secret(&owner_key_hash(), &owner(false)).is_err());
        assert!(verify_owner_secret(&PubkeyHash::from_byte_array([9; 20]), &owner(true)).is_err());
        assert!(verify_owner_secret(&owner_key_hash(), &zero).is_err());
        let (mut ph_c, mut ph_u) = (reg_ph(), reg_ph());
        ph_c.payload_sig = owner_compact_signature(&ph_c, &owner(true)).unwrap();
        ph_u.payload_sig = owner_compact_signature(&ph_u, &owner(false)).unwrap();
        assert_recovers_owner(&ph_c, owner_key_hash(), true);
        assert_recovers_owner(&ph_u, uncomp, false);
        assert_eq!(ph_u.payload_sig[0] + 4, ph_c.payload_sig[0]);
        assert_eq!(ph_u.payload_sig[1..], ph_c.payload_sig[1..]);
    }

    #[test]
    fn should_enforce_payout_operator_collateral_and_normalization_preflights() {
        let (tn, mn) = (Network::Testnet, Network::Mainnet);
        let testnet = DashAddress::dummy(tn, 3);
        let p2sh_addr = DashAddress::p2sh(
            &ScriptBuf::new_p2pkh(&PubkeyHash::from_byte_array([9; 20])),
            tn,
        )
        .unwrap();
        assert_eq!(
            resolve_owner_payout_script(&testnet.to_string(), tn).unwrap(),
            testnet.script_pubkey()
        );
        assert!(resolve_owner_payout_script(&p2sh_addr.to_string(), tn).is_ok());
        assert!(resolve_owner_payout_script("", tn).is_err());
        assert!(resolve_owner_payout_script(&DashAddress::dummy(mn, 3).to_string(), tn).is_err());
        assert!(require_standard_payout_script(&ScriptBuf::from(
            [&[0x00, 0x14][..], &[7u8; 20]].concat()
        ))
        .is_err());
        let mut entry = masternode(0x11);
        entry.operator_public_key = [0xAA; 48];
        let list = [entry];
        for (target, cand, leg, ok) in [
            ([0x99; 32], [0xAA; 48], None, false),
            ([0x99; 32], [0xBB; 48], Some([0xAA; 48]), false),
            ([0x99; 32], [0xBB; 48], Some([0xCC; 48]), true),
            ([0x11; 32], [0xAA; 48], None, true),
        ] {
            assert_eq!(
                ensure_operator_key_unused(&list, &target, &cand, leg.as_ref()).is_ok(),
                ok
            );
        }
        let (basic, legacy) = bls_public_keys(&[7u8; 32]).unwrap();
        assert_eq!(
            normalize_operator_key_to_basic(&basic, false).unwrap(),
            basic
        );
        assert_eq!(
            normalize_operator_key_to_basic(&legacy, true).unwrap(),
            basic
        );
        assert!(normalize_operator_key_to_basic(&[0xFF; 48], false).is_err());
        assert!(normalize_operator_key_to_basic(&[0xFF; 48], true).is_err());
        let (own, vote) = (PubkeyHash::from_byte_array([0x11; 20]), [0x22u8; 20]);
        let p2pkh = |b: [u8; 20]| ScriptBuf::new_p2pkh(&PubkeyHash::from_byte_array(b));
        let payout = p2pkh([0x33; 20]);
        let p2sh = ScriptBuf::new_p2sh(&dashcore::ScriptHash::from_byte_array([0x11; 20]));
        for (s, ok) in [
            (p2pkh([0x11; 20]), false),
            (p2pkh(vote), false),
            (payout.clone(), true),
            (p2sh.clone(), true),
        ] {
            assert_eq!(ensure_payout_not_reusing_keys(&s, &own, &vote).is_ok(), ok);
        }
        let cc = |s: &ScriptBuf, o: &PubkeyHash, v: &[u8; 20], p: &ScriptBuf, v3| {
            ensure_collateral_not_reused(s, o, v, p, v3)
        };
        err_has(
            cc(&p2pkh([0x11; 20]), &own, &vote, &payout, false),
            "cannot be updated",
        );
        err_has(
            cc(&p2pkh(vote), &own, &vote, &payout, false),
            "pick a different voting key",
        );
        assert!(cc(&p2pkh([0x44; 20]), &own, &vote, &payout, true).is_ok());
        assert!(cc(&p2sh, &own, &vote, &p2sh, false).is_ok());
        assert!(cc(&p2sh, &own, &vote, &p2sh, true).is_err());
        let inner = SecpPublicKey::from_secret_key(&SecretKey::from_secret_bytes([7; 32]).unwrap());
        let (comp, uncomp) = (
            dashcore::PublicKey::new(inner),
            dashcore::PublicKey::new_uncompressed(inner),
        );
        let (sc, su) = (ScriptBuf::new_p2pk(&comp), ScriptBuf::new_p2pk(&uncomp));
        assert!(cc(
            &sc,
            &own,
            &comp.pubkey_hash().to_byte_array(),
            &payout,
            false
        )
        .is_err());
        assert!(cc(&su, &uncomp.pubkey_hash(), &vote, &payout, false).is_err());
        assert!(cc(&sc, &own, &vote, &payout, false).is_ok());
        let tx = Transaction {
            version: 3,
            lock_time: 0,
            input: vec![],
            output: vec![dashcore::TxOut {
                value: 1_000_000_000_000,
                script_pubkey: payout.clone(),
            }],
            special_transaction_payload: None,
        };
        assert_eq!(collateral_output_script(&tx, 0).unwrap(), payout);
        assert!(matches!(
            collateral_output_script(&tx, 1),
            Err(PlatformWalletError::InvalidIdentityData(_))
        ));
    }

    #[test]
    fn should_assemble_placeholder_and_enforce_v3_legacy_and_window_guards() {
        let wallet = sync_test_platform_wallet();
        let reg = registration_payload_fixture(owner_key_hash(), 0);
        let col = ScriptBuf::new_p2pkh(&PubkeyHash::from_byte_array([0xAB; 20]));
        let payout_addr = DashAddress::dummy(wallet.network(), 3);
        let der = |k| {
            wallet
                .derive_provider_key_at_index(k, 0, None, false)
                .unwrap()
                .public_key_bytes
        };
        let op0: [u8; 48] = der(ProviderKeyKind::Operator).try_into().unwrap();
        let vt0 = hash160::Hash::hash(&der(ProviderKeyKind::Voting)).to_byte_array();
        let params = MasternodeUpdateRegistrarParams {
            pro_tx_hash: [0x11; 32],
            new_operator_key_index: Some(0),
            new_voting_key_index: Some(0),
            payout_address: payout_addr.to_string(),
        };
        let run =
            |s: &[MasternodeListSummary], c: &ScriptBuf, p: &MasternodeUpdateRegistrarParams| {
                assemble_update_registrar_placeholder(&wallet, s, &reg, c, p, &owner(true))
            };
        let ph = run(&[masternode(0x11), masternode(0x22)], &col, &params).unwrap();
        assert_eq!(
            (ph.operator_public_key, ph.voting_key_hash, ph.script_payout),
            (
                BLSPublicKey::from(op0),
                PubkeyHash::from_byte_array(vt0),
                payout_addr.script_pubkey()
            )
        );
        let vote_col = ScriptBuf::new_p2pkh(&PubkeyHash::from_byte_array(vt0));
        assert!(run(&[masternode(0x11)], &vote_col, &params).is_err());
        let mut v3 = masternode(0x11);
        v3.has_extended_net_info = true;
        let voting_only = MasternodeUpdateRegistrarParams {
            new_operator_key_index: None,
            ..params.clone()
        };
        for p in [&voting_only, &params] {
            err_has(run(std::slice::from_ref(&v3), &col, p), "payout list");
        }
        let (basic, legacy) = bls_public_keys(&[7u8; 32]).unwrap();
        let mut leg_t = masternode(0x11);
        (leg_t.operator_public_key, leg_t.operator_key_is_legacy) = (legacy, true);
        let kept = run(&[leg_t.clone(), masternode(0x22)], &col, &voting_only).unwrap();
        assert_eq!(kept.operator_public_key, BLSPublicKey::from(basic));
        let mut dup = masternode(0x22);
        dup.operator_public_key = basic;
        err_has(
            run(&[leg_t, dup], &col, &voting_only),
            "current operator key",
        );
        let op_w = wallet.provider_operator_tracked_window().unwrap();
        let vt_w = wallet.provider_voting_tracked_window().unwrap();
        for (op, vt, needle) in [
            (Some(op_w), None, "tracked provider pool"),
            (Some(0), Some(vt_w), "registered provider-voting pool"),
        ] {
            let p = MasternodeUpdateRegistrarParams {
                new_operator_key_index: op,
                new_voting_key_index: vt,
                ..params.clone()
            };
            err_has(run(&[masternode(0x11)], &col, &p), needle);
        }
        let rt = tokio::runtime::Builder::new_multi_thread()
            .enable_all()
            .build()
            .unwrap();
        let (async_ph, _) = rt
            .block_on(async move {
                tokio::spawn(assemble_update_registrar_placeholder_from_async(
                    PlatformWallet::clone(&wallet),
                    vec![masternode(0x11)],
                    reg,
                    col,
                    params,
                    owner(true),
                ))
                .await
                .unwrap()
            })
            .unwrap();
        assert_eq!(async_ph.pro_tx_hash, Txid::from_byte_array([0x11; 32]));
    }

    #[tokio::test]
    async fn should_fund_sign_broadcast_and_protect_collateral_for_pro_up_reg_tx() {
        let (core, bcast, signer, _, _) = funded_core_wallet().await;
        let prep = build_and_sign_special_tx(&core, reg_ph(), owner(true), &signer)
            .await
            .unwrap();
        assert_eq!(bcast.call_count(), 0);
        let txid = core.broadcast_finalized_transaction(&prep).await.unwrap();
        let sent = bcast.transactions();
        assert_eq!((sent.len(), sent[0].txid(), sent[0].version), (1, txid, 3));
        assert!(sent[0].input.iter().all(|i| !i.script_sig.is_empty()));
        let Some(TransactionPayload::ProviderUpdateRegistrarPayloadType(p)) =
            &sent[0].special_transaction_payload
        else {
            panic!()
        };
        assert_eq!(p.inputs_hash, sent[0].hash_inputs());
        assert_eq!(p.version, ProviderUpdateRegistrarPayload::CURRENT_VERSION);
        assert_recovers_owner(p, owner_key_hash(), true);
        assert_special_tx_funding_guards(reg_ph, || owner(true), 41_000).await;
    }
}
