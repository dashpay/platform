package org.dashfoundation.example.ui.tokens

import org.dashfoundation.example.services.tokens.GroupActionProposal

/** What the co-sign screen knows about the signer list. */
internal enum class SignerListState {
    LOADING,

    /** The signers of the open proposal. */
    LOADED,

    /**
     * Platform holds no open proposal of this id: one that is open has at least
     * its proposer's signature, and closing it removes its active signers.
     */
    NOT_OPEN,
    FAILED,
}

/** Whether the acting identity can co-sign a proposal from this screen, and why not. */
internal data class CoSignEligibility(val canSign: Boolean, val buttonLabel: String, val disabledReason: String?)

/**
 * Whether the acting identity can co-sign [proposal]. Port of `canCoSign`,
 * `coSignButtonLabel` and `coSignDisabledReason` of `CoSignProposalView.swift`.
 *
 * A configuration update asks for more than the other types: Rust must have
 * returned the change to send back, the proposer signed by proposing, and the
 * signer list must be loaded, since Platform charges for a second signature it
 * refuses.
 */
internal fun coSignEligibility(
    proposal: GroupActionProposal,
    isMember: Boolean,
    hasSigned: Boolean,
    isProposer: Boolean,
    signers: SignerListState,
): CoSignEligibility {
    val label = when {
        hasSigned -> "Already signed"
        !isMember -> "Not a group member"
        proposal.isConfigUpdate && isProposer -> "Already signed"
        isProposer -> "Re-sign as proposer"
        else -> "Co-sign"
    }
    val reason = when {
        !isMember -> "Only members of the gating group can sign."
        hasSigned -> "You already signed this proposal."
        proposal.isConfigUpdate -> when {
            proposal.proposedConfigChange == null ->
                "This configuration change can't be co-signed from this app."
            isProposer -> "You signed this proposal by proposing it."
            signers == SignerListState.LOADING -> "Checking who signed this proposal."
            signers == SignerListState.NOT_OPEN ->
                "This proposal is no longer open. Go back and refresh the pending group actions."
            signers == SignerListState.FAILED ->
                "The signer list could not be loaded, so it is unknown whether you already signed."
            else -> null
        }
        !proposal.isCoSignSupported -> "This proposal type isn't supported by the co-sign UI yet."
        else -> null
    }
    return CoSignEligibility(canSign = reason == null, buttonLabel = label, disabledReason = reason)
}
