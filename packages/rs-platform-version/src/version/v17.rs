use crate::version::drive_abci_versions::drive_abci_method_versions::v13::DRIVE_ABCI_METHOD_VERSIONS_V13;
use crate::version::drive_abci_versions::DriveAbciVersion;
use crate::version::drive_versions::v12::DRIVE_VERSION_V12;
use crate::version::protocol_version::PlatformVersion;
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
/// 1. **Properties drawn at random, inactive**: `apply_generated_from` 1
///    (`CONTRACT_VERSIONS_V8`, as at protocol version 16) parses the `generatedFrom` function
///    `sys.random.uniform`, which takes no parameters (an empty `params` list), on an integer
///    property of at most 64 bits declaring both a `minimum` and a `maximum` inside its type
///    and no `enum`, `const`, `exclusiveMinimum`, `exclusiveMaximum` or `multipleOf`: the
///    platform draws its value from that range, both included, out of the block's random
///    beacon once the block's transitions are accepted (`draw_random_document_properties` 0,
///    `DRIVE_VERSION_V12`, `None` in every earlier Drive version). A create writes the
///    placeholder, the range's minimum, and refuses a sent value; a replace keeps the stored
///    value, written back when left out and refused when sent with another
///    (`DocumentPropertyNotGeneratedError`); clients leave the property out and take it from
///    the proof. Registration refuses it on an indexOnly type, on a type that keeps history or
///    has a contested index, in a unique index, summed or averaged, read by a reference or a
///    rule, by an `encryptedFor` key, or by another type through a reference (a derived index
///    property, a lookup, a `where` entry). A create of a type indexing such a property
///    prepays, at Drive's estimate without reading state, the entries those indexes take,
///    which the draw writes again unbilled (`prepay_random_document_index_entries` 0). The
///    compiled form of a contract (format version 2) stores the range with the declaration,
///    and reading one back refuses a range upside down or of more than 2^64 values.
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
///    The function stays inactive: `random_generated_from` is `None` in every table, this
///    version's `CONTRACT_VERSIONS_V8` included, so registration refuses it with
///    `InvalidContractStructure` until block execution draws the values from the beacon
///    Tenderdash delivers, which a later change wires and activates. The call sites this
///    extended in place (the document create and replace transformers, the parser's read
///    checks, the reference validation's referenced side, the create's prepay) are inert at
///    every version, where no type declares such a function.
///
/// 2. **Token amounts drawn at random, inactive**: format version 1 of the token transfer and
///    the token mint (`TokenTransferTransitionV1`, `TokenMintTransitionV1`) carries
///    `random_minimum_amount`: the amount that reaches the recipient is drawn from it to
///    `amount`, both included, out of the block's random beacon once the block's transitions
///    are accepted. Structure validation holds `1 <= minimum < amount`
///    (`InvalidTokenAmountError`) and refuses a random mint that is a group action or names
///    no recipient (`RandomTokenMintNotAllowedError`). Executing one reserves `amount` in the
///    token marketplace escrow of the token (protocol version 18; a transfer takes it off the
///    sender, a mint adds it to the supply), writes the recipient's balance as it stands, and
///    writes the history document holding the minimum under an id that also hashes the
///    minimum and the maximum (`token_history_document_id`), so a proof binds the range; the
///    transition prepays, at Drive's estimate without reading state, the history index entries
///    the settlement rewrites. The settlement (`settle_random_token_amounts` 0, in
///    `DRIVE_TOKEN_METHOD_VERSIONS_V4`) removes the reservation, pays out
///    the drawn amount, releases the rest and rewrites the history's amount, unbilled. The
///    formats stay inactive: `random_token_amount` is `None` in every serialization table,
///    including `STATE_TRANSITION_SERIALIZATION_VERSIONS_V4`, which this version takes from
///    protocol version 16, so a batch carrying one is refused at decode
///    (`StateTransition::active_version_range`) until block execution settles them from the
///    beacon Tenderdash delivers. The settlement is not selected here either: the escrow it
///    pays out of starts with protocol version 18, so only the mock version
///    `TEST_PLATFORM_V9` selects it. A test holds every table of protocol version 16 and earlier to
///    `None`, and every table admitting them to a Drive version with the escrow and the
///    settlement.
/// 3. A block collects what its applied transitions ask its random beacon for, and
///    `Platform::apply_random_beacon` draws it: `block_end.apply_random_beacon` 0 in
///    `DRIVE_ABCI_METHOD_VERSIONS_V13`. Nothing hands a block its beacon yet, so nothing calls
///    the step, and notes 1 and 2 keep every random request inactive.
pub const PLATFORM_V17: PlatformVersion = PlatformVersion {
    protocol_version: PROTOCOL_VERSION_17,
    drive: DRIVE_VERSION_V12, // changed: draw_random_document_properties Some(0) draws the sys.random properties of a block's documents and prices what their create prepays, which nothing calls while the function is inactive (note 1)
    drive_abci: DriveAbciVersion {
        methods: DRIVE_ABCI_METHOD_VERSIONS_V13, // changed: block_end.apply_random_beacon 0 draws what a block collected for its random beacon, which nothing calls yet (note 3)
        ..PLATFORM_V16.drive_abci
    },
    ..PLATFORM_V16
};
