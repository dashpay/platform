use crate::drive::votes::resolved::votes::resolved_resource_vote::resolve::ResourceVoteResolver;
use crate::drive::votes::resolved::votes::ResolvedVote;
use crate::drive::Drive;
use crate::error::drive::DriveError;
use crate::error::Error;
use dpp::voting::votes::Vote;
use grovedb::TransactionArg;
use platform_version::version::PlatformVersion;

pub trait VoteResolver {
    /// Resolves the contested document resource vote poll information.
    ///
    /// This method fetches the contract, document type name, index name, and index values
    /// required to process a contested document resource vote poll.
    ///
    /// # Parameters
    ///
    /// * `drive`: A reference to the `Drive` object used for database interactions.
    /// * `transaction`: The transaction argument used to ensure consistency during the resolve operation.
    /// * `platform_version`: The platform version to ensure compatibility.
    ///
    /// # Returns
    ///
    /// * `Ok(ContestedDocumentResourceVotePollWithContractInfo)` - The resolved information needed for the vote poll.
    /// * `Err(Error)` - An error if the resolution process fails.
    ///
    /// # Errors
    ///
    /// This method returns an `Error` variant if there is an issue resolving the contested document resource vote poll
    /// information. The specific error depends on the underlying problem encountered during resolution.
    fn resolve(
        &self,
        drive: &Drive,
        transaction: TransactionArg,
        platform_version: &PlatformVersion,
    ) -> Result<ResolvedVote, Error>;

    fn resolve_owned(
        self,
        drive: &Drive,
        transaction: TransactionArg,
        platform_version: &PlatformVersion,
    ) -> Result<ResolvedVote, Error>;
}

/// A yes/no vote is not resolved here: transform_into_action v1 builds its action itself, with
/// the masternode's previous answer, which a resolution from the vote alone would lose (and
/// with it the removal of the previous answer's vote and the count of vote changes).
const YES_NO_VOTE_NOT_RESOLVED: &str =
    "a yes/no vote is resolved with its previous answer, by transform_into_action";

/// A vote on an emergency switch is not resolved here either, for the same reason:
/// transform_into_action v2 builds its action with how many times the evonode changed its flip.
const EMERGENCY_SWITCH_VOTE_NOT_RESOLVED: &str =
    "a vote on an emergency switch is resolved with its change count, by transform_into_action";

/// Nor is a vote about a contract: transform_into_action v3 builds its action with the poll and
/// the vote it replaces.
const CONTRACT_VOTE_NOT_RESOLVED: &str =
    "a vote about a contract is resolved with its poll, by transform_into_action";

impl VoteResolver for Vote {
    fn resolve(
        &self,
        drive: &Drive,
        transaction: TransactionArg,
        platform_version: &PlatformVersion,
    ) -> Result<ResolvedVote, Error> {
        match self {
            Vote::ResourceVote(resource_vote) => Ok(ResolvedVote::ResolvedResourceVote(
                resource_vote.resolve(drive, transaction, platform_version)?,
            )),
            Vote::YesNoVote(_) => Err(Error::Drive(DriveError::CorruptedCodeExecution(
                YES_NO_VOTE_NOT_RESOLVED,
            ))),
            Vote::EmergencySwitchVote(_) => Err(Error::Drive(DriveError::CorruptedCodeExecution(
                EMERGENCY_SWITCH_VOTE_NOT_RESOLVED,
            ))),
            Vote::ContractVote(_) => Err(Error::Drive(DriveError::CorruptedCodeExecution(
                CONTRACT_VOTE_NOT_RESOLVED,
            ))),
        }
    }

    fn resolve_owned(
        self,
        drive: &Drive,
        transaction: TransactionArg,
        platform_version: &PlatformVersion,
    ) -> Result<ResolvedVote, Error> {
        match self {
            Vote::ResourceVote(resource_vote) => Ok(ResolvedVote::ResolvedResourceVote(
                resource_vote.resolve_owned(drive, transaction, platform_version)?,
            )),
            Vote::YesNoVote(_) => Err(Error::Drive(DriveError::CorruptedCodeExecution(
                YES_NO_VOTE_NOT_RESOLVED,
            ))),
            Vote::EmergencySwitchVote(_) => Err(Error::Drive(DriveError::CorruptedCodeExecution(
                EMERGENCY_SWITCH_VOTE_NOT_RESOLVED,
            ))),
            Vote::ContractVote(_) => Err(Error::Drive(DriveError::CorruptedCodeExecution(
                CONTRACT_VOTE_NOT_RESOLVED,
            ))),
        }
    }
}
