use super::super::locator::bls_public_keys;
use super::super::update_service::require_standard_payout_script;
use super::*;
use dashcore::Address as DashAddress;
use secp256k1::{PublicKey as SecpPublicKey, SecretKey};

#[test]
fn should_refuse_a_payout_script_that_is_not_p2pkh_or_p2sh() {
    let mut witness_program = vec![0x00, 0x14];
    witness_program.extend_from_slice(&[7u8; 20]);
    let err = require_standard_payout_script(&ScriptBuf::from(witness_program))
        .expect_err("a witness payout must be refused");
    std::assert_matches!(err, PlatformWalletError::InvalidParameter(_));

    // P2SH remains accepted.
    let p2sh = DashAddress::p2sh(
        &ScriptBuf::new_p2pkh(&PubkeyHash::from_byte_array([9; 20])),
        Network::Testnet,
    )
    .unwrap();
    resolve_owner_payout_script(&p2sh.to_string(), Network::Testnet).unwrap();
}

#[test]
fn payouts_reusing_owner_or_voting_keys_are_refused() {
    let owner = PubkeyHash::from_byte_array([0x11; 20]);
    let voting = [0x22u8; 20];

    let owner_payout = ScriptBuf::new_p2pkh(&owner);
    let err = ensure_payout_not_reusing_keys(&owner_payout, &owner, &voting).unwrap_err();
    std::assert_matches!(err, PlatformWalletError::InvalidParameter(_));

    let voting_payout = ScriptBuf::new_p2pkh(&PubkeyHash::from_byte_array(voting));
    let err = ensure_payout_not_reusing_keys(&voting_payout, &owner, &voting)
        .expect_err("voting-address payout refused — including a newly selected candidate");
    std::assert_matches!(err, PlatformWalletError::InvalidParameter(_));

    let other = ScriptBuf::new_p2pkh(&PubkeyHash::from_byte_array([0x33; 20]));
    ensure_payout_not_reusing_keys(&other, &owner, &voting).unwrap();

    // P2SH carries a script hash, not a key id — never a collision.
    let p2sh = ScriptBuf::new_p2sh(&dashcore::ScriptHash::from_byte_array([0x11; 20]));
    ensure_payout_not_reusing_keys(&p2sh, &owner, &voting)
        .expect("a P2SH payout cannot reuse a key id");
}

#[test]
fn collateral_reuse_is_refused() {
    let owner = PubkeyHash::from_byte_array([0x11; 20]);
    let voting = [0x22u8; 20];
    let payout = ScriptBuf::new_p2pkh(&PubkeyHash::from_byte_array([0x33; 20]));

    let voting_collateral = ScriptBuf::new_p2pkh(&PubkeyHash::from_byte_array(voting));
    let err = ensure_collateral_not_reused(&voting_collateral, &owner, &voting, &payout, false)
        .expect_err("a collateral at the final voting key's address is refused");
    std::assert_matches!(err, PlatformWalletError::InvalidParameter(_));

    let owner_collateral = ScriptBuf::new_p2pkh(&owner);
    let err = ensure_collateral_not_reused(&owner_collateral, &owner, &voting, &payout, false)
        .expect_err("a collateral at the owner key's address is refused");
    std::assert_matches!(err, PlatformWalletError::InvalidParameter(_));

    let unrelated = ScriptBuf::new_p2pkh(&PubkeyHash::from_byte_array([0x44; 20]));
    ensure_collateral_not_reused(&unrelated, &owner, &voting, &payout, true)
        .expect("an unrelated collateral passes both gates");

    // The two collisions are distinct conditions: re-choosing the
    // voting key clears one, while the immutable owner key's collision
    // has no remedy — the messages must say so.
    let owner_message = ensure_collateral_not_reused(
        &ScriptBuf::new_p2pkh(&owner),
        &owner,
        &voting,
        &payout,
        false,
    )
    .unwrap_err()
    .to_string();
    assert!(
        owner_message.contains("cannot be updated"),
        "the owner-key collision must not suggest re-choosing the voting key: \
         {owner_message}"
    );
    let voting_message =
        ensure_collateral_not_reused(&voting_collateral, &owner, &voting, &payout, false)
            .unwrap_err()
            .to_string();
    assert!(
        voting_message.contains("pick a different voting key"),
        "the voting-key collision is remedied by re-choosing: {voting_message}"
    );

    // Payout == collateral: Core applies this arm only from v3
    // (ExtAddr) entries — a P2SH collateral carries no key id, so only
    // the gated script-equality check can fire.
    let p2sh = ScriptBuf::new_p2sh(&dashcore::ScriptHash::from_byte_array([0x55; 20]));
    ensure_collateral_not_reused(&p2sh, &owner, &voting, &p2sh, false)
        .expect("payout-collateral reuse is not checked below v3");
    let err = ensure_collateral_not_reused(&p2sh, &owner, &voting, &p2sh, true)
        .expect_err("a v3 entry's payout must not be the collateral script");
    std::assert_matches!(err, PlatformWalletError::InvalidParameter(_));
}

#[test]
fn p2pk_collateral_reuse_is_refused() {
    let secret = SecretKey::from_secret_bytes([7u8; 32]).unwrap();
    let inner = SecpPublicKey::from_secret_key(&secret);
    let compressed = dashcore::PublicKey::new(inner);
    let uncompressed = dashcore::PublicKey::new_uncompressed(inner);
    let payout = ScriptBuf::new_p2pkh(&PubkeyHash::from_byte_array([0x33; 20]));
    let other_owner = PubkeyHash::from_byte_array([0x11; 20]);
    let other_voting = [0x22u8; 20];

    // Compressed P2PK collateral at the chosen voting key.
    let compressed_collateral = ScriptBuf::new_p2pk(&compressed);
    let voting = compressed.pubkey_hash().to_byte_array();
    let err = ensure_collateral_not_reused(
        &compressed_collateral,
        &other_owner,
        &voting,
        &payout,
        false,
    )
    .expect_err("a compressed-P2PK collateral at the voting key is refused");
    std::assert_matches!(err, PlatformWalletError::InvalidParameter(_));

    // Uncompressed P2PK collateral at the owner key — hashed over the
    // key's own 65-byte serialization, which differs from the
    // compressed hash.
    let uncompressed_collateral = ScriptBuf::new_p2pk(&uncompressed);
    let owner = uncompressed.pubkey_hash();
    assert_ne!(owner.to_byte_array(), voting);
    let err = ensure_collateral_not_reused(
        &uncompressed_collateral,
        &owner,
        &other_voting,
        &payout,
        false,
    )
    .expect_err("an uncompressed-P2PK collateral at the owner key is refused");
    std::assert_matches!(err, PlatformWalletError::InvalidParameter(_));

    // A P2PK collateral for an unrelated key passes.
    ensure_collateral_not_reused(
        &compressed_collateral,
        &other_owner,
        &other_voting,
        &payout,
        false,
    )
    .expect("an unrelated P2PK collateral passes");
}

#[test]
fn collateral_output_script_is_bounds_checked() {
    let script = ScriptBuf::new_p2pkh(&PubkeyHash::from_byte_array([0x66; 20]));
    let transaction = dashcore::Transaction {
        version: 3,
        lock_time: 0,
        input: vec![],
        output: vec![dashcore::TxOut {
            value: 1_000_000_000_000,
            script_pubkey: script.clone(),
        }],
        special_transaction_payload: None,
    };

    assert_eq!(
        collateral_output_script(&transaction, 0).expect("in-range output"),
        script
    );
    let err = collateral_output_script(&transaction, 1)
        .expect_err("an out-of-range outpoint index is refused");
    std::assert_matches!(err, PlatformWalletError::InvalidIdentityData(_));
}

#[test]
fn kept_operator_keys_are_normalized_to_basic() {
    let (basic, legacy) = bls_public_keys(&[7u8; 32]).unwrap();

    assert_eq!(
        normalize_operator_key_to_basic(&basic, false).expect("basic passes through"),
        basic
    );
    assert_eq!(
        normalize_operator_key_to_basic(&legacy, true).expect("legacy is reserialized"),
        basic
    );
    let err = normalize_operator_key_to_basic(&[0xFF; 48], false).unwrap_err();
    std::assert_matches!(err, PlatformWalletError::InvalidParameter(_));
    let err = normalize_operator_key_to_basic(&[0xFF; 48], true)
        .expect_err("invalid legacy bytes are refused");
    std::assert_matches!(err, PlatformWalletError::InvalidParameter(_));
}
