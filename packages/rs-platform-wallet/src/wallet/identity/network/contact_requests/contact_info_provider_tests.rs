use super::*;
use crate::wallet::identity::crypto::contact_info::derive_contact_info_keys;
use crate::wallet::identity::network::identity_auth_derivation_path_for_type;
use key_wallet::bip32::KeyDerivationType;
use key_wallet::mnemonic::Mnemonic;
use key_wallet::Network;

const PHRASE: &str =
    "abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon about";

#[tokio::test]
async fn contact_info_seal_open_matches_resident_derivation_at_real_auth_path() {
    let seed = Mnemonic::from_phrase(PHRASE).unwrap().to_seed("");
    let network = Network::Testnet;
    let identity_index = 0u32;
    let root_key_id = 2u32;
    let derivation_index = 0u32;
    let contact_id = [0x33u8; 32];
    let plaintext = b"hello private data".to_vec();
    let iv = [0x11u8; 16];

    let root_path = identity_auth_derivation_path_for_type(
        network,
        KeyDerivationType::ECDSA,
        identity_index,
        root_key_id,
    )
    .unwrap();

    let provider = SeedCryptoProvider::from_seed(*seed, network);
    let sealed = provider
        .contact_info_seal(&root_path, derivation_index, &contact_id, &plaintext, &iv)
        .await
        .unwrap();

    let wallet = key_wallet::wallet::Wallet::from_seed_bytes(
        *seed,
        network,
        key_wallet::wallet::initialization::WalletAccountCreationOptions::None,
    )
    .unwrap();
    let keys = derive_contact_info_keys(
        &wallet,
        network,
        identity_index,
        root_key_id,
        derivation_index,
    )
    .unwrap();
    let enc_k: [u8; 32] = *keys.enc_to_user_id_key;
    let priv_k: [u8; 32] = *keys.private_data_key;
    let expected_enc = platform_encryption::encrypt_enc_to_user_id(&enc_k, &contact_id);
    let expected_priv = platform_encryption::encrypt_private_data(&priv_k, &iv, &plaintext);
    assert_eq!(sealed.enc_to_user_id, expected_enc);
    assert_eq!(sealed.private_data, expected_priv);

    let opened = provider
        .contact_info_open(
            &root_path,
            derivation_index,
            &sealed.enc_to_user_id,
            &sealed.private_data,
        )
        .await
        .unwrap();
    assert_eq!(opened.contact_id, contact_id);
    assert_eq!(opened.private_data, plaintext);
}

#[tokio::test]
async fn ecdh_shared_secret_returns_zeroizing_matching_resident_derivation() {
    use dpp::secp256k1::{PublicKey, SecretKey};

    let seed = Mnemonic::from_phrase(PHRASE).unwrap().to_seed("");
    let network = Network::Testnet;

    let path =
        identity_auth_derivation_path_for_type(network, KeyDerivationType::ECDSA, 0u32, 2u32)
            .unwrap();

    let peer = PublicKey::from_secret_key(&SecretKey::from_secret_bytes([0x42u8; 32]).unwrap());

    let provider = SeedCryptoProvider::from_seed(*seed, network);
    let shared: zeroize::Zeroizing<[u8; 32]> =
        provider.ecdh_shared_secret(&path, &peer).await.unwrap();

    let wallet = key_wallet::wallet::Wallet::from_seed_bytes(
        *seed,
        network,
        key_wallet::wallet::initialization::WalletAccountCreationOptions::None,
    )
    .unwrap();
    let xprv = wallet.derive_extended_private_key(&path).unwrap();
    let expected = platform_encryption::derive_shared_key_ecdh(
        &SecretKey::from_secret_bytes(*xprv.private_key.to_bytes()).unwrap(),
        &peer,
    );

    assert_eq!(*shared, expected);
}

#[test]
fn account_build_count_excludes_contact_info_decrypt() {
    use crate::changeset::{PendingContactCrypto, PendingContactCryptoOp};

    let owner = Identifier::from([1u8; 32]);
    let mk = |contact: u8, op| PendingContactCrypto {
        owner_identity_id: owner,
        contact_id: Identifier::from([contact; 32]),
        op,
        enqueued_at_ms: 0,
    };

    let queue = vec![
        mk(2, PendingContactCryptoOp::RegisterReceiving),
        mk(
            2,
            PendingContactCryptoOp::RegisterExternal {
                encrypted_public_key: vec![0u8; 96],
                our_decryption_key_index: 0,
                contact_encryption_key_index: 0,
            },
        ),
        mk(3, PendingContactCryptoOp::ContactInfoDecrypt),
        mk(5, PendingContactCryptoOp::AutoAccept),
    ];
    assert_eq!(count_account_build_ops(&queue), 3);

    assert_eq!(
        count_account_build_ops(&[mk(4, PendingContactCryptoOp::ContactInfoDecrypt)]),
        0
    );
    assert_eq!(
        count_account_build_ops(&[mk(6, PendingContactCryptoOp::AutoAccept)]),
        1
    );

    assert_eq!(count_account_build_ops(&[]), 0);
}
