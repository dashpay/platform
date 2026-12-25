use super::WithdrawalDestinationKey;
use crate::drive::identity::key::fetch::{
    IdentityKeysRequest, KeyIDIdentityPublicKeyPairBTreeMap, KeyRequestType,
};
use crate::drive::Drive;
use crate::error::Error;
use dpp::identity::identity_public_key::accessors::v0::IdentityPublicKeyGettersV0;
use dpp::identity::IdentityPublicKey;
use grovedb::TransactionArg;
use platform_version::version::PlatformVersion;

impl Drive {
    pub(super) fn fetch_withdrawal_destination_key_v0(
        &self,
        identity_id: [u8; 32],
        transaction: TransactionArg,
        platform_version: &PlatformVersion,
    ) -> Result<WithdrawalDestinationKey, Error> {
        // The last reference is chosen in encoded order. Only the fallback window
        // is sorted by numeric key id, even when the two orders disagree.
        let first: Option<IdentityPublicKey> = self.fetch_identity_keys(
            IdentityKeysRequest {
                identity_id,
                request_type: KeyRequestType::RecentWithdrawalKeys,
                limit: Some(1),
                offset: None,
            },
            transaction,
            platform_version,
        )?;
        let Some(key) = first else {
            return Ok(WithdrawalDestinationKey::NoTransferKey);
        };
        if !key.is_disabled() {
            return Ok(WithdrawalDestinationKey::Key(key));
        }
        let other_keys: KeyIDIdentityPublicKeyPairBTreeMap = self.fetch_identity_keys(
            IdentityKeysRequest {
                identity_id,
                request_type: KeyRequestType::RecentWithdrawalKeys,
                limit: Some(5),
                offset: Some(1),
            },
            transaction,
            platform_version,
        )?;
        Ok(other_keys
            .into_values()
            .rev()
            .find(|key| !key.is_disabled())
            .map(WithdrawalDestinationKey::Key)
            .unwrap_or(WithdrawalDestinationKey::Disabled(key.id())))
    }
}
