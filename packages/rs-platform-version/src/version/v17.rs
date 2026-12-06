use crate::version::consensus_versions::ConsensusVersions;
use crate::version::dpp_versions::dpp_contract_versions::v9::CONTRACT_VERSIONS_V9;
use crate::version::dpp_versions::dpp_state_transition_serialization_versions::v5::STATE_TRANSITION_SERIALIZATION_VERSIONS_V5;
use crate::version::dpp_versions::DPPVersion;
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
/// 1. **Properties drawn at random**: `apply_generated_from` 1 (`CONTRACT_VERSIONS_V9`, as at
///    protocol version 16) parses the `generatedFrom` function `sys.random.uniform`, which
///    takes no parameters (an empty `params` list), on an integer property of at most 64 bits
///    declaring both a `minimum` and a `maximum` inside its type and no `enum`, `const`,
///    `exclusiveMinimum`, `exclusiveMaximum` or `multipleOf`: the platform draws its value from
///    that range, both included, out of the block's random beacon once the block's transitions
///    are accepted (`draw_random_document_properties` 0, `DRIVE_VERSION_V12`, `None` in every
///    earlier Drive version). A create writes the placeholder, the range's minimum, and
///    refuses a sent value; a replace keeps the stored value, written back when left out and
///    refused when sent with another (`DocumentPropertyNotGeneratedError`); clients leave the
///    property out and take it from the proof. Registration refuses it on an indexOnly type,
///    on a type that keeps history or has a contested index, in a unique index, summed or
///    averaged, read by a reference or a rule, by an `encryptedFor` key, or by another type
///    through a reference (a derived index property, a lookup, a `where` entry). A create of a
///    type indexing such a property prepays, at Drive's estimate without reading state, the
///    entries those indexes take, which the draw writes again unbilled
///    (`prepay_random_document_index_entries` 0). The compiled form of a contract (format
///    version 2) stores the range with the declaration, and reading one back refuses a range
///    upside down or of more than 2^64 values.
///
///    The typed definitions of a contract name the function from this version
///    (`RANDOM_GENERATED_FROM_INITIAL_PROTOCOL_VERSION`): it is appended to their
///    `SystemFunction` names, and a contract create or update transition whose definitions use
///    it is not active at an earlier version, which refuses it without charging, as software
///    that predates the name refuses the bytes it cannot decode. Registration admits the
///    function: `CONTRACT_VERSIONS_V9`'s `random_generated_from` is `Some(0)` (`None` in every
///    earlier table), since block execution draws the values from the beacon Tenderdash
///    delivers (note 3). The schema check and the check of a typed definition know the name
///    only where `random_generated_from` admits it, so protocol versions 15 and 16 refuse a
///    schema naming it as before the function existed. The call sites this extended in place
///    (the document create and replace transformers, the parser's read checks, the reference
///    validation's referenced side, the create's prepay) are inert at every earlier version,
///    where no type declares such a function.
///
/// 2. **Token amounts drawn at random**: format version 1 of the token transfer and the token
///    mint (`TokenTransferTransitionV1`, `TokenMintTransitionV1`) carries
///    `random_minimum_amount`: the amount that reaches the recipient is drawn from it to
///    `amount`, both included, out of the block's random beacon once the block's transitions
///    are accepted. Structure validation holds `1 <= minimum < amount`
///    (`InvalidTokenAmountError`) and refuses a random mint that is a group action or names
///    no recipient (`RandomTokenMintNotAllowedError`). Executing one reserves `amount` in the
///    token marketplace escrow of the token (protocol version 16; a transfer takes it off the
///    sender, a mint adds it to the supply), writes the recipient's balance as it stands, and
///    writes the history document holding the minimum under an id that also hashes the
///    minimum and the maximum (`token_history_document_id`), so a proof binds the range; the
///    transition prepays, at Drive's estimate without reading state, the history index entries
///    the settlement rewrites. The settlement (`settle_random_token_amounts` 0, in
///    `DRIVE_TOKEN_METHOD_VERSIONS_V4`, `DRIVE_VERSION_V12`) removes the reservation, pays out
///    the drawn amount, releases the rest and rewrites the history's amount, unbilled. The
///    formats are active from this version, whose block execution settles them from the beacon
///    Tenderdash delivers (note 3): `STATE_TRANSITION_SERIALIZATION_VERSIONS_V5`, selected by
///    this version alone, sets `random_token_amount` to `Some(0)`, and every earlier table
///    keeps it `None`, so a batch carrying one is refused at decode there
///    (`StateTransition::active_version_range`). A test holds every table admitting them to a
///    Drive version with the escrow and the settlement.
///
/// 3. **Same-block randomness**: `tenderdash_consensus_version` is 3, which consensus
///    parameter update 2 sends Tenderdash on the block that switches to this version, so
///    Tenderdash recovers a random beacon from each block's prevotes from the next height on,
///    hands it to Drive in `ApplyBlockRandomness` before the precommit (or before
///    `FinalizeBlock` with the commit's beacon), and has the precommits sign the app hash Drive
///    returns. Consensus version 2 (proposer liveness) stays as it is: version 3 adds the
///    beacon on top of it. `DRIVE_ABCI_METHOD_VERSIONS_V13` sets
///    `block_end.apply_random_beacon` to `Some(0)`: a block collects the documents it creates
///    and its random token transfers and mints, and the beacon fills their `sys.random`
///    properties (`draw_random_document_properties`) and settles their amounts
///    (`settle_random_token_amounts`). Every earlier table keeps it `None` and a consensus
///    version below 3, where nothing is collected and Tenderdash sends no beacon.
///
///    The block that switches to this version still runs under consensus version 2, as
///    Tenderdash applies the consensus parameters a block returns from the next height on, so
///    it receives no beacon and nothing would draw what it asks for. The batch transformer
///    refuses, unpaid, what would ask that block for a random value: a random token transfer
///    or mint, and a create of a document whose type declares a `sys.random` property
///    (`RandomBeaconUnavailableError`). Both are accepted from the next block on.
///    `run_block_proposal` records the protocol version a block switches from on the block's
///    platform state (`switched_from_protocol_version`, never saved, and cleared when the
///    block is committed), whose `tenderdash_consensus_platform_version` the gate reads.
///    From consensus version 3 on, `FinalizeBlock` also refuses a commit whose app hash is
///    not the state after the block's draws, or whose block id carries a state id other than
///    the hash of the header's state id with that app hash.
pub const PLATFORM_V17: PlatformVersion = PlatformVersion {
    protocol_version: PROTOCOL_VERSION_17,
    drive: DRIVE_VERSION_V12, // changed: draw_random_document_properties Some(0) draws the sys.random properties of a block's documents and prices what their create prepays (note 1); settle_random_token_amounts Some(0) in DRIVE_TOKEN_METHOD_VERSIONS_V4 settles random token amounts (note 2)
    dpp: DPPVersion {
        contract_versions: CONTRACT_VERSIONS_V9, // changed: random_generated_from 0 admits sys.random.uniform (note 1)
        state_transition_serialization_versions: STATE_TRANSITION_SERIALIZATION_VERSIONS_V5, // changed: random_token_amount 0 activates version 1 token transfers and mints (note 2)
        ..PLATFORM_V16.dpp
    },
    drive_abci: DriveAbciVersion {
        methods: DRIVE_ABCI_METHOD_VERSIONS_V13, // changed: block_end.apply_random_beacon 0 applies each block's random beacon (note 3)
        ..PLATFORM_V16.drive_abci
    },
    consensus: ConsensusVersions {
        tenderdash_consensus_version: 3, // changed: Tenderdash recovers each block's random beacon and calls ApplyBlockRandomness (note 3)
        ..PLATFORM_V16.consensus
    },
    ..PLATFORM_V16
};
