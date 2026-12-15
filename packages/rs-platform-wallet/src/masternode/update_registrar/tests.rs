use super::super::list::test_support::masternode;
use super::*;
use crate::broadcaster::BroadcastError;
use crate::test_support::{
    funded_wallet_manager, funded_wallet_manager_with_outputs,
    wallet_manager_with_registered_collateral, WalletSigner,
};
use dashcore::hash_types::InputsHash;
use dashcore::sml::masternode_list_entry::MasternodeNetInfo;
use dashcore::Address as DashAddress;
use key_wallet::account::StandardAccountType;
use secp256k1::ecdsa::{RecoverableSignature, RecoveryId};
use secp256k1::{Message, SecretKey};
use std::str::FromStr;
use std::sync::{Arc, Mutex};

/// A fixed valid secp256k1 scalar so the test owner keypair is
/// deterministic.
const OWNER_SECRET: [u8; 32] = [7u8; 32];

fn owner() -> OwnerSecret {
    OwnerSecret {
        secret: Zeroizing::new(OWNER_SECRET),
        compressed: true,
    }
}

fn owner_key_hash() -> PubkeyHash {
    let secret = SecretKey::from_secret_bytes(OWNER_SECRET).expect("valid scalar");
    let public = secret.public_key();
    PubkeyHash::from_byte_array(hash160::Hash::hash(&public.serialize()).to_byte_array())
}

#[derive(Default)]
struct RecordingBroadcaster {
    sent: Mutex<Vec<Transaction>>,
}

#[async_trait::async_trait]
impl TransactionBroadcaster for RecordingBroadcaster {
    async fn broadcast(&self, transaction: &Transaction) -> Result<Txid, BroadcastError> {
        self.sent
            .lock()
            .expect("broadcaster lock")
            .push(transaction.clone());
        Ok(transaction.txid())
    }
}

/// The payload-hash convention, pinned against the real testnet
/// ProUpRegTx vector embedded in dashcore's own payload tests.
#[test]
fn base_payload_hash_matches_the_known_testnet_vector() {
    let operator = <[u8; 48]>::try_from(
        hex::decode(
            "139b654f0b1c031e1cf2b934c2d895178875cfe7c6a4f6758f02bc66eea7fc292d0040701acbe31f5e14a911cb061a2f",
        )
        .expect("hex")
        .as_slice(),
    )
    .expect("48 bytes");
    let voting = <[u8; 20]>::try_from(
        hex::decode("6cc4a7bb877a80c11ae06b988d98305773f93b98")
            .expect("hex")
            .as_slice(),
    )
    .expect("20 bytes");
    let payout_hash = <[u8; 20]>::try_from(
        hex::decode("56bcf3cac49235537d6ce0fb3214d8850a6db777")
            .expect("hex")
            .as_slice(),
    )
    .expect("20 bytes");

    let payload = ProviderUpdateRegistrarPayload {
        version: 1,
        pro_tx_hash: Txid::from_str(
            "3dbb7de94e219e8f7eaea4f3c01cf97d77372e10152734c1959f17302369aa49",
        )
        .expect("txid"),
        provider_mode: 0,
        operator_public_key: BLSPublicKey::from(operator),
        voting_key_hash: PubkeyHash::from_byte_array(voting),
        script_payout: ScriptBuf::new_p2pkh(&PubkeyHash::from_byte_array(payout_hash)),
        inputs_hash: InputsHash::from_str(
            "cf2b940faa8c46c7981f5bd082e5409bf08cffe3bccfa04093eb152f7a857f2d",
        )
        .expect("inputs hash"),
        payload_sig: Vec::new(),
        payouts: None,
    };
    assert_eq!(
        format!("{:x}", payload.base_payload_hash()),
        "85deffc85d2304f0305356e1dc8d02eecdb3220576abb370bc67be446c854296",
        "payload hash must match the vector dashcore pins"
    );
}

/// The owner signature is Core's CHashSigner form: 65 bytes, header
/// 27 + recovery_id (+4 compressed), recovering to the owner key.
#[test]
fn owner_signature_is_compact_recoverable_over_the_payload_hash() {
    let payload = unsigned_payload();
    let signature = owner_compact_signature(&payload, &owner()).expect("signs");
    assert_eq!(signature.len(), 65);
    assert!(
        (31..=34).contains(&signature[0]),
        "compressed-key header byte, got {}",
        signature[0]
    );

    // Recover and compare against the owner key id — the check Core's
    // CheckHashSig performs on validation.
    let recovery_id = RecoveryId::try_from(i32::from(signature[0] - 27 - 4)).expect("recovery id");
    let recoverable =
        RecoverableSignature::from_compact(&signature[1..], recovery_id).expect("compact body");
    let digest = Message::from_digest(payload.base_payload_hash().to_byte_array());
    let recovered = recoverable.recover_ecdsa(digest).expect("recovers");
    assert_eq!(
        hash160::Hash::hash(&recovered.serialize()).to_byte_array(),
        owner_key_hash().to_byte_array(),
        "the signature must recover to the owner key id"
    );
}

fn unsigned_payload() -> ProviderUpdateRegistrarPayload {
    ProviderUpdateRegistrarPayload {
        version: 2,
        pro_tx_hash: Txid::all_zeros(),
        provider_mode: 0,
        operator_public_key: BLSPublicKey::from([4u8; 48]),
        voting_key_hash: PubkeyHash::from_byte_array([3u8; 20]),
        script_payout: ScriptBuf::new_p2pkh(&PubkeyHash::from_byte_array([5u8; 20])),
        inputs_hash: InputsHash::all_zeros(),
        payload_sig: Vec::new(),
        payouts: None,
    }
}

/// An owner key registered uncompressed has its own key id, and Core
/// recovers that key only from a header without the compression bit
/// (27 + recovery id). The signature itself is the compressed one's.
#[test]
fn should_verify_and_sign_with_an_uncompressed_owner_key() {
    let public = SecretKey::from_secret_bytes(OWNER_SECRET)
        .expect("valid scalar")
        .public_key();
    let uncompressed_key_hash = PubkeyHash::from_byte_array(
        hash160::Hash::hash(&public.serialize_uncompressed()).to_byte_array(),
    );
    let uncompressed = OwnerSecret {
        secret: Zeroizing::new(OWNER_SECRET),
        compressed: false,
    };

    verify_owner_secret(&uncompressed_key_hash, &uncompressed)
        .expect("the uncompressed key id is accepted");
    verify_owner_secret(&owner_key_hash(), &uncompressed)
        .expect_err("the compressed key id is another key id");

    let payload = unsigned_payload();
    let signature = owner_compact_signature(&payload, &uncompressed).expect("signs");
    let compressed = owner_compact_signature(&payload, &owner()).expect("signs");
    assert_eq!(signature.len(), 65);
    assert!(
        (27..=30).contains(&signature[0]),
        "uncompressed-key header byte, got {}",
        signature[0]
    );
    assert_eq!(signature[0] + 4, compressed[0]);
    assert_eq!(signature[1..], compressed[1..]);

    let recovery_id = RecoveryId::try_from(i32::from(signature[0] - 27)).expect("recovery id");
    let recovered = RecoverableSignature::from_compact(&signature[1..], recovery_id)
        .expect("compact body")
        .recover_ecdsa(Message::from_digest(
            payload.base_payload_hash().to_byte_array(),
        ))
        .expect("recovers");
    assert_eq!(
        hash160::Hash::hash(&recovered.serialize_uncompressed()).to_byte_array(),
        uncompressed_key_hash.to_byte_array(),
        "the signature must recover to the uncompressed owner key id"
    );
}

#[test]
fn owner_secret_is_verified_against_the_registered_key_id() {
    verify_owner_secret(&owner_key_hash(), &owner()).expect("matching owner accepted");

    let err = verify_owner_secret(&PubkeyHash::from_byte_array([9u8; 20]), &owner())
        .expect_err("a different owner key id must be refused");
    assert!(matches!(err, PlatformWalletError::InvalidParameter(_)));

    let invalid = OwnerSecret {
        secret: Zeroizing::new([0u8; 32]),
        compressed: true,
    };
    let err = verify_owner_secret(&owner_key_hash(), &invalid)
        .expect_err("an invalid scalar must be refused");
    assert!(matches!(err, PlatformWalletError::InvalidParameter(_)));
}

#[test]
fn payout_address_is_required_and_network_checked() {
    let err = resolve_owner_payout_script("", Network::Testnet)
        .expect_err("an empty payout must be refused, never cleared");
    assert!(matches!(err, PlatformWalletError::InvalidParameter(_)));

    let testnet = DashAddress::dummy(Network::Testnet, 3);
    let script = resolve_owner_payout_script(&testnet.to_string(), Network::Testnet)
        .expect("valid address accepted");
    assert_eq!(script, testnet.script_pubkey());

    let mainnet = DashAddress::dummy(Network::Mainnet, 3).to_string();
    let err = resolve_owner_payout_script(&mainnet, Network::Testnet)
        .expect_err("network mismatch must be refused");
    assert!(matches!(err, PlatformWalletError::InvalidParameter(_)));
}

/// Operator keys are consensus-unique across the list — a candidate in
/// use by any OTHER masternode (under either serialization) must be
/// refused before signing, while the target's own current key passes:
/// Core's duplicate-key checks exclude the node being updated.
#[test]
fn used_operator_keys_are_refused() {
    let mut entry = masternode(0x11);
    entry.operator_public_key = [0xAA; 48];
    let summaries = vec![entry];
    let other_target = [0x99; 32];

    let err = ensure_operator_key_unused(&summaries, &other_target, &[0xAA; 48], None)
        .expect_err("modern-serialization clash refused");
    assert!(matches!(err, PlatformWalletError::InvalidParameter(_)));

    let err = ensure_operator_key_unused(&summaries, &other_target, &[0xBB; 48], Some(&[0xAA; 48]))
        .expect_err("legacy-serialization clash refused");
    assert!(matches!(err, PlatformWalletError::InvalidParameter(_)));

    ensure_operator_key_unused(&summaries, &other_target, &[0xBB; 48], Some(&[0xCC; 48]))
        .expect("an unused key passes");

    // The target re-asserting its own registered key is not a clash.
    ensure_operator_key_unused(&summaries, &[0x11; 32], &[0xAA; 48], None)
        .expect("the target's own current operator key passes");
}

/// The full prepare wiring below the network fetches — entry lookup,
/// owner verification, fresh-key derivation, uniqueness and reuse
/// preflights, payload assembly — driven through the same seam the
/// public orchestrator uses, then funded, signed and broadcast. The
/// public function adds only the SPV summaries read, the txid-bound
/// ProRegTx fetch and the collateral resolution around this.
/// A registration payload for masternode `0x11` with an internal
/// collateral and the test owner key — the ProRegTx side of the
/// assembly fixtures.
fn test_registration() -> ProviderRegistrationPayload {
    use dashcore::blockdata::transaction::special_transaction::provider_registration::ProviderMasternodeType;
    use dashcore::OutPoint;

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
        owner_key_hash: owner_key_hash(),
        operator_public_key: BLSPublicKey::from([0x11; 48]),
        voting_key_hash: PubkeyHash::from_byte_array([0x11; 20]),
        operator_reward: 0,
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

#[test]
fn assembles_and_signs_through_the_prepare_wiring() {
    let wallet = crate::test_support::sync_test_platform_wallet();

    let derived_operator: [u8; 48] = wallet
        .derive_provider_key_at_index(ProviderKeyKind::Operator, 0, None, false)
        .expect("operator key 0")
        .public_key_bytes
        .as_slice()
        .try_into()
        .expect("48 bytes");
    let derived_voting = wallet
        .derive_provider_key_at_index(ProviderKeyKind::Voting, 0, None, false)
        .expect("voting key 0");
    let expected_voting_hash =
        hash160::Hash::hash(&derived_voting.public_key_bytes).to_byte_array();

    let summaries = vec![masternode(0x11), masternode(0x22)];
    // `wallet.network()` gates the payout address.
    let payout_address = DashAddress::dummy(wallet.network(), 3);
    let params = MasternodeUpdateRegistrarParams {
        pro_tx_hash: [0x11; 32],
        new_operator_key_index: Some(0),
        new_voting_key_index: Some(0),
        payout_address: payout_address.to_string(),
    };
    let registration = test_registration();
    let collateral = ScriptBuf::new_p2pkh(&PubkeyHash::from_byte_array([0xAB; 20]));

    let placeholder = assemble_update_registrar_placeholder(
        &wallet,
        &summaries,
        &registration,
        &collateral,
        &params,
        &owner(),
    )
    .expect("the wiring assembles the placeholder");

    assert_eq!(placeholder.pro_tx_hash, Txid::from_byte_array([0x11; 32]));
    assert_eq!(placeholder.provider_mode, 0);
    assert_eq!(
        placeholder.operator_public_key,
        BLSPublicKey::from(derived_operator),
        "the chosen wallet operator key lands in the payload"
    );
    assert_eq!(
        placeholder.voting_key_hash,
        PubkeyHash::from_byte_array(expected_voting_hash),
        "the chosen wallet voting key's hash160 lands in the payload"
    );
    assert_eq!(placeholder.script_payout, payout_address.script_pubkey());
    assert_eq!(placeholder.inputs_hash, InputsHash::all_zeros());
    assert!(placeholder.payload_sig.is_empty());

    // The collateral preflight is wired through: a collateral paid to
    // the chosen voting key's address refuses the whole assembly.
    let voting_collateral =
        ScriptBuf::new_p2pkh(&PubkeyHash::from_byte_array(expected_voting_hash));
    let err = assemble_update_registrar_placeholder(
        &wallet,
        &summaries,
        &registration,
        &voting_collateral,
        &params,
        &owner(),
    )
    .expect_err("collateral reuse by the chosen voting key is refused");
    assert!(matches!(err, PlatformWalletError::InvalidParameter(_)));

    // Fund, sign and broadcast the assembled placeholder end-to-end.
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .expect("test runtime");
    runtime.block_on(async move {
        let (wallet_manager, wallet_id, generation, signer) =
            funded_wallet_manager(StandardAccountType::BIP44Account).await;
        let sdk = Arc::new(dash_sdk::SdkBuilder::new_mock().build().expect("mock sdk"));
        let broadcaster = Arc::new(RecordingBroadcaster::default());
        let core = CoreWallet::new(
            sdk,
            wallet_manager,
            wallet_id,
            broadcaster.clone(),
            generation,
        );

        let prepared = build_sign_update_registrar(&core, placeholder, owner(), &signer)
            .await
            .expect("the assembled placeholder funds and signs");
        let txid = core
            .broadcast_finalized_transaction(&prepared)
            .await
            .expect("broadcasts");

        let sent = broadcaster.sent.lock().expect("broadcaster lock");
        assert_eq!(sent.len(), 1);
        let tx = &sent[0];
        assert_eq!(tx.txid(), txid);
        let Some(TransactionPayload::ProviderUpdateRegistrarPayloadType(payload)) =
            &tx.special_transaction_payload
        else {
            panic!("the broadcast transaction must carry the ProUpRegTx payload");
        };
        assert_eq!(payload.pro_tx_hash, Txid::from_byte_array([0x11; 32]));
        assert_eq!(
            payload.operator_public_key,
            BLSPublicKey::from(derived_operator)
        );
        assert_eq!(
            payload.voting_key_hash,
            PubkeyHash::from_byte_array(expected_voting_hash)
        );
        assert_eq!(payload.inputs_hash, tx.hash_inputs());

        // The owner signature recovers to the owner key id over the
        // finished payload hash — Core's CheckHashSig check.
        let recovery_id =
            RecoveryId::try_from(i32::from(payload.payload_sig[0] - 27 - 4)).expect("recid");
        let recoverable =
            RecoverableSignature::from_compact(&payload.payload_sig[1..], recovery_id)
                .expect("compact body");
        let digest = Message::from_digest(payload.base_payload_hash().to_byte_array());
        let recovered = recoverable.recover_ecdsa(digest).expect("recovers");
        assert_eq!(
            hash160::Hash::hash(&recovered.serialize()).to_byte_array(),
            owner_key_hash().to_byte_array()
        );
    });
}

/// Voting-only parameters for masternode `0x11`.
fn voting_only_params(wallet: &PlatformWallet) -> MasternodeUpdateRegistrarParams {
    MasternodeUpdateRegistrarParams {
        pro_tx_hash: [0x11; 32],
        new_operator_key_index: None,
        new_voting_key_index: Some(0),
        payout_address: DashAddress::dummy(wallet.network(), 3).to_string(),
    }
}

/// Core applies a version-2 ProUpRegTx to a version-3 state by
/// replacing its payout list with one payout, so no update of such an
/// entry is built — the voting-only one included.
#[test]
fn should_refuse_every_registrar_update_of_a_version_3_entry() {
    let wallet = crate::test_support::sync_test_platform_wallet();
    let mut target = masternode(0x11);
    target.has_extended_net_info = true;
    let summaries = vec![target, masternode(0x22)];
    let collateral = ScriptBuf::new_p2pkh(&PubkeyHash::from_byte_array([0xAB; 20]));

    let voting_only = voting_only_params(&wallet);
    let with_operator = MasternodeUpdateRegistrarParams {
        new_operator_key_index: Some(0),
        ..voting_only.clone()
    };
    for params in [voting_only, with_operator] {
        let err = assemble_update_registrar_placeholder(
            &wallet,
            &summaries,
            &test_registration(),
            &collateral,
            &params,
            &owner(),
        )
        .expect_err("a version-3 entry is refused");
        assert!(
            matches!(
                &err,
                PlatformWalletError::InvalidParameter(message)
                    if message.contains("payout list")
            ),
            "unexpected error: {err:?}"
        );
    }
}

/// Keeping a version-1 entry's operator key re-encodes it to the basic
/// scheme, and Core then requires the key to be unique under both
/// serializations (`bad-protx-dup-key`).
#[test]
fn should_refuse_a_kept_legacy_operator_key_another_masternode_holds() {
    use super::super::locator::bls_public_keys;

    let wallet = crate::test_support::sync_test_platform_wallet();
    let (basic, legacy) = bls_public_keys(&[7u8; 32]).expect("valid scalar");
    let mut target = masternode(0x11);
    target.operator_public_key = legacy;
    target.operator_key_is_legacy = true;
    let params = voting_only_params(&wallet);
    let collateral = ScriptBuf::new_p2pkh(&PubkeyHash::from_byte_array([0xAB; 20]));

    let placeholder = assemble_update_registrar_placeholder(
        &wallet,
        &[target.clone(), masternode(0x22)],
        &test_registration(),
        &collateral,
        &params,
        &owner(),
    )
    .expect("a key no other masternode holds is kept");
    assert_eq!(placeholder.operator_public_key, BLSPublicKey::from(basic));

    let mut holder = masternode(0x22);
    holder.operator_public_key = basic;
    let err = assemble_update_registrar_placeholder(
        &wallet,
        &[target, holder],
        &test_registration(),
        &collateral,
        &params,
        &owner(),
    )
    .expect_err("the same key under the basic serialization is a duplicate");
    assert!(
        matches!(
            &err,
            PlatformWalletError::InvalidParameter(message)
                if message.contains("current operator key")
        ),
        "unexpected error: {err:?}"
    );
}

/// A rotation must not select an operator index the managed provider
/// pool doesn't track: the derive-and-compare ownership scan
/// (`provider_masternode_txs_blocking`) covers only the pool window,
/// so a beyond-window key would broadcast fine and then never be
/// attributed back to this wallet.
#[test]
fn beyond_window_operator_indices_are_refused() {
    let wallet = crate::test_support::sync_test_platform_wallet();
    let window = wallet
        .provider_operator_tracked_window()
        .expect("tracked window");
    let summaries = vec![masternode(0x11)];
    let params = MasternodeUpdateRegistrarParams {
        pro_tx_hash: [0x11; 32],
        new_operator_key_index: Some(window),
        new_voting_key_index: None,
        payout_address: DashAddress::dummy(wallet.network(), 3).to_string(),
    };
    let collateral = ScriptBuf::new_p2pkh(&PubkeyHash::from_byte_array([0xAB; 20]));

    let err = assemble_update_registrar_placeholder(
        &wallet,
        &summaries,
        &test_registration(),
        &collateral,
        &params,
        &owner(),
    )
    .expect_err("an untracked operator index is refused before funding");
    assert!(
        err.to_string().contains("tracked provider pool"),
        "unexpected error: {err}"
    );

    // Voting keys have the tighter bound: ownership joins against the
    // managed pool's actual entries, so only registered indices pass.
    let voting_window = wallet
        .provider_voting_tracked_window()
        .expect("voting window");
    assert!(
        voting_window > 0,
        "the fixture registers a provider-voting pool"
    );
    // Operator index 0 is valid (the fixture's synthetic kept-key
    // bytes would not reparse), so the voting gate is what fires.
    let params = MasternodeUpdateRegistrarParams {
        pro_tx_hash: [0x11; 32],
        new_operator_key_index: Some(0),
        new_voting_key_index: Some(voting_window),
        payout_address: DashAddress::dummy(wallet.network(), 3).to_string(),
    };
    let err = assemble_update_registrar_placeholder(
        &wallet,
        &summaries,
        &test_registration(),
        &collateral,
        &params,
        &owner(),
    )
    .expect_err("an unregistered voting index is refused before funding");
    assert!(
        err.to_string().contains("registered provider-voting pool"),
        "unexpected error: {err}"
    );
}

/// Regression for the review's async-context panic: key derivation
/// takes the wallet-manager lock via tokio's `blocking_read`, which
/// panics on a runtime worker thread — where the FFI's
/// `block_on_worker` polls the orchestrator. Driving the same
/// assembly seam the orchestrator awaits from inside a multi-thread
/// runtime must yield the payload, not abort.
#[test]
fn assembly_derives_keys_from_an_async_context_without_panicking() {
    // The fixture hands back an `Arc`; the orchestrator moves an owned
    // clone of the wallet handle into the assembly task.
    let wallet = PlatformWallet::clone(&crate::test_support::sync_test_platform_wallet());
    let summaries = vec![masternode(0x11)];
    let params = MasternodeUpdateRegistrarParams {
        pro_tx_hash: [0x11; 32],
        new_operator_key_index: Some(0),
        new_voting_key_index: Some(0),
        payout_address: DashAddress::dummy(wallet.network(), 3).to_string(),
    };
    let collateral = ScriptBuf::new_p2pkh(&PubkeyHash::from_byte_array([0xAB; 20]));

    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .expect("test runtime");
    let (placeholder, _owner) = runtime
        .block_on(async move {
            // A spawned task (not just `block_on`) — the assembly must
            // survive polling on a worker in an async execution
            // context, exactly like the FFI drives it.
            tokio::spawn(assemble_update_registrar_placeholder_from_async(
                wallet,
                summaries,
                test_registration(),
                collateral,
                params,
                owner(),
            ))
            .await
            .expect("assembly task must not panic in an async context")
        })
        .expect("assembly succeeds");
    assert_eq!(placeholder.pro_tx_hash, Txid::from_byte_array([0x11; 32]));
}

/// A BIP44-funded core wallet holding one UTXO per value in `outputs`.
async fn core_with_outputs(
    outputs: &[u64],
) -> (
    CoreWallet<RecordingBroadcaster>,
    Arc<RecordingBroadcaster>,
    WalletSigner,
) {
    let (wallet_manager, wallet_id, generation, signer) =
        funded_wallet_manager_with_outputs(StandardAccountType::BIP44Account, outputs).await;
    let sdk = Arc::new(dash_sdk::SdkBuilder::new_mock().build().expect("mock sdk"));
    let broadcaster = Arc::new(RecordingBroadcaster::default());
    let core = CoreWallet::new(
        sdk,
        wallet_manager,
        wallet_id,
        broadcaster.clone(),
        generation,
    );
    (core, broadcaster, signer)
}

fn registrar_placeholder() -> ProviderUpdateRegistrarPayload {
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

/// A lone 41,000-duff UTXO covers the fee but leaves less than the dust
/// limit over, so no change output is added. The zero-value data output
/// still gives the transaction an output.
#[tokio::test]
async fn should_carry_an_output_when_the_only_utxo_leaves_no_change() {
    let (core, broadcaster, signer) = core_with_outputs(&[41_000]).await;

    let prepared = build_sign_update_registrar(&core, registrar_placeholder(), owner(), &signer)
        .await
        .expect("41,000 duffs pay the fee");

    let tx = prepared.transaction();
    assert_eq!(tx.input.len(), 1);
    assert_eq!(tx.output.len(), 1, "one output even with no change");
    assert!(tx.output[0].script_pubkey.is_op_return());
    assert_eq!(tx.output[0].value, 0, "the data output moves no value");
    assert!(
        broadcaster
            .sent
            .lock()
            .expect("broadcaster lock")
            .is_empty(),
        "preparing must not broadcast"
    );
}

/// Whichever UTXO selection picks next to a small one, the transaction
/// carries an output and the payload commits to the selected inputs.
#[tokio::test]
async fn should_carry_an_output_when_a_small_utxo_sits_next_to_a_large_one() {
    let (core, _broadcaster, signer) = core_with_outputs(&[1_000_000_000, 41_000]).await;

    let prepared = build_sign_update_registrar(&core, registrar_placeholder(), owner(), &signer)
        .await
        .expect("registrar update builds");

    let tx = prepared.transaction();
    assert!(
        !tx.output.is_empty(),
        "a ProUpRegTx always carries an output"
    );
    let Some(TransactionPayload::ProviderUpdateRegistrarPayloadType(payload)) =
        &tx.special_transaction_payload
    else {
        panic!("the transaction must carry the ProUpRegTx payload");
    };
    assert_eq!(payload.inputs_hash, tx.hash_inputs());
}

/// The fee of a ProUpRegTx is funded like any send, so it never spends
/// the masternode's collateral: with a 5 DASH coin beside the 1,000 DASH
/// collateral the fee comes from the 5 DASH coin, and with that coin also
/// locked there is nothing left to pay it with.
#[tokio::test]
async fn should_fund_an_update_registrar_fee_without_the_masternode_collateral() {
    const DASH: u64 = 100_000_000;
    let (wallet_manager, wallet_id, generation, signer, _collateral, spare) =
        wallet_manager_with_registered_collateral(StandardAccountType::BIP44Account, 5 * DASH)
            .await;
    let sdk = Arc::new(dash_sdk::SdkBuilder::new_mock().build().expect("mock sdk"));
    let core = CoreWallet::new(
        sdk,
        wallet_manager,
        wallet_id,
        Arc::new(RecordingBroadcaster::default()),
        generation,
    );

    let prepared = build_sign_update_registrar(&core, registrar_placeholder(), owner(), &signer)
        .await
        .expect("the spare coin pays the fee");
    let inputs: Vec<_> = prepared
        .transaction()
        .input
        .iter()
        .map(|input| input.previous_output)
        .collect();
    assert_eq!(inputs, vec![spare], "only the spare coin may pay the fee");
    core.abandon_transaction(&prepared).await;

    {
        let mut wm = core.wallet_manager.write().await;
        let info = wm
            .get_wallet_info_mut(&core.wallet_id())
            .expect("wallet present in manager");
        assert!(info.core_wallet.lock_outpoint(spare));
    }
    let err = build_sign_update_registrar(&core, registrar_placeholder(), owner(), &signer)
        .await
        .expect_err("only the collateral is left to pay the fee");
    assert!(
        matches!(err, PlatformWalletError::CorePooledInsufficientFunds { .. }),
        "expected a funding shortfall, got {err:?}"
    );
}

/// Without the data output a lone 41,000-duff UTXO assembles into a
/// transaction with no outputs. The finalizer refuses it before signing,
/// and the refusal releases the reservation: the same UTXO funds the
/// next build.
#[tokio::test]
async fn should_release_the_reservation_when_the_transaction_has_no_outputs() {
    let (core, broadcaster, signer) = core_with_outputs(&[41_000]).await;

    let secret = owner();
    let without_output = core_transaction_builder()
        .set_special_payload(TransactionPayload::ProviderUpdateRegistrarPayloadType(
            registrar_placeholder(),
        ))
        .set_payload_finalizer(move |unsigned| {
            finalize_update_registrar_payload(unsigned, &secret)
        });
    let err = core
        .finalize_transaction(without_output, &SEND_FUNDING_SOURCES, 0, &signer)
        .await
        .expect_err("a transaction with no outputs is refused");
    assert!(
        matches!(&err, PlatformWalletError::TransactionBuild(message) if message.contains("no outputs")),
        "the refusal names the missing outputs, got {err:?}"
    );
    assert!(
        broadcaster
            .sent
            .lock()
            .expect("broadcaster lock")
            .is_empty(),
        "nothing is broadcast"
    );

    let rebuilt = build_sign_update_registrar(&core, registrar_placeholder(), owner(), &signer)
        .await
        .expect("the released UTXO funds the next build");
    assert_eq!(rebuilt.transaction().input.len(), 1);
}

#[tokio::test]
async fn builds_signs_and_broadcasts_a_pro_up_reg_tx() {
    let (wallet_manager, wallet_id, generation, signer) =
        funded_wallet_manager(StandardAccountType::BIP44Account).await;
    let sdk = Arc::new(dash_sdk::SdkBuilder::new_mock().build().expect("mock sdk"));
    let broadcaster = Arc::new(RecordingBroadcaster::default());
    let core = CoreWallet::new(
        sdk,
        wallet_manager,
        wallet_id,
        broadcaster.clone(),
        generation,
    );

    let placeholder = ProviderUpdateRegistrarPayload::new(
        Txid::from_byte_array([0x22; 32]),
        0,
        BLSPublicKey::from([4u8; 48]),
        PubkeyHash::from_byte_array([3u8; 20]),
        ScriptBuf::new_p2pkh(&PubkeyHash::from_byte_array([5u8; 20])),
        InputsHash::all_zeros(),
        Vec::new(),
    );

    let prepared = build_sign_update_registrar(&core, placeholder, owner(), &signer)
        .await
        .expect("registrar update builds and signs");
    assert!(
        broadcaster
            .sent
            .lock()
            .expect("broadcaster lock")
            .is_empty(),
        "preparing must not broadcast"
    );

    let txid = core
        .broadcast_finalized_transaction(&prepared)
        .await
        .expect("prepared transaction broadcasts");

    let sent = broadcaster.sent.lock().expect("broadcaster lock");
    assert_eq!(sent.len(), 1);
    let tx = &sent[0];
    assert_eq!(tx.txid(), txid);
    assert_eq!(tx.version, 3);
    assert!(tx.input.iter().all(|input| !input.script_sig.is_empty()));

    let Some(TransactionPayload::ProviderUpdateRegistrarPayloadType(payload)) =
        &tx.special_transaction_payload
    else {
        panic!("the broadcast transaction must carry the ProUpRegTx payload");
    };
    assert_eq!(payload.inputs_hash, tx.hash_inputs());
    assert_eq!(
        payload.version,
        ProviderUpdateRegistrarPayload::CURRENT_VERSION
    );
    assert_eq!(payload.payload_sig.len(), 65);

    // The owner signature recovers over the finished payload hash.
    let recovery_id =
        RecoveryId::try_from(i32::from(payload.payload_sig[0] - 27 - 4)).expect("recid");
    let recoverable = RecoverableSignature::from_compact(&payload.payload_sig[1..], recovery_id)
        .expect("compact body");
    let digest = Message::from_digest(payload.base_payload_hash().to_byte_array());
    let recovered = recoverable.recover_ecdsa(digest).expect("recovers");
    assert_eq!(
        hash160::Hash::hash(&recovered.serialize()).to_byte_array(),
        owner_key_hash().to_byte_array()
    );
}
