use crate::drive::balances::{TOTAL_SYSTEM_CREDITS_STORAGE_KEY, TOTAL_TOKEN_SUPPLIES_STORAGE_KEY};
use crate::drive::document::expiration::paths::DOCUMENTS_EXPIRATIONS_KEY;
use crate::drive::document::time_range_ttl_windows::paths::TIME_RANGE_TTL_WINDOWS_KEY;
use crate::drive::initialization::genesis_core_height::GENESIS_CORE_HEIGHT_KEY;
use crate::drive::system::block_schedule::{
    BLOCK_MARKS_KEY, BLOCK_SCHEDULE_KEY, VALIDATOR_TERMS_KEY,
};
use crate::drive::system::core_fork_activations::CORE_FORK_V24_ACTIVATION_KEY;
use crate::drive::system::pending_random_requests::PENDING_RANDOM_REQUESTS_KEY;
use crate::drive::RootTree;
use crate::structure::{ElementKind, KeyEncoding, KeyMatcher, StructureNode};

/// Single values that belong to no other tree
pub(crate) fn structure() -> StructureNode {
    StructureNode::fixed("misc", &[RootTree::Misc as u8], "Misc", "RootTree::Misc")
        .kind(ElementKind::Tree)
        .source("packages/rs-drive/src/drive/mod.rs")
        .describe(
            "Chain wide values: total credits, total token \
             supplies, the genesis core height, the Core forks \
             Platform has seen active, the documents waiting to \
             expire, the windows of time range indexes waiting to \
             expire, and the random values waiting to be drawn.",
        )
        .children(vec![
            StructureNode::fixed(
                "genesis_core_height",
                GENESIS_CORE_HEIGHT_KEY,
                "GenesisCoreHeight",
                "GENESIS_CORE_HEIGHT_KEY",
            )
            .ascii()
            .kind(ElementKind::Item)
            .lazy()
            .source("packages/rs-drive/src/drive/initialization/genesis_core_height/mod.rs")
            .value("u32 big endian")
            .describe(
                "The core chain height Platform started at. \
                 Written when the chain is initialized, after the \
                 structure.",
            ),
            StructureNode::fixed(
                "core_fork_v24",
                CORE_FORK_V24_ACTIVATION_KEY,
                "CoreForkV24Activation",
                "CORE_FORK_V24_ACTIVATION_KEY",
            )
            .kind(ElementKind::Item)
            .lazy()
            .since(15)
            .source("packages/rs-drive/src/drive/system/core_fork_activations/mod.rs")
            .value("u32 big endian")
            .describe(
                "The chain locked Core height of the first block that \
                 saw Dash Core's V24 active: the coinbase of that Core \
                 block has payload version 4 or higher. Written once, \
                 by a block that moves the chain locked height, or at \
                 init chain; never changed. The key is `F` and the \
                 fork's id.",
            ),
            StructureNode::fixed(
                "block_schedule",
                BLOCK_SCHEDULE_KEY,
                "BlockSchedule",
                "BLOCK_SCHEDULE_KEY",
            )
            .ascii()
            .kind(ElementKind::Item)
            .lazy()
            .since(18)
            .source("packages/rs-drive/src/drive/system/block_schedule/mod.rs")
            .value("BlockSchedule, bincode")
            .describe(
                "What the last blocks settle for the next ones: the times \
                 of the last three blocks, from which the epoch of the \
                 blocks three heights above them follows, and the protocol \
                 version, consensus parameters and validators' term of the \
                 last block and of the next three. Written by every block.",
            ),
            StructureNode::fixed(
                "validator_terms",
                VALIDATOR_TERMS_KEY,
                "ValidatorTerms",
                "VALIDATOR_TERMS_KEY",
            )
            .ascii()
            .kind(ElementKind::Item)
            .lazy()
            .since(18)
            .source("packages/rs-drive/src/drive/system/block_schedule/mod.rs")
            .value("ValidatorTerms, bincode")
            .describe(
                "The validators of the last block and of the next three: \
                 their quorums with their keys, the members, and which of \
                 them propose. Written when a term is settled.",
            ),
            StructureNode::fixed(
                "block_marks",
                BLOCK_MARKS_KEY,
                "BlockMarks",
                "BLOCK_MARKS_KEY",
            )
            .ascii()
            .kind(ElementKind::Item)
            .lazy()
            .since(18)
            .source("packages/rs-drive/src/drive/system/block_schedule/mod.rs")
            .value("BlockMarks, bincode")
            .describe(
                "The time and height of the first block of each ten \
                 minutes, for two days: which of the older shielded \
                 anchors stay follows from it. Written by these blocks.",
            ),
            StructureNode::fixed(
                "documents_expirations",
                DOCUMENTS_EXPIRATIONS_KEY,
                "DocumentsExpirations",
                "DOCUMENTS_EXPIRATIONS_KEY",
            )
            .ascii()
            .kind(ElementKind::Tree)
            .since(14)
            .source("packages/rs-drive/src/drive/document/expiration/paths.rs")
            .book("data-model/document-ttl.md")
            .describe(
                "Every document whose type declares a `ttl`, by the time it \
                 expires. After each block's state transitions the platform \
                 deletes the expired ones, oldest first, a versioned number per \
                 block.",
            )
            .child(
                StructureNode::dynamic(
                    "expiry_time",
                    "expires_at",
                    KeyMatcher::Len(8),
                    KeyEncoding::U64Be,
                    "When the documents under it expire, in ms",
                )
                .kind(ElementKind::Tree)
                .lazy()
                .describe(
                    "The documents expiring at one time: created in one block \
                     by types of one time to live. Removed with its last \
                     entry.",
                )
                .child(
                    StructureNode::identifier("document", "document_id", "The document id")
                        .kind(ElementKind::Item)
                        .value("contract id (32 bytes), then the document type name")
                        .describe(
                            "Where the expiring document is. Removed with the document, \
                             whoever deletes it. No flags: the document's creation paid \
                             for the time it lives.",
                        ),
                ),
            ),
            StructureNode::fixed(
                "pending_random_requests",
                PENDING_RANDOM_REQUESTS_KEY,
                "PendingRandomRequests",
                "PENDING_RANDOM_REQUESTS_KEY",
            )
            .ascii()
            .kind(ElementKind::Item)
            .lazy()
            .since(17)
            .source("packages/rs-drive/src/drive/system/pending_random_requests/mod.rs")
            .book("contract-keywords/generated-from.md")
            .value("PendingRandomRequests, bincode")
            .describe(
                "The documents the last block created with values to draw \
                 at random, with that block's info and protocol version. \
                 Written by a block that creates one; the next block draws \
                 the values before anything else and removes the item.",
            ),
            StructureNode::fixed(
                "time_range_ttl_windows",
                TIME_RANGE_TTL_WINDOWS_KEY,
                "TimeRangeTtlWindows",
                "TIME_RANGE_TTL_WINDOWS_KEY",
            )
            .ascii()
            .kind(ElementKind::Tree)
            .since(16)
            .source("packages/rs-drive/src/drive/document/time_range_ttl_windows/paths.rs")
            .book("drive/time-range-ttl.md")
            .describe(
                "Every window a write created under a `timeRange` index that \
                 declares a `ttl`, by the time it expires. After each block's \
                 state transitions the platform drops the expired windows, \
                 oldest first, a versioned number of trees per block.",
            )
            .child(
                StructureNode::dynamic(
                    "window",
                    "expires_at_and_grid",
                    KeyMatcher::Any,
                    KeyEncoding::Raw,
                    "When the window expires, in ms as a big endian u64, then the \
                     contract id (32 bytes), the document type name, a zero byte and \
                     the key of the index level the window is under",
                )
                .kind(ElementKind::Item)
                .value("From protocol version 18 the time to live of the grid, in ms as a big endian u64; empty before")
                .describe(
                    "One window. Removed once no expired window is left under its \
                     index level. No flags: the write that created the window paid \
                     for the entry's removal.",
                ),
            ),
            StructureNode::fixed(
                "total_system_credits",
                TOTAL_SYSTEM_CREDITS_STORAGE_KEY,
                "TotalSystemCredits",
                "TOTAL_SYSTEM_CREDITS_STORAGE_KEY",
            )
            .ascii()
            .kind(ElementKind::Item)
            .source("packages/rs-drive/src/drive/balances/mod.rs")
            .value("credits, varint")
            .describe(
                "Every credit in Platform. Must equal the sum of \
                 all balance and pool trees.",
            ),
            StructureNode::fixed(
                "total_token_supplies",
                TOTAL_TOKEN_SUPPLIES_STORAGE_KEY,
                "TotalTokenSupplies",
                "TOTAL_TOKEN_SUPPLIES_STORAGE_KEY",
            )
            .ascii()
            .kind(ElementKind::BigSumTree)
            .since(9)
            .source("packages/rs-drive/src/drive/balances/mod.rs")
            .book("data-model/data-contracts.md")
            .describe("The total supply of every token.")
            .child(
                StructureNode::identifier("token", "token_id", "The token id")
                    .kind(ElementKind::SumItem)
                    .value("token amount")
                    .describe(
                        "The supply of one token. Must equal the sum of \
                         its balances.",
                    ),
            ),
        ])
}
