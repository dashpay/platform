use crate::validation::SimpleConsensusValidationResult;
use crate::ProtocolError;
use dashcore::Network;
use platform_version::version::PlatformVersion;

/// A node's stateless structure rules for a transition. They read the transition, the network and
/// the version tables alone, so a client gets the node's verdict for this stage. The node may
/// refuse the transition on other grounds before it reaches them.
pub trait StateTransitionBaseStructureValidation {
    /// Returns the consensus verdict, or a protocol error if the rules cannot be selected or run.
    fn validate_base_structure(
        &self,
        network: Network,
        platform_version: &PlatformVersion,
    ) -> Result<SimpleConsensusValidationResult, ProtocolError>;
}
