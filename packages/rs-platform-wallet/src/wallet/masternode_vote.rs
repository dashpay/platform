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
use key_wallet::bip32::{ChildIndex, ChildNumber, DerivationPath};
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
        let hint = index_hint.filter(|hint| ChildIndex::new(*hint).is_ok());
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
