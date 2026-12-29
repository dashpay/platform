use crate::version::consensus_versions::ConsensusVersions;
use crate::version::dpp_versions::dpp_contract_versions::v9::CONTRACT_VERSIONS_V9;
use crate::version::dpp_versions::DPPVersion;
use crate::version::drive_abci_versions::drive_abci_method_versions::v13::DRIVE_ABCI_METHOD_VERSIONS_V13;
use crate::version::drive_abci_versions::DriveAbciVersion;
use crate::version::drive_versions::v12::DRIVE_VERSION_V12;
use crate::version::fee::v6::FEE_VERSION6;
use crate::version::protocol_version::PlatformVersion;
use crate::version::system_limits::v7::SYSTEM_LIMITS_V7;
use crate::version::v16::PLATFORM_V16;
use crate::version::ProtocolVersion;

pub const PROTOCOL_VERSION_17: ProtocolVersion = 17;

/// Introduced as the activation gate for the consensus changes of the 5.3 line.
///
/// Every table this version does not name is protocol version 16's (`..PLATFORM_V16`), so a
/// change made in place to an unreleased protocol version 16 table reaches this version too.
/// Each change that needs this gate lands in its own follow-up, adds a numbered note here and
/// names the table it bumps in `PLATFORM_V17` with a `// changed:` comment.
///
/// 1. **Properties drawn at random**: `apply_generated_from` 1
///    (`CONTRACT_VERSIONS_V9`, as at protocol version 16) parses the `generatedFrom` function
///    `sys.random.uniform`, which takes no parameters (an empty `params` list), on an integer
///    property of at most 64 bits declaring both a `minimum` and a `maximum` inside its type
///    and no `enum`, `const`, `exclusiveMinimum`, `exclusiveMaximum` or `multipleOf`: the
///    platform draws its value from that range, both included, out of the block's random
///    seed (`draw_random_document_properties` 0, `DRIVE_VERSION_V12`, `None` in every earlier
///    Drive version). A document lacks the property until its draw, which is what marks the
///    value as pending (`pending_random_properties`), so the property may not be `required` and
///    every object around it must be. A create refuses a sent value; a replace keeps the stored
///    value, written back when left out and refused when sent with another, and keeps a pending
///    one pending (`DocumentPropertyNotGeneratedError`); clients leave the property out and take
///    it from the proof. Registration refuses it on an indexOnly type, on a type that keeps
///    history or has a contested index, in a unique index or one that sums, in an index that does
///    not leave out a document waiting for its draw (`skipIfAbsent`), read by a reference
///    or a rule, by an `encryptedFor` key, or by another type through a reference (a derived
///    index property, a lookup, a `where` entry), and on a type one document of which takes more
///    draw work than `max_random_draw_work_per_document` (64, `SYSTEM_LIMITS_V7`). Nor may an
///    index of a drawing type read a value of a document that may hold more than 200 properties
///    or 2,000 list elements. A contract
///    update may not change the range of a declared property, nor add one to an existing type.
///    A create prepays the draw (`prepay_random_document_draw` 0): the bytes the values add and
///    the entries the indexes holding them take, at Drive's estimate without reading state, and
///    the draw's work and the seed at the fees of `random_draw` (`FEE_VERSION6`). A change of a
///    document that still waits prepays what its entries then take more
///    (`prepay_random_document_draw_change` 0). The compiled
///    form of a contract (format version 2) stores the range with the declaration, and reading
///    one back refuses a range upside down or of more than 2^64 values.
///
///    The typed definitions of a contract name the function from this version
///    (`RANDOM_GENERATED_FROM_INITIAL_PROTOCOL_VERSION`): it is appended to their
///    `SystemFunction` names, and a contract create or update transition whose definitions use
///    it is not active at an earlier version, which refuses it without charging, as software
///    that predates the name refuses the bytes it cannot decode. The schema check of a
///    document type knows the name only where `random_generated_from` admits the function, so
///    a schema naming it is refused at protocol versions 15 and 16 as before the function
///    existed.
///
///    Registration admits the function from this version: `random_generated_from` is `Some(0)`
///    in `CONTRACT_VERSIONS_V9`, `None` in every earlier table. The call sites this extended in
///    place (the document create and replace transformers, the parser's read checks, the
///    reference validation's referenced side, the document check's stand-ins, the update rule
///    of `generatedFrom`, the prepay of a create and of a change) are inert at every earlier version, where no
///    type declares such a function.
///
/// 2. **Draws in the next block**: a block stores the documents it creates with values to draw,
///    with its block info and protocol version, in one item of `Misc`
///    (`block_end.store_random_requests` 0 in `DRIVE_ABCI_METHOD_VERSIONS_V13`), and says that
///    the next block needs its seed, a threshold signature its quorum makes once it is
///    committed. The next block carries that seed, and draws the values from it before it
///    changes anything else, a protocol change included, as the block that asked would have
///    (`block_start.draw_pending_random_requests` 0, selected by the version of the last block).
///    A document whose values cannot be written stays without them, and the draw goes on.
///    A block carrying a seed nothing waits for, or lacking the one the requests wait for, is
///    refused. A block may ask for `max_random_draw_work_per_block` units of draw work (192,
///    `SYSTEM_LIMITS_V7`, `None` before), counted before a transition is executed: a proposer
///    keeps a create that does not fit for a later block, and a validator refuses a block holding
///    one. A batch that asks for more than that by itself is refused
///    (`RandomDrawWorkExceededError`). It may ask for none when the next block could not carry
///    its seed: under the Tenderdash consensus parameters of an earlier version, as the block
///    that switches to this one runs,
///    and when it hands the chain over to another quorum. For the latter the next quorum is
///    decided before the state transitions (`block_start.decide_validator_set_rotation` 0) and
///    announced as decided at the end of the block (`block_end.validator_set_update` 3), the
///    decision being that of `validator_set_update` 2.
///
///    Blocks carry seeds from Tenderdash consensus version 4, which this version selects. The
///    other consensus parameters stay protocol version 16's, or the chain's own.
///
/// 3. **Indexes that share a window**: when a document changes, its indexes over windows that
///    expire (`timeRange` with a `ttl`) see each other's operations, as every other index does
///    (`time_range_ttl.share_operations_between_updated_indexes` `Some(0)`, `DRIVE_VERSION_V12`,
///    `None` in every earlier Drive version). So several over the same grid may share the trees
///    below a window, which a change moves, creates and removes once. It covers replacements,
///    transfers, price changes and purchases (`update_document_for_contract_operations` 2) and
///    the draw of random values (its generation 1).
pub const PLATFORM_V17: PlatformVersion = PlatformVersion {
    protocol_version: PROTOCOL_VERSION_17,
    dpp: DPPVersion {
        contract_versions: CONTRACT_VERSIONS_V9, // changed: random_generated_from 0 admits sys.random.uniform (note 1)
        ..PLATFORM_V16.dpp
    },
    drive: DRIVE_VERSION_V12, // changed: draw_random_document_properties Some(0) draws the sys.random properties of a block's documents and prices what their create prepays (note 1), and the pending random requests are stored, read and deleted (note 2), and updated indexes that share a window see each other's operations (note 3)
    drive_abci: DriveAbciVersion {
        methods: DRIVE_ABCI_METHOD_VERSIONS_V13, // changed: a block draws what the last one asked for, stores its own requests and decides the next quorum before its state transitions (note 2)
        ..PLATFORM_V16.drive_abci
    },
    fee_version: FEE_VERSION6, // changed: a create of a document drawing a value at random prepays the draw and the seed (note 1)
    consensus: ConsensusVersions {
        tenderdash_consensus_version: 4, // changed: a block carries the seed of the block before it (note 2)
        ..PLATFORM_V16.consensus
    },
    system_limits: SYSTEM_LIMITS_V7, // changed: max_random_draw_work_per_block and max_random_draw_work_per_document bound the random draws a document and a block ask for (notes 1 and 2)
    ..PLATFORM_V16
};
