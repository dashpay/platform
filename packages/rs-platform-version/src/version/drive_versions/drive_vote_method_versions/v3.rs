use crate::version::drive_versions::drive_vote_method_versions::{
    DriveVoteCleanupMethodVersions, DriveVoteContestedResourceInsertMethodVersions,
    DriveVoteEmergencySwitchMethodVersions, DriveVoteFetchMethodVersions,
    DriveVoteInsertMethodVersions, DriveVoteMethodVersions, DriveVoteSetupMethodVersions,
    DriveVoteStorageFormMethodVersions, DriveVoteYesNoMethodVersions,
};

/// Drive vote methods for protocol v14+.
///
/// Identical to [`super::v2::DRIVE_VOTE_METHOD_VERSIONS_V2`] except
/// `cleanup.remove_contested_resource_vote_poll_end_date_query_operations` is
/// bumped to `2`: the end-date cleanup of ended contested vote polls removes an
/// end date only once none of its polls remain. It also carries
/// `fetch.fetch_contested_document_vote_poll_contender_count` (0 in every table),
/// which only protocol v14's contested document create state validation reads, and
/// `cleanup.remove_empty_vote_poll_end_dates` is `Some(0)` (`None`, not active, before): the end
/// of block removes the end dates left with no vote poll before it ends the due ones.
pub const DRIVE_VOTE_METHOD_VERSIONS_V3: DriveVoteMethodVersions = DriveVoteMethodVersions {
    insert: DriveVoteInsertMethodVersions {
        register_identity_vote: 0,
    },
    contested_resource_insert: DriveVoteContestedResourceInsertMethodVersions {
        register_contested_resource_identity_vote: 0,
        insert_stored_info_for_contested_resource_vote_poll: 0,
        add_vote_poll_end_date_query_operations: 0,
    },
    cleanup: DriveVoteCleanupMethodVersions {
        remove_specific_vote_references_given_by_identity: 0,
        remove_specific_votes_given_by_identity: 0,
        remove_contested_resource_vote_poll_end_date_query_operations: 2, // changed in v3
        remove_contested_resource_vote_poll_votes_operations: 0,
        remove_contested_resource_vote_poll_documents_operations: 1,
        remove_contested_resource_vote_poll_contenders_operations: 1,
        remove_contested_resource_top_level_index_operations: 0,
        remove_contested_resource_info_operations: 0,
        remove_all_votes_given_by_identities: 0,
        remove_vote_poll_end_date_query_operations: None,
        remove_empty_vote_poll_end_dates: Some(0), // new in v3
    },
    setup: DriveVoteSetupMethodVersions {
        add_initial_vote_tree_main_structure_operations: 0,
    },
    storage_form: DriveVoteStorageFormMethodVersions {
        resolve_with_contract: 0,
    },
    fetch: DriveVoteFetchMethodVersions {
        fetch_identities_voting_for_contenders: 0,
        fetch_contested_document_vote_poll_stored_info: 0,
        fetch_identity_contested_resource_vote: 0,
        fetch_contested_document_vote_poll_contender_count: 0,
        fetch_contest_opening_protocol_version: None,
        is_vote_poll_left_open: None,
    },
    yes_no: DriveVoteYesNoMethodVersions {
        open_yes_no_vote_poll: None,
        register_yes_no_identity_vote: None,
        insert_stored_info_for_yes_no_vote_poll: None,
        fetch_yes_no_vote_poll_stored_info: None,
        fetch_identity_yes_no_vote: None,
        prove_identity_yes_no_vote: None,
        fetch_identities_voting_in_yes_no_vote_poll: None,
        fetch_yes_no_vote_poll_state: None,
        remove_yes_no_vote_poll_votes_operations: None,
        remove_yes_no_vote_references_given_by_identity: None,
    },
    emergency_switch: DriveVoteEmergencySwitchMethodVersions {
        register_emergency_switch_flip: None,
        fetch_emergency_switch_flip: None,
        fetch_emergency_switch_flips: None,
        prove_emergency_switch_flips: None,
        fetch_emergency_switch_statuses: None,
        prove_emergency_switch_statuses: None,
        store_emergency_switch_status: None,
        remove_emergency_switch_flips_given_by_identities: None,
    },
};
