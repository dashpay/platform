pub mod v1;
pub mod v2;
pub mod v3;
pub mod v4;
pub mod v5;
pub mod v6;

use crate::version::FeatureVersion;

#[derive(Clone, Debug, Default)]
pub struct SystemDataContractVersions {
    pub withdrawals: FeatureVersion,
    pub dpns: FeatureVersion,
    pub dashpay: FeatureVersion,
    pub masternode_reward_shares: FeatureVersion,
    pub wallet: FeatureVersion,
    pub token_history: FeatureVersion,
    pub keyword_search: FeatureVersion,
    pub document_history: FeatureVersion,
    pub app_connect: FeatureVersion,
    pub moderation_charters: FeatureVersion,
    pub decision_proposals: FeatureVersion,
    /// The token market contract (protocol version 17): the open listings and offers of the
    /// token marketplace. 0 before it exists.
    pub token_market: FeatureVersion,
    /// The key exchange contract (protocol version 16): one secret shared by two identities,
    /// for any application to use. 0 before it exists.
    pub key_exchange: FeatureVersion,
}
