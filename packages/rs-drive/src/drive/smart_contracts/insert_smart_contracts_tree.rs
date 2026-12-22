use crate::drive::smart_contracts::paths::{
    SmartContractTree, ACTION_POLLS_BY_VOTES_KEY, CONTRACT_CREDITS_KEY, DUE_ACTIVATIONS_KEY,
    DUE_JOBS_KEY, POLLS_KEY, POLL_DEADLINES_KEY, READINESS_POLLS_BY_VOTES_KEY,
    RECEIPT_DEADLINES_KEY, WIPED_CREDITS_KEY, WIPES_KEY,
};
use crate::drive::{Drive, RootTree};
use crate::error::Error;
use dpp::version::PlatformVersion;
use grovedb::{Element, TransactionArg};
use grovedb_path::SubtreePath;

/// The trees of the smart contracts tree, in the order they are created.
const SUBTREES: [u8; 10] = [
    DUE_JOBS_KEY,
    CONTRACT_CREDITS_KEY,
    READINESS_POLLS_BY_VOTES_KEY,
    DUE_ACTIVATIONS_KEY,
    ACTION_POLLS_BY_VOTES_KEY,
    POLLS_KEY,
    WIPES_KEY,
    POLL_DEADLINES_KEY,
    WIPED_CREDITS_KEY,
    RECEIPT_DEADLINES_KEY,
];

impl Drive {
    /// Creates the smart contracts root tree (protocol version 17) and the trees in it, all
    /// empty, where they are missing.
    ///
    /// CONSENSUS-CRITICAL: a chain born at protocol version 17 or later calls this from
    /// `create_initial_state_structure` 6 and a chain upgrading to 17 calls it on the first
    /// block of that version, so both build the same tree.
    pub fn insert_smart_contracts_tree(
        &self,
        transaction: TransactionArg,
        platform_version: &PlatformVersion,
    ) -> Result<(), Error> {
        self.grove_insert_if_not_exists(
            SubtreePath::empty(),
            &[RootTree::SmartContracts as u8],
            Element::empty_sum_tree(),
            transaction,
            None,
            &platform_version.drive,
        )?;
        let root = SmartContractTree::Root.path();
        for key in SUBTREES {
            let tree = if key == CONTRACT_CREDITS_KEY || key == WIPED_CREDITS_KEY {
                Element::empty_sum_tree()
            } else {
                Element::empty_tree()
            };
            self.grove_insert_if_not_exists(
                SubtreePath::from(root.as_slice()),
                &[key],
                tree,
                transaction,
                None,
                &platform_version.drive,
            )?;
        }
        Ok(())
    }
}
