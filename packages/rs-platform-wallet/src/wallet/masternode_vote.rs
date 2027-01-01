//! Cast a masternode vote signed with the wallet's own HD voting key.

use crate::WalletResult;
use dash_sdk::platform::transition::masternode_vote_keys::{
    put_masternode_vote_with_wait_result, MasternodeVoteFailure, VotingKeyProblem,
};
use dash_sdk::Sdk;
use dashcore::hashes::hash160;
use dashcore::{Network, ProTxHash};
use dpp::voting::votes::Vote;
use key_wallet::account::AccountType;
use key_wallet::bip32::{ChildIndex, ChildNumber, DerivationPath};
use key_wallet::signer::{Signer as CoreSigner, SignerMethod};

use crate::error::PlatformWalletError;
use crate::wallet::masternode_withdrawal::DerivedKeyIdentitySigner;
use crate::wallet::platform_wallet::PlatformWallet;
use crate::wallet::provider_key_at_index::{ProviderKeyKind, PROVIDER_KEY_WINDOW};
use crate::write_evidence::{WriteStep, Written};

/// The wallet's `ProviderVotingKeys` key a masternode registered as its
/// voting key.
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
    /// The wallet's voting key whose hash160 is `voting_key_hash`, the voting key hash the
    /// masternode has on record. Seedless: the public keys are derived from the
    /// `ProviderVotingKeys` account xpub and their hash160s compared.
    ///
    /// `index_hint` is an index the caller already knows for this key (a previous call's result, or
    /// the host's own address join). It is VERIFIED, never trusted: the key at that index is
    /// derived and compared first. Without a hint, or if the hint does not match or is not an index
    /// the account can derive (a hardened one), the indices the voting pool holds
    /// ([`Self::provider_voting_tracked_window`]) are scanned, and never fewer than the first 20.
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
    ) -> WalletResult<MasternodeVotingKey> {
        let target = voting_key_hash.ok_or_else(|| {
            PlatformWalletError::InvalidParameter(
                "masternode has no voting key hash on record".to_string(),
            )
        })?;
        let not_in_wallet = || PlatformWalletError::MasternodeVotingKeyNotInWallet {
            voting_key_hash: *target,
        };
        let network = self.network();

        let hint = index_hint.filter(|hint| ChildIndex::new(*hint).is_ok());
        let scan = self
            .provider_voting_tracked_window()?
            .max(PROVIDER_KEY_WINDOW);
        for index in hint.into_iter().chain(0..scan) {
            match self.voting_key_matches_at(index, target)? {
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

    fn voting_key_matches_at(
        &self,
        index: u32,
        voting_key_hash: &[u8; 20],
    ) -> WalletResult<Option<bool>> {
        let derived =
            match self.derive_provider_key_at_index(ProviderKeyKind::Voting, index, None, false) {
                Ok(derived) => derived,
                Err(PlatformWalletError::AddressNotFound(_)) => return Ok(None),
                Err(e) => return Err(e),
            };
        let hash: [u8; 20] = hash160::Hash::hash(&derived.public_key_bytes).to_byte_array();
        Ok(Some(&hash == voting_key_hash))
    }

    /// Sign `vote` for the masternode `pro_tx_hash` (stored WIRE order, as the masternode list
    /// returns it) with the wallet's voting key `voting_key`, derived through `signer`, broadcast
    /// it, and return the vote Platform recorded, as proved.
    ///
    /// The signer re-checks the key it derived against `voting_key.key_hash160` before it emits a
    /// signature, so a wrong index or a wrong seed never signs.
    ///
    /// A failure after the broadcast (the SDK's unconfirmed result) leaves the vote possibly
    /// recorded. Read the masternode's vote on the poll before voting again: Platform refuses a
    /// repeat of the recorded choice (`MasternodeVoteAlreadyPresentError`), and every changed
    /// choice counts against the masternode's vote changes.
    ///
    /// Returns the recorded vote with what the wait for it established
    /// ([`WriteStep::MasternodeVote`]).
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
    ) -> WalletResult<Written<Vote>> {
        execute_masternode_vote(self.sdk(), pro_tx_hash, voting_key, vote, signer).await
    }
}

async fn execute_masternode_vote<S: CoreSigner + ?Sized + Sync>(
    sdk: &Sdk,
    pro_tx_hash: [u8; 32],
    voting_key: &MasternodeVotingKey,
    vote: &Vote,
    signer: &S,
) -> WalletResult<Written<Vote>> {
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

    put_masternode_vote_with_wait_result(
        sdk,
        vote,
        pro_tx_hash,
        &voting_key.key_hash160,
        &identity_signer,
        None,
    )
    .await
    .map(|waited| Written::waited(WriteStep::MasternodeVote, waited))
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

fn provider_voting_key_path(network: Network, index: u32) -> WalletResult<DerivationPath> {
    let base = AccountType::ProviderVotingKeys.derivation_path(network);
    let child = ChildIndex::new(index)
        .map(ChildNumber::Normal)
        .map_err(|e| {
            PlatformWalletError::KeyDerivation(format!("voting key index {index}: {e}"))
        })?;
    Ok(base.child(child))
}

#[cfg(test)]
mod tests;
