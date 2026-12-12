use std::str::FromStr;
use std::sync::Arc;

use dashcore::crypto::ecdsa::{EcdsaPublicKey as PublicKey, EcdsaSignature};
use dashcore::sign_message::{self, signed_msg_hash};
use dashcore::{Address as DashAddress, Network};
use key_wallet::signer::{Signer, SignerMethod, TransactionCategory};
use key_wallet::DerivationPath;

use crate::test_support::{
    mnemonic_wallet_manager, AlwaysRejectedBroadcaster, MESSAGE_SIGNING_TEST_MNEMONIC,
};
use crate::wallet::core::CoreWallet;
use crate::wallet::core::WalletGeneration;
use crate::wallet::platform_wallet::WalletId;
use crate::PlatformWalletError;

/// The message every fixture signs. Short and ASCII, like the withdrawal
/// amounts and emails CrowdNode signs in production, and the same message
/// dashj's own `ECKeyTest.verifyMessage` vector uses.
const MESSAGE: &str = "hello";

/// A `CoreWallet` over a manager fixture. Message signing never broadcasts,
/// so the broadcaster is irrelevant.
fn core_wallet(
    wallet_manager: Arc<
        tokio::sync::RwLock<
            key_wallet_manager::WalletManager<crate::wallet::platform_wallet::PlatformWalletInfo>,
        >,
    >,
    wallet_id: WalletId,
) -> CoreWallet<AlwaysRejectedBroadcaster> {
    let sdk = Arc::new(dash_sdk::SdkBuilder::new_mock().build().unwrap());
    CoreWallet::new(
        sdk,
        wallet_manager,
        wallet_id,
        Arc::new(AlwaysRejectedBroadcaster),
        Arc::new(WalletGeneration::new()),
    )
}

/// Verify `signature_base64` against `address` the way an external verifier
/// would: decode, re-derive the digest from the message alone, recover.
fn verifies_for(signature_base64: &str, address: &DashAddress) -> bool {
    sign_message::is_signed_by_address(
        &sign_message::from_base64(signature_base64)
            .expect("signature is valid base64 of a 65-byte recoverable signature"),
        address,
        signed_msg_hash(MESSAGE),
    )
    .expect("P2PKH address is a supported verification target")
}

#[test]
fn dashj_vector_verifies() {
    let address = DashAddress::from_str("Xt5QmmzX2LaMgt81dcXGHhdf8pAhaVJKUW")
        .unwrap()
        .require_network(Network::Mainnet)
        .unwrap();
    assert!(verifies_for(
        "HPygR8+G/HJ0kSp0azMeW6bvzd1tGg0Nx1mCJ/ls5Yh2Z1WgA10Nc/yPbVYU4HbF8Z98vvXFC8iqGTGsdDgqfe4=",
        &address,
    ));
}

#[tokio::test]
async fn empty_message_is_signable() {
    let (wm, wallet_id, signer, address) =
        mnemonic_wallet_manager(MESSAGE_SIGNING_TEST_MNEMONIC).await;
    let core = core_wallet(wm, wallet_id);

    let signature = core
        .sign_message(&address.to_string(), "", &signer)
        .await
        .unwrap();

    assert!(sign_message::is_signed_by_address(
        &sign_message::from_base64(&signature)
            .expect("valid base64 of a 65-byte recoverable signature"),
        &address,
        signed_msg_hash("")
    )
    .expect("P2PKH address is a supported verification target"));
}

#[tokio::test]
async fn signature_verifies_for_the_signing_address() {
    let (wm, wallet_id, signer, address) =
        mnemonic_wallet_manager(MESSAGE_SIGNING_TEST_MNEMONIC).await;
    let core = core_wallet(wm, wallet_id);

    let signature = core
        .sign_message(&address.to_string(), MESSAGE, &signer)
        .await
        .expect("a derived receive address of this wallet must be signable");

    assert!(
        verifies_for(&signature, &address),
        "signature {signature} must verify for {address}"
    );
}

#[tokio::test]
async fn roundtrip_signature_is_a_stable_golden() {
    let (wm, wallet_id, signer, address) =
        mnemonic_wallet_manager(MESSAGE_SIGNING_TEST_MNEMONIC).await;
    let core = core_wallet(wm, wallet_id);

    // The first BIP44 external address of the fixed mnemonic on testnet,
    // pinned alongside the signature so a derivation change fails loudly
    // here rather than silently producing a valid signature for a
    // different address.
    assert_eq!(address.to_string(), "yRd4FhXfVGHXpsuZXPNkMrfD9GVj46pnjt");

    let signature = core
        .sign_message(&address.to_string(), MESSAGE, &signer)
        .await
        .unwrap();

    assert_eq!(
        signature,
        "HzW1qnS7pYhopcbz1ZbiQY+axMMDQ2cMXBjey37IQS15OOluF6l/rfEre7Bl8AzUOwYdANkLYRelpKJmIH4kfZM="
    );
}

#[tokio::test]
async fn unknown_address_is_key_unavailable() {
    let (wm, wallet_id, signer, _) = mnemonic_wallet_manager(MESSAGE_SIGNING_TEST_MNEMONIC).await;
    let core = core_wallet(wm, wallet_id);

    // A well-formed testnet P2PKH address from a different seed.
    let (_, _, _, foreign) = mnemonic_wallet_manager(
        "legal winner thank year wave sausage worth useful legal winner thank yellow",
    )
    .await;

    let result = core
        .sign_message(&foreign.to_string(), MESSAGE, &signer)
        .await;

    match result {
        Err(PlatformWalletError::MessageSigningKeyUnavailable { address }) => {
            assert_eq!(address, foreign.to_string());
        }
        other => panic!("expected MessageSigningKeyUnavailable, got {other:?}"),
    }
}

#[tokio::test]
async fn wrong_network_address_is_rejected() {
    let (wm, wallet_id, signer, _) = mnemonic_wallet_manager(MESSAGE_SIGNING_TEST_MNEMONIC).await;
    let core = core_wallet(wm, wallet_id);

    let result = core
        .sign_message("Xt5QmmzX2LaMgt81dcXGHhdf8pAhaVJKUW", MESSAGE, &signer)
        .await;

    match result {
        Err(PlatformWalletError::MessageSigningAddressInvalid { reason, .. }) => {
            assert!(
                reason.contains("another network"),
                "expected a network-mismatch reason, got {reason:?}"
            );
        }
        other => panic!("expected MessageSigningAddressInvalid, got {other:?}"),
    }
}

/// A hardware-style backend that can only sign whole transactions it
/// re-hashes and displays, and never a host-computed digest. `sign_ecdsa`
/// panics rather than returning an error: the `Signer` contract makes an
/// unadvertised method undefined to call, so reaching it at all is the bug
/// this fixture exists to catch. A backend that instead blind-signed would
/// silently defeat the policy it advertises, which no `Result` could
/// express.
struct TransactionOnlySigner;

#[async_trait::async_trait]
impl Signer for TransactionOnlySigner {
    type Error = String;

    fn supported_methods(&self) -> &[SignerMethod] {
        &[SignerMethod::Transaction(TransactionCategory::Classical)]
    }

    async fn sign_ecdsa(
        &self,
        _path: &DerivationPath,
        _sighash: [u8; 32],
    ) -> Result<(EcdsaSignature, PublicKey), Self::Error> {
        panic!(
            "sign_ecdsa must never be reached on a signer that does not advertise \
             SignerMethod::Digest — sign_message is required to refuse first"
        );
    }

    async fn public_key(&self, _path: &DerivationPath) -> Result<PublicKey, Self::Error> {
        panic!("public_key is not part of the signed-message path");
    }
}

/// A digest-capable backend that fails every signature the way a Keystore
/// or Keychain reports a missing key: its `Display` begins with the
/// reserved key-unavailable marker at position 0, exactly as
/// `MnemonicResolverCoreSigner::NotFound` renders in production.
struct KeyUnavailableSigner;

#[async_trait::async_trait]
impl Signer for KeyUnavailableSigner {
    type Error = String;

    fn supported_methods(&self) -> &[SignerMethod] {
        &[SignerMethod::Digest]
    }

    async fn sign_ecdsa(
        &self,
        _path: &DerivationPath,
        _sighash: [u8; 32],
    ) -> Result<(EcdsaSignature, PublicKey), Self::Error> {
        Err(format!(
            "{}no private key stored for this derivation path",
            crate::error::SIGNER_KEY_UNAVAILABLE_PREFIX
        ))
    }

    async fn public_key(&self, _path: &DerivationPath) -> Result<PublicKey, Self::Error> {
        panic!("public_key is not part of the signed-message path");
    }
}

#[tokio::test]
async fn signer_key_unavailable_is_typed_during_message_signing() {
    let (wm, wallet_id, _, address) = mnemonic_wallet_manager(MESSAGE_SIGNING_TEST_MNEMONIC).await;
    let core = core_wallet(wm, wallet_id);

    let result = core
        .sign_message(&address.to_string(), MESSAGE, &KeyUnavailableSigner)
        .await;

    match result {
        Err(PlatformWalletError::MessageSigningKeyUnavailable { address: reported }) => {
            assert_eq!(reported, address.to_string());
        }
        other => panic!("expected MessageSigningKeyUnavailable, got {other:?}"),
    }
}

/// A digest-capable backend whose failure merely MENTIONS the reserved
/// marker after position 0 — the shape a foreign signer produces when its
/// human-readable text quotes another error.
struct MidStringMarkerSigner;

#[async_trait::async_trait]
impl Signer for MidStringMarkerSigner {
    type Error = String;

    fn supported_methods(&self) -> &[SignerMethod] {
        &[SignerMethod::Digest]
    }

    async fn sign_ecdsa(
        &self,
        _path: &DerivationPath,
        _sighash: [u8; 32],
    ) -> Result<(EcdsaSignature, PublicKey), Self::Error> {
        Err(format!(
            "remote signer reported: {}oops",
            crate::error::SIGNER_KEY_UNAVAILABLE_PREFIX
        ))
    }

    async fn public_key(&self, _path: &DerivationPath) -> Result<PublicKey, Self::Error> {
        panic!("public_key is not part of the signed-message path");
    }
}

#[tokio::test]
async fn mid_string_marker_is_not_promoted_during_message_signing() {
    let (wm, wallet_id, _, address) = mnemonic_wallet_manager(MESSAGE_SIGNING_TEST_MNEMONIC).await;
    let core = core_wallet(wm, wallet_id);

    let result = core
        .sign_message(&address.to_string(), MESSAGE, &MidStringMarkerSigner)
        .await;

    match result {
        Err(PlatformWalletError::MessageSigningFailed { reason, .. }) => {
            assert!(
                reason.contains(crate::error::SIGNER_KEY_UNAVAILABLE_PREFIX),
                "the signer's own text is preserved in the reason: {reason:?}"
            );
        }
        other => panic!("expected MessageSigningFailed, got {other:?}"),
    }
}

#[tokio::test]
async fn transaction_only_signer_is_refused_before_signing() {
    let (wm, wallet_id, _, address) = mnemonic_wallet_manager(MESSAGE_SIGNING_TEST_MNEMONIC).await;
    let core = core_wallet(wm, wallet_id);

    let result = core
        .sign_message(&address.to_string(), MESSAGE, &TransactionOnlySigner)
        .await;

    match result {
        Err(PlatformWalletError::MessageSigningFailed {
            address: reported,
            reason,
        }) => {
            assert_eq!(reported, address.to_string());
            assert!(
                reason.contains("cannot sign message digests"),
                "the reason must name the capability refusal, got {reason:?}"
            );
        }
        other => panic!("expected MessageSigningFailed, got {other:?}"),
    }
}
