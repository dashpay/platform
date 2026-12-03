use crate::drive::Drive;
use crate::error::{drive::DriveError, Error};
use crate::verify::RootHash;
use dpp::identifier::Identifier;
use dpp::version::PlatformVersion;
use dpp::withdrawal::payout_policy::PayoutPolicy;

impl Drive {
    /// Verifies the payout policy or proves the enrollment tree absent at one root.
    pub fn verify_masternode_payout_policy(
        owner: &Identifier,
        proof: &[u8],
        platform_version: &PlatformVersion,
    ) -> Result<(RootHash, Option<PayoutPolicy>), Error> {
        match platform_version
            .drive
            .methods
            .verify
            .masternode_payout_policy
        {
            Some(0) => Self::verify_masternode_payout_policy_v0(owner, proof, platform_version),
            Some(version) => Err(DriveError::UnknownVersionMismatch {
                method: "verify_masternode_payout_policy".to_string(),
                known_versions: vec![0],
                received: version,
            }
            .into()),
            None => Err(DriveError::VersionNotActive {
                method: "verify_masternode_payout_policy".to_string(),
                known_versions: vec![0],
            }
            .into()),
        }
    }
}
