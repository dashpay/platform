use super::WithdrawalDestinationKey;
use crate::drive::identity::key::fetch::{
    IdentityKeysRequest, KeyIDIdentityPublicKeyPairBTreeMap, KeyRequestType,
};
use crate::drive::Drive;
use crate::error::{drive::DriveError, Error};
use dpp::block::epoch::Epoch;
use dpp::fee::fee_result::FeeResult;
use dpp::identity::identity_public_key::accessors::v0::IdentityPublicKeyGettersV0;
use grovedb::TransactionArg;
use platform_version::version::PlatformVersion;

impl Drive {
    pub(super) fn fetch_withdrawal_destination_key_v1(
        &self,
        identity_id: [u8; 32],
        epoch: &Epoch,
        transaction: TransactionArg,
        platform_version: &PlatformVersion,
    ) -> Result<(WithdrawalDestinationKey, FeeResult), Error> {
        let max = platform_version
            .system_limits
            .max_transfer_keys_read_for_withdrawal
            .ok_or(Error::Drive(DriveError::CorruptedCodeExecution(
                "fetch_withdrawal_destination_key 1 needs max_transfer_keys_read_for_withdrawal",
            )))?;
        let limit = max
            .checked_add(1)
            .ok_or(Error::Drive(DriveError::CorruptedCodeExecution(
                "fetch_withdrawal_destination_key limit overflow",
            )))?;
        // References are ordered by varint bytes. Only a complete set can establish
        // the highest numeric id, so refuse if the extra reference exists.
        let (keys, fee): (KeyIDIdentityPublicKeyPairBTreeMap, FeeResult) = self
            .fetch_identity_keys_with_costs(
                IdentityKeysRequest {
                    identity_id,
                    request_type: KeyRequestType::RecentWithdrawalKeys,
                    limit: Some(limit),
                    offset: None,
                },
                epoch,
                transaction,
                platform_version,
            )?;
        let destination = if keys.len() > usize::from(max) {
            WithdrawalDestinationKey::TooManyTransferKeys
        } else if let Some(key) = keys.values().rev().find(|key| !key.is_disabled()) {
            WithdrawalDestinationKey::Key(key.clone())
        } else if let Some((&id, _)) = keys.last_key_value() {
            WithdrawalDestinationKey::Disabled(id)
        } else {
            WithdrawalDestinationKey::NoTransferKey
        };
        Ok((destination, fee))
    }
}
