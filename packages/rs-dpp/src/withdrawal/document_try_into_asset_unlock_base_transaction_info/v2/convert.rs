use crate::balances::credits::CREDITS_PER_DUFF;
use crate::document::{Document, DocumentV0Getters};
use crate::system_data_contracts::withdrawals_contract::v3::document_types::withdrawal::{
    properties, REGISTERED_PAYOUT_KIND,
};
use crate::withdrawal::{payout_policy::decode_outputs, WithdrawalTransactionIndex};
use crate::ProtocolError;
use dashcore::transaction::special_transaction::asset_unlock::unqualified_asset_unlock::{
    AssetUnlockBasePayload, AssetUnlockBaseTransactionInfo,
};
use platform_value::btreemap_extensions::BTreeValueMapHelper;
use platform_version::version::PlatformVersion;

impl Document {
    pub(in crate::withdrawal::document_try_into_asset_unlock_base_transaction_info) fn try_into_asset_unlock_base_transaction_info_v2(
        &self,
        transaction_index: WithdrawalTransactionIndex,
        platform_version: &PlatformVersion,
    ) -> Result<AssetUnlockBaseTransactionInfo, ProtocolError> {
        let fields = self.properties();
        let Some(kind) = fields.get_optional_integer::<u8>(properties::KIND)? else {
            return self.try_into_asset_unlock_base_transaction_info_v1(
                transaction_index,
                platform_version,
            );
        };
        if kind != REGISTERED_PAYOUT_KIND {
            return Err(ProtocolError::Generic(format!(
                "unknown withdrawal kind {kind}"
            )));
        }
        let gross: u64 = fields.get_integer(properties::AMOUNT)?;
        let fee: u32 = fields.get_integer(properties::CORE_FEE)?;
        if fee == 0 || !gross.is_multiple_of(CREDITS_PER_DUFF) {
            return Err(ProtocolError::Generic(
                "invalid registered withdrawal amount or fee".to_string(),
            ));
        }
        let net = (gross / CREDITS_PER_DUFF)
            .checked_sub(u64::from(fee))
            .ok_or_else(|| {
                ProtocolError::Generic("registered withdrawal fee exceeds gross amount".to_string())
            })?;
        let output =
            decode_outputs(&fields.get_bytes(properties::OUTPUTS)?, net).map_err(|error| {
                ProtocolError::Generic(format!("invalid registered withdrawal outputs: {error}"))
            })?;

        Ok(AssetUnlockBaseTransactionInfo {
            version: 1,
            lock_time: 0,
            output,
            base_payload: AssetUnlockBasePayload {
                // The queue upgrades this payload to v2 after Core V24 activation.
                version: 1,
                index: transaction_index,
                fee,
            },
        })
    }
}
