//! Shared test fixtures for `crate::masternode` unit tests.

use super::list::test_support::{evonode_entry, masternode_entry};
use super::locator::bls_public_keys;
use super::special_tx::{build_and_sign_special_tx, finalize_special_payload, SpecialTxPayload};
use crate::error::PlatformWalletError;
use crate::test_support::doubles::{mock_testnet_sdk, ScriptedBroadcaster};
use crate::test_support::{
    funded_wallet_manager, funded_wallet_manager_with_outputs,
    wallet_manager_with_registered_collateral, WalletSigner,
};
use crate::wallet::core::{core_transaction_builder, CoreWallet, SEND_FUNDING_SOURCES};
use crate::wallet::platform_wallet::{PlatformWalletInfo, WalletId};
use dashcore::blockdata::script::ScriptBuf;
use dashcore::blockdata::transaction::special_transaction::provider_registration::{
    ProviderMasternodeType, ProviderRegistrationPayload,
};
use dashcore::blockdata::transaction::special_transaction::TransactionPayload;
use dashcore::bls_sig_utils::BLSPublicKey;
use dashcore::hash_types::InputsHash;
use dashcore::sml::masternode_list_entry::{MasternodeListEntry, MasternodeNetInfo};
use dashcore::{OutPoint, PubkeyHash, Transaction, Txid};
use dpp::identity::identity_public_key::v0::IdentityPublicKeyV0;
use dpp::identity::v0::IdentityV0;
use dpp::identity::{Identity, IdentityPublicKey, KeyType, Purpose, SecurityLevel};
use dpp::platform_value::BinaryData;
use dpp::prelude::Identifier;
use key_wallet::account::StandardAccountType;
use key_wallet_manager::WalletManager;
use std::sync::Arc;
use tokio::sync::RwLock;

/// Rust-dashcore's testnet ProRegTx fixture (`1.2.5.6:19999`).
pub(super) const LEGACY_PROREG_HEX: &str = "0300010001ca9a43051750da7c5f858008f2ff7732d15691e48eb7f845c791e5dca78bab58010000006b483045022100fe8fec0b3880bcac29614348887769b0b589908e3f5ec55a6cf478a6652e736502202f30430806a6690524e4dd599ba498e5ff100dea6a872ebb89c2fd651caa71ed012103d85b25d6886f0b3b8ce1eef63b720b518fad0b8e103eba4e85b6980bfdda2dfdffffffff018e37807e090000001976a9144ee1d4e5d61ac40a13b357ac6e368997079678c888ac00000000fd1201010000000000ca9a43051750da7c5f858008f2ff7732d15691e48eb7f845c791e5dca78bab580000000000000000000000000000ffff010205064e1f3dd03f9ec192b5f275a433bfc90f468ee1a3eb4c157b10706659e25eb362b5d902d809f9160b1688e201ee6e94b40f9b5062d7074683ef05a2d5efb7793c47059c878dfad38a30fafe61575db40f05ab0a08d55119b0aad300001976a9144fbc8fb6e11e253d77e5a9c987418e89cf4a63d288ac3477990b757387cb0406168c2720acf55f83603736a314a37d01b135b873a27b411fb37e49c1ff2b8057713939a5513e6e711a71cff2e517e6224df724ed750aef1b7f9ad9ec612b4a7250232e1e400da718a9501e1d9a5565526e4b1ff68c028763";

/// Rust-dashcore's testnet ProUpServTx fixture (`52.36.64.148:19999`).
pub(super) const LEGACY_PROUPSERV_HEX: &str = "03000200018f3fe6683e36326669b6e34876fb2a2264e8327e822f6fec304b66f47d61b3e1010000006b48304502210082af6727408f0f2ec16c7da1c42ccf0a026abea6a3a422776272b03c8f4e262a022033b406e556f6de980b2d728e6812b3ae18ee1c863ae573ece1cbdf777ca3e56101210351036c1192eaf763cd8345b44137482ad24b12003f23e9022ce46752edf47e6effffffff0180220e43000000001976a914123cbc06289e768ca7d743c8174b1e6eeb610f1488ac00000000b501003a72099db84b1c1158568eec863bea1b64f90eccee3304209cebe1df5e7539fd00000000000000000000ffff342440944e1f00e6725f799ea20480f06fb105ebe27e7c4845ab84155e4c2adf2d6e5b73a998b1174f9621bbeda5009c5a6487bdf75edcf602b67fe0da15c275cc91777cb25f5fd4bb94e84fd42cb2bb547c83792e57c80d196acd47020e4054895a0640b7861b3729c41dd681d4996090d5750f65c4b649a5cd5b2bdf55c880459821e53d91c9";
pub(super) fn decode_tx_hex(raw: &str) -> Transaction {
    let bytes = hex::decode(raw).expect("valid fixture hex");
    dashcore::consensus::encode::deserialize(&bytes).expect("decode tx")
}
pub(super) fn assert_err_contains<T: std::fmt::Debug>(
    res: Result<T, PlatformWalletError>,
    needle: &str,
) {
    let msg = res.expect_err("expected error").to_string();
    assert!(msg.contains(needle), "expected {needle:?} in {msg:?}");
}

/// Funded BIP44 `CoreWallet` backed by a `ScriptedBroadcaster`.
pub(super) async fn funded_core_wallet() -> (
    CoreWallet<ScriptedBroadcaster>,
    Arc<ScriptedBroadcaster>,
    WalletSigner,
    Arc<RwLock<WalletManager<PlatformWalletInfo>>>,
    WalletId,
) {
    let (wm, wid, generation, signer) =
        funded_wallet_manager(StandardAccountType::BIP44Account).await;
    let broadcaster = Arc::new(ScriptedBroadcaster::accepting());
    let core = CoreWallet::new(
        Arc::new(mock_testnet_sdk()),
        wm.clone(),
        wid,
        broadcaster.clone(),
        generation,
    );
    (core, broadcaster, signer, wm, wid)
}

/// Funded BIP44 `CoreWallet` holding one UTXO per value in `outputs`.
pub(super) async fn core_with_outputs(
    outputs: &[u64],
) -> (
    CoreWallet<ScriptedBroadcaster>,
    Arc<ScriptedBroadcaster>,
    WalletSigner,
) {
    let (wm, wid, generation, signer) =
        funded_wallet_manager_with_outputs(StandardAccountType::BIP44Account, outputs).await;
    let broadcaster = Arc::new(ScriptedBroadcaster::accepting());
    let core = CoreWallet::new(
        Arc::new(mock_testnet_sdk()),
        wm,
        wid,
        broadcaster.clone(),
        generation,
    );
    (core, broadcaster, signer)
}

/// Funded `CoreWallet` holding a locked 1,000 DASH collateral plus one spare coin.
pub(super) async fn core_with_registered_collateral(
    spare_duffs: u64,
) -> (CoreWallet<ScriptedBroadcaster>, WalletSigner, OutPoint) {
    let (wm, wid, generation, signer, _collateral, spare) =
        wallet_manager_with_registered_collateral(StandardAccountType::BIP44Account, spare_duffs)
            .await;
    let core = CoreWallet::new(
        Arc::new(mock_testnet_sdk()),
        wm,
        wid,
        Arc::new(ScriptedBroadcaster::accepting()),
        generation,
    );
    (core, signer, spare)
}

/// Build a synthetic `MasternodeListEntry` whose operator key is derived from `operator_secret`.
pub(super) fn operator_list_entry(
    seed: u8,
    evo: bool,
    operator_secret: &[u8; 32],
) -> MasternodeListEntry {
    let (basic, _) = bls_public_keys(operator_secret).expect("valid test BLS scalar");
    let mut entry = if evo {
        evonode_entry(seed)
    } else {
        masternode_entry(seed)
    };
    entry.operator_public_key = BLSPublicKey::from(basic);
    entry
}

/// Build a minimal `ProviderRegistrationPayload` for tests.
pub(super) fn registration_payload_fixture(
    owner_key_hash: PubkeyHash,
    operator_reward: u16,
) -> ProviderRegistrationPayload {
    ProviderRegistrationPayload {
        version: ProviderRegistrationPayload::CURRENT_VERSION,
        masternode_type: ProviderMasternodeType::Regular,
        masternode_mode: 0,
        collateral_outpoint: OutPoint {
            txid: Txid::all_zeros(),
            vout: 0,
        },
        service_address: MasternodeNetInfo::Legacy(
            "10.0.0.17:9999".parse().expect("socket address"),
        ),
        owner_key_hash,
        operator_public_key: BLSPublicKey::from([0x11; 48]),
        voting_key_hash: PubkeyHash::from_byte_array([0x11; 20]),
        operator_reward,
        script_payout: ScriptBuf::new(),
        inputs_hash: InputsHash::all_zeros(),
        signature: vec![],
        platform_node_id: None,
        platform_p2p_port: None,
        platform_http_port: None,
        payouts: None,
        shared_collateral: None,
    }
}

/// Wrap [`registration_payload_fixture`] in a `Transaction`.
pub(super) fn registration_tx_fixture(operator_reward: u16) -> Transaction {
    Transaction {
        version: 3,
        lock_time: 0,
        input: vec![],
        output: vec![],
        special_transaction_payload: Some(TransactionPayload::ProviderRegistrationPayloadType(
            registration_payload_fixture(PubkeyHash::from_byte_array([1; 20]), operator_reward),
        )),
    }
}

/// Build an `Identity` with `ECDSA_HASH160` keys for locator / tracked tests.
pub(super) fn identity_with_keys(id: [u8; 32], keys: Vec<(Purpose, [u8; 20])>) -> Identity {
    let public_keys = keys
        .into_iter()
        .enumerate()
        .map(|(i, (purpose, data))| {
            let key: IdentityPublicKey = IdentityPublicKeyV0 {
                id: i as u32,
                purpose,
                security_level: SecurityLevel::CRITICAL,
                contract_bounds: None,
                key_type: KeyType::ECDSA_HASH160,
                read_only: true,
                data: BinaryData::new(data.to_vec()),
                disabled_at: None,
            }
            .into();
            (i as u32, key)
        })
        .collect();
    IdentityV0 {
        id: Identifier::from(id),
        public_keys,
        balance: 0,
        revision: 0,
    }
    .into()
}

/// Shared funding/reservation/collateral invariant suite for any [`SpecialTxPayload`].
pub(super) async fn assert_special_tx_funding_guards<P: SpecialTxPayload>(
    placeholder: impl Fn() -> P,
    secret: impl Fn() -> P::Secret,
    sub_dust: u64,
) {
    // Sub-dust single UTXO & small-next-to-large carry an OP_RETURN output; broadcaster stays idle.
    for outputs in [&[sub_dust][..], &[1_000_000_000, sub_dust][..]] {
        let (c, b, s) = core_with_outputs(outputs).await;
        let prep = build_and_sign_special_tx(&c, placeholder(), secret(), &s)
            .await
            .unwrap();
        let tx = prep.transaction();
        assert!(!tx.output.is_empty());
        if outputs.len() == 1 {
            assert_eq!(
                (tx.input.len(), tx.output.len(), tx.output[0].value),
                (1, 1, 0)
            );
            assert_eq!(prep.fee(), sub_dust);
            assert!(tx.output[0].script_pubkey.is_op_return());
        }
        assert_eq!(b.call_count(), 0);
    }

    // No-output transaction refused and its funding reservation released.
    let (c, b, s) = core_with_outputs(&[sub_dust]).await;
    let sec = secret();
    let bad = core_transaction_builder()
        .set_special_payload(placeholder().into_transaction_payload())
        .set_payload_finalizer(move |u| finalize_special_payload::<P>(u, &sec));
    let err = c
        .finalize_transaction(bad, &SEND_FUNDING_SOURCES, 0, &s)
        .await
        .unwrap_err();
    assert!(matches!(&err, PlatformWalletError::TransactionBuild(m) if m.contains("no outputs")));
    assert_eq!(b.call_count(), 0);
    assert!(build_and_sign_special_tx(&c, placeholder(), secret(), &s)
        .await
        .is_ok());

    // Fee funding never spends locked collateral.
    let (c, s, spare) = core_with_registered_collateral(5 * 100_000_000).await;
    let prep = build_and_sign_special_tx(&c, placeholder(), secret(), &s)
        .await
        .unwrap();
    let inputs: Vec<_> = prep
        .transaction()
        .input
        .iter()
        .map(|i| i.previous_output)
        .collect();
    assert_eq!(inputs, vec![spare]);
    c.abandon_transaction(&prep).await;
    let mut wm = c.wallet_manager.write().await;
    wm.get_wallet_info_mut(&c.wallet_id())
        .unwrap()
        .core_wallet
        .lock_outpoint(spare);
    drop(wm);
    let res = build_and_sign_special_tx(&c, placeholder(), secret(), &s).await;
    assert!(matches!(
        res,
        Err(PlatformWalletError::CorePooledInsufficientFunds { .. })
    ));
}
