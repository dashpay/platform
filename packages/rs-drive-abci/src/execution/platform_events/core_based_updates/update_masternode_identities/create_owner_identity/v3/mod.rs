use crate::error::Error;
use crate::execution::platform_events::core_based_updates::owner_payout_policy::{
    owner_payout_policy, transfer_key_hash,
};
use crate::platform_types::platform::Platform;
use crate::rpc::core::CoreRPCLike;
use dpp::dashcore_rpc::json::MasternodeListItem;
use dpp::identity::accessors::IdentityGettersV0;
use dpp::identity::Identity;
use dpp::version::PlatformVersion;
use dpp::withdrawal::payout_policy::PayoutPolicy;

impl<C: CoreRPCLike> Platform<C> {
    pub(super) fn create_owner_identity_v3(
        masternode: &MasternodeListItem,
        platform_version: &PlatformVersion,
    ) -> Result<Option<(Identity, PayoutPolicy)>, Error> {
        let state = &masternode.state;
        let Some(owner_address) = state.owner_address else {
            if state.payouts.is_some() || state.payout_address.is_some() {
                tracing::warn!(pro_tx_hash = %masternode.pro_tx_hash, "skipping payouts of a masternode without an owner address");
            }
            return Ok(None);
        };
        let policy = owner_payout_policy(
            &masternode.pro_tx_hash,
            state.payout_address.as_ref(),
            state.payouts.as_deref(),
        )?;
        let mut identity = Identity::create_basic_identity(
            Self::get_owner_identifier(masternode)?,
            platform_version,
        )?;
        identity.add_public_keys([Self::get_owner_identity_owner_key(
            owner_address,
            1,
            platform_version,
        )?]);
        if let Some(address) = transfer_key_hash(&policy) {
            identity.add_public_keys([Self::get_owner_identity_withdrawal_key(
                address,
                0,
                platform_version,
            )?]);
        }
        Ok(Some((identity, policy)))
    }
}
