use crate::drive::votes::emergency_switch::paths::emergency_switch_flip_path_query;
use crate::drive::Drive;
use crate::error::proof::ProofError;
use crate::error::Error;
use crate::verify::bounded_decode::decode_emergency_switch_flip;
use crate::verify::RootHash;
use dpp::voting::votes::emergency_switch_vote::EmergencySwitchVote;
use grovedb::GroveDb;
use platform_version::version::PlatformVersion;

impl Drive {
    /// Version 0: the one key of the evonode's flip of the switch, present or proved absent.
    #[inline(always)]
    pub(super) fn verify_masternode_emergency_switch_vote_v0(
        proof: &[u8],
        masternode_pro_tx_hash: [u8; 32],
        vote: &EmergencySwitchVote,
        verify_subset_of_proof: bool,
        platform_version: &PlatformVersion,
    ) -> Result<(RootHash, Option<EmergencySwitchVote>), Error> {
        let path_query = emergency_switch_flip_path_query(vote.switch(), &masternode_pro_tx_hash);
        let (root_hash, mut proved_key_values) = if verify_subset_of_proof {
            GroveDb::verify_subset_query_with_absence_proof(
                proof,
                &path_query,
                &platform_version.drive.grove_version,
            )?
        } else {
            GroveDb::verify_query_with_absence_proof(
                proof,
                &path_query,
                &platform_version.drive.grove_version,
            )?
        };
        if proved_key_values.len() != 1 {
            return Err(Error::Proof(ProofError::TooManyElements(
                "expected one emergency switch flip",
            )));
        }
        let (_, _, maybe_element) = proved_key_values.remove(0);
        let maybe_vote = maybe_element
            .map(|element| {
                let flip = decode_emergency_switch_flip(&element.into_item_bytes()?)?;
                let proved_vote = EmergencySwitchVote::new(vote.switch(), flip.flipped());
                if &proved_vote != vote {
                    Err(Error::Proof(ProofError::IncorrectProof(format!(
                        "returned vote {:?} does not match the vote that was sent {:?}",
                        proved_vote, vote
                    ))))
                } else {
                    Ok::<EmergencySwitchVote, Error>(proved_vote)
                }
            })
            .transpose()?;
        Ok((root_hash, maybe_vote))
    }
}
