use crate::drive::RootTree;
use dpp::identifier::Identifier;
use grovedb::{PathQuery, Query, SizedQuery};

pub(crate) const MASTERNODE_PAYOUT_POLICIES_KEY: &[u8] = b"masternode_payout_policies";
pub(crate) const PAYOUT_POLICY_KEY: &[u8] = b"policy";

pub(super) fn policies_path() -> [&'static [u8]; 2] {
    [
        Into::<&[u8; 1]>::into(RootTree::Misc),
        MASTERNODE_PAYOUT_POLICIES_KEY,
    ]
}

pub(super) fn owner_path(owner: &Identifier) -> [&[u8]; 3] {
    let [misc, policies] = policies_path();
    [misc, policies, owner.as_slice()]
}

pub(crate) fn enrollment_query(owner: &Identifier) -> PathQuery {
    single_key_query(&policies_path(), owner.as_slice())
}

pub(crate) fn policy_query(owner: &Identifier) -> PathQuery {
    single_key_query(&owner_path(owner), PAYOUT_POLICY_KEY)
}

fn single_key_query(path: &[&[u8]], key: &[u8]) -> PathQuery {
    let mut query = Query::new();
    query.insert_key(key.to_vec());
    PathQuery::new(
        path.iter().map(|part| part.to_vec()).collect(),
        SizedQuery::new(query, Some(1), None),
    )
}
