use super::*;
use crate::error::SIGNER_KEY_UNAVAILABLE_PREFIX;
use crate::test_support::{funded_wallet_manager, platform_wallet_in, WalletSigner};
use async_trait::async_trait;
use dash_sdk::platform::transition::masternode_vote_keys::{
    voter_identity_id, voter_identity_voting_key,
};
use dash_sdk::query_types::IdentityNonceFetcher;
use dashcore::crypto::ecdsa::{EcdsaPublicKey, EcdsaSignature};
use dashcore::hashes::sha256d;
use dpp::identity::signer::Signer as IdentitySigner;
use dpp::platform_value::{Identifier, Value};
use dpp::voting::vote_choices::resource_vote_choice::ResourceVoteChoice;
use dpp::voting::vote_polls::contested_document_resource_vote_poll::ContestedDocumentResourceVotePoll;
use dpp::voting::vote_polls::VotePoll;
use dpp::voting::votes::resource_vote::v0::ResourceVoteV0;
use dpp::voting::votes::resource_vote::ResourceVote;
use key_wallet::account::StandardAccountType;
use tokio::task::block_in_place;

/// A masternode's proTxHash in wire order.
const PRO_TX_HASH: [u8; 32] = [0x21; 32];

/// A seed-bearing test wallet and a signer over its seed.
async fn wallet_and_signer() -> (PlatformWallet, WalletSigner) {
    let (wallet_manager, wallet_id, _, signer) =
        funded_wallet_manager(StandardAccountType::BIP44Account).await;
    (platform_wallet_in(wallet_manager, wallet_id).await, signer)
}

/// hash160 of the wallet's voting public key at `index`.
fn voting_key_hash(wallet: &PlatformWallet, index: u32) -> [u8; 20] {
    let derived = wallet
        .derive_provider_key_at_index(ProviderKeyKind::Voting, index, None, false)
        .expect("voting public key");
    hash160::Hash::hash(&derived.public_key_bytes).to_byte_array()
}

fn dpns_vote() -> Vote {
    Vote::ResourceVote(ResourceVote::V0(ResourceVoteV0 {
        vote_poll: VotePoll::ContestedDocumentResourceVotePoll(ContestedDocumentResourceVotePoll {
            contract_id: Identifier::new([5; 32]),
            document_type_name: "domain".into(),
            index_name: "parentNameAndLabel".into(),
            index_values: vec![Value::Text("dash".into()), Value::Text("test".into())],
        }),
        resource_vote_choice: ResourceVoteChoice::Abstain,
    }))
}

/// A mock SDK that answers the voter identity's nonce fetch and nothing
/// else, so a vote that gets as far as its broadcast fails there.
async fn sdk_with_voter_nonce(voting_key_hash: &[u8; 20]) -> Sdk {
    let mut display_order = PRO_TX_HASH;
    display_order.reverse();
    let voter = voter_identity_id(ProTxHash::from_byte_array(display_order), voting_key_hash);
    let mut sdk = dash_sdk::SdkBuilder::new_mock().build().expect("mock sdk");
    sdk.mock()
        .expect_fetch(voter, Some(IdentityNonceFetcher(0)))
        .await
        .expect("nonce expectation");
    sdk
}

/// A signer whose key cannot be reached, as the mnemonic resolver
/// answers for a locked wallet.
struct LockedSigner;

#[async_trait]
impl CoreSigner for LockedSigner {
    type Error = String;

    fn supported_methods(&self) -> &[SignerMethod] {
        &[SignerMethod::Digest]
    }

    async fn sign_ecdsa(
        &self,
        _path: &DerivationPath,
        _sighash: [u8; 32],
    ) -> Result<(EcdsaSignature, EcdsaPublicKey), Self::Error> {
        Err(format!("{SIGNER_KEY_UNAVAILABLE_PREFIX}no mnemonic"))
    }

    async fn public_key(&self, _path: &DerivationPath) -> Result<EcdsaPublicKey, Self::Error> {
        Err(format!("{SIGNER_KEY_UNAVAILABLE_PREFIX}no mnemonic"))
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn should_find_the_voting_key_at_a_hinted_index() {
    let (wallet, _) = wallet_and_signer().await;
    let network = wallet.network();
    // Past the scan: only the hint can find it.
    let index = 4100;

    let found = block_in_place(|| {
        let hash = voting_key_hash(&wallet, index);
        wallet.masternode_voting_key(Some(&hash), Some(index))
    })
    .expect("hinted key");

    assert_eq!(found.index, index);
    assert_eq!(
        found.path,
        provider_voting_key_path(network, index).unwrap()
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn should_scan_the_voting_pool_when_the_hint_is_stale() {
    let (wallet, _) = wallet_and_signer().await;

    block_in_place(|| {
        let window = wallet
            .provider_voting_tracked_window()
            .expect("voting window");
        // The last index of the scan, whether the pool or the floor sets it.
        let index = window.max(PROVIDER_KEY_WINDOW) - 1;
        let hash = voting_key_hash(&wallet, index);

        // A hint past the pool, and one that is a hardened index.
        for hint in [None, Some(index + 7), Some(0x8000_0000), Some(u32::MAX)] {
            let found = wallet
                .masternode_voting_key(Some(&hash), hint)
                .expect("scanned key");
            assert_eq!(found.index, index, "hint {hint:?}");
            assert_eq!(found.key_hash160, hash);
        }
    });
}

#[tokio::test(flavor = "multi_thread")]
async fn should_refuse_a_voting_key_the_wallet_does_not_hold() {
    let (wallet, _) = wallet_and_signer().await;
    let foreign = [0x99u8; 20];

    for hint in [None, Some(0)] {
        let refused = block_in_place(|| wallet.masternode_voting_key(Some(&foreign), hint));
        assert!(
            matches!(
                refused,
                Err(PlatformWalletError::MasternodeVotingKeyNotInWallet { voting_key_hash })
                    if voting_key_hash == foreign
            ),
            "hint {hint:?}: {refused:?}"
        );
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn should_refuse_a_masternode_without_a_voting_key_on_record() {
    let (wallet, _) = wallet_and_signer().await;

    let refused = block_in_place(|| wallet.masternode_voting_key(None, Some(0)));
    assert!(
        matches!(refused, Err(PlatformWalletError::InvalidParameter(_))),
        "{refused:?}"
    );
}

#[test]
fn should_derive_voting_keys_at_the_dip3_voting_path() {
    let mainnet = provider_voting_key_path(Network::Mainnet, 4).unwrap();
    assert_eq!(mainnet.to_string(), "m/9'/5'/3'/1'/4");
    let testnet = provider_voting_key_path(Network::Testnet, 0).unwrap();
    assert_eq!(testnet.to_string(), "m/9'/1'/3'/1'/0");
}

/// The signature the wallet's seed produces at the resolved path is the
/// one Platform checks against the voter identity's `ECDSA_HASH160` key.
#[tokio::test(flavor = "multi_thread")]
async fn should_sign_a_vote_with_the_wallet_voting_key() {
    let (wallet, signer) = wallet_and_signer().await;
    let key = block_in_place(|| {
        let hash = voting_key_hash(&wallet, 2);
        wallet.masternode_voting_key(Some(&hash), Some(2))
    })
    .expect("voting key");

    let adapter = DerivedKeyIdentitySigner {
        signer: &signer,
        path: key.path.clone(),
        expected_key_hash160: key.key_hash160,
    };
    let voter_key = voter_identity_voting_key(&key.key_hash160);
    assert!(adapter.can_sign_with(&voter_key));

    let data = b"masternode vote signable bytes";
    let signature = adapter.sign(&voter_key, data).await.expect("signs");
    let digest = sha256d::Hash::hash(data).to_byte_array();
    dashcore::signer::verify_hash_signature(&digest, signature.as_slice(), &key.key_hash160)
        .expect("the signature recovers the voting key");
}

/// A key that is not the one at the path (a wrong index, or another
/// wallet's seed) is caught when it is derived: nothing is signed and
/// nothing is broadcast.
#[tokio::test(flavor = "multi_thread")]
async fn should_not_sign_a_vote_when_the_derived_key_is_not_the_voting_key() {
    let (wallet, signer) = wallet_and_signer().await;
    let registered = block_in_place(|| voting_key_hash(&wallet, 0));
    let wrong_index = MasternodeVotingKey {
        index: 1,
        path: provider_voting_key_path(wallet.network(), 1).unwrap(),
        key_hash160: registered,
    };
    let sdk = sdk_with_voter_nonce(&registered).await;

    let refused =
        execute_masternode_vote(&sdk, PRO_TX_HASH, &wrong_index, &dpns_vote(), &signer).await;

    let Err(PlatformWalletError::Sdk(error)) = &refused else {
        panic!("{refused:?}");
    };
    assert!(error.to_string().contains("does not match"), "{error}");
}

/// A locked wallet: the signer cannot reach its key. The failure keeps
/// the key-unavailable marker the FFI maps to its own result code, and
/// nothing is broadcast.
#[tokio::test(flavor = "multi_thread")]
async fn should_report_the_signing_key_unavailable_when_the_wallet_is_locked() {
    let (wallet, _) = wallet_and_signer().await;
    let key = block_in_place(|| {
        let hash = voting_key_hash(&wallet, 0);
        wallet.masternode_voting_key(Some(&hash), None)
    })
    .expect("voting key");
    let sdk = sdk_with_voter_nonce(&key.key_hash160).await;

    let refused =
        execute_masternode_vote(&sdk, PRO_TX_HASH, &key, &dpns_vote(), &LockedSigner).await;

    assert!(
        matches!(
            &refused,
            Err(PlatformWalletError::Sdk(dash_sdk::Error::Protocol(
                dpp::ProtocolError::Generic(message)
            ))) if message.starts_with(SIGNER_KEY_UNAVAILABLE_PREFIX)
        ),
        "{refused:?}"
    );
}
