use crate::version::drive_versions::drive_state_transition_method_versions::v5::DRIVE_STATE_TRANSITION_METHOD_VERSIONS_V5;
use crate::version::drive_versions::drive_state_transition_method_versions::{
    DriveDocumentFromActionVersions,
    DriveStateTransitionActionConvertToHighLevelOperationsMethodVersions,
    DriveStateTransitionMethodVersions,
};

/// Introduced in protocol v16: `document_replace_transition` 1 and
/// `document_update_price_transition` 2 write a replace and a price update in the name of the
/// stored document's owner, which document permissions let another identity write: the owner
/// keeps the document and keys its `$ownerId` index paths, its storage flags name whoever holds
/// its storage, and the signer's nonce is bumped. A write by the owner is written as before,
/// its storage flags naming the owner, whoever held the storage.
/// `document_from_replace_transition_action` 2 records as `$editorId` the identity writing a
/// replace when that is not the document's owner.
/// `private_document_create_from_shielded_pool_transition` 1 appends to every store a private
/// document create of version 1 names, in its order, where generation 0 appends to the one
/// store a transition of version 0 names. Pool mints and burns use the signed actions digest.
/// `contract_fee_claim_transition` 1 is generation 0, and for the claim of a holding of a
/// contract's fee shares it pays the claimant alone out of the owner pot, adds the same credits
/// to what the shareholders were paid out, writes the holding as the claim leaves it (or removes
/// one with no shares left) and records no last claim. No protocol version admits a contract
/// that declares fee shares, so on a network it gives what generation 0 gives.
/// `share_transfer_transition` `Some(0)` converts a transfer of fee shares, a `share` item of a
/// batch: the signer's contract nonce, then the signer's holding as the transfer leaves it (or
/// its removal when it has no shares left and nothing unclaimed) and the recipient's, and the
/// signer's offer of shares for sale where the transfer leaves it with fewer shares than it
/// offers. No credits move. `share_set_price_transition` `Some(0)` converts an offer of fee
/// shares for sale: the signer's contract nonce, then its offer, written or removed.
/// `share_purchase_transition` `Some(0)` converts a purchase: the buyer's contract nonce, the
/// two holdings as for a transfer, the seller's offer less what was bought (removed at 0), and
/// the price out of the buyer's balance and into the seller's. No protocol version selects fee
/// shares, so no network reaches any of them.
pub const DRIVE_STATE_TRANSITION_METHOD_VERSIONS_V6: DriveStateTransitionMethodVersions =
    DriveStateTransitionMethodVersions {
        convert_to_high_level_operations:
            DriveStateTransitionActionConvertToHighLevelOperationsMethodVersions {
                token_mint_to_pool_transition: 1,
                token_burn_from_pool_transition: 1,
                document_replace_transition: 1, // changed: written in the stored owner's name
                document_update_price_transition: 2, // changed: written in the owner's name
                private_document_create_from_shielded_pool_transition: 1, // changed: appends to every store a transition of version 1 names
                contract_fee_claim_transition: 1, // changed: the claim of a fee share holding pays the claimant alone, adds to what was paid out and writes the holding; no protocol version admits a contract declaring fee shares yet
                share_transfer_transition: Some(0), // changed: a transfer of fee shares bumps the signer's nonce and writes the two holdings, and the signer's offer where the transfer lowers it; no protocol version selects fee shares yet
                share_set_price_transition: Some(0), // changed: an offer of fee shares for sale bumps the signer's nonce and writes or removes its offer; no protocol version selects fee shares yet
                share_purchase_transition: Some(0), // changed: a purchase of fee shares bumps the buyer's nonce, writes the two holdings and the seller's offer and moves the price from the buyer's balance to the seller's; no protocol version selects fee shares yet
                ..DRIVE_STATE_TRANSITION_METHOD_VERSIONS_V5.convert_to_high_level_operations
            },
        document_from_action: DriveDocumentFromActionVersions {
            document_from_replace_transition_action: 2, // changed: records the editor
            ..DRIVE_STATE_TRANSITION_METHOD_VERSIONS_V5.document_from_action
        },
        ..DRIVE_STATE_TRANSITION_METHOD_VERSIONS_V5
    };
