use crate::drive::smart_contracts::paths::{
    ACTION_POLLS_BY_VOTES_KEY, CONTRACT_CREDITS_KEY, CONTRACT_EXECUTABLE_KEY,
    CONTRACT_EXECUTION_STATE_KEY, CONTRACT_JOBS_KEY, CONTRACT_MODULES_KEY, CONTRACT_RECEIPTS_KEY,
    CONTRACT_VERSIONS_KEY, DUE_ACTIVATIONS_KEY, DUE_JOBS_KEY, POLLS_KEY, POLL_DEADLINES_KEY,
    POLL_INFO_KEY, POLL_VOTES_KEY, READINESS_POLLS_BY_VOTES_KEY, RECEIPT_DEADLINES_KEY,
    WIPED_CREDITS_KEY, WIPES_KEY,
};
use crate::drive::RootTree;
use crate::structure::{ElementKind, FlagsKind, KeyEncoding, KeyMatcher, StructureNode};

const SOURCE: &str = "packages/rs-drive/src/drive/smart_contracts/paths.rs";
const BOOK: &str = "smart-contracts/storage.md";

const PAYER_NOTE: &str = "Whoever paid for the storage: the identity that signed the call, or \
     the contract itself for a scheduled one.";
const RECEIPT_NOTE: &str = "Whoever paid for the storage: the identity that signed the call, or \
     the contract itself for a scheduled one. A receipt that is only kept for a time has none: it \
     pays for its time, and nothing is refunded.";

fn tree(segment: &str, key: u8, label: &str, constant: &str) -> StructureNode {
    StructureNode::fixed(segment, &[key], label, constant)
        .ascii()
        .kind(ElementKind::Tree)
        .since(17)
        .source(SOURCE)
}

/// A key of a time followed by ids, below a queue.
fn due(name: &str, ids: usize, key: &str, description: &str) -> StructureNode {
    StructureNode::dynamic(
        "due",
        name,
        KeyMatcher::Len(8 + 32 * ids),
        KeyEncoding::Composite,
        key,
    )
    .kind(ElementKind::Item)
    .value("empty")
    .describe(description)
}

fn by_votes(description: &str) -> StructureNode {
    StructureNode::dynamic(
        "poll",
        "votes_and_poll_id",
        KeyMatcher::Len(36),
        KeyEncoding::Composite,
        "The votes in favour, u32 big endian, followed by the poll's id",
    )
    .kind(ElementKind::Item)
    .value("empty")
    .describe(description)
}

/// What the other tree of a contract with code holds
pub(crate) fn contract_nodes() -> Vec<StructureNode> {
    vec![
        StructureNode::fixed(
            "execution_state",
            &[CONTRACT_EXECUTION_STATE_KEY],
            "ExecutionState",
            "CONTRACT_EXECUTION_STATE_KEY",
        )
        .kind(ElementKind::Item)
        .since(17)
        .lazy()
        .source(SOURCE)
        .book(BOOK)
        .value("serialized ContractExecutionState")
        .describe(
            "Which version of the contract's code runs, which one waits, and whether the \
             contract is frozen or wiped. A contract without it has no code.",
        ),
        StructureNode::fixed(
            "executable",
            &[CONTRACT_EXECUTABLE_KEY],
            "Executable",
            "CONTRACT_EXECUTABLE_KEY",
        )
        .kind(ElementKind::Tree)
        .since(17)
        .lazy()
        .source(SOURCE)
        .book(BOOK)
        .describe("The code of the contract, its receipts and its scheduled calls.")
        .children(vec![
            tree("jobs", CONTRACT_JOBS_KEY, "Jobs", "CONTRACT_JOBS_KEY")
                .describe("The calls the contract scheduled.")
                .child(
                    StructureNode::identifier("job", "job_id", "The job's id")
                        .kind(ElementKind::Item)
                        .flags(&[FlagsKind::EpochOwned], PAYER_NOTE)
                        .value("serialized ContractJob")
                        .describe("One scheduled call. Deleted when it has no run left."),
                ),
            tree(
                "modules",
                CONTRACT_MODULES_KEY,
                "Modules",
                "CONTRACT_MODULES_KEY",
            )
            .describe("The WebAssembly modules of every version, each stored once.")
            .child(
                StructureNode::dynamic(
                    "module",
                    "code_hash",
                    KeyMatcher::Len(32),
                    KeyEncoding::Hash32,
                    "The SHA-256 of the module",
                )
                .kind(ElementKind::Item)
                .value("the module")
                .describe("One module. Nothing deletes it, a wipe included."),
            ),
            tree(
                "receipts",
                CONTRACT_RECEIPTS_KEY,
                "Receipts",
                "CONTRACT_RECEIPTS_KEY",
            )
            .describe("What the calls of the contract did.")
            .child(
                StructureNode::identifier("receipt", "receipt_id", "The receipt's id")
                    .kind(ElementKind::Item)
                    .flags(&[FlagsKind::EpochOwned, FlagsKind::None], RECEIPT_NOTE)
                    .value("serialized ContractReceipt")
                    .describe(
                        "One receipt. The contract's policy says whether and for how long it \
                         is kept.",
                    ),
            ),
            tree(
                "versions",
                CONTRACT_VERSIONS_KEY,
                "Versions",
                "CONTRACT_VERSIONS_KEY",
            )
            .describe("Every version ever deployed.")
            .child(
                StructureNode::dynamic(
                    "version",
                    "version_number",
                    KeyMatcher::Len(4),
                    KeyEncoding::U32Be,
                    "The version's number, u32 big endian",
                )
                .kind(ElementKind::Item)
                .value("serialized ContractVersion")
                .describe("The manifest of a version, and since when and until when it runs."),
            ),
        ]),
    ]
}

/// Smart contracts: the credits they hold, their scheduled calls and the polls about them
pub(crate) fn structure() -> StructureNode {
    StructureNode::fixed(
        "smart_contracts",
        &[RootTree::SmartContracts as u8],
        "SmartContracts",
        "RootTree::SmartContracts",
    )
    .kind(ElementKind::SumTree)
    .since(17)
    .source("packages/rs-drive/src/drive/mod.rs")
    .book(BOOK)
    .describe(
        "What contracts with code share: the credits they hold, whose total is the sum of this \
         tree, and the queues a block looks at. Key 116 hangs below Versions, which no fee \
         bearing transition writes to.",
    )
    .children(vec![
        tree(
            "due_activations",
            DUE_ACTIVATIONS_KEY,
            "DueActivations",
            "DUE_ACTIVATIONS_KEY",
        )
        .describe("The versions enough evonodes are ready to run, by the time they activate.")
        .child(due(
            "time_and_contract_id",
            1,
            "The block time it activates at, u64 big endian, followed by the contract's id",
            "One version that waits for its time.",
        )),
        tree(
            "credits",
            CONTRACT_CREDITS_KEY,
            "ContractCredits",
            "CONTRACT_CREDITS_KEY",
        )
        .kind(ElementKind::SumTree)
        .describe("The credits of every contract with code.")
        .child(
            StructureNode::identifier("contract", "contract_id", "The contract's id")
                .kind(ElementKind::SumTree)
                .describe("The buckets one contract keeps its credits in.")
                .child(
                    StructureNode::dynamic(
                        "bucket",
                        "bucket_name",
                        KeyMatcher::Any,
                        KeyEncoding::Utf8,
                        "The bucket's name",
                    )
                    .kind(ElementKind::SumItem)
                    .value("credits")
                    .describe(
                        "The credits in one bucket. Those of a wiped contract are shown until \
                         they are deleted, though it no longer has them.",
                    ),
                ),
        ),
        tree(
            "poll_deadlines",
            POLL_DEADLINES_KEY,
            "PollDeadlines",
            "POLL_DEADLINES_KEY",
        )
        .describe("The open polls about actions, by the time they close.")
        .child(due(
            "time_and_poll_id",
            1,
            "The block time it closes at, u64 big endian, followed by the poll's id",
            "One open poll.",
        )),
        tree(
            "action_polls_by_votes",
            ACTION_POLLS_BY_VOTES_KEY,
            "ActionPollsByVotes",
            "ACTION_POLLS_BY_VOTES_KEY",
        )
        .describe("The open polls about actions against contracts, by their votes in favour.")
        .child(by_votes("One open poll.")),
        tree("due_jobs", DUE_JOBS_KEY, "DueJobs", "DUE_JOBS_KEY")
            .describe("The scheduled calls of every contract, by the time they are due.")
            .child(due(
                "time_and_contract_id_and_job_id",
                2,
                "The block time it is due at, u64 big endian, followed by the contract's and \
                 the job's ids",
                "One scheduled call.",
            )),
        tree(
            "wiped_credits",
            WIPED_CREDITS_KEY,
            "WipedCredits",
            "WIPED_CREDITS_KEY",
        )
        .kind(ElementKind::SumTree)
        .describe(
            "What the buckets of wiped contracts still show, as negative credits, so that the \
             sum of the root tree is what contracts really hold.",
        )
        .child(
            StructureNode::identifier("contract", "contract_id", "The contract's id")
                .kind(ElementKind::SumItem)
                .value("minus the credits its buckets still show")
                .until_deleted()
                .describe("One wiped contract."),
        ),
        tree("polls", POLLS_KEY, "ContractPolls", "POLLS_KEY")
            .describe("What the evonodes decide about contracts.")
            .child(
                StructureNode::identifier("poll", "poll_id", "The poll's id")
                    .kind(ElementKind::Tree)
                    .describe(
                        "One poll. A poll about a version is deleted when it is decided; one \
                         about an action stays, without its votes.",
                    )
                    .children(vec![
                        StructureNode::fixed("info", &[POLL_INFO_KEY], "Info", "POLL_INFO_KEY")
                            .kind(ElementKind::Item)
                            .source(SOURCE)
                            .value("serialized ContractPoll")
                            .describe(
                                "What the poll is about, its votes in favour and its outcome.",
                            ),
                        StructureNode::fixed("votes", &[POLL_VOTES_KEY], "Votes", "POLL_VOTES_KEY")
                            .kind(ElementKind::Tree)
                            .until_deleted()
                            .source(SOURCE)
                            .describe("The votes of an open poll.")
                            .child(
                                StructureNode::identifier(
                                    "vote",
                                    "pro_tx_hash",
                                    "The evonode's pro tx hash",
                                )
                                .kind(ElementKind::Item)
                                .value("serialized StoredContractVote")
                                .describe("One evonode's vote."),
                            ),
                    ]),
            ),
        tree(
            "readiness_polls_by_votes",
            READINESS_POLLS_BY_VOTES_KEY,
            "ReadinessPollsByVotes",
            "READINESS_POLLS_BY_VOTES_KEY",
        )
        .describe("The open polls about whether a version is ready, by their votes in favour.")
        .child(by_votes("One open poll.")),
        tree("wipes", WIPES_KEY, "Wipes", "WIPES_KEY")
            .describe("The wiped contracts that still have something to delete.")
            .child(
                StructureNode::identifier("contract", "contract_id", "The contract's id")
                    .kind(ElementKind::Item)
                    .value("empty")
                    .describe("One wiped contract. What it still stores says what is left to do."),
            ),
        tree(
            "receipt_deadlines",
            RECEIPT_DEADLINES_KEY,
            "ReceiptDeadlines",
            "RECEIPT_DEADLINES_KEY",
        )
        .describe("The receipts that are only kept for a time, by the time they are deleted.")
        .child(due(
            "time_and_contract_id_and_receipt_id",
            2,
            "The block time it is deleted at, u64 big endian, followed by the contract's and \
             the receipt's ids",
            "One receipt.",
        )),
    ])
}
