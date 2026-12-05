mod v0;

use crate::drive::Drive;
use crate::error::drive::DriveError;
use crate::error::Error;
use crate::verify::RootHash;
use dpp::version::PlatformVersion;
use dpp::voting::votes::emergency_switch_vote::EmergencySwitchVote;

impl Drive {
    /// Verifies a proof that an evonode's vote on an emergency switch is what is stored, by
    /// the method version the platform version selects
    /// (`verify.voting.verify_masternode_emergency_switch_vote`, not active before protocol
    /// version 16).
    ///
    /// # Parameters
    /// - `proof`: the proof.
    /// - `masternode_pro_tx_hash`: the evonode.
    /// - `vote`: the vote that was sent.
    /// - `verify_subset_of_proof`: whether the proof may hold more than this flip.
    /// - `platform_version`: the platform version.
    ///
    /// # Returns
    /// The root hash and the proved vote, `None` when the evonode has no stored flip of the
    /// switch. A stored flip that differs from the vote that was sent is an error.
    pub fn verify_masternode_emergency_switch_vote(
        proof: &[u8],
        masternode_pro_tx_hash: [u8; 32],
        vote: &EmergencySwitchVote,
        verify_subset_of_proof: bool,
        platform_version: &PlatformVersion,
    ) -> Result<(RootHash, Option<EmergencySwitchVote>), Error> {
        match platform_version
            .drive
            .methods
            .verify
            .voting
            .verify_masternode_emergency_switch_vote
        {
            Some(0) => Drive::verify_masternode_emergency_switch_vote_v0(
                proof,
                masternode_pro_tx_hash,
                vote,
                verify_subset_of_proof,
                platform_version,
            ),
            Some(version) => Err(Error::Drive(DriveError::UnknownVersionMismatch {
                method: "verify_masternode_emergency_switch_vote".to_string(),
                known_versions: vec![0],
                received: version,
            })),
            None => Err(Error::Drive(DriveError::VersionNotActive {
                method: "verify_masternode_emergency_switch_vote".to_string(),
                known_versions: vec![0],
            })),
        }
    }
}
