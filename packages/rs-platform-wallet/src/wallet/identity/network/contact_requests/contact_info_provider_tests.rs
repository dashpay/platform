use super::*;
use crate::wallet::identity::crypto::contact_info::derive_contact_info_keys;
use crate::wallet::identity::network::identity_auth_derivation_path_for_type;
use key_wallet::bip32::KeyDerivationType;
use key_wallet::mnemonic::Mnemonic;
use key_wallet::Network;

// Canonical BIP-39 test mnemonic.
const PHRASE: &str =
    "abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon about";

/// Invariant: the contactInfo seal/open the signer produces
/// must be byte-identical to the resident `derive_contact_info_keys` AT THE
/// REAL identity-auth root path — not an arbitrary path. contactInfo is
/// self-encrypted (no counterparty round-trip), so a wrong root silently
/// writes data no client can decrypt, with no on-chain oracle. This pins the
/// provider's seal to the production derivation at the real path and confirms
/// open round-trips.
#[tokio::test]
async fn contact_info_seal_open_matches_resident_derivation_at_real_auth_path() {
    let seed = Mnemonic::from_phrase(PHRASE)
        .expect("valid mnemonic")
        .to_seed("");
    let network = Network::Testnet;
    let identity_index = 0u32;
    let root_key_id = 2u32;
    let derivation_index = 0u32;
    let contact_id = [0x33u8; 32];
    let plaintext = b"hello private data".to_vec();
    let iv = [0x11u8; 16];

    // The REAL identity-auth root the production publish path builds.
    let root_path = identity_auth_derivation_path_for_type(
        network,
        KeyDerivationType::ECDSA,
        identity_index,
        root_key_id,
    )
    .expect("auth path");

    let provider = SeedCryptoProvider::from_seed(*seed, network);
    let sealed = provider
        .contact_info_seal(&root_path, derivation_index, &contact_id, &plaintext, &iv)
        .await
        .expect("seal");

    // Resident twin at the same real path → byte-identical ciphertext.
    let wallet = key_wallet::wallet::Wallet::from_seed_bytes(
        *seed,
        network,
        key_wallet::wallet::initialization::WalletAccountCreationOptions::None,
    )
    .expect("wallet");
    let keys = derive_contact_info_keys(
        &wallet,
        network,
        identity_index,
        root_key_id,
        derivation_index,
    )
    .expect("resident keys");
    let enc_k: [u8; 32] = *keys.enc_to_user_id_key;
    let priv_k: [u8; 32] = *keys.private_data_key;
    let expected_enc = platform_encryption::encrypt_enc_to_user_id(&enc_k, &contact_id);
    let expected_priv = platform_encryption::encrypt_private_data(&priv_k, &iv, &plaintext);
    assert_eq!(
        sealed.enc_to_user_id, expected_enc,
        "encToUserId must equal the resident derivation at the REAL auth path"
    );
    assert_eq!(
        sealed.private_data, expected_priv,
        "privateData must equal the resident derivation at the REAL auth path"
    );

    // open round-trips the inputs.
    let opened = provider
        .contact_info_open(
            &root_path,
            derivation_index,
            &sealed.enc_to_user_id,
            &sealed.private_data,
        )
        .await
        .expect("open");
    assert_eq!(
        opened.contact_id, contact_id,
        "open recovers the contact id"
    );
    assert_eq!(
        opened.private_data, plaintext,
        "open recovers the private data"
    );
}

/// The DIP-15 friendship ECDH key must stay inside `Zeroizing` all the way
/// back to platform-wallet so it is scrubbed on drop rather than left in a
/// bare `[u8; 32]`. Binding the result to `Zeroizing<[u8; 32]>` fails to
/// compile against a plain-array trait return; the value must still match
/// the resident `derive_shared_key_ecdh` at the same path.
#[tokio::test]
async fn ecdh_shared_secret_returns_zeroizing_matching_resident_derivation() {
    use dpp::secp256k1::{PublicKey, SecretKey};

    let seed = Mnemonic::from_phrase(PHRASE)
        .expect("valid mnemonic")
        .to_seed("");
    let network = Network::Testnet;

    let path =
        identity_auth_derivation_path_for_type(network, KeyDerivationType::ECDSA, 0u32, 2u32)
            .expect("auth path");

    let peer = PublicKey::from_secret_key(
        &SecretKey::from_secret_bytes([0x42u8; 32]).expect("peer secret"),
    );

    let provider = SeedCryptoProvider::from_seed(*seed, network);
    let shared: zeroize::Zeroizing<[u8; 32]> = provider
        .ecdh_shared_secret(&path, &peer)
        .await
        .expect("ecdh shared secret");

    let wallet = key_wallet::wallet::Wallet::from_seed_bytes(
        *seed,
        network,
        key_wallet::wallet::initialization::WalletAccountCreationOptions::None,
    )
    .expect("wallet");
    let xprv = wallet
        .derive_extended_private_key(&path)
        .expect("resident xprv");
    let expected = platform_encryption::derive_shared_key_ecdh(
        &SecretKey::from_secret_bytes(*xprv.private_key.to_bytes()).expect("valid scalar"),
        &peer,
    );

    assert_eq!(
        *shared, expected,
        "the Zeroizing ECDH key must equal the resident derivation at the same path"
    );
}

/// The "needs unlock" count must track only the account-build ops
/// (`RegisterReceiving` / `RegisterExternal`) and exclude
/// `ContactInfoDecrypt`. `ContactInfoDecrypt` is re-enqueued on every
/// signerless sweep, so counting it would make the count a permanent
/// `> 0` and re-trip the UI banner ~15s after every unlock on a healthy
/// wallet. This fails against a naive `pending_contact_crypto.len()`.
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
    // Two account-build ops + one auto-accept = 3 "waiting to finish setup";
    // the ContactInfoDecrypt is not counted.
    assert_eq!(count_account_build_ops(&queue), 3);

    // A queue of only ContactInfoDecrypt is zero actionable backlog.
    assert_eq!(
        count_account_build_ops(&[mk(4, PendingContactCryptoOp::ContactInfoDecrypt)]),
        0
    );
    // AutoAccept alone counts (a contact waiting to be auto-accepted).
    assert_eq!(
        count_account_build_ops(&[mk(6, PendingContactCryptoOp::AutoAccept)]),
        1
    );

    // Empty queue is zero.
    assert_eq!(count_account_build_ops(&[]), 0);
}
