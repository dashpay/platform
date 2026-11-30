//! Cast a masternode vote signed with the wallet's own HD voting key.
//!
//! A masternode votes on Platform with the key its ProRegTx / ProUpRegTx
//! registered as the voting key. When that key is one of this wallet's
//! `ProviderVotingKeys` (`m/9'/coin'/3'/1'/index`), the wallet can sign the
//! vote itself, so the private key never leaves Rust: the host names the
//! masternode, the vote poll and the choice, and gets the recorded vote back.
//!
//! Everything that decides *which* key signs lives here, so the FFI and the
//! apps only marshal:
//!
//! 1. [`PlatformWallet::masternode_voting_key`] (sync, no network, no seed)
//!    finds the wallet's voting key whose hash160 is the masternode's
//!    registered voting key hash, or refuses.
//! 2. [`PlatformWallet::masternode_cast_vote`] (async) signs the vote with
//!    that key through a [`key_wallet::signer::Signer`] (on iOS the
//!    mnemonic-resolver-backed signer, so the seed never becomes resident),
//!    broadcasts it and waits for the vote Platform recorded.
//!
//! What stays Platform's to refuse: a voter identity that does not exist or
//! whose voting key is disabled, a poll that does not exist or is closed, a
//! contender that is not in the contest, and a masternode that used up its
//! vote changes.

use dash_sdk::platform::transition::masternode_vote_keys::{
    put_masternode_vote, MasternodeVoteFailure, VotingKeyProblem,
};
use dash_sdk::Sdk;
use dashcore::hashes::hash160;
use dashcore::{Network, ProTxHash};
use dpp::voting::votes::Vote;
use key_wallet::account::AccountType;
use key_wallet::bip32::{ChildNumber, DerivationPath};
use key_wallet::signer::{Signer as CoreSigner, SignerMethod};

use crate::error::PlatformWalletError;
use crate::wallet::masternode_withdrawal::DerivedKeyIdentitySigner;
use crate::wallet::platform_wallet::PlatformWallet;
use crate::wallet::provider_key_at_index::{ProviderKeyKind, PROVIDER_KEY_WINDOW};

/// The wallet's `ProviderVotingKeys` key a masternode registered as its
/// voting key. Produced by [`PlatformWallet::masternode_voting_key`];
/// consumed by [`PlatformWallet::masternode_cast_vote`]. Built only by the
/// wallet, so the index, the path and the hash always belong together.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct MasternodeVotingKey {
    /// Index of the key in the wallet's `ProviderVotingKeys` account.
    pub index: u32,
    /// `m/9'/coin'/3'/1'/index`.
    pub path: DerivationPath,
    /// hash160 of the compressed voting public key: the masternode's
    /// registered voting key hash, and the data of the voter identity's key.
    pub key_hash160: [u8; 20],
}

impl PlatformWallet {
    /// The wallet's voting key whose hash160 is `voting_key_hash`, the voting
    /// key hash the masternode has on record. Seedless: the public keys are
    /// derived from the `ProviderVotingKeys` account xpub and their hash160s
    /// compared.
    ///
    /// `index_hint` is an index the caller already knows for this key (a
    /// previous call's result, or the host's own address join). It is
    /// VERIFIED, never trusted: the key at that index is derived and compared
    /// first. Without a hint, or if the hint does not match or is not an
    /// index the account can derive (a hardened one), the indices the voting
    /// pool holds ([`Self::provider_voting_tracked_window`]) are scanned, and
    /// never fewer than the first 20.
    ///
    /// Blocking (takes the wallet-manager read lock): call from a plain
    /// thread, not from inside the async runtime.
    ///
    /// # Errors
    /// - [`PlatformWalletError::InvalidParameter`]: the masternode has no
    ///   voting key hash on record (`voting_key_hash` is `None`).
    /// - [`PlatformWalletError::MasternodeVotingKeyNotInWallet`]: no voting
    ///   key of this wallet has that hash, or the wallet has no
    ///   `ProviderVotingKeys` account.
    pub fn masternode_voting_key(
        &self,
        voting_key_hash: Option<&[u8; 20]>,
        index_hint: Option<u32>,
    ) -> Result<MasternodeVotingKey, PlatformWalletError> {
        let target = voting_key_hash.ok_or_else(|| {
            PlatformWalletError::InvalidParameter(
                "masternode has no voting key hash on record".to_string(),
            )
        })?;
        let not_in_wallet = || PlatformWalletError::MasternodeVotingKeyNotInWallet {
            voting_key_hash: *target,
        };
        let network = self.network();

        // Voting keys are non-hardened children: a hint that is not one
        // names no key, so it is skipped like any other stale hint.
        let hint = index_hint.filter(|hint| ChildNumber::from_normal_idx(*hint).is_ok());
        // At least the provider-key floor every lookup scans: a restored wallet's
        // voting pool may not have reached the registered key's index yet.
        let scan = self
            .provider_voting_tracked_window()?
            .max(PROVIDER_KEY_WINDOW);
        for index in hint.into_iter().chain(0..scan) {
            match self.voting_key_matches_at(index, target)? {
                // No provider-voting-keys account at all: nothing to match.
                None => return Err(not_in_wallet()),
                Some(true) => {
                    return Ok(MasternodeVotingKey {
                        index,
                        path: provider_voting_key_path(network, index)?,
                        key_hash160: *target,
                    })
                }
                Some(false) => {}
            }
        }
        Err(not_in_wallet())
    }

    /// `Some(matches)` for the voting key derived at `index`; `None` when the
    /// wallet has no provider-voting-keys account to derive from.
    fn voting_key_matches_at(
        &self,
        index: u32,
        voting_key_hash: &[u8; 20],
    ) -> Result<Option<bool>, PlatformWalletError> {
        let derived =
            match self.derive_provider_key_at_index(ProviderKeyKind::Voting, index, None, false) {
                Ok(derived) => derived,
                Err(PlatformWalletError::AddressNotFound(_)) => return Ok(None),
                Err(e) => return Err(e),
            };
        let hash: [u8; 20] = hash160::Hash::hash(&derived.public_key_bytes).to_byte_array();
        Ok(Some(&hash == voting_key_hash))
    }

    /// Sign `vote` for the masternode `pro_tx_hash` (stored WIRE order, as
    /// the masternode list returns it) with the wallet's voting key
    /// `voting_key`, derived through `signer`, broadcast it, and return the
    /// vote Platform recorded, as proved.
    ///
    /// The signer re-checks the key it derived against
    /// `voting_key.key_hash160` before it emits a signature, so a wrong index
    /// or a wrong seed never signs.
    ///
    /// A failure after the broadcast (the SDK's unconfirmed result) leaves the
    /// vote possibly recorded. Read the masternode's vote on the poll before
    /// voting again: Platform refuses a repeat of the recorded choice
    /// (`MasternodeVoteAlreadyPresentError`), and every changed choice counts
    /// against the masternode's vote changes.
    ///
    /// # Errors
    /// - [`PlatformWalletError::InvalidParameter`]: `signer` cannot sign
    ///   digests.
    /// - [`PlatformWalletError::InvalidIdentityData`]: Platform refused the
    ///   voting key, and the voter identity says why (it does not exist, or
    ///   its voting key is disabled).
    /// - [`PlatformWalletError::Sdk`]: every other failure, as the SDK
    ///   reported it. This includes a signer that cannot reach its key (the
    ///   wallet is locked), which keeps its key-unavailable marker, and
    ///   Platform's own refusals with their consensus codes.
    pub async fn masternode_cast_vote<S: CoreSigner + ?Sized + Sync>(
        &self,
        pro_tx_hash: [u8; 32],
        voting_key: &MasternodeVotingKey,
        vote: &Vote,
        signer: &S,
    ) -> Result<Vote, PlatformWalletError> {
        execute_masternode_vote(self.sdk(), pro_tx_hash, voting_key, vote, signer).await
    }
}

/// The network half of [`PlatformWallet::masternode_cast_vote`], taking the
/// SDK directly.
async fn execute_masternode_vote<S: CoreSigner + ?Sized + Sync>(
    sdk: &Sdk,
    pro_tx_hash: [u8; 32],
    voting_key: &MasternodeVotingKey,
    vote: &Vote,
    signer: &S,
) -> Result<Vote, PlatformWalletError> {
    if !signer.supports(SignerMethod::Digest) {
        return Err(PlatformWalletError::InvalidParameter(format!(
            "signer backend cannot sign digests: it advertises {:?}, but a masternode vote \
             requires {:?}",
            signer.supported_methods(),
            SignerMethod::Digest,
        )));
    }

    // Platform names the masternode by the display-order proTxHash.
    let mut display_order = pro_tx_hash;
    display_order.reverse();
    let pro_tx_hash = ProTxHash::from_byte_array(display_order);

    let identity_signer = DerivedKeyIdentitySigner {
        signer,
        path: voting_key.path.clone(),
        expected_key_hash160: voting_key.key_hash160,
    };

    put_masternode_vote(
        sdk,
        vote,
        pro_tx_hash,
        &voting_key.key_hash160,
        &identity_signer,
        None,
    )
    .await
    .map_err(|failure| match failure {
        MasternodeVoteFailure::VotingKey(problem) => {
            PlatformWalletError::InvalidIdentityData(describe_voting_key_problem(&problem))
        }
        MasternodeVoteFailure::Broadcast(error) => PlatformWalletError::Sdk(*error),
    })
}

fn describe_voting_key_problem(problem: &VotingKeyProblem) -> String {
    match problem {
        VotingKeyProblem::NoVoterIdentity {
            pro_tx_hash,
            expected_voter_identity,
        } => format!(
            "Platform refused the vote: it holds no voter identity {expected_voter_identity} \
             for masternode {pro_tx_hash} and this voting key"
        ),
        VotingKeyProblem::NoUsableVotingKey { voter_identity } => format!(
            "Platform refused the vote: the voter identity {voter_identity} has no enabled \
             voting key for this voting address"
        ),
    }
}

/// `m/9'/coin'/3'/1'/index`: the `ProviderVotingKeys` account base path plus
/// the (non-hardened) key index, exactly as the account's address pool
/// derives it.
fn provider_voting_key_path(
    network: Network,
    index: u32,
) -> Result<DerivationPath, PlatformWalletError> {
    let base = AccountType::ProviderVotingKeys
        .derivation_path(network)
        .map_err(|e| PlatformWalletError::KeyDerivation(format!("voting key base path: {e}")))?;
    let child = ChildNumber::from_normal_idx(index).map_err(|e| {
        PlatformWalletError::KeyDerivation(format!("voting key index {index}: {e}"))
    })?;
    Ok(base.child(child))
}

#[cfg(test)]
mod tests {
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
            vote_poll: VotePoll::ContestedDocumentResourceVotePoll(
                ContestedDocumentResourceVotePoll {
                    contract_id: Identifier::new([5; 32]),
                    document_type_name: "domain".into(),
                    index_name: "parentNameAndLabel".into(),
                    index_values: vec![Value::Text("dash".into()), Value::Text("test".into())],
                },
            ),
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
}
