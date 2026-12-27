use dpp::identity::{IdentityPublicKey, KeyID};

/// What an identity's TRANSFER keys give a withdrawal that names no output script.
#[derive(Debug, Clone, PartialEq)]
pub enum WithdrawalDestinationKey {
    /// The key whose address the withdrawal pays.
    Key(IdentityPublicKey),
    /// The identity holds no TRANSFER key.
    NoTransferKey,
    /// Every TRANSFER key read is disabled. Names the key the refusal reports.
    Disabled(KeyID),
    /// The identity holds more TRANSFER keys than a withdrawal reads.
    TooManyTransferKeys,
}
