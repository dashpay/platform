use crate::drive::{Drive, RootTree};
use crate::error::Error;
use crate::util::batch::DriveOperation;
use dpp::block::block_info::BlockInfo;
use dpp::fee::fee_result::FeeResult;
use dpp::version::PlatformVersion;
use grovedb::TransactionArg;

/// The level of the root tree each root key sits on in protocol version 17's root shape: protocol
/// version 15's, and the smart contracts tree. A later protocol version whose root holds other
/// trees prices with a new generation and its own table.
const ROOT_KEY_LEVELS: [(u8, u32); 19] = [
    (RootTree::DataContractDocuments as u8, 0),
    (RootTree::Identities as u8, 1),
    (RootTree::Balances as u8, 1),
    (RootTree::Tokens as u8, 2),
    (RootTree::Pools as u8, 2),
    (RootTree::WithdrawalTransactions as u8, 2),
    (RootTree::Votes as u8, 2),
    (RootTree::NonUniquePublicKeyKeyHashesToIdentities as u8, 3),
    (RootTree::UniquePublicKeyHashesToIdentities as u8, 3),
    (RootTree::PreFundedSpecializedBalances as u8, 3),
    (RootTree::AddressBalances as u8, 3),
    (RootTree::SpentAssetLockTransactions as u8, 3),
    (RootTree::GroupActions as u8, 3),
    (RootTree::Misc as u8, 3),
    (RootTree::Versions as u8, 3),
    (RootTree::SavedBlockTransactions as u8, 4),
    (RootTree::ShieldedBalances as u8, 4),
    (RootTree::SmartContracts as u8, 4),
    (RootTree::ContractGroups as u8, 4),
];

impl Drive {
    /// Generation 3 (protocol version 17): generation 2, with the root levels of a root tree that
    /// holds the smart contracts tree. Generation 2 doesn't know that key, so a batch writing
    /// under it would be estimated at the shallower root another description names.
    #[inline(always)]
    pub(super) fn apply_drive_operations_v3(
        &self,
        operations: Vec<DriveOperation>,
        apply: bool,
        block_info: &BlockInfo,
        transaction: TransactionArg,
        platform_version: &PlatformVersion,
    ) -> Result<FeeResult, Error> {
        self.apply_drive_operations_v2(
            operations,
            apply,
            block_info,
            transaction,
            &ROOT_KEY_LEVELS,
            platform_version,
        )
    }
}

#[cfg(test)]
mod tests {
    use super::super::tests::built_root_key_levels;
    use super::ROOT_KEY_LEVELS;
    use dpp::version::PlatformVersion;

    /// The levels are those of the root a genesis at protocol version 17 builds, every root key
    /// included. They are protocol version 17's consensus data: a later protocol version that
    /// adds a root tree leaves this table and this test as they are.
    #[test]
    fn should_take_root_levels_from_protocol_version_17s_root_shape() {
        let platform_version = PlatformVersion::get(17).expect("expected protocol version 17");
        let mut levels = ROOT_KEY_LEVELS.to_vec();
        levels.sort_unstable();
        assert_eq!(levels, built_root_key_levels(platform_version));
    }
}
