use crate::Error;
use dpp::consensus::basic::state_transition::StateTransitionNotActiveError;
use dpp::consensus::ConsensusError;
use dpp::dashcore::Network;
use dpp::state_transition::batch_transition::accessors::DocumentsBatchTransitionAccessorsV0;
use dpp::state_transition::batch_transition::batched_transition::token_transition::TokenTransitionV0Methods;
use dpp::state_transition::batch_transition::batched_transition::{
    BatchedTransitionRef, TokenTransition,
};
use dpp::state_transition::batch_transition::token_base_transition::v0::v0_methods::TokenBaseTransitionV0Methods;
use dpp::state_transition::batch_transition::token_burn_from_pool_transition::validate_structure::TokenBurnFromPoolTransitionStructureValidation;
use dpp::state_transition::batch_transition::token_mint_to_pool_transition::validate_structure::TokenMintToPoolTransitionStructureValidation;
use dpp::state_transition::batch_transition::BatchTransition;
use dpp::state_transition::errors::StateTransitionError;
use dpp::state_transition::public_key_in_creation::IdentityPublicKeyInCreation;
use dpp::state_transition::split_form::StateTransitionForm;
use dpp::state_transition::{StateTransition, StateTransitionBaseStructureValidation};
use dpp::validation::SimpleConsensusValidationResult;
use dpp::version::PlatformVersion;
use dpp::ProtocolError;
use std::collections::BTreeMap;
use tracing::debug;

pub(super) fn consensus_refusal(
    answer: Result<SimpleConsensusValidationResult, ProtocolError>,
) -> Option<Error> {
    match answer {
        Ok(result) => {
            let mut errors = result.errors.into_iter();
            let first = errors.next()?;
            for error in errors {
                debug!(%error, "Additional local structure refusal");
            }
            Some(first.into())
        }
        Err(error @ ProtocolError::ConsensusError(_)) => Some(Error::Protocol(error)),
        Err(error) => {
            debug!(%error, "Cannot judge transition structure locally");
            None
        }
    }
}

/// Match the node's decoding error, including the boundary of an expired format.
pub(super) fn active_version_refusal(
    transition: &StateTransition,
    platform_version: &PlatformVersion,
) -> Option<Error> {
    let Err(ProtocolError::StateTransitionError(
        StateTransitionError::StateTransitionIsNotActiveError {
            state_transition_type,
            active_version_range,
            current_protocol_version,
        },
    )) = transition.check_active_version(platform_version)
    else {
        return None;
    };
    let required = if current_protocol_version > *active_version_range.end() {
        *active_version_range.end()
    } else {
        *active_version_range.start()
    };
    Some(
        ConsensusError::from(StateTransitionNotActiveError::new(
            state_transition_type,
            current_protocol_version,
            required,
        ))
        .into(),
    )
}

/// Group action ids in split form commit to the bundle in the content.
/// Indices include documents and non-group members as well.
///
/// A member whose digest cannot be computed is refused as the node refuses it, by its own
/// structure; `Err(None)` when that structure gives no verdict.
fn split_group_digests(
    batch: &BatchTransition,
    platform_version: &PlatformVersion,
) -> Result<BTreeMap<usize, [u8; 32]>, Option<Error>> {
    let mut digests = BTreeMap::new();
    for (index, member) in batch.transitions_iter().enumerate() {
        let BatchedTransitionRef::Token(token) = member else {
            continue;
        };
        if token.base().using_group_info().is_none() {
            continue;
        }
        let digest = match token {
            TokenTransition::MintToPool(mint) => mint
                .split_bundle_digest()
                .map_err(|_| consensus_refusal(mint.validate_structure(platform_version)))?,
            TokenTransition::BurnFromPool(burn) => burn
                .split_bundle_digest()
                .map_err(|_| consensus_refusal(burn.validate_structure(platform_version)))?,
            _ => continue,
        };
        digests.insert(index, digest);
    }
    Ok(digests)
}

fn base_refusal(
    transition: &StateTransition,
    form: StateTransitionForm,
    network: Option<Network>,
    platform_version: &PlatformVersion,
) -> Option<Error> {
    if let (StateTransition::Batch(batch), StateTransitionForm::Split) = (transition, form) {
        let digests = match split_group_digests(batch, platform_version) {
            Ok(digests) => digests,
            Err(refusal) => return refusal,
        };
        return consensus_refusal(
            batch.validate_base_structure_with_group_digests(Some(&digests), platform_version),
        );
    }
    let judge =
        |network| consensus_refusal(transition.validate_base_structure(network, platform_version));
    refusal_on_network(network, judge)
}

pub(super) fn refusal_on_network(
    network: Option<Network>,
    judge: impl Fn(Network) -> Option<Error>,
) -> Option<Error> {
    if let Some(network) = network {
        return judge(network);
    }
    let refusal = judge(Network::Mainnet)?;
    // The SDK's default network is not evidence that the caller is
    // submitting to mainnet. A single accepting network rules out refusal.
    for network in [Network::Testnet, Network::Devnet, Network::Regtest] {
        judge(network)?;
    }
    Some(refusal)
}

pub(super) fn structure_refusal(
    transition: &StateTransition,
    form: StateTransitionForm,
    network: Option<Network>,
    platform_version: &PlatformVersion,
) -> Option<Error> {
    active_version_refusal(transition, platform_version)
        .or_else(|| base_refusal(transition, form, network, platform_version))
        .or_else(|| match transition {
            StateTransition::IdentityCreate(_)
            | StateTransition::IdentityCreateFromAddresses(_)
            | StateTransition::IdentityCreateFromShieldedPool(_) => consensus_refusal(
                IdentityPublicKeyInCreation::validate_identity_public_keys_structure(
                    transition.public_keys_in_creation(),
                    true,
                    platform_version,
                ),
            ),
            _ => None,
        })
}

/// Check base structure offline at the supplied version, without checking
/// activation or new identity keys. Prefer [`crate::Sdk::ensure_valid_state_transition`]
/// when the network can confirm a refusal.
///
/// `Ok` means nothing was found to refuse, not that the node accepts the transition: a rule
/// this build cannot run is left to the node.
pub fn ensure_valid_state_transition_structure(
    transition: &StateTransition,
    platform_version: &PlatformVersion,
) -> Result<(), Error> {
    if let Some(error) = base_refusal(
        transition,
        StateTransitionForm::Legacy,
        None,
        platform_version,
    ) {
        if matches!(transition, StateTransition::Batch(_))
            && base_refusal(
                transition,
                StateTransitionForm::Split,
                None,
                platform_version,
            )
            .is_none()
        {
            return Ok(());
        }
        return Err(error);
    }
    Ok(())
}
