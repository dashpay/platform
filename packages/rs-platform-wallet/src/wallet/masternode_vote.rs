//! Cast a masternode vote signed with the wallet's own HD voting key (`m/9'/coin'/3'/1'/index`).

use crate::error::PlatformWalletError;
use crate::wallet::masternode_withdrawal::DerivedKeyIdentitySigner;
use crate::wallet::platform_wallet::PlatformWallet;
use crate::wallet::provider_key_at_index::{ProviderKeyKind, PROVIDER_KEY_WINDOW};
use dash_sdk::platform::transition::masternode_vote_keys::{
    put_masternode_vote, MasternodeVoteFailure, VotingKeyProblem,
};
use dash_sdk::Sdk;
use dashcore::ProTxHash;
use dpp::voting::votes::Vote;
use key_wallet::bip32::DerivationPath;
use key_wallet::signer::{Signer as CoreSigner, SignerMethod};

/// Wallet-held `ProviderVotingKeys` key resolved by [`PlatformWallet::masternode_voting_key`].
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct MasternodeVotingKey {
    pub index: u32,
    pub path: DerivationPath,
    pub key_hash160: [u8; 20],
}

impl PlatformWallet {
    /// Seedless lookup of the wallet's voting key whose hash160 equals `voting_key_hash`.
    /// Verifies `index_hint` first (skipping invalid/hardened hints), then scans the tracked
    /// voting pool window (floored at [`PROVIDER_KEY_WINDOW`]). Blocking.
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
        let scan =
            self.provider_key_tracked_window(ProviderKeyKind::Voting, PROVIDER_KEY_WINDOW)?;
        let (index, path) = self
            .find_ecdsa_provider_key(ProviderKeyKind::Voting, target, scan, index_hint)?
            .ok_or(PlatformWalletError::MasternodeVotingKeyNotInWallet {
                voting_key_hash: *target,
            })?;
        Ok(MasternodeVotingKey {
            index,
            path,
            key_hash160: *target,
        })
    }

    /// Sign and broadcast `vote` for `pro_tx_hash` (wire order) with `voting_key` via `signer`,
    /// returning the proved vote recorded by Platform.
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
        MasternodeVoteFailure::VotingKey(VotingKeyProblem::NoVoterIdentity {
            pro_tx_hash,
            expected_voter_identity,
        }) => PlatformWalletError::InvalidIdentityData(format!(
            "Platform holds no voter identity {expected_voter_identity} for masternode {pro_tx_hash}"
        )),
        MasternodeVoteFailure::VotingKey(VotingKeyProblem::NoUsableVotingKey {
            voter_identity,
        }) => PlatformWalletError::InvalidIdentityData(format!(
            "voter identity {voter_identity} has no enabled voting key for this voting address"
        )),
        MasternodeVoteFailure::Broadcast(error) => PlatformWalletError::Sdk(*error),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::error::SIGNER_KEY_UNAVAILABLE_PREFIX;
    use crate::test_support::{funded_wallet_manager, platform_wallet_in, WalletSigner};
    use crate::wallet::provider_key_at_index::provider_ecdsa_key_path;
    use async_trait::async_trait;
    use dash_sdk::platform::transition::masternode_vote_keys::{
        voter_identity_id, voter_identity_voting_key,
    };
    use dash_sdk::query_types::IdentityNonceFetcher;
    use dashcore::crypto::ecdsa::{EcdsaPublicKey, EcdsaSignature};
    use dashcore::hashes::{hash160, sha256d};
    use dashcore::Network;
    use dpp::identity::signer::Signer as IdentitySigner;
    use dpp::platform_value::{Identifier, Value};
    use dpp::voting::vote_choices::resource_vote_choice::ResourceVoteChoice;
    use dpp::voting::vote_polls::contested_document_resource_vote_poll::ContestedDocumentResourceVotePoll;
    use dpp::voting::vote_polls::VotePoll;
    use dpp::voting::votes::resource_vote::v0::ResourceVoteV0;
    use dpp::voting::votes::resource_vote::ResourceVote;
    use key_wallet::account::StandardAccountType;
    use tokio::task::block_in_place;

    const PRO_TX_HASH: [u8; 32] = [0x21; 32];
    async fn wallet_and_signer() -> (PlatformWallet, WalletSigner) {
        let (wm, wid, _, signer) = funded_wallet_manager(StandardAccountType::BIP44Account).await;
        (platform_wallet_in(wm, wid).await, signer)
    }
    fn voting_key_hash(wallet: &PlatformWallet, index: u32) -> [u8; 20] {
        let d = wallet
            .derive_provider_key_at_index(ProviderKeyKind::Voting, index, None, false)
            .expect("voting pubkey");
        hash160::Hash::hash(&d.public_key_bytes).to_byte_array()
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
    async fn sdk_with_voter_nonce(voting_key_hash: &[u8; 20]) -> Sdk {
        let mut display = PRO_TX_HASH;
        display.reverse();
        let voter = voter_identity_id(ProTxHash::from_byte_array(display), voting_key_hash);
        let mut sdk = dash_sdk::SdkBuilder::new_mock().build().expect("mock sdk");
        sdk.mock()
            .expect_fetch(voter, Some(IdentityNonceFetcher(0)))
            .await
            .expect("nonce expectation");
        sdk
    }
    struct LockedSigner;
    #[async_trait]
    impl CoreSigner for LockedSigner {
        type Error = String;
        fn supported_methods(&self) -> &[SignerMethod] {
            &[SignerMethod::Digest]
        }
        async fn sign_ecdsa(
            &self,
            _: &DerivationPath,
            _: [u8; 32],
        ) -> Result<(EcdsaSignature, EcdsaPublicKey), Self::Error> {
            Err(format!("{SIGNER_KEY_UNAVAILABLE_PREFIX}no mnemonic"))
        }
        async fn public_key(&self, _: &DerivationPath) -> Result<EcdsaPublicKey, Self::Error> {
            Err(format!("{SIGNER_KEY_UNAVAILABLE_PREFIX}no mnemonic"))
        }
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn should_resolve_voting_key_by_hint_or_scan_and_reject_missing_or_foreign() {
        let (wallet, _) = wallet_and_signer().await;
        let net = wallet.network();
        let vp = |i| provider_ecdsa_key_path(ProviderKeyKind::Voting, net, i).unwrap();
        assert_eq!(
            provider_ecdsa_key_path(ProviderKeyKind::Voting, Network::Mainnet, 4)
                .unwrap()
                .to_string(),
            "m/9'/5'/3'/1'/4"
        );
        assert_eq!(
            provider_ecdsa_key_path(ProviderKeyKind::Voting, Network::Testnet, 0)
                .unwrap()
                .to_string(),
            "m/9'/1'/3'/1'/0"
        );
        block_in_place(|| {
            let far_idx = 4100;
            let far_hash = voting_key_hash(&wallet, far_idx);
            let found = wallet
                .masternode_voting_key(Some(&far_hash), Some(far_idx))
                .unwrap();
            assert_eq!((found.index, found.path), (far_idx, vp(far_idx)));
            let win = wallet
                .provider_voting_tracked_window()
                .unwrap()
                .max(PROVIDER_KEY_WINDOW);
            let scan_idx = win - 1;
            let scan_hash = voting_key_hash(&wallet, scan_idx);
            for hint in [None, Some(scan_idx + 7), Some(0x8000_0000), Some(u32::MAX)] {
                let f = wallet
                    .masternode_voting_key(Some(&scan_hash), hint)
                    .unwrap();
                assert_eq!((f.index, f.key_hash160), (scan_idx, scan_hash));
            }
            let foreign = [0x99u8; 20];
            for hint in [None, Some(0)] {
                assert!(matches!(
                    wallet.masternode_voting_key(Some(&foreign), hint),
                    Err(PlatformWalletError::MasternodeVotingKeyNotInWallet { voting_key_hash })
                        if voting_key_hash == foreign
                ));
            }
            assert!(matches!(
                wallet.masternode_voting_key(None, Some(0)),
                Err(PlatformWalletError::InvalidParameter(_))
            ));
        });
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn should_sign_with_matching_voting_key_and_reject_mismatch_or_locked_signer() {
        let (wallet, signer) = wallet_and_signer().await;
        let key = block_in_place(|| {
            let h = voting_key_hash(&wallet, 2);
            wallet.masternode_voting_key(Some(&h), Some(2))
        })
        .unwrap();
        let adapter = DerivedKeyIdentitySigner {
            signer: &signer,
            path: key.path.clone(),
            expected_key_hash160: key.key_hash160,
        };
        let voter_key = voter_identity_voting_key(&key.key_hash160);
        assert!(adapter.can_sign_with(&voter_key));
        let data = b"masternode vote signable bytes";
        let sig = adapter.sign(&voter_key, data).await.unwrap();
        let digest = sha256d::Hash::hash(data).to_byte_array();
        dashcore::signer::verify_hash_signature(&digest, sig.as_slice(), &key.key_hash160).unwrap();
        let reg = block_in_place(|| voting_key_hash(&wallet, 0));
        let wrong = MasternodeVotingKey {
            index: 1,
            path: provider_ecdsa_key_path(ProviderKeyKind::Voting, wallet.network(), 1).unwrap(),
            key_hash160: reg,
        };
        let sdk = sdk_with_voter_nonce(&reg).await;
        let err = execute_masternode_vote(&sdk, PRO_TX_HASH, &wrong, &dpns_vote(), &signer)
            .await
            .unwrap_err();
        assert!(
            matches!(&err, PlatformWalletError::Sdk(e) if e.to_string().contains("does not match"))
        );
        let key0 = block_in_place(|| wallet.masternode_voting_key(Some(&reg), None)).unwrap();
        let sdk = sdk_with_voter_nonce(&key0.key_hash160).await;
        let err = execute_masternode_vote(&sdk, PRO_TX_HASH, &key0, &dpns_vote(), &LockedSigner)
            .await
            .unwrap_err();
        assert!(matches!(
            &err,
            PlatformWalletError::Sdk(dash_sdk::Error::Protocol(dpp::ProtocolError::Generic(msg)))
                if msg.starts_with(SIGNER_KEY_UNAVAILABLE_PREFIX)
        ));
    }
}
