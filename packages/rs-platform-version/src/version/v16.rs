use crate::version::consensus_versions::{ConsensusBlockParams, ConsensusVersions};
use crate::version::dpp_versions::dpp_contract_versions::v8::CONTRACT_VERSIONS_V8;
use crate::version::dpp_versions::dpp_method_versions::v5::DPP_METHOD_VERSIONS_V5;
use crate::version::dpp_versions::dpp_state_transition_method_versions::v4::STATE_TRANSITION_METHOD_VERSIONS_V4;
use crate::version::dpp_versions::dpp_state_transition_serialization_versions::v5::STATE_TRANSITION_SERIALIZATION_VERSIONS_V5;
use crate::version::dpp_versions::dpp_state_transition_versions::v6::STATE_TRANSITION_VERSIONS_V6;
use crate::version::dpp_versions::dpp_validation_versions::v7::DPP_VALIDATION_VERSIONS_V7;
use crate::version::dpp_versions::dpp_voting_versions::v4::VOTING_VERSION_V4;
use crate::version::dpp_versions::DPPVersion;
use crate::version::drive_abci_versions::drive_abci_method_versions::v12::DRIVE_ABCI_METHOD_VERSIONS_V12;
use crate::version::drive_abci_versions::drive_abci_query_versions::v4::DRIVE_ABCI_QUERY_VERSIONS_V4;
use crate::version::drive_abci_versions::drive_abci_validation_versions::v12::DRIVE_ABCI_VALIDATION_VERSIONS_V12;
use crate::version::drive_abci_versions::DriveAbciVersion;
use crate::version::drive_versions::v11::DRIVE_VERSION_V11;
use crate::version::fee::v5::FEE_VERSION5;
use crate::version::protocol_version::PlatformVersion;
use crate::version::system_data_contract_versions::v5::SYSTEM_DATA_CONTRACT_VERSIONS_V5;
use crate::version::system_limits::v6::SYSTEM_LIMITS_V6;
use crate::version::v15::PLATFORM_V15;
use crate::version::ProtocolVersion;

pub const PROTOCOL_VERSION_16: ProtocolVersion = 16;

/// Introduced as the activation gate for the consensus changes of the 5.2 line.
///
/// Unchanged DPP and Drive ABCI tables inherit protocol version 15's selections.
/// Each change that needs this gate lands in its own follow-up, adds a numbered note here and
/// names the table it bumps in `PLATFORM_V16` with a `// changed:` comment.
///
/// v16 hosts these consensus changes:
///
/// 1. **Token marketplace state**: not part of this version. The token marketplace starts with
///    protocol version 17 (`TOKEN_MARKETPLACE_INITIAL_PROTOCOL_VERSION`), the version that brings
///    the transitions placing and filling its orders. This version holds none of it, as
///    protocol v15 holds none (v15 note 17):
///    - A token configuration, or a configuration update, that makes a token tradeable
///      (`marketplaceRules.tradeMode` `Tradeable`) is refused unpaid as not active.
///    - Genesis creates no escrow trees and registers no token market contract, and the upgrade
///      to this version (`transition_to_version_16`) inserts neither.
///    - The tables keep the token methods, the cost estimators and the system contract versions
///      of protocol v15 (`DRIVE_TOKEN_METHOD_VERSIONS_V2`, `token_market: 0`), and
///      `create_initial_state_structure` 5 creates no escrow tree: generation 6 adds them. The marketplace's
///      code is selected by no protocol version and is tested under the mock version
///      `TEST_PLATFORM_V6`.
///
/// 2. **Emergency switches**: off switches for single features, defined in code and flipped by
///    the evonodes (`EMERGENCY_SWITCHES_INITIAL_PROTOCOL_VERSION`). A share of the evonodes
///    that are not banned pauses the feature a switch gates, and a larger share turns it off:
///    a quarter pauses it for an hour, a half for six hours, two thirds for ten days, each
///    once per switch ever, and three quarters turn it off until a later protocol version
///    turns it back on (`emergency_switch_pause_tiers` and the off share, in `SystemLimits`,
///    backfilled; `EmergencySwitchStatus::advance` 0, `VOTING_VERSION_V4`).
///    - The switches of this version (`EmergencySwitch::existing` 0, `VOTING_VERSION_V4`):
///      `StopTransfersToCore` gates withdrawals to Dash Core, `PlatformAddressSpends` every
///      transition that names a platform address as an input, one switch per identity key
///      type gates transitions signed with a key of that type and transitions adding one,
///      `ShieldedPools` gates every transition that carries a shielded bundle, for the credit
///      pool or for a token's pool, and `AssetLockFunding` gates every transition funded by an
///      asset lock.
///      Which switches gate a transition is `StateTransition::gating_emergency_switches`.
///    - A flip is a masternode vote, `Vote::EmergencySwitchVote`, which does not decode before
///      this version. Masternode vote `transform_into_action` 2
///      (`DRIVE_ABCI_VALIDATION_VERSIONS_V12`) holds it to the rules of a flip: only an
///      evonode votes, a flip changes at most `max_emergency_switch_flip_changes_per_evonode`
///      times, it is not withdrawn during a pause, and nothing is voted on a switch that is
///      off. The vote answers no poll and is paid from no fund: it is free. It is exempt from
///      the key type switches, since masternode voting keys are `ECDSA_HASH160`.
///    - Flips and statuses are stored under a new branch of the votes tree
///      (`DRIVE_VOTE_METHOD_VERSIONS_V5`), created at genesis by `create_initial_state_structure`
///      5 and by the upgrade to this version through the same helper,
///      `Drive::insert_emergency_switch_trees`. `register_identity_vote` 2 stores a flip and
///      `remove_all_votes_given_by_identities` 2 removes the flips of a masternode that left
///      the list.
///    - `evaluate_emergency_switches` `Some(0)` (`DRIVE_ABCI_METHOD_VERSIONS_V12`) advances
///      every switch once per block, after the masternode list is updated and before the
///      withdrawal steps and the state transitions, so a vote in one block takes effect in the
///      next. The statuses are kept in the platform state and read from Drive when it is
///      loaded.
///    - `validate_emergency_switches` `Some(0)` (`DRIVE_ABCI_VALIDATION_VERSIONS_V12`) refuses
///      a gated transition without a fee, in check tx and in a block.
///    - While `StopTransfersToCore` is paused or off, the withdrawal steps that move a
///      withdrawal towards Core do nothing: `rebroadcast_expired_withdrawal_documents` 3,
///      `dequeue_and_build_unsigned_withdrawal_transactions` 1 and
///      `pool_withdrawals_into_transactions_queue` 3, which still reads the Core blocks the
///      withdrawal limit is measured from. A transaction Core already holds is not recalled.
///    - The proofs of the statuses and of the flips are verified by
///      `DRIVE_VERIFY_METHOD_VERSIONS_V5`.
///
/// 3. **A document type from its typed definition**: `CONTRACT_VERSIONS_V8` selects
///    `try_from_definition` 1, which builds a document type from a `DocumentTypeDefinition`, the
///    typed form of its schema, to the document type its schema builds (through parser
///    generation 5, note 28), and
///    `create_document_types_from_definitions` 0, which builds every document type of a
///    contract from its definitions, as serialization format version 3 holds them.
///    - A contract create or update transition carries its contract in format version 3
///      (`contract_transition_serialization_version` 3, `CONTRACT_VERSIONS_V8`), and one
///      carrying format version 0 or 1, the JSON schemas, is not active from this version: it is
///      refused unpaid (`StateTransitionNotActiveError`, 10603). Below this version one carrying
///      format version 3 is refused the same way, as software that cannot decode the format
///      refuses it.
///    - A client is given a contract's bytes in the form the contract is held in
///      (`contract_client_serialization_version` 1), by a query answered without a proof
///      among others: one held as typed definitions in format version 3, the bytes a node
///      stores and a proof carries, and one held as JSON schemas in format version 1, as
///      before. The JSON and value forms of a contract keep format version 1
///      (`contract_serialization_version`).
///
/// 4. **ML_DSA_65 identity keys**: a key type whose signatures stay secure against a quantum
///    computer, the ML-DSA-65 scheme of FIPS 204, exists from this version
///    (`ML_DSA_65_KEY_INITIAL_PROTOCOL_VERSION`). It names no table of its own: the key type is
///    refused while a transition is decoded, so every method reads it only from this version on.
///    - `KeyType::ML_DSA_65` is 5. Its data is the 1,952 byte public key, stored whole, and its
///      signature is 3,309 bytes over the signable bytes themselves, with the empty context
///      string. Like an ECDSA_SECP256K1 or a BLS12_381 key it belongs to one identity and is
///      found by its hash.
///    - A transition registering one (`IdentityCreate`, `IdentityUpdate`,
///      `IdentityCreateFromAddresses`, `IdentityCreateFromShieldedPool`) is not active before
///      this version and is refused unpaid there (`StateTransitionNotActiveError`, 10603), as
///      software that cannot decode the key type refuses it.
///    - Key structure validation 1 refuses key data that is not 1,952 bytes
///      (`InvalidIdentityPublicKeyDataError`, 10511), and a key of the type registered for
///      ENCRYPTION or DECRYPTION, which a signing key cannot serve
///      (`IdentityPublicKeyTypeNotAllowedForPurposeError`, 10540).
///    - A proof of possession that does not verify is `BasicMLDSAError` (20019), and a
///      transition signature that does not verify is `InvalidStateTransitionSignatureError`
///      (20002), as for the other key types.
///    - Checking one signature costs `verify_signature_ml_dsa_65`, 100,000 credits, a new entry
///      of the signature fee table that no earlier version reads.
///    - The key type has its own emergency switch, `KeyTypeMlDsa65` (note 2), so the evonodes
///      can pause or turn off the scheme alone.
///
/// 5. **ML_KEM_768 and ML_KEM_1024 identity keys**: two key types to encrypt to that stay
///    secure against a quantum computer, the key encapsulation mechanisms ML-KEM-768 and
///    ML-KEM-1024 of FIPS 203, exist from this version (`ML_KEM_KEY_INITIAL_PROTOCOL_VERSION`).
///    Like ML_DSA_65 they name no table of their own: the key types are refused while a
///    transition is decoded, so every method reads them only from this version on.
///    - `KeyType::ML_KEM_768` is 6 and `KeyType::ML_KEM_1024` is 7. The data is the
///      encapsulation key, 1,184 and 1,568 bytes, stored whole.
///    - A transition registering one (`IdentityCreate`, `IdentityUpdate`,
///      `IdentityCreateFromAddresses`, `IdentityCreateFromShieldedPool`) is not active before
///      this version and is refused unpaid there (`StateTransitionNotActiveError`, 10603).
///    - Key structure validation 1 refuses a key of either type registered for a purpose other
///      than ENCRYPTION or DECRYPTION (`IdentityPublicKeyTypeNotAllowedForPurposeError`,
///      10540), and key data that fails the encapsulation key check of FIPS 203 section 7.2:
///      another size, or a coefficient that is not below the modulus
///      (`InvalidIdentityPublicKeyDataError`, 10511). It also refuses two keys of types that
///      are not unique with the same hash in one transition
///      (`DuplicatedIdentityPublicKeyBasicError`, 10500): a hash key carrying the hash of an
///      ML-KEM key added with it is the same entry of the key hash index under other data.
///    - The keys sign nothing. They carry no proof of possession: a signature beside one is
///      refused (`SignatureShouldNotBePresentError`, 20008), as beside a hash key. A transition
///      that names one as its signing key is refused unpaid
///      (`InvalidIdentityPublicKeyTypeError`, 20001): `validate_state_transition_identity_signed`
///      does not list the types among those that sign.
///    - Without a proof of possession a key says nothing of who holds its private key, so the
///      types are not unique: any number of identities may register the same key, which is
///      found by its hash among the non-unique key hashes. A unique type would let anyone
///      register somebody else's public key first and keep its owner from registering it.
///    - `KeyType::signature_verify_cost` is 0 for both: there is no signature to check. Adding
///      a key is charged for the bytes it stores, like every key.
///    - Adding a key of either type is also charged for the hash the key is found by, which
///      the node computes from the key's 1,184 or 1,568 bytes:
///      `insert_reference_to_non_unique_key` 1 (`DRIVE_VERSION_V11`) returns the
///      `Sha256RipeMD160` operation, 101,000 and 131,000 credits at the hashing rates of the
///      fee schedule, when the cost is estimated and when the key is written. Generation 0
///      built that operation and left it out of what it returned, which cost nothing while
///      the data of every key of a type that is not unique was its hash already. An
///      ML_DSA_65_HASH256 key (note 8) or an ML_DSA_65_ECDSA_P384_HASH256 key (note 55) is
///      found by a hash of its 32 bytes and pays for it the same way, 11,000 credits. A key of
///      the three hash key types, whose data is the hash, pays nothing for one, as before.
///    - Each type has its own emergency switch, `KeyTypeMlKem768` (10) and `KeyTypeMlKem1024`
///      (11) (note 2). As for the hash key types, which sign nothing either, the switch
///      refuses adding a key of the type. Keys already registered stay readable, and
///      encrypting to one happens in clients, outside consensus.
///    - Identity update state validation 2 (`DRIVE_ABCI_VALIDATION_VERSIONS_V12`) refuses with
///      a fee an added key of a type that is not unique whose data the identity already
///      holds under another key id (`DuplicatedIdentityPublicKeyStateError`, 40206): an
///      identity is listed once under such a key's hash. This holds for the hash key types
///      too, where before this version such an update failed when its keys were written.
///      Each lookup is charged, whether the update goes on or is refused.
///
/// 6. **Contracts stored as typed definitions**: from this version a node stores a contract
///    registered or updated as its typed definitions alone, serialization format version 3
///    (`contract_storage_serialization_version` 3, `CONTRACT_VERSIONS_V8`), and builds the
///    contract's document types from them when it reads it. State holds what was declared and
///    nothing derived from it.
///    - The first block of this version rewrites the contracts already in state to that
///      format, every revision a contract keeping its history holds included
///      (`Drive::rewrite_contracts_as_definitions`, called by `transition_to_version_16`).
///      Protocol version 15 changed the stored format lazily (v15 note 8); this version
///      rewrites, so that state holds no JSON schema a definition can stand for.
///    - DPP decides what one stored contract is rewritten to
///      (`DataContract::stored_bytes_as_definitions`). It is rewritten only where its
///      definitions give a node, and a client reading a proof, the contract its stored bytes
///      give: each document type compiles to the same stored form, and every other field is
///      equal. A schema registered under earlier rules may read as no definition, or as one
///      the typed readers read otherwise. Such a contract stays in the bytes it is stored in
///      and is read from its schemas as before, so nothing a stored contract holds fails the
///      block.
///    - A rewritten contract keeps its element flags, and no fee is charged or refunded for
///      the difference in bytes: for the bytes freed, about half of what the schemas took,
///      as for the one byte more a contract that declares next to nothing takes.
///    - Two document types are the same where they differ only in the kind of integer a
///      constraint of a typed array's elements is written in (`minimum`, `maximum`, `enum`):
///      a schema may hold the bound of unsigned elements as a signed integer, where a
///      definition holds it unsigned, and nothing reads the kind.
///
/// 7. **SLH_DSA_SHA2_128S identity keys**: a second key type whose signatures stay secure
///    against a quantum computer, the SLH-DSA-SHA2-128s scheme of FIPS 205, exists from this
///    version (`SLH_DSA_SHA2_128S_KEY_INITIAL_PROTOCOL_VERSION`). It rests on SHA-256 alone and
///    not on the lattice problems ML_DSA_65 does, at the price of a 7,856 byte signature that
///    is slow to make, so it suits a master key and other keys that sign seldom. Like note 4 it
///    names no table of its own: the key type is refused while a transition is decoded, so
///    every method reads it only from this version on.
///    - `KeyType::SLH_DSA_SHA2_128S` is 8. Its data is the 32 byte public key, and its
///      signature is 7,856 bytes over the signable bytes themselves:
///      the pure scheme with the empty context string, as for ML_DSA_65. Like an ML_DSA_65 key
///      it belongs to one identity and is found by its hash.
///    - A transition registering one (`IdentityCreate`, `IdentityUpdate`,
///      `IdentityCreateFromAddresses`, `IdentityCreateFromShieldedPool`) is not active before
///      this version and is refused unpaid there (`StateTransitionNotActiveError`, 10603).
///    - Key structure validation 1 refuses key data that is not 32 bytes
///      (`InvalidIdentityPublicKeyDataError`, 10511), and a key of the type registered for
///      ENCRYPTION or DECRYPTION (`IdentityPublicKeyTypeNotAllowedForPurposeError`, 10540).
///    - A proof of possession that does not verify is `BasicSLHDSAError` (20020), and a
///      transition signature that does not verify is `InvalidStateTransitionSignatureError`
///      (20002), as for the other key types.
///    - No limit is added for the signature's size. `max_state_transition_size` (65,535 bytes
///      from this version, note 9) holds more signatures of the type than a transition may
///      add keys (`max_public_keys_in_creation`, 6): a transition signed with such a key
///      adding six more carries seven, about 55,300 bytes. A larger transition is refused
///      unpaid while it is decoded (`StateTransitionMaxSizeExceededError`, 10602), as any
///      oversized transition is.
///    - Checking one signature costs `verify_signature_slh_dsa_sha2_128s`, 75,000 credits, a
///      new entry of the signature fee table that no earlier version reads.
///    - The key type has its own emergency switch, `KeyTypeSlhDsaSha2128s` (id 12, note 2), so
///      the evonodes can pause or turn off the scheme alone.
///
/// 8. **ML_DSA_65_HASH256 identity keys**: the hashed form of an ML_DSA_65 key, for a key that
///    seldom signs, exists from this version
///    (`ML_DSA_65_HASH256_KEY_INITIAL_PROTOCOL_VERSION`). Like note 4 it names no table of its
///    own: the key type is refused while a transition is decoded before this version.
///    - `KeyType::ML_DSA_65_HASH256` is 9. Its data is 32 bytes, the SHA-256 of the encoded
///      public key with no domain tag. Like the other hash key types it is not unique to an
///      identity and is registered without a proof of possession; one that carries a
///      signature is refused (`SignatureShouldNotBePresentError`, 20008). It is found by
///      `RIPEMD160(SHA256(data))`, which is not the hash the ML_DSA_65 key of the same key
///      pair is found by.
///    - A transition signed with one carries the public key in front of the signature: a
///      signature field of 5,261 bytes, 1,952 of key and 3,309 of signature. The key is
///      hashed and compared with the stored hash, then the signature is verified with the
///      scheme of ML_DSA_65 under the context string `ML_DSA_65_HASH256`, where an ML_DSA_65
///      key signs under the empty one: an identity may hold one key pair in both forms, and a
///      transition does not sign the id of its signing key, so the context is what keeps a
///      signature from being handed in under the other form. Any other size, another key and
///      a signature that does not verify are `InvalidStateTransitionSignatureError` (20002),
///      unpaid.
///    - A transition registering one is not active before this version, as in note 4. Key
///      structure validation 1 refuses key data that is not 32 bytes
///      (`InvalidIdentityPublicKeyDataError`, 10511) and a key of the type registered for
///      ENCRYPTION or DECRYPTION (`IdentityPublicKeyTypeNotAllowedForPurposeError`, 10540).
///    - Checking one signature costs `verify_signature_ml_dsa_65_hash256`, 105,000 credits, a
///      new entry of the signature fee table that no earlier version reads. Adding a key of
///      the type checks no signature and is charged none
///      (`KeyType::proof_of_possession_verify_cost`); the proof of possession of every other
///      key type costs what it did.
///    - The key type has its own emergency switch, `KeyTypeMlDsa65Hash256`, id 13 (note 2).
///
/// 9. **State transition sizes**: `SYSTEM_LIMITS_V6` allows 112,000 bytes for contract
///    creates and updates (`max_contract_state_transition_size`) and 65,535 for all other
///    transitions (`max_state_transition_size`), whose counts and lengths still fit 16 bits.
///    Earlier versions allow 20,480 bytes for every transition.
///    - `decode_raw_state_transitions` 2 selects the limit by the first byte. A larger
///      transition is refused unpaid before decoding (`StateTransitionMaxSizeExceededError`,
///      10602) in check tx and in a block.
///    - A contract is held to 100,000 bytes after the node writes its time fields
///      (`max_serialized_size`). Exceeding this cap is a paid refusal in a block
///      (`DataContractMaxSerializedSizeExceededError`, 10285). The wire limit leaves room
///      for the full group registration, memberships and a post-quantum signature.
///    - A shielded transition can carry the 16 actions of `max_shielded_transition_actions`
///      and an identity transition the 6 keys of `max_public_keys_in_creation` of any type.
///    - The archive fee charges 6,750 credits per transaction byte (note 32). Storage is
///      charged per stored byte, and each signature and each shielded action per check. Where a
///      transition's processing hashes something (the signable bytes of an asset lock funded
///      transition, a stored document a moderator's deletion or restore hashes), it is charged
///      for the SHA-256 blocks of the full length (`sha256_block_count` 1,
///      `DRIVE_ABCI_VALIDATION_VERSIONS_V12`), where earlier versions narrowed the length to 16
///      bits first; the stored document is not held to the transition size.
///    - A transition signed with an identity key pays for hashing the bytes its signature is
///      checked over, as the asset lock funded transitions do:
///      `validate_state_transition_identity_signed` 3 (`DRIVE_ABCI_VALIDATION_VERSIONS_V12`)
///      adds one `DoubleSha256` of the whole blocks of the signable bytes of a transition in
///      the legacy form, and of the whole transaction of one in the split form, whatever the
///      type of the key. That is 100 credits and 5,000 for each 64 bytes (`FEE_HASHING_VERSION1`,
///      unchanged): at most 5,115,100 credits for 65,535 bytes and 8,750,100 for 112,000.
///      Earlier versions charge the verification alone. A refusal of the check is without a
///      fee as before, a later refusal with a fee includes the charge, and a masternode vote,
///      which pays a fixed amount, is not charged it.
///    - Tenderdash holds a transaction to `max-tx-bytes` of its own configuration, which is
///      not versioned. Dashmate sets it to 113,024 for peer message headroom before
///      activation. Until then check tx refuses a transition over 20,480 bytes.
///
/// 10. **What a contract's document types expand to**: a definition shared through `$defs` is
///     written once and built into every document type that refers to it, so a contract within
///     `max_serialized_size` could be built into far more than it takes. The typed definitions
///     of a contract's document types, each `$ref` the build follows counted at the size the
///     definition it names expands to, take at most 262,144 bytes independently of the
///     serialized contract limit
///     (`max_expanded_definitions_size`, `SYSTEM_LIMITS_V6`, `None` before).
///    - Contract create and update refuse a contract over it before any of its definitions is
///      built (`create_document_types_from_definitions` 0), with
///      `DataContractExpandedDefinitionsSizeExceededError` (10286). `check_tx` refuses it with
///      the same error before its parse (`first_schema_depth_error_for_mempool`), from the
///      transition alone, so a block holding it is refused unpaid.
///    - No contract registered on mainnet or testnet comes near it: the largest expands to
///      15,464 bytes.
///
/// 11. **Larger values on elected moderation**: one value of a document (a string, a byte
///     array, an identifier, at any depth) takes at most 64,000 bytes
///     (`max_elected_moderated_field_value_size`, `SYSTEM_LIMITS_V6`) where every other
///     document holds it to 5,120 (`max_field_value_size`), on a document type an elected
///     moderation team can clear: `validate_document` 3 (`CONTRACT_VERSIONS_V8`).
///    - The type qualifies when the contract's moderators are elected, the declaration lists
///      the type among its moderated types with `DeleteDocuments`, the interim is not
///      `NoModeration`, so somebody moderates the type whenever it can be used (the interim
///      moderators until a team is seated, then the team), the declaration does not protect
///      the contract owner from the team (`ownerProtected`), and the type lets its moderators
///      delete a document however long ago it last changed (no `deleteWithin`). A declaration
///      and a type's moderator abilities are fixed at creation, so a type that qualifies
///      always does, and no stored document is ever held to a smaller size than it was
///      written under.
///    - The values a moderator's deletion keeps public in its removal record
///      (`deleteKeepsFields`) stay at 5,120 bytes on a qualifying type, a kept object's
///      members included: a deletion removes the document, and what it keeps stays readable.
///    - A larger value is refused with `DocumentFieldMaxSizeExceededError` (10417), naming
///      the cap of its type, in check tx and with a fee in a block, as before. The same cap
///      holds a moderator's `changeFields`.
///    - A byte array the document type declares is measured as one value whether it arrives
///      as bytes or as a list of bytes, which the document is stored with as the same bytes,
///      on every document type and in the kept values; before, a list was measured one
///      element at a time. Every other list is measured element by element, as before.
///    - Nothing else changes: a value is still paid per byte stored, and the whole transition
///      is still held to `max_state_transition_size` (note 9).
///
/// 12. **Post-quantum platform addresses**: two platform address types whose spends stay
///     secure against a quantum computer exist from this version
///     (`POST_QUANTUM_PLATFORM_ADDRESSES_INITIAL_PROTOCOL_VERSION`). A transition that names
///     such an address, as an input or as anything it pays to, or that carries a witness of
///     one, is refused while it is decoded before this version
///     (`StateTransition::active_version_range`), as software that cannot decode it does.
///     - `PlatformAddress::P2pqkh` holds 32 bytes: the tagged hash (BIP-340), under the tag
///       `DASH_PLATFORM_P2PQKH`, of the number of a key type as one byte followed by a public
///       key of that type. The key type is `ML_DSA_65`, `SLH_DSA_SHA2_128S` or
///       `ML_DSA_65_ECDSA_P384` (note 16); no other is taken, an `ECDSA_P384` key by itself
///       and an `ML_DSA_44` key (note 17) included.
///       The address is stored under type byte 2 and its hash, 33 bytes, and is written
///       `dash1q…` (bech32m type byte 0).
///     - `AddressWitness::P2pqkh` carries the key type, the public key, a signature and a flag
///       that asks for the key to be stored: the key is hashed and compared with the address,
///       then the signature is verified. `AddressWitness::P2pqkhStoredKey` carries the key
///       type and a signature alone, and is verified with the key stored for the address. A
///       witness signs the signable bytes as they are, under a context string that names its
///       form (`P2pqkhWitnessForm::signing_context`): an identity key signs under another
///       one, so a signature made for an identity is not a witness, and the form and the
///       request to store the key, which are outside the signable bytes, cannot be changed by
///       whoever relays the transition.
///     - `validate_address_witnesses` 2 (`DRIVE_ABCI_VALIDATION_VERSIONS_V12`) reads the
///       stored public keys of the inputs whose witness leaves the key out, at most
///       `max_address_inputs` of them, before the witnesses are verified. A witness for an
///       address with no stored key, naming another key type than the stored key's, of a key
///       that is not the address's or that does not verify is
///       `InvalidStateTransitionSignatureError` (20002), unpaid, in check tx and in a block.
///     - A stored key lives in `[AddressBalances, ADDRESS_PUBLIC_KEYS]`, a tree beside the
///       balances that `create_initial_state_structure` 5 creates at genesis and the upgrade
///       to this version inserts through the same helper
///       (`Drive::insert_address_public_keys_tree`). The six transitions that spend from
///       addresses write the key a witness asked to have stored when they are applied
///       (`store_address_public_key` `Some(0)`, `DRIVE_ADDRESS_FUNDS_METHOD_VERSIONS_V3`). A
///       key is written once and never rewritten or removed, whatever its address holds; a
///       request for an address that already has one writes nothing.
///     - An `ML_DSA_65_ECDSA_P384` key is used as the other key types are: its 2,001 bytes
///       are hashed to the address under its own key type, 11, and are what is stored, and a
///       witness of it carries one signature of 3,405 bytes, which verifies only if its
///       ML-DSA-65 half and its P-384 half both do. The context string of the witness's form
///       is the `ctx` of the composite (note 16), inside the message both halves sign, so it
///       binds both. A witness that carries the key is 5,415 bytes and one that leaves it out
///       3,410, where those of an ML-DSA-65 key are 5,270 and 3,314.
///     - Fees: each signature is charged at the verification fee of its key type
///       (`verify_signature_ml_dsa_65`, `verify_signature_slh_dsa_sha2_128s`,
///       `verify_signature_ml_dsa_65_ecdsa_p384`), the hashing of
///       a carried public key by its SHA-256 blocks (31 for an ML-DSA-65 key, 32 for an
///       ML_DSA_65_ECDSA_P384 key), and each
///       stored key read at `fetch_address_public_key_processing_cost`, 10,000 credits, a new
///       entry of the processing fee table that no earlier version reads. Storing a key is
///       charged as the storage it takes, and a request to store one also pays for the hash
///       of the key to its address that Drive does before it writes, by its SHA-256 blocks
///       (`store_address_public_key` 0), whether or not the key was stored already.
///       `for_address_balance_update` 2 describes address
///       keys of 33 bytes and the tree of the stored public keys under `[AddressBalances]`.
///       The flat allowance of an `Unshield` for the balance it writes,
///       `shielded_unshield_address_storage_bytes`, is 246 effective bytes where earlier
///       versions have 222 (`DRIVE_ABCI_VALIDATION_VERSIONS_V12`): a balance written to a new
///       `P2pqkh` address takes 6,723,000 credits of storage, and one written to a new
///       address of the earlier types 6,075,000. An unshield costs 657,600 credits more.
///     - `PlatformAddress::P2pqsh` holds 32 bytes: the BIP-340 tagged hash, under the tag
///       `DASH_PLATFORM_P2PQSH`, of a threshold, a number of keys, and for each key its key
///       type and the tagged hash of its public key under `DASH_PLATFORM_P2PQSH_KEY`. It is
///       stored under type byte 3 and written `dash1m…` (bech32m type byte 0xd8). A set
///       holds from 1 to `max_p2pqsh_keys` keys (16, `SYSTEM_LIMITS_V6`, `None` before) of
///       type `ML_DSA_65`, `SLH_DSA_SHA2_128S` or `ML_DSA_65_ECDSA_P384`, no key twice, and a
///       threshold from 1 to its
///       number of keys. No other key type is taken: a key of a set is post-quantum. Its
///       largest witness, the `threshold` keys with the largest key and signature signing
///       and the others given by their hashes, encoded exactly, is at most
///       `max_state_transition_size` (note 9), so that any `threshold` of its keys can spend
///       the credits sent to it: at 65,535 bytes a threshold of up to 12 ML-DSA-65 keys,
///       12 ML_DSA_65_ECDSA_P384 keys or 8 SLH-DSA-SHA2-128s keys.
///     - `AddressWitness::P2pqsh` lists every key of the set in order, each with its public
///       key and signature when it signs or the hash of its public key when it does not. It
///       verifies when the set is within those rules, hashes to the address, and exactly
///       `threshold` keys sign. A key of a set signs under the context
///       `DASH_PLATFORM_ADDRESS_SET` followed by the hash of the set's address, so its
///       signature is not a witness of the `P2pqkh` address of the same key, nor a signature
///       for another set holding the key. A set has no stored key. Each signature is charged
///       at the verification fee of its key type, and each revealed key and the set by their
///       SHA-256 blocks.
///     - Emergency switches (note 2): a spend from a `P2pqkh` or a `P2pqsh` address is gated
///       by the switch of each key type that signs it, and
///       `PlatformAddressSpends` gates a spend from a `P2pkh` or a `P2sh` address alone.
///
/// 13. **ECDSA platform addresses take no more credits**: from this version a state transition
///     may not credit a `PlatformAddress::P2pkh` or a `PlatformAddress::P2sh`, the two address
///     types spent with an ECDSA signature, which a quantum computer could forge. An address of
///     either type stays spendable as an input, so the credits it holds can move to a `P2pqkh`
///     or a `P2pqsh` address (note 12); nothing held in state changes.
///     - Basic structure validation refuses, without a fee, in check tx and in a block, a
///       transition that names such an address where it pays to: an output of
///       `AddressFundsTransfer` or of `AddressFundingFromAssetLock`, the change output of
///       `AddressCreditWithdrawal`, `IdentityCreateFromAddresses` or
///       `IdentityTopUpFromAddresses`, a recipient of `IdentityCreditTransferToAddresses`, the
///       output of `Unshield`, the surplus output of `ShieldFromAssetLock`, and the address
///       `IdentityCreateFromShieldedPool` credits when the identity cannot be created
///       (`DeprecatedPlatformAddressTypeError`, 10830).
///     - DPP holds the rule once, `validate_credited_address_types`, which reads
///       `deprecated_output_address_types` (`Some(0)`, `STATE_TRANSITION_VERSIONS_V6`; `None`
///       before, where every address type may be credited). Its match over the address types is
///       exhaustive, so a type added later has to say whether it may be credited.
///
/// 14. **ECDSA_P384 identity keys**: ECDSA on the NIST P-384 curve with SHA-384 (FIPS 186-5)
///     exists from this version (`ECDSA_P384_KEY_INITIAL_PROTOCOL_VERSION`). It is a classical
///     key, which a quantum computer breaks, on a larger curve than ECDSA_SECP256K1: a 49 byte
///     key and a 96 byte signature, for uses where a post-quantum signature is too large. Like
///     note 4 it names no table of its own: the key type is refused while a transition is
///     decoded before this version.
///     - `KeyType::ECDSA_P384` is 10. Its data is the compressed point; key structure
///       validation 1 refuses data of another size, another encoding of the point and 49 bytes
///       that are no point of the curve (`InvalidIdentityPublicKeyDataError`, 10511). It
///       belongs to one identity, is found by `RIPEMD160(SHA256(data))` and is added with a
///       proof of possession.
///     - A signature is `r || s` over the SHA-384 of the signable bytes, with `s` in the lower
///       half of its range so that one signature has one encoding. A proof of possession that
///       does not verify is `BasicECDSAP384Error` (20021); a transition signature that does not
///       is `InvalidStateTransitionSignatureError` (20002), unpaid.
///     - By itself it is allowed for AUTHENTICATION only, and there at the MEDIUM security
///       level or with an expiry (a temporary key, which the limit rule allows below MASTER
///       only). Key structure validation 1 refuses one for another purpose
///       (`IdentityPublicKeyTypeNotAllowedForPurposeError`, 10540) and one above MEDIUM
///       without an expiry, a MASTER key included (`ClassicalIdentityPublicKeyNotAllowedError`,
///       10541, a new error appended to `BasicError`).
///     - Checking one signature costs `verify_signature_ecdsa_p384`, 400,000 credits, a new
///       entry of the signature fee table that no earlier version reads.
///     - The key type has its own emergency switch, `KeyTypeEcdsaP384`, id 14 (note 2).
///
/// 15. **No new classical identity keys, but ECDSA_SECP256K1**: from this version
///     a key of a classical type, one a quantum computer breaks (ECDSA_SECP256K1, BLS12_381,
///     ECDSA_HASH160, BIP13_SCRIPT_HASH, EDDSA_25519_HASH160 and ECDSA_P384), cannot be added
///     to an identity, and a new identity cannot be registered with one, outside the exceptions
///     below. Keys already registered keep working: they sign and are read as before, and their
///     emergency switches are untouched.
///     - The move away from ECDSA_SECP256K1, the key type of every identity registered before
///       this version, is a transition and not a cut: an ECDSA_SECP256K1 key may still be
///       added for every purpose and at every security level protocol version 15 took one
///       at, MASTER included, with or without an expiry (which no MASTER key may carry), in an
///       identity update and in every identity create. An application built for protocol
///       version 15, which registers an ECDSA_SECP256K1 master key with ECDSA_SECP256K1 keys
///       below it, therefore still creates identities. DashPay contact requests use such a
///       key for ENCRYPTION and DECRYPTION in their key exchange. A later protocol version
///       ends this.
///     - Key structure validation 2 (`STATE_TRANSITION_METHOD_VERSIONS_V4`) refuses a
///       classical key outside the exceptions in every transition that carries keys in
///       creation (`IdentityCreate`,
///       `IdentityCreateFromAddresses`, `IdentityCreateFromShieldedPool`, `IdentityUpdate`)
///       with `ClassicalIdentityPublicKeyNotAllowedError` (10541): unpaid in an identity
///       update and in an identity create from the shielded pool (refused before any note is
///       spent), charged to the asset lock or the input addresses in the other identity
///       creates, as every key structure failure there is.
///     - An ECDSA_P384 key above the MEDIUM security level is allowed as a temporary key, one
///       with an expiry (which the limit rule allows for AUTHENTICATION below MASTER only, and
///       an identity created from the shielded pool not at all). An ECDSA_SECP256K1 key with
///       an expiry is not a temporary key, since it may be added without one, and is held to
///       neither bound. A temporary key lasts at most 14 days
///       (`max_temporary_classical_key_lifetime_ms`, `SYSTEM_LIMITS_V6`) and carries a total
///       budget of at most 10 Dash (`max_temporary_classical_key_budget`): key structure
///       validation 2 refuses one without a budget or with a larger one
///       (`TemporaryIdentityPublicKeyBudgetError`, 10542, a new error appended to
///       `BasicError`), and `validate_identity_public_keys_limits` 1
///       (`DRIVE_ABCI_VALIDATION_VERSIONS_V12`) one that expires later than that after the
///       time of its block (`TemporaryIdentityPublicKeyLimitExceededError`, 40223, a new error
///       appended to `StateError`). The key limits update state validation and transformation
///       1 hold the key as it will be stored to both bounds, with the same state error and a
///       fee: an update may renew such a key for at most 14 days from its block and may not
///       raise its budget above 10 Dash, and a key stored before this version outside a bound
///       (no budget, a larger one, a later expiry) cannot have its limits raised at all.
///       An ECDSA_P384 key is also allowed at the MEDIUM security level (note 14).
///     - A post-quantum key added at MASTER is held to more: its type must hold even if
///       ML-DSA is broken, so it is ML_DSA_65_ECDSA_P384 (note 16), its hash
///       ML_DSA_65_ECDSA_P384_HASH256 (note 55) or SLH_DSA_SHA2_128S (note 7). Key structure
///       validation 2 refuses a MASTER key of another post-quantum type that signs (ML_DSA_65,
///       ML_DSA_65_HASH256, ML_DSA_44) with `IdentityPublicKeyTypeNotAllowedForMasterError`
///       (10543, a new error appended to `BasicError`), charged as the refusal of a classical
///       key is. Those types are new with this version, so nothing built before depends on
///       one as a master key. An ECDSA_SECP256K1 MASTER key is taken for the transition
///       above. A MASTER key of another classical type keeps 10541. Below MASTER nothing
///       changes, and a MASTER key already on an identity keeps working.
///     - Keys the system writes are not in a transition and are not checked: the keys of
///       masternode identities, which follow Core's masternode list (BLS12_381, ECDSA_HASH160,
///       EDDSA_25519_HASH160), and the identities of a devnet's genesis test data.
///
/// 16. **ML_DSA_65_ECDSA_P384 identity keys**: the composite of an ML-DSA-65 key and an ECDSA
///     P-384 key, `id-MLDSA65-ECDSA-P384-SHA512` of RFC 10073, exists from this version
///     (`ML_DSA_65_ECDSA_P384_KEY_INITIAL_PROTOCOL_VERSION`). A signature verifies only if
///     both halves do, so the key holds while either scheme holds. Like note 4 it names no
///     table of its own: the key type is refused while a transition is decoded before this
///     version.
///     - `KeyType::ML_DSA_65_ECDSA_P384` is 11. Its data is 2,001 bytes: the ML-DSA-65 key,
///       then the compressed P-384 point. Key structure validation 1 refuses data of another
///       size and a P-384 half that is no compressed point of the curve
///       (`InvalidIdentityPublicKeyDataError`, 10511). It belongs to one identity, is found by
///       `RIPEMD160(SHA256(data))` and is added with a proof of possession.
///     - A signature is 3,405 bytes: the ML-DSA-65 signature, then the P-384 `r || s` with the
///       lower `s`. Both halves sign `M' = Prefix || Label || len(ctx) || ctx ||
///       SHA-512(signable bytes)` with the empty context: ML-DSA-65 under the label as its
///       context, P-384 over its SHA-384. The encoding differs from the RFC's only in the
///       P-384 half (a compressed point and `r || s`, where the RFC has an uncompressed point
///       and DER). A proof of possession that does not verify is `BasicMLDSAECDSAP384Error`
///       (20022, a new error appended to `SignatureError`); a transition signature that does
///       not is `InvalidStateTransitionSignatureError` (20002), unpaid.
///     - It is a post-quantum key and is allowed for every purpose and security level a key
///       that signs may have, a MASTER key included (note 15); not ENCRYPTION
///       or DECRYPTION (`IdentityPublicKeyTypeNotAllowedForPurposeError`, 10540). Key
///       structure validation 2 (note 15) allows it.
///     - Checking one signature costs `verify_signature_ml_dsa_65_ecdsa_p384`, 500,000
///       credits, the sum of the ML_DSA_65 and ECDSA_P384 entries, a new entry of the
///       signature fee table that no earlier version reads.
///     - The key type has its own emergency switch, `KeyTypeMlDsa65EcdsaP384`, id 15 (note
///       2); the switches of ML_DSA_65 and ECDSA_P384 do not reach it.
///     - It is also a key type of platform addresses (note 12): a `P2pqkh` address may be
///       the hash of one, and a `P2pqsh` set may hold one. There it signs under the context
///       string of the witness and not under the empty one, so a signature made for an
///       identity is not a witness, and its switch gates the spend.
///
/// 17. **ML_DSA_44 identity keys**: the smaller parameter set of the ML-DSA scheme of FIPS 204
///     exists from this version (`ML_DSA_44_KEY_INITIAL_PROTOCOL_VERSION`), beside ML_DSA_65
///     (note 4): security category 2 where ML-DSA-65 is at category 3, with a 1,312 byte key
///     and a 2,420 byte signature against 1,952 and 3,309. Like note 4 it names no table of
///     its own: the key type is refused while a transition is decoded before this version.
///     - `KeyType::ML_DSA_44` is 12, which is also the branch of the hardened tree a wallet
///       derives the key under. Its data is the 1,312 byte public key, stored whole; key
///       structure validation 1 refuses data of another size
///       (`InvalidIdentityPublicKeyDataError`, 10511). It belongs to one identity, is found by
///       `RIPEMD160(SHA256(data))` and is added with a proof of possession.
///     - A signature is 2,420 bytes over the signable bytes themselves, with the empty context
///       string, as for ML_DSA_65. The private key is the 32 byte seed; one seed gives a key
///       pair of each parameter set, two different keys, and a signature by one is not a
///       signature by the other. A proof of possession that does not verify is
///       `BasicMLDSA44Error` (20023, a new error appended to `SignatureError`); a transition
///       signature that does not is `InvalidStateTransitionSignatureError` (20002), unpaid.
///     - It is a post-quantum key and is allowed wherever an ML_DSA_65 key is: every purpose a
///       key that signs may have, a VOTING key included, at every security level but MASTER;
///       not ENCRYPTION or DECRYPTION (`IdentityPublicKeyTypeNotAllowedForPurposeError`,
///       10540). Key structure validation 2 (note 15) allows it.
///     - Checking one signature costs `verify_signature_ml_dsa_44`, 60,000 credits, a new
///       entry of the signature fee table that no earlier version reads: a check takes about
///       0.58 times the processor time of an ML_DSA_65 check.
///     - The key type has its own emergency switch, `KeyTypeMlDsa44`, id 16 (note 2); the
///       switch of ML_DSA_65 does not reach it.
///     - It is not a key type of platform addresses (note 12): a `P2pqkh` address and a
///       `P2pqsh` set take an ML-DSA key of the ML-DSA-65 parameter set only.
///
/// 18. **An integer property names its type**: from this version a property that holds a
///     whole number declares the type it is stored as, `"type": "u8"`, `"u16"`, `"u32"`,
///     `"u64"`, `"i8"`, `"i16"`, `"i32"` or `"i64"` (`integer_type_names` `Some(0)`,
///     `CONTRACT_VERSIONS_V8`). Before, it declared `"type": "integer"`, and the type was read
///     off its bounds: the narrowest that holds its `minimum` and `maximum`, or the integers
///     of its `enum`, in a contract whose config sets `sizedIntegerTypes`, and a 64-bit signed
///     integer in any other.
///     - A typed definition, the form a contract transition carries from this version (note
///       3), holds the name. The type is the one named: nothing is read off the bounds, and
///       the contract's `sizedIntegerTypes` is not read for a contract held as definitions.
///       A definition that says `"type": "integer"` for a value its document type stores, a
///       property, a member of an object or an element of a typed array, is refused
///       (`InvalidDocumentTypeDefinitionError` under the rules of registration). Inside a
///       `contains`, which stores nothing, `integer` stays any whole number.
///     - Registration holds the `minimum`, `maximum`, `enum` and `const` of a property that
///       names its type to whole numbers inside that type.
///     - A key id property (`refersTo` with `identityProperty`) names `u32`, the 32 bits it
///       was always stored in, with the bounds it had to declare before.
///     - The document validator holds a value to the type named: an integer, in any of the
///       forms a document carries one in, inside the range of the type. A value outside it,
///       and a number written with a fraction, fails the property's `type`
///       (`JsonSchemaError`, 10101). Before, such a value passed the document's schema, which
///       knew `integer` alone, and was refused where the document was encoded for storage.
///     - The first block of this version names the types of the contracts already in state
///       when it rewrites them as definitions (note 6): each integer property names the type
///       it is stored as (`DataContract::naming_integer_types`), and is stored as that type
///       still. The system contracts, whose sources say `"type": "integer"` for the protocol
///       versions below this one, are loaded with their types named the same way, so a chain
///       born at this version stores them as an upgraded one does.
///     - A contract the rewrite keeps as stored still says `"type": "integer"` and is read as
///       before: the schema parser, the schema check and the builder of the document
///       validator read both forms from this version. An update of such a contract names
///       the type each integer property is stored as (`validate_update` 3).
///     - Only the eight types the bounds could give are named: there is no `u128` or `i128`
///       property.
///
/// 19. **Largest withdrawal 4000 Dash**: the output of one withdrawal is at most 4000 Dash
///     (`SYSTEM_LIMITS_V6.max_withdrawal_amount`), the collateral of an evonode, where protocol
///     versions 1 to 15 let a withdrawal carry 500 Dash.
///     - The limit applies after the Core fee. From protocol version 14 that fee is carved out of
///       the withdrawn amount, so under a limit on the amount no withdrawal pays out the limit
///       itself. `max_withdrawal_amount_with_core_fee` `Some(0)` (`DPP_METHOD_VERSIONS_V5`) is the
///       most a withdrawal may reserve for Core: the limit plus the Core fee of the asset unlock
///       at the withdrawal's rate. A withdrawal of 4000 Dash plus its Core fee pays out exactly
///       4000 Dash. The identity, address and shielded withdrawal validations compare the amount
///       against it. It is `None` up to protocol version 15, where it is `max_withdrawal_amount`
///       itself and they compare as they did.
///     - `daily_withdrawal_limit` 3 (`DPP_METHOD_VERSIONS_V5`) floors the daily limit at the most
///       one withdrawal may reserve at the highest Core fee rate, 4000.0128535 Dash, where version
///       2 floors it at `max_withdrawal_amount`. As before, no accepted withdrawal is larger than
///       the daily limit of a day in which nothing else was pooled. The daily limit of a Platform
///       holding less than about 26,667 Dash rises to that floor with it, from 15% of its credits
///       and at least 500 Dash; the Core-anchored limit still holds such a Platform to what Core's
///       credit pool may give up. The floor applies once the total credits of a day ago are
///       recorded. On a chain younger than a day the daily limit is the flat 2000 Dash of
///       version 1 plus the credits that came in since, as under version 2, so a withdrawal that
///       reserves more than that stays queued until the first day-old total exists.
///     - The Core-anchored limit of protocol version 14 (v14 note 74) is unchanged: the pool may
///       drop by 15% of its window start balance, at least 1500 Dash. Its floor cannot follow the
///       largest withdrawal, because Core's own is 2000 Dash, so a withdrawal can now be larger
///       than the limit ever gets: a 4000 Dash withdrawal fits only while Core's credit pool holds
///       about 26,667 Dash or received as much inside the window. Until then it stays queued; a
///       queued withdrawal cannot be cancelled.
///     - `validate_large_withdrawal_total_credits` `Some(0)` (`DRIVE_ABCI_VALIDATION_VERSIONS_V12`)
///       therefore accepts a withdrawal that reserves more than that 1500 Dash floor only while
///       Platform holds at least 50,000 Dash of credits
///       (`SYSTEM_LIMITS_V6.large_withdrawal_min_total_credits`), on the identity, the address
///       and the shielded path alike. Platform's total credits drop when a withdrawal is
///       accepted, so they are what Core's credit pool keeps once every accepted withdrawal is
///       paid, less what Core holds that Platform has not credited yet. 15% of 50,000 Dash is
///       7500 Dash: a withdrawal accepted there stays within the Core-anchored limit until
///       withdrawals accepted after it have taken 23,333 Dash more out of the pool ahead of it.
///       The refusal is `LargeWithdrawalTotalCreditsTooLowError` (41500), without a fee: check
///       tx gives it, a proposer leaves the withdrawal out and a block holding it is rejected.
///       A withdrawal of 1500 Dash or less is accepted whatever Platform holds.
///     - `pool_withdrawals_into_transactions_queue` 3 (`DRIVE_ABCI_METHOD_VERSIONS_V12`, the
///       generation of note 2) keeps such a withdrawal from holding the queue. It reads the first
///       16 queued withdrawals (`SYSTEM_LIMITS_V6.withdrawal_pooling_candidates_per_block_limit`)
///       in the queue's order, by pooling type, then Core fee rate, then age, passes over one that
///       does not fit what the daily limit and the Core-anchored limit have left, and pools the
///       ones behind it that fit, up to the 4 a block pools; version 2 stops at the first that
///       does not fit. A withdrawal passed over stays queued, keeps its place in that order, and
///       is pooled in a later block where the limits have that much left when it is read. The
///       queue is therefore no longer served strictly in order: while the limits are short, a
///       smaller withdrawal is pooled before a larger one read ahead of it.
///     - Dash Core before its V24 fork admits no asset unlock above 2000 Dash (`LimitAmountV22`),
///       so it does not mine a larger withdrawal. This version does not wait for V24: a network
///       must have V24 active on Core before it activates protocol version 16.
///
/// 20. **A unique key pays for the hash it is found by**: a key of a unique type (an
///     ECDSA_SECP256K1, BLS12_381, ML_DSA_65, SLH_DSA_SHA2_128S, ECDSA_P384,
///     ML_DSA_65_ECDSA_P384 or ML_DSA_44 key) is found by a hash the node computes from the
///     key's data, and from this version registering one pays for that hash, as registering a
///     key of a type that is not unique does (note 5).
///     - `insert_reference_to_unique_key` 1 (`DRIVE_VERSION_V11`) returns the `Sha256RipeMD160`
///       operation, when the cost is estimated and when the key is written. Generation 0 built
///       that operation and left it out of what it returned, so in protocol versions 1 to 15
///       no unique key pays for its hash.
///     - The price is that of the hashing rates the fee schedule already has, 6,000 credits
///       and 5,000 for each 64 byte block of the key's data: 11,000 credits for an
///       ECDSA_SECP256K1 key (16,000 for one registered uncompressed, 65 bytes), a BLS12_381,
///       an SLH_DSA_SHA2_128S and an ECDSA_P384 key, 111,000 for an ML_DSA_44 key (1,312
///       bytes), 161,000 for an ML_DSA_65 key (1,952 bytes) and 166,000 for an
///       ML_DSA_65_ECDSA_P384 key (2,001 bytes). No fee number changes.
///     - It is a processing fee of every transition that registers a unique key:
///       `IdentityCreate`, `IdentityCreateFromAddresses`, `IdentityCreateFromShieldedPool` and
///       an `IdentityUpdate` that adds one. The storage fee of a key does not change.
///     - Of the classical unique types, a transition of this version registers only the keys
///       note 15 still allows (an ECDSA_SECP256K1 key, a temporary ECDSA_P384
///       key, an ECDSA_P384 key at the MEDIUM security level), and no BLS12_381 key. Keys the
///       system writes (a devnet's genesis test data) are charged to nobody, as before.
///
/// 21. **An identity request says which keys it wants**: an identity holds any number of keys,
///     and a key of this version is up to 2,001 bytes, so an answer holding every key can be
///     larger than a client accepts. From this version `getIdentity` and
///     `getIdentityByPublicKeyHash` accept request V1 and `getIdentityByNonUniquePublicKeyHash`
///     request V2 (`DRIVE_ABCI_QUERY_VERSIONS_V4`), answered with the identity's balance and
///     revision and the keys the request selects. This changes no state and no block: it is a
///     query, proof and client change.
///     - A request selects named key ids, the last key of a purpose and security level (the
///       last entry of that kind in the identity's key index, a disabled key included), and
///       the current key bound to a contract or to one of its document types, at most
///       `max_returned_elements` (100) in all; or the first page of all keys, the first
///       `max_returned_elements` in storage order. Storage order is key id order for ids
///       below 128 only.
///     - `getIdentityKeys` accepts request V1, which names the key a page of all keys starts
///       after and is answered with a proof of that page and of the identity's revision.
///     - A search for keys by purpose and security level is answered in request V1 of
///       `getIdentityKeys` from the identity's key index: the last key of a kind, or up to
///       `max_returned_elements` keys of each. The query of a V0 search selects no key, so its
///       answer was always empty, with a proof that verified. From this version a V0 search is
///       refused. No table changes for it: the bounds of `keys` in
///       `DRIVE_ABCI_QUERY_VERSIONS_V4`, which admit V1, decide both.
///     - `fetch_identity_with_keys` `Some(0)` and `prove_identity_with_keys` `Some(0)`
///       (`DRIVE_VERSION_V11`) read and prove it, the proof as one GroveDB proof, and
///       `verify_identity_with_keys` `Some(0)` (`DRIVE_VERIFY_METHOD_VERSIONS_V5`) verifies
///       it. A page that is full names the key to continue after; a shorter one proves that
///       no key follows.
///     - The earlier request versions are still accepted and still answered with the whole
///       identity, as a client that has not yet verified an answer of this version sends them.
///       From this version they refuse an identity of more than `max_whole_identity_keys`
///       (1,000) keys, with an error that names the requests above.
///
/// 22. **A DashPay profile publishes a post-quantum Platform address**:
///     `SYSTEM_DATA_CONTRACT_VERSIONS_V5` selects DashPay contract
///     v4, loaded at genesis from this version and written over v3 by the upgrade to it
///     (`transition_to_version_16`), as the upgrade to 15 wrote v3: without the contract
///     update checks and without storage flags. `profile` changes, and one private type is
///     added (note 26). Since note 13 the Platform address a v3 profile
///     publishes, a `P2pkh` or a `P2sh` one, can no longer be paid.
///     - `postQuantumPlatformPaymentAddress` is a new property of 33 bytes, last in position:
///       the storage form of a `P2pqkh` (type byte 2) or a `P2pqsh` (type byte 3) address
///       (note 12). The `postQuantumPlatformPaymentAddressType` rule holds the type byte to 2
///       or 3 when the profile carries the property; any other is
///       `DocumentPropertyConstraintViolatedError` (10422), paid, and a value that is not 33
///       bytes is refused by the property's schema.
///     - `platformPaymentAddress` keeps its name, its position and its 21 bytes, so a profile
///       stored before this version reads back as it was written and nothing stored is
///       rewritten. The `platformPaymentAddressKept` rule takes the place of v3's
///       `platformPaymentAddressType`: a replace carries the address the stored profile
///       holds, byte for byte, or none. A create that carries one, and a replace that adds
///       or changes one, is refused (10422). An address already published stays until its
///       owner removes it.
///     - `corePaymentAddress`, `shieldedAddress` and every other document type, `contactRequest`
///       and the 589-byte `privateContactRequest` included, are as v3 has them (note 26). The
///       contract has no data trigger, as from protocol version 15.
///     - No fee number changes. The rule reads the stored profile a replace has fetched
///       already, so it adds no state read.
///
/// 23. **ML_KEM_768_ECDH_P384 identity keys**: the composite of an ML-KEM-768 key and a P-384
///     key exchange, the key encapsulation mechanism `id-MLKEM768-ECDH-P384-SHA3-256` of the
///     IETF Composite ML-KEM specification (draft-ietf-lamps-pq-composite-kem), exists from
///     this version (`ML_KEM_768_ECDH_P384_KEY_INITIAL_PROTOCOL_VERSION`). The secret it shares
///     stays hidden while either scheme holds. Like note 4 it names no table of its own: the
///     key type is refused while a transition is decoded before this version. It is held to
///     the rules of an ML-KEM key (note 5).
///     - `KeyType::ML_KEM_768_ECDH_P384` is 13, which is also the branch of the hardened tree
///       a wallet derives the key under. Its data is 1,233 bytes: the 1,184 byte ML-KEM-768
///       encapsulation key, then the 49 byte compressed P-384 point. The specification writes
///       the point uncompressed; the encoding differs only there, as that of an
///       ML_DSA_65_ECDSA_P384 key does (note 16), and the shared secret is the specified one.
///       It is one key type and not an ML_KEM_768 key beside an ECDSA_P384 key: the
///       specification forbids using either half by itself or in another key.
///     - A transition registering one (`IdentityCreate`, `IdentityUpdate`,
///       `IdentityCreateFromAddresses`, `IdentityCreateFromShieldedPool`) is not active before
///       this version and is refused unpaid there (`StateTransitionNotActiveError`, 10603).
///     - Key structure validation 1 refuses a key of the type registered for a purpose other
///       than ENCRYPTION or DECRYPTION (`IdentityPublicKeyTypeNotAllowedForPurposeError`,
///       10540), and key data that is not an encapsulation key: another size, a first half
///       that fails the encapsulation key check of FIPS 203 section 7.2, or a second half that
///       is no compressed point of the curve, checked in that order
///       (`InvalidIdentityPublicKeyDataError`, 10511). Key structure validation 2 (note 15)
///       allows it: it is a post-quantum key.
///     - The key signs nothing. It carries no proof of possession: a signature beside one is
///       refused (`SignatureShouldNotBePresentError`, 20008). A transition that names one as
///       its signing key is refused unpaid (`InvalidIdentityPublicKeyTypeError`, 20001).
///     - Without a proof of possession the type is not unique, as an ML-KEM key type is not:
///       any number of identities may register the same key, which is found by its hash among
///       the non-unique key hashes. An update adding a key the identity already holds is
///       refused with a fee by identity update state validation 2
///       (`DuplicatedIdentityPublicKeyStateError`, 40206).
///     - `KeyType::signature_verify_cost` is 0: there is no signature to check. Adding a key
///       is charged for the bytes it stores and for the hash it is found by, which the node
///       computes from the key's 1,233 bytes (`insert_reference_to_non_unique_key` 1):
///       106,000 credits at the hashing rates of the fee schedule, 6,000 and 5,000 for each
///       of 20 blocks of 64 bytes. No fee number is added or changed. Checking the key data
///       takes about 18 microseconds, 16 of them for the point, where an ECDSA_P384 signature
///       check priced at 400,000 credits takes about 350 on the same machine; it is not
///       charged by itself, as the check of an ML-KEM key and the point check of an
///       ECDSA_P384 key are not.
///     - No limit changes. A key fits the 4,096 bytes one stored key may take, and a
///       transition adding the six keys `max_public_keys_in_creation` allows carries 7,398
///       bytes of key data.
///     - The key type has its own emergency switch, `KeyTypeMlKem768EcdhP384`, id 17 (note
///       2), which refuses adding a key of the type; the switches of ML_KEM_768 and
///       ECDSA_P384 do not reach it. Keys already registered stay readable, and encrypting to
///       one happens in clients, outside consensus.
///     - It is not a key type of platform addresses (note 12): it signs nothing.
///
/// 24. **Private document entries of up to 16,384 bytes**: a private document type may declare
///     entries of up to 16,384 bytes (`max_private_document_entry_size`, `SYSTEM_LIMITS_V6`),
///     four times the 4,096 of protocol version 15, so that one entry can hold an
///     ML_KEM_768_ECDH_P384 ciphertext (1,137 bytes, note 23) and a post-quantum signature (an
///     ML_DSA_65 signature is 3,309 bytes) beside its payload and its envelope.
///     - Registration refuses a type declaring a larger `entrySize` as it refused one above
///       4,096 (`InvalidContractStructure`), and the basic structure of a
///       `PrivateDocumentCreateFromShieldedPool` refuses a larger entry
///       (`InvalidPrivateDocumentEntrySizeError`, 10427). Protocol version 15 keeps 4,096.
///     - A type keeps the `entrySize` it was registered with: an update cannot change it.
///     - A store of 16,384-byte entries keeps 32 of them to a chunk (chunk power 5), within the
///       store limits protocol version 15 set. Drive stores each entry after a 16-byte header,
///       and GroveDB takes a stored entry of up to 65,535 bytes.
///     - No fee number changes. Each entry pays its bytes at the storage rate and the flat
///       entry fee of `fee_version.private_document`, and the fixed fee of a create covers
///       what its operations meter at every entry size up to 16,384.
///     - A transition of 65,535 bytes (note 9) carries three entries of 16,384 bytes.
///
/// 25. **The key exchange contract**: a system contract in which two identities establish one
///     secret, for any application to use from its own documents
///     (`SystemDataContract::KeyExchange`, `KEY_EXCHANGE_CONTRACT_INITIAL_PROTOCOL_VERSION`).
///     `SYSTEM_DATA_CONTRACT_VERSIONS_V5`'s `key_exchange: 1` selects its schema: it is
///     registered at genesis from this version (`create_genesis_state` v1, behind a `>= 16`
///     branch) and written to state by the upgrade to it (`transition_to_version_16`), without
///     storage flags, as every system contract is. Below this version it does not exist.
///     - Its only type, `keyExchange`, is private. The shielded pool pays for an append of
///       1,371-byte entries to one of 256 buckets (note 27). The schema declares one 32-byte
///       property, `exchangeId`, because a private type needs a property to register. Clients
///       derive it from the shared secret. The entry omits it. A Batch cannot create a public
///       exchange. There are no indexes, owners, references, replacements or deletions.
///     - `requiresIdentityDecryptionBoundedKey` 2 lets a recipient bind decryption keys to the
///       type and keeps a pointer to the newest. Clients check the recipient key (note 23),
///       the sender's authentication and the contents. Consensus sees only the opaque entry,
///       so there is no identity-key lookup on append and the ordinary private entry fee applies.
///     - `parse_private_document` 1 reads the optional `buckets` in the contract's JSON source
///       and in a schema written back from a typed definition. Protocol version 15 keeps
///       generation 0, which accepts only `entrySize`.
///
/// 26. **DashPay contact requests through a key exchange**: DashPay v4 (note 22) adds the
///     private type `privateContactRequestV2`: 784-byte entries in 256 buckets (note 27),
///     immutable, not deletable, with no bounded key requirement. Its entries are keyed by a
///     key exchange between the two identities (note 25; version 2 of the private document
///     envelope), and its plaintext carries the 16 script tree roots of Core post-quantum
///     addresses in place of an extended public key. The upgrade creates its 256 stores, as a
///     contract update adding a private type does. Where an entry is appended and which address
///     a payer uses are client rules; the chain stores the entries without reading them.
///     - The public `contactRequest` and the 589-byte `privateContactRequest` of protocol
///       version 15 are as v3 has them, to the byte, and both still take new requests beside
///       the new type. They are the only contact requests that carry a key Core can pay
///       while Core has no post-quantum addresses. Both exchange keys over secp256k1 alone,
///       and a public request names both identities on chain; a later protocol version is
///       expected to close them to new requests once Core pays the roots.
///     - A private type may declare `creationRestrictionMode` from this version, as 0 or 2
///       (`parse_private_document` 1; 1, the contract owner alone, is refused at
///       registration), and the private document create from shielded pool
///       `transform_into_action` 1 refuses an append to a type declaring 2 (nobody creates),
///       with `DocumentCreationNotAllowedError` (10416) and without a fee, as every refusal
///       of that transition is. No system contract declares it on a private type.
///     - No fee number changes: an append pays the ordinary private entry fee for its size.
///
/// 27. **Private document types in buckets**: a private document type may spread its entries
///     over up to 256 stores, its buckets (`private: { "entrySize": n, "buckets": b }`,
///     `max_private_document_buckets`, `SYSTEM_LIMITS_V6`), so that a reader downloads only the
///     buckets it needs. Which bucket an entry is for is the clients' convention: the chain
///     never reads an entry.
///     - `buckets` is an optional keyword of the typed definition of `private`, available from
///       this version, the first that carries definitions; a type that leaves it out has one
///       bucket, bucket 0. Registration refuses 0 and more than 256 (`InvalidContractStructure`)
///       and protocol version 15's schemas keep refusing the key. The private types of one
///       contract hold at most 1024 stores together
///       (`max_private_document_stores_per_contract`): about 30 bytes declare a type of 256
///       buckets, so the size of a contract alone would let it carry over 500,000, each of
///       which admitting the contract builds to estimate its fee. Both limits are checked after
///       the parse in check tx too (`DataContract::ensure_private_document_limits`), where the
///       parse does not validate, with the error a block gives. A type keeps its buckets: an
///       update cannot change `private`. The compiled form of a type of one bucket is the bytes
///       it was before (`StoredDocumentStorage::Private`); one of more is
///       `StoredDocumentStorage::PrivateInBuckets`, the variant appended for it.
///     - Drive creates one store for each bucket, at the one-byte key of its number under the
///       type: bucket 0 at `[0]`, where a type without buckets has its one store, which is
///       unchanged (`insert_empty_private_document_store_operations` 0, edited in place: a type
///       of one bucket gets the one store it got before).
///     - `PrivateDocumentCreateFromShieldedPool` version 1 names the stores its entries go to
///       (`STATE_TRANSITION_SERIALIZATION_VERSIONS_V5`, which keeps version 0 the default): a
///       list of targets, each a contract, a private type, a bucket and the entries appended
///       there. Its sighash binds every target in order: `29 || 1 || SHA-256(target count ||
///       for each target: contract || type name || bucket || entries)`, 34 bytes, so it never
///       equals the 33-byte data of a version 0
///       (`private_document_create_targets_extra_sighash_data`). Version 1 is not active
///       before this version and is refused there without a fee
///       (`PRIVATE_DOCUMENT_BUCKETS_INITIAL_PROTOCOL_VERSION`). Version 0 appends to bucket 0
///       of one type.
///     - One version 1 transition may append to up to 4 stores
///       (`max_private_document_targets_per_transition`, `SYSTEM_LIMITS_V6`), of one contract
///       or of several, under one bundle: entries that belong together, such as a key exchange
///       and the first document keyed by it, pay for one proof and one bundle and land in one
///       block or not at all. Basic structure refuses no target or more than 4
///       (`InvalidPrivateDocumentTargetCountError`, 10433) and two targets naming the same
///       contract, type and bucket (`DuplicatePrivateDocumentTargetError`, 10434); each
///       target's entries are held to what version 0 holds a transition's to, and the entries
///       of all targets together to `max_private_document_entries_per_transition` (16).
///       Entries of different targets may differ in size.
///     - The fee of a version 1 transition is the bundle once and every entry at its own size
///       (`compute_private_document_create_targets_fee`): for one target it is the fee of a
///       version 0 with the same entries, and for several it is the fee of the transitions
///       that append them apart, less one bundle's base fee for each target after the first.
///     - The transform checks every target whole, in order, as it checks the one target of a
///       version 0, and refuses the transition without a fee at the first target it refuses,
///       whichever check refuses it: a bucket the type does not have
///       (`PrivateDocumentBucketNotFoundError`, 40155) as every other mismatch, and last, in
///       generation 1, a type that takes no new entries. A version 0 transition has one target
///       and can never fail the bucket check, so it is judged as before
///       (`transform_into_action` 0 of the private create, edited in place).
///     - `getPrivateDocumentEntries` accepts request V1, which names the bucket a page reads
///       (`DRIVE_ABCI_QUERY_VERSIONS_V4`); request V0 reads bucket 0. A bucket the type does
///       not have is refused as an invalid argument. A proof of a page binds the bucket's store
///       element, so one bucket's proof does not verify as another's.
///     - No fee number changes: the fee of a create is the same in every bucket, and it covers
///       what an append to the deepest of 256 buckets meters.
///
/// 28. **Document permissions are registered**: a document type may declare `permissions`,
///     named rules granting the actions on its documents to subjects, and a contract may
///     declare shared roles in its config (`config.roles`) for the rules to name. This version
///     parses, checks, freezes and stores them; no generation it selects evaluates them on a
///     document write, which comes with write enforcement.
///     - Parser generation 5 (`try_from_schema` 5, `CONTRACT_VERSIONS_V8`) parses a type's
///       `permissions`, the `when` of a rule (`parse_permission_condition` `Some(0)`), and
///       compiles the roles its rules name (`compile_role` `Some(0)`); a type declaring none
///       parses as with generation 4. `try_from_definition` `Some(1)` builds a definition
///       through it, and the native schema check 3 (`check_document_type_schema`) admits the
///       keyword.
///     - `validate_permissions` `Some(0)` holds the rules and the roles, under full validation,
///       to `max_permission_rules_per_document_type` (16), `max_contract_roles` (16),
///       `max_role_delegation_depth` (4) and `max_role_classification_steps` (2,000,000), in
///       `SYSTEM_LIMITS_V6`, and a role's leaves to the limits of a `refersTo` reference. It
///       refuses a type with permissions declaring a property under a system name.
///     - Config V3 carries the roles (`config` at most 3). The default stays 2: a contract
///       carries a V3 config where it declares one, and one that does not, a system contract
///       included, carries a V2 config as at protocol version 15, so a chain born at this
///       version stores its contracts as a chain upgraded to it does. A contract create or
///       update carrying a V3 config is active from this version, in format version 3; below
///       it, and in formats 0 and 1, it is refused unpaid as not active
///       (`StateTransitionNotActiveError`, 10603). Contract create and update check the leaves
///       of the roles against state (`data_contract_reference_validation` 1,
///       `DRIVE_ABCI_VALIDATION_VERSIONS_V12`).
///     - The rules and the roles are frozen once registered: document type `validate_update` 4
///       and `validate_config_update` 3 (`DPP_VALIDATION_VERSIONS_V7`), and
///       `validate_schema_compatibility` 3. An update never sends a config of a lower version
///       than the stored one. An update adds a required property, or a required member of an
///       object, to a type with permissions only where its rules cover it (`validate_update` 4).
///     - A document type stored compiled, in a contract stored as JSON schemas (format version
///       2), is stored in form 1 (`contract_storage_document_type_version` 1), which holds its
///       parsed permissions.
///     - `apply_property_reference` `Some(2)` reads `$actorId`, the identity that signs the
///       transition, in a `refersTo` or `ownerRefersTo` `findBy` or `where` wherever it reads
///       the writer, and shared roles name the actor so. Document reference validation 2
///       (`DRIVE_ABCI_VALIDATION_VERSIONS_V12`) is handed the actor beside the owner a lookup
///       reads, and checks a document write against such a reference with the identity
///       signing it; every place naming `$ownerId` reads the owner as before. It bills each
///       element of a list an `inList` reference or role leaf collects
///       (`where_list_credits_per_element`), once per list for a write's references and once
///       for a permission decision's role leaves, before the check. A role leaf does not hold by
///       a document past its `ttl`, whether or not the block-end cleanup has removed it.
///     - `parse_property_constraints` 2 reads `$actorId` in a `propertyConstraints` or
///       `deleteConstraints` rule and in the `when` of an `immutable` entry, as an identifier
///       compared by `equal`, `notEqual`, `in`, `notIn` and `contains` (the needle of an
///       identifier array), and the native schema check 3
///       admits it there; a document write judges such a rule with the identity signing it,
///       the sender of a transfer and the buyer of a purchase among them. A moderator's change
///       of fields and a restore are decided by moderation's own authority, so no such rule is
///       judged on them. A `retractedWhen` condition, an indexOnly type's rules and a read
///       through `$old.` do not read it.
///     - `authorize_document_action` `Some(0)` (`CONTRACT_VERSIONS_V8`) is the decision whether
///       a document type's permissions permit one document action by one identity, and its
///       read-free part.
///     - `DRIVE_STATE_TRANSITION_METHOD_VERSIONS_V6` (`DRIVE_VERSION_V11`): the replace and the
///       price update conversions write in the name of the stored document's owner, its
///       storage flags naming whoever holds its storage, and bump the signer's nonce. A write
///       by the owner is written as before, its storage flags naming the owner, whoever held
///       the storage. `document_from_replace_transition_action` 2 records as `$editorId` the
///       identity writing a replace when it is not the document's owner.
///     - `$editorId`: on a document type with permissions a replace, a price update or a
///       transfer by an identity other than the stored owner records it as the revision's
///       editor, behind presence bit 2048 of document serialization format 3; one by the owner
///       and a purchase record none, and a moderator's change of fields keeps the stored one.
///       Neither indexable nor read by a rule. Only such a type sets the bit, so every document
///       written before is serialized as before. The estimates count its 32 bytes on such a type
///       (`estimated_size` 1 and `max_size` 1, unchanged for every type without permissions).
///     - `verify_state_transition_was_executed_with_proof` 2 (`DRIVE_VERIFY_METHOD_VERSIONS_V5`)
///       checks a replace on a document type with permissions against the owner and the price
///       of the proved document, refuses a document older than the revision a transfer, a price
///       update or a purchase gave it, checks the document a replace, a price update, a transfer
///       and a purchase there leave at that revision, unlisted after a transfer or a purchase and
///       its `$editorId` included, and reports every write there but a create as the affected
///       state: the proof does not say which identity signed it. A delete is reported as the
///       affected state on every document type: its proof is the document's absence, which does
///       not say what removed it. Generations 0 and 1 apply the
///       same rules to a proof whose producer writes in the owner's name. On every document
///       type generation 2 compares the document a create or a replace describes with the
///       proved one as the type stores each property, so an integer sent for a `number` is the
///       float it is stored as, and a negative zero is not zero; generations 0 and 1 compare by
///       value.
///     - The batch `transform_into_action` 3, `contract_moderation_gate` `Some(1)`, create and
///       replace structure validations 3 and 1, and create, replace, delete, erase, transfer,
///       price update and purchase state validations 4, 3, 2, `Some(1)`, 1, 1 and 1
///       (`DRIVE_ABCI_VALIDATION_VERSIONS_V12`) enforce a document type's permissions on every
///       document action: the decision reads roles and totals billed to the transition, a write
///       no rule could permit is refused before the permission reads, a grantee's replace and
///       price update are written in the owner's name, a grantee's replace keeps the
///       document's listing unless the grantee may reprice it, and a barred identity acts on
///       its own documents only. A purchase keeps its listing, price and seller checks. Check
///       tx reserves, for a document action whose state it does not validate, an allowance for
///       each role leaf and total its decision may read, and, for each other contract a leaf
///       reads, the fetch of a stored contract of the most it can take, estimated without
///       state (`permission_reservation` `Some(0)`, `estimated_contract_fetch_cost` `Some(0)`).
///
/// 29. **Token claims into a shielded pool can sign an amount**. The active version range
///     of a batch carrying `TokenClaimToPool` version 1 starts at protocol version 16,
///     independently of the batch version. The serialization table selects version 1 by
///     default for the claim builder. The signed amount must be in `1..=i64::MAX`.
///     The transform compares it with the distribution before proof verification. A mismatch
///     (40727) costs nothing in CheckTx and reserves no nonce. In a block it costs the fee
///     and advances the identity contract nonce. On a match, CheckTx and block execution
///     both verify the bundle against the negative of the signed amount. Version 0 remains
///     valid and only block execution verifies its bundle.
///
/// 30. **A P2SH witness has one encoding, for a script whose keys are distinct**: witnesses are not signed, so before this version
///     anyone relaying a transition that spends from a P2SH address could rewrite its witness
///     and keep it valid: append up to the 17 entries a witness holds, empty or `[0x00]` or
///     junk of any size after the signatures the check needs (a 1-of-1 spend padded to 65,535
///     bytes executed), or rewrite the header byte of a signature, which the check never read.
///     `verify_p2sh_witness` 1 (`STATE_TRANSITION_METHOD_VERSIONS_V4`, in place) takes exactly
///     `threshold` entries, each a 65-byte compact signature whose header names a compressed
///     key and the recovery id of the script key it verifies with, and whose S is low; no
///     placeholder entry, leading or not. A witness that breaks it is refused unpaid, as a P2SH
///     witness that does not verify is. A witness the signers make (the `threshold`
///     signatures, in the order of their keys) verifies as before, with the same operations
///     and fee. Protocol version 15 keeps generation 0, for replay.
///     - A script naming one key twice (`OP_2 <K1> <K2> <K1> OP_3 OP_CHECKMULTISIG`) still has a
///       few orderings of its signatures that verify (`[s1, s2]`, `[s1, s1]`, `[s2, s1]`), each
///       exactly `threshold` signatures in their one form, the walk trying at most the
///       script's keys. Such a script is only an address funded before this version, since a
///       P2SH address can no longer be credited (note 13), so no rule is added for it.
///
/// 31. **Archive fee distribution and epoch payouts**. Blocks collect archive credits in a
///     separate pool. Epoch changes recover shares from skipped epochs, spread the pool over
///     future epochs starting with the current one, and include archive shares in proposer
///     payouts. Proposer and reward-share products use `u128` before division. The protocol
///     executing the payout selects `FinalizedEpochInfo::V1` with both archive totals, so the
///     first payout under protocol 16 can write V1 for an epoch recorded as protocol 15.
///
/// 32. **Archive fee settlement**. `validate_fees_of_event` (2) and `execute_event` (3)
///     include the archive fee in the charge to the identity, address inputs or asset lock
///     paying for a transition, or in the shielded pool fee. `FEE_VERSION5` charges 6,750
///     credits per transaction byte and 844 per declared witness byte. Pool spends report
///     their flat fee plus the archive fee as gas wanted.
///
/// 33. **Epoch query bounds**. Storage pool updates match balances by two-byte epoch key.
///     Epoch reads and proofs of finalized epochs exclude pool root keys before applying row
///     limits, including descending reads through epoch zero
///     (`CREDIT_POOL_METHOD_VERSIONS_V2` and `DRIVE_VERIFY_METHOD_VERSIONS_V5`).
///     `getEpochsInfo` proofs keep the query of every earlier version, which released clients
///     verify them with. There a pool root key between two epochs takes a row of the limit, so
///     a proved page across one can be an epoch short.
///     `getEpochsInfo` lists a descending request newest first, with and without a proof
///     (`get_epochs_infos` 1 and `verify_epoch_infos` 1). Before, it listed every request
///     oldest first.
///
/// 34. **Batch content rules and contract nonce validation 1**. Batch `revision` 1 checks
///     the item count before reading any identity contract nonce. Each item must fit the
///     window at the start of the batch. As in Drive's merge, zero and values using the
///     bitmap bits are `InvalidNonce`. The first nonce must be 1 through 23. Later jumps may
///     advance by 24. Larger advances and first nonces of 24 or more are `NonceTooFarInFuture`.
///     A gap 24 or more positions behind the tip is `NonceTooFarInPast`, even if marked missing.
///     - `validate_base_structure` 1 keeps V0 at one item. In a multi-item V1 batch, nonces
///       must increase in wire order per contract across documents and tokens. At most one
///       shielded bundle is allowed, including document payments. History erasure must
///       stand alone and a token mint must name its recipient.
///     - `max_transitions_in_documents_batch: 10` admits up to ten V1 items. For two or more,
///       `process_batch: Some(0)` executes each item in order and rewinds the trial on
///       a late refusal. The normal block gas limit bounds these batches.
///
/// 35. **Batch signer floor and fee settlement**. Batch `identity_minimum_balance_pre_check`
///     2 retains the single-item sponsorship rules. For multiple items the signer must cover
///     the unsponsored floor, including bundle verification and the archive
///     charge for transaction and declared witness bytes. On success a sole sponsor covering
///     every item can also pay shared processing and archive charges together. The signer
///     pays any bid. Generation 3 of `execute_event` settles the batch once, after
///     all items succeed or the trial is rewound for a paid refusal. The signer pays for
///     metered processing through the refused item, archive and first-item nonce storage.
///     Archive fees are active under `FEE_VERSION5` with `archive_fee: Some(0)`.
///
/// 36. **State before a block**. Not consensus: it selects what a node proves for a waiting
///     client and what that client reads. `verify_state_transition_prior_state_with_proof`
///     `Some(0)` (`DRIVE_VERIFY_METHOD_VERSIONS_V5`, `None` in every earlier table) reads the
///     state a state transition's keys held at the block before the one that executed it, for
///     every kind whose proof names keys that can be listed: the balances a credit transfer, a
///     top-up and a credit withdrawal move; for a batch of document and token items each key
///     each item names; and as entries, each key a value or absent, for every other kind. The
///     credit balance of the transition's owner is reported beside them when the proof carries
///     it. A node proves the state before a block for the kinds the generation of the block's
///     protocol version reads, so a node at protocol version 15 or earlier proves none, and a
///     client reads none from it.
///     - A batch of several items is read in the shape its proof after the block is read in,
///       one result per item (`VerifiedBatchFinalState`), from the proof the merged prover
///       (`prove_batch_state_transition: Some(0)`) makes of the same query a block earlier.
///       A key several items name is read once, as the block before left it.
///
/// 37. **An identity's proof names its keys**. Not consensus: it selects what a node proves
///     for a client. `prove_state_transition` 2 (`DRIVE_VERSION_V11`) proves a state transition
///     that creates an identity (from an asset lock, from addresses or from the shielded
///     pool), updates one or tops one up from the shielded pool as the keys the transition
///     names, with the identity's balance and revision where the transition changes them.
///     Generation 1 proved every key the identity holds, a proof that grew with the identity
///     and whose keys cannot be listed. The proof then says nothing of the identity's other
///     keys: an identity update is answered with the keys it added or disabled, and a top-up
///     from the shielded pool with the balance and the revision
///     (`VerifiedPartialIdentityWithShieldedNullifiers`). A client reads either layout by the
///     producer's generation, and with the named keys the state before these kinds is read
///     too (note 36).
///
/// 38. **A token's schedule after a claim**. Not consensus: it selects how a client verifies
///     and a node reads a token's pre-programmed distributions. A token's pre-programmed
///     subtree holds one tree per release time, under its 8 big-endian bytes, and beside them
///     the tree of each recipient's last claim, under the 1-byte key
///     `TOKEN_PRE_PROGRAMMED_DISTRIBUTIONS_FOR_IDENTITIES_LAST_CLAIM_KEY`. The query the node
///     proves ranges over the whole subtree, so once a recipient has claimed it also returns
///     the last claims, and generation 0 of the verifier and of the unproved read refused them
///     as a time key that is not 8 bytes. `verify_token_pre_programmed_distributions` 1
///     (`DRIVE_VERIFY_METHOD_VERSIONS_V5`) and `fetch.pre_programmed_distributions` 1
///     (`DRIVE_VERSION_V11`) leave out the items whose path is exactly that tree. The query is
///     unchanged, so a node of any version proves what this verifier reads.
///
/// 39. **Masternode payouts keep their kind**. A script hash kept as a key hash
///     sent an owner-key withdrawal to a P2PKH script. `update_masternode_list` 3
///     passes Core's typed diff to `update_masternode_identities` 2 while storing
///     the same 20 bytes as before. `create_owner_identity` 3 and
///     `create_operator_identity` 1 use key builders of generation 1. They store
///     a P2PKH payout as ECDSA_HASH160 and a P2SH payout as BIP13_SCRIPT_HASH.
///     Owner updates and `update_operator_identity` 2 use `reconcile_payout_keys`
///     0 to match TRANSFER keys by kind and hash. Owner updates no longer call
///     `update_owner_withdrawal_address`.
/// 40. **Reconcile masternode payout keys on activation**. The first block reads
///     Core's list at the last committed chain-locked height and reconciles owner
///     and current operator TRANSFER keys before applying the block's own diff.
///     Operators a masternode returned to keep their withdrawal keys. Missing
///     identities are skipped by this step only. The version 15 step still needs
///     every current operator identity when upgrading directly from version 14.
/// 41. **Restore a returning operator's BLS key**. When a masternode returns to
///     an earlier operator, documents can reference its SYSTEM key again. Activation
///     also restores keys left disabled by earlier versions. Both paths preserve
///     the returning operator's TRANSFER keys.
/// 42. **Withdrawal destination**. Without an output script, a withdrawal pays
///     the enabled TRANSFER key with the highest numeric id. A bounded read detects
///     identities over the limit and refuses them. A refusal after the read in a
///     block pays for processing and consumes the nonce when the fee is affordable.
///     Only a successful transformation charges for threshold signing.
/// 43. **A document goes to an identity**. A transfer names its recipient by
///     identifier, and earlier versions do not look it up. Document transfer state
///     validation 1 (`DRIVE_ABCI_VALIDATION_VERSIONS_V12`) reads whether it is an
///     identity, on a document type with permissions or without, bills the read and
///     refuses the transfer with `RecipientIdentityDoesNotExistError` (40216) when it
///     is not. Check tx, which does not make the read, reserves its fee.
/// 44. **Storage refunds go only to registered identities**. `execute_event` 3
///     charges the payer one balance read per distinct refund recipient. A refund
///     whose recipient has no balance entry stays in the storage pools. Check tx
///     and block admission reserve the reads in `validate_fees_of_event` 2.
/// 45. **Required properties on existing document types**. Document type update 4
///     refuses a new required top-level property when moderators change fields,
///     since their changes revalidate the whole document. It also refuses one
///     when `immutable` lists the property or the top-level property holding a
///     new `generatedFrom` param it needs, even with a condition. An optional
///     generated property cannot be frozen either when a replace must set its
///     input. These checks return 10276 on types with or without permissions.
///
/// 46. **Index coverage for document references**. On contract create and update,
///     `data_contract_reference_validation` 1 requires a unique, unbucketed index
///     covering every `findBy` key and no others. No key may be transient. A local
///     mismatch gives `InvalidContractStructure` (10231), a foreign one
///     `ReferencedDocumentLookupInvalidError` (40137). A contract registered
///     earlier with such a reference keeps it. Its indexes and references
///     are fixed, so an update of it is refused like a registration.
///
/// 47. **A cost in another contract's token is signed for like a transfer**. A
///     document action whose `tokenCost` names another contract's token moves that
///     token from the signer to the owner of the document's contract. The batch
///     `advanced_structure` 3 (`DRIVE_ABCI_VALIDATION_VERSIONS_V12`) asks of the
///     signing key what a transfer of the token asks: the `CRITICAL` security level
///     (`InvalidSignaturePublicKeySecurityLevelError`, 20004) and, for a
///     contract-bound key, the token inside its bounds
///     (`ContractBoundedKeyOutOfBoundsError`, 20014). Both refusals are paid.
///     - A cost in a token of the document's own contract, a payment from a token's
///       shielded pool, and an optional cost the transition leaves out ask nothing
///       more than the document type does.
///     - For a key bound to a contract group the batch `transform_into_action` 3
///       also reads the memberships of the contract issuing the token, billed once
///       per contract.
///     - `verify_token_payment_signing_key` `Some(0)`
///       (`STATE_TRANSITION_METHOD_VERSIONS_V4`) makes a client ask the same before
///       it signs. This part is not consensus.
///
/// 48. **Segregated witness and Tenderdash consensus version 3**. The activation block
///     installs the full consensus parameters, preserving the evidence policy of version
///     15. InitChain installs them at genesis. The block and witness budgets are each
///     1 MiB, with witnesses retained for 100,000 blocks.
///     - `STATE_TRANSITION_SERIALIZATION_VERSIONS_V5` admits split form 0 alongside legacy
///       transactions. `DRIVE_ABCI_METHOD_VERSIONS_V12` selects init_chain, check_tx,
///       run_block_proposal and process_raw_state_transitions 1 and consensus_params_update 3.
///     - `DRIVE_ABCI_VALIDATION_VERSIONS_V12` selects generation 1 of the processor and
///       CheckTx event builder. Identity signatures, asset locks, address witnesses, key
///       proofs and shielded bundles are verified separately from execution in both forms.
///       Pool token mints and burns use the signed actions digest for group operations
///       (`DRIVE_STATE_TRANSITION_METHOD_VERSIONS_V6`).
///
/// 49. **Reference lookup by index**. In `document_reference_validation` 2, a
///     `findBy` query that no index of the referenced type can serve finds no
///     document. The reference fails with `ReferencedEntityNotFoundError` (40120),
///     so an `anyOf` can try the next operand.
///
/// 50. **Index properties and unique values**. Registration and update require each
///     property at most once per index (`validate_distinct_index_properties` Some(0),
///     10231). The whole dotted path is the name. A stored contract with a repeated
///     property can be read but cannot be updated from protocol version 16.
///     - An index answering a filtered `countOf` or `sumOf` in a submitted contract
///       lists each filter key once. Count, sum and average queries and their proof
///       plans require every filter field in the part of the index they compare
///       (`aggregate_index_shape` Some(0)).
///     - `validate_uniqueness_of_data` 3 checks every position of a stored unique
///       index. A write taking another document's values is refused (40105).
///       A replace may keep its own values.
///     - A write whose values for a unique index cannot be checked is refused
///       (`ValueError`, 10103).
///
/// 51. **A contract update sets the contract's search entries**. The keyword search contract
///     holds a document for each keyword of a contract, and two for its description
///     (`DRIVE_VERSION_V11`).
///     - An update may replace the single keyword of a contract by one or more others. All
///       keyword documents of a contract are referenced from one index group, which the delete
///       of the last one removes, and earlier versions built that delete without looking at
///       the new keywords the same update adds to the group, so they cannot apply the
///       replacement. `update_keywords` 1 builds the deletes knowing those inserts, and the
///       group stays, holding the new keywords.
///     - An update that lists no keywords deletes the contract's keyword documents, and one
///       without a description deletes its `shortDescription` and `fullDescription` documents
///       (`update_contract` 4, `update_description` 1). Earlier versions leave them, and the
///       contract stays in search under what it no longer lists. What the search contract
///       holds decides, not the previous version of the contract: documents left before this
///       version go with the next update of their contract that does not list them, a token
///       configuration update included. No other contract is migrated. The `fullDescription`
///       is written when a contract is registered, and by no update: a contract that gets a
///       description again has a `shortDescription` alone.
///     - The keyword search contract is version 2 (`SYSTEM_DATA_CONTRACT_VERSIONS_V5`), loaded
///       at genesis from this version and written over version 1 by the upgrade to it
///       (`transition_to_version_16`). Its three types declare `canBeDeleted:
///       "onlyWhenConsumed"` where version 1 says `false`: owners still can not delete a
///       document, and it may leave state, as the deletes above make it. A reference to one
///       is then a `deletableDocument` reference, and a contract declaring a
///       `permanentDocument` one is refused (`ReferencedDocumentTypeDeletableError`, 40122),
///       as is a write naming one through `$self.`. A contract registered before this version
///       with such a declaration can not be updated, and its documents can not take a new
///       reference to an entry. The documents in state are not touched.
///     - An update pays for the lookups of the search documents there are of its contract:
///       the keyword documents, and the `shortDescription`, also the `fullDescription` when
///       the contract has no description. Earlier versions read them without charging for
///       it. The estimate of an update prices these lookups and these deletes. Every other
///       update writes the same state as before, for the fee it had plus the lookups.
///
/// 52. **A new contract's description is counted in characters**. It is 3 to 100
///     characters long, as an update already holds it to, where earlier versions
///     count the bytes it takes (`validate_new_contract_description` 1,
///     `CONTRACT_VERSIONS_V8`). A description of up to 100 characters is admitted
///     in any script, up to 400 bytes, and one of 2 characters is refused
///     (`InvalidDescriptionLengthError`, 10264) whatever bytes it takes. These are
///     the lengths the keyword search contract's schema gives the documents that
///     hold it. Keywords stay counted in bytes.
/// 53. **Masternode identities are found by their owner and payout keys**. The table of
///     key hashes several identities can share lists a masternode's owner and
///     operator identities under the hashes of their OWNER and TRANSFER keys from the
///     moment they are created (`create_key_tree_with_keys` 1, `DRIVE_VERSION_V11`).
///     Earlier versions list only the keys such an identity gets later. The first
///     block of this version adds the missing entries of every masternode in the list,
///     disabled keys included, since a key stays listed when it is disabled. A hash
///     some identity holds as a unique key is left out in both cases, as a hash is
///     never in both tables, and the masternode identity is written all the same. As
///     for any other key in this table, a hash listed here can not be registered
///     as a unique key.
/// 54. **Generated text in one document is limited**. A document create, replace or
///     indexOnly delete may leave out a `generatedFrom` string property, and the platform
///     writes it. From this version the values it writes into one document take at most
///     `max_document_generated_bytes` bytes together (65,535, `SYSTEM_LIMITS_V6`), each
///     counted as the longer of itself and the text it is generated from, before any is
///     written (`fill_generated_properties` 1, `CONTRACT_VERSIONS_V8`). A
///     document over the limit is refused with `DocumentGeneratedPropertiesTooLargeError`
///     (10435) and nothing written; in a block it pays the nonce bump, as any refused
///     document transition does. A value the document sends itself is not counted.
///
/// 55. **ML_DSA_65_ECDSA_P384_HASH256 identity keys**: the hashed form of the composite key of
///     note 16, as ML_DSA_65_HASH256 (note 8) is of an ML_DSA_65 key, for a key that seldom
///     signs, exists from this version
///     (`ML_DSA_65_ECDSA_P384_HASH256_KEY_INITIAL_PROTOCOL_VERSION`). Like note 4 it names no
///     table of its own: the key type is refused while a transition is decoded before this
///     version.
///     - `KeyType::ML_DSA_65_ECDSA_P384_HASH256` is 14. Its data is 32 bytes, the SHA-256 of
///       the 2,001 byte composite public key with no domain tag. It is not unique to an
///       identity and is registered without a proof of possession; one that carries a
///       signature is refused (`SignatureShouldNotBePresentError`, 20008). It is found by
///       `RIPEMD160(SHA256(data))`, which is not the hash the full key of the same key pair is
///       found by, and pays 11,000 credits for that hash (note 5).
///     - A transition signed with one carries the public key in front of the signature: a
///       signature field of 5,406 bytes, 2,001 of key and 3,405 of signature. The size is
///       checked, then the hash of the carried key, then both halves of the signature, under
///       the context string `ML_DSA_65_ECDSA_P384_HASH256` as the `ctx` of the composite. The
///       full key signs under the empty one, so a signature made for either form of a key pair
///       is refused under the other. Any other size, another key and a signature either half of
///       which does not verify are `InvalidStateTransitionSignatureError` (20002), unpaid.
///     - Key structure validation 1 refuses key data that is not 32 bytes
///       (`InvalidIdentityPublicKeyDataError`, 10511) and a key of the type registered for
///       ENCRYPTION or DECRYPTION (`IdentityPublicKeyTypeNotAllowedForPurposeError`, 10540).
///       It is a post-quantum key, which key structure validation 2 (note 15) allows wherever
///       the composite key may be added, a MASTER key included.
///     - Checking one signature costs `verify_signature_ml_dsa_65_ecdsa_p384_hash256`, 505,000
///       credits, a new entry of the signature fee table that no earlier version reads. Adding
///       a key of the type checks no signature and is charged none
///       (`KeyType::proof_of_possession_verify_cost`).
///     - In the split form (note 48) its entry has the same 5,406 bytes and is verified by the
///       same rules.
///     - The key type has its own emergency switch, `KeyTypeMlDsa65EcdsaP384Hash256`, id 18
///       (note 2); the switches of ML_DSA_65_ECDSA_P384 and ML_DSA_65_HASH256 do not reach it.
///     - It is not a key type of platform addresses (note 12), which are hashes already.
///
/// 56. **Contract updates check only the tokens they add, and token changes follow the rules
///     of a new token**.
///     - A contract update holds the tokens it adds to the rules of a new token
///       (`validate_added_tokens` `Some(0)`, `CONTRACT_VERSIONS_V8`, run by the state
///       validation). A stored token is taken as it is, as an update may not change it.
///       Earlier versions check every token of the contract in basic structure. The order of
///       positions still holds for all tokens. Names and decimals, groups, a perpetual
///       distribution and the possible recipient of an added token are refused with a fee,
///       since only the stored contract tells which tokens are added; the rules every stored
///       token meets are still refused without one (contract update basic structure 3,
///       `DRIVE_ABCI_VALIDATION_VERSIONS_V12`).
///     - A token configuration update is held to the rule of a new token that it touches
///       (`token_config_update_transition_structure_validation` 1): names and decimals,
///       refused without a fee, and a possible recipient for new tokens
///       (`NewTokensDestinationIdentityOptionRequiredError`, 10265), refused with one. A
///       group action is checked when it is proposed and at every vote.
///
/// 57. **The contracts one document write reads through its references are limited**. A
///     reference to another contract, or to a document of one, reads that contract. From this
///     version the references of one document write read at most
///     `max_referenced_contracts_per_document` different contracts (16, `SYSTEM_LIMITS_V6`),
///     each counted once however many references name it, those a replace clears included. The
///     write that reaches one more is refused with `DocumentReferencesTooManyContractsError`
///     (40157) before that contract is read (`document_reference_validation` 2), whatever
///     another operand of an `anyOf` would find, and pays for what was read. Registration and
///     update refuse a document type whose references, with the roles its permission rules
///     name, name more than 16 other contracts (`validate_other_contracts_named` Some(0),
///     10231). A stored contract over it can be read but cannot be updated from protocol
///     version 16. A reference whose contract the document names is counted when the
///     document is written.
///
/// 58. **Expired time range windows are removed after a block, prepaid by who fills them**.
///     Under a `timeRange` index that declares a `ttl`, protocol versions 14 and 15 have every
///     write of a document of the type first drop trees of expired windows, up to a budget
///     taken from the index structure, and charge nobody for it. From this version:
///     - A write drops none (`min_time_range_ttl_drop_operations_per_write` is `None` in
///       `SYSTEM_LIMITS_V6`).
///     - A write that creates a tree in a window adds an entry for the window to a queue
///       of windows under `Misc`, keyed by the time the window expires, unless the queue
///       holds it already, and a write that creates a tree
///       under such an index, or a queue entry, pays what its removal will cost as
///       processing (`add_time_range_ttl_write_operations` `Some(0)`, `DRIVE_VERSION_V11`;
///       the `time_range_ttl` group of `FEE_VERSION5`: 1,800,000 credits, 50,000 for
///       every tree on the path to where it is created, and 3,200,000 more for every
///       ranking that holds a row for the group the tree is or is under). A write into trees that exist pays nothing more than before. An
///       estimate counts every tree the write could create.
///     - After a block's state transitions and its expired documents,
///       `drain_expired_time_range_windows` `Some(0)` (`DRIVE_ABCI_METHOD_VERSIONS_V12`)
///       takes the queue entries whose time has passed, oldest first, drops the expired
///       windows of each one's grid a tree at a time and removes the entry once nothing
///       expired is left under the grid, spending at most 1,024 trees and entries per block
///       (`max_time_range_ttl_drops_per_block`, `SYSTEM_LIMITS_V6`). So an index that no
///       write reaches again loses its expired windows too.
///     - `create_initial_state_structure` 5 creates the queue, empty, and the first block of
///       this version inserts it through the same helper
///       (`Drive::insert_time_range_ttl_windows_tree`). A window created before this version
///       has no entry until a write adds a tree to it; it also goes when a later window of
///       its grid expires. One stays when no write creates a tree in its grid again: a
///       delete, or any write that creates none, queues nothing.
///     - When a document changes, its indexes over windows that expire see each other's
///       operations, as its other indexes do (`update_document_for_contract_operations` 3,
///       `DRIVE_VERSION_V11`). At protocol versions 14 and 15 only an index the document
///       leaves sees them, which goes wrong where several indexes over the same windows share
///       the properties that follow. A tree they share can stay behind empty until its window
///       is removed, and a replace that changes a shared property and brings the document into
///       an index that left it out (`skipIfAbsent`) can fail with an internal error, since one
///       index removes a tree another one writes into.
///
///     No query can address an expired window at any of these versions, so what a client
///     reads does not change. What a write under such an index pays does.
///
/// 59. **Index-only documents take no action but create and delete**. A replace, a transfer, a
///     price update or a purchase that reaches its document type, an `indexOnly` one, is
///     refused with `InvalidDocumentTransitionActionError` (10404) without reading a document:
///     such a type stores none (batch `transform_into_action` 3). Before this version the read
///     itself failed with an internal error, since Drive refuses to fetch such a document by id.
///
/// 60. **What is priced at 0 is free**. `remove_from_identity_balance` 1 (`DRIVE_VERSION_V11`)
///     estimates a removal of 0 credits as one of 1 credit. An estimate starts from the largest
///     balance there can be, so generation 0 failed to estimate a removal of 0, which it applies,
///     and a purchase at 0 ended in an internal error.
///     - A document whose `$price` is 0 is bought for 0 credits: the buyer pays only the fees.
///       Before this version that worked only where the buyer itself owed a purchase action fee,
///       which merges with the price into one removal. Documents already priced at 0 are free
///       from the upgrade on. A document without a price stays not for sale
///       (`DocumentNotForSaleError`, 40108), and a transfer to its owner removes the price.
///     - So is a token priced at 0, by a direct purchase of an identity other than the contract
///       owner, into its balance or into the shielded pool.
///
/// 61. **Fee shares**. A contract's config may declare shares of its owner fee pot
///     (`feeShares`), from this version on: it selects `validate_fee_shares` 0 (dpp), which holds
///     a declaration to its pure-data rules, among them that each time it names is one in
///     milliseconds (`min_contract_fee_share_time_ms` to `max_contract_fee_share_time_ms`):
///     a declaration never changes, so one in seconds would leave the contract without its lock
///     for good. Every earlier version leaves it `None`, and a contract create or update
///     declaring fee shares is refused there, unpaid, as not active:
///     only a version 3 config holds a declaration, and only a format 3 contract carries one,
///     which no version before this one takes. The generations that judge and store a
///     declaration are selected here. For any other contract they bill and write what the
///     generations before them did (a version 3 config, which the declaration is a field of, is
///     one byte longer, the marker that it declares none):
///     - Contract create `basic_structure` 4 and update `basic_structure` 3 hold the declaration to
///       its rules, and create `state` 3 and update `state` 2 require the identities it names to
///       exist.
///     - `insert_contract` 4 and `update_contract` 4 store the holdings, and the `fee_shares` methods
///       of Drive are `Some(0)`.
///     - The contract fee claim `state` and `transform_into_action`, 1 rather than 0, pay the signer
///       of a claim of the owner pot of a contract with fee shares what its own holding is owed,
///       and nobody else, without the once-per-epoch rule and without reading or writing the pot's
///       last claim: the index is what the pot ever took in (the pot and what was paid out)
///       divided by the contract's shares, and a holding is owed what is unclaimed and its shares
///       of what the index gained since it was settled. The claim's conversion 1
///       (`contract_fee_claim_transition`, `DRIVE_STATE_TRANSITION_METHOD_VERSIONS_V6`) takes the
///       credits from the pot to the signer's balance, adds them to what was paid out and writes
///       the holding settled, or removes one with no shares left. On such a contract the
///       contract owner pays the owner part of a document action fee in full, as the signer and
///       as the gas sponsor. The moderators pot, and the owner pot and action fees of every other
///       contract, are as before.
///     - What was paid out, and the index a holding is settled at, count everything the pot took
///       in over the contract's life, and the same credits come back into a pot as fees once
///       they were claimed. Both are therefore 128 bits wide, stored in 16 bytes each (a holding
///       is `shares u32 | settled index u128 | unclaimed u64`, 28 bytes), where every amount of
///       credits is 64: at 64 bits a pot that had turned over about 184 million Dash would have
///       stopped paying for good. No claim is refused for the size of an amount, and a sum that
///       does not fit is corrupted state, an internal error.
///     - The proof of a claim of an owner pot (`prove_state_transition` 2, `DRIVE_VERSION_V11`,
///       not consensus) is of one set of keys whatever the contract declares: the claimant's
///       balance, the pot, its last claim, what was paid out and the claimant's holding, each
///       proved absent where there is none, the fee shares tree as a whole included. The keys
///       follow from the transition alone, because an update may add fee shares to a contract in
///       the block that pays its owner pot out: the state before that block and the state after
///       it are then read with one query, by a client holding either revision of the contract.
///       A client whose contract declares fee shares reads a state that holds them as the
///       claim of a holding, with what the holding is owed there, and anything else as the
///       payout of the whole pot. What is owed is reported, not required to be nothing: a fee
///       that reaches the pot after the claim, in the same block, is owed again. A producer at
///       protocol version 15 or lower proves, and is read, as before: the pot, its last claim
///       and the balances of the recipients the contract names. A claim of the moderators pot is
///       proved as before at every version.
///     - `validate_fees_of_event` 2 settles whether a gas sponsor holds the document action fees
///       it owes before estimating the writes that would charge them. With fee shares a
///       sponsoring contract owner owes the owner part, which a document type may declare at
///       the most credits there are, more than any pot takes: Drive refuses that write, also
///       when it is only estimated, with an internal error. The sponsor is now refused for its
///       balance when the transition insists on it, and passed over for the signer when it does
///       not, with the amounts those refusals named. This covers the moderators part too, which
///       a sponsor owes on every contract and which reached the same error.
///     - The queries `getContractFeeShareHolding`, `getContractFeeShareHolders` and
///       `getContractFeeShareOffers` are answered, with proofs, from this version on (the Drive
///       reads they serve are `Some(0)`). For a contract that declares no fee shares they
///       answer that there are none. The offers come in seller id order, the only order they
///       are stored in: none by price exists.
///     - A batch may carry a third kind of item, `share`, beside `document` and `token`, whose
///       first action is `transfer`: the signer hands shares of a contract's fee shares to another
///       identity. Decoding refuses a batch carrying one as not active wherever
///       `validate_fee_shares` is not selected, which is every protocol version up to 15, and
///       there that is the outcome of software that cannot decode the item: unpaid, and never
///       in a block. The batch `share_transfer_transition_structure_validation` `Some(0)`
///       holds a transfer to at least one share, at most `max_contract_fee_shares`, and not to
///       the signer, without a fee. `share_transfer_transition_state_validation` `Some(0)` reads,
///       while the action is built, the signer's holding, the owner pot, what was paid out, the
///       recipient's holding and whether the recipient is an identity, and refuses with a fee
///       and a nonce bump: a contract that does not exist or declares no fee shares (41126), a
///       signer holding fewer shares (41127), a transfer before the contract's `lockedUntil`
///       (41128), a transfer of shares the release rule of the signer's original allocation
///       still locks (41129: locked is the allocation less what the rule frees at the block time,
///       and 0 for an identity without an original allocation, so shares that changed hands are
///       free) and a recipient that is no identity. Both holdings are settled at the index, so
///       what the shares earned before the transfer stays with the sender, then the shares
///       move. A sender left with no shares and nothing unclaimed is removed. No credits move,
///       no action fee and no token cost applies, and the sender pays the storage of a holding
///       the recipient did not have. The conversion `share_transfer_transition` `Some(0)`
///       (`DRIVE_STATE_TRANSITION_METHOD_VERSIONS_V6`) writes the nonce and the two holdings. In
///       a batch of several items each item is its own Drive batch against the state the items
///       before it left (`process_batch`, note 34), so one holding is written once per Drive
///       batch whatever the items do. Check tx reads no holding and reserves the block's reads.
///       The proof of a transfer is of the two holdings, the signer's and the recipient's, and
///       of the signer's offer of shares for sale, each proved absent where there is none: the
///       keys follow from the transfer and its signer alone, whatever the contract declares.
///     - The `share` kind has two more actions, appended after `transfer`, which sell shares.
///       `setPrice` offers some of the signer's shares for sale at a price in credits a share,
///       in place of the offer it has, or withdraws its offer. `purchase` buys shares from the
///       offer of another identity, naming the most it agrees to pay. An offer is stored under
///       the seller's id in the offers tree of the contract's fee shares: 12 bytes, the shares
///       in 4 and the price of one share in 8, without storage flags (the `fee_shares` methods
///       `fetch_contract_fee_share_offer`, `set_contract_fee_share_offer`,
///       `remove_contract_fee_share_offer` and
///       `add_estimation_costs_for_contract_fee_share_offers`, `Some(0)`). The offered shares
///       stay in the seller's holding and keep earning.
///       `share_set_price_transition_structure_validation` `Some(0)` holds an offer, without a
///       fee, to 1 to `max_contract_fee_shares` shares at 1 credit or more each, costing as a
///       whole no more credits than there are (the product in 128 bits; 10907, 10909).
///       `share_set_price_transition_state_validation` `Some(0)` refuses, with a fee and a
///       nonce bump: a contract that does not exist or declares no fee shares (41126), an offer
///       before the contract's `lockedUntil` (41128), of more shares than the signer holds
///       (41127) or than the release rule of its original allocation has freed (41129), and the
///       withdrawal of an offer the signer does not have (41130). A withdrawal is allowed
///       during the lock. `share_purchase_transition_structure_validation` `Some(0)` holds a
///       purchase, without a fee, to 1 to `max_contract_fee_shares` shares (10907), not from the
///       signer (10911), for an agreed total between 1 credit a share and the most credits
///       there are (10910). `share_purchase_transition_state_validation` `Some(0)` reads the
///       seller's offer, in check tx as in a block, as a token direct purchase reads the
///       token's price, and refuses with a fee and a nonce bump, or from the mempool: a seller
///       without an offer (41130), an offer of fewer shares (41131) and shares that cost more at
///       the seller's price than the buyer agreed to (41132). In a block it also refuses a
///       purchase before the contract's `lockedUntil` (41128) and of shares the seller does not
///       hold (41127) or its release rule still locks (41129). An accepted purchase settles both
///       holdings at the index and moves the shares as a transfer does, moves the shares at the
///       seller's price, which is at most what the buyer agreed to, from the buyer's balance to
///       the seller's, and lowers the offer by what was bought, removing it at 0: one Drive
///       batch (`share_set_price_transition` and `share_purchase_transition` `Some(0)` in
///       `DRIVE_STATE_TRANSITION_METHOD_VERSIONS_V6`). What the shares earned before the sale
///       stays with the seller, the buyer pays the storage of a holding it did not have, and no
///       action fee or token cost applies. The price is what the batch removes from its
///       signer's balance, as the price of a token direct purchase is: fee validation refuses a
///       buyer that does not hold it, and it counts against the budget of the signing key.
///     - An offer never covers more shares than its seller has free (what it holds less what the
///       release rule of its original allocation still locks). `setPrice` refuses more, and a
///       transfer or a purchase that leaves the seller with fewer free shares than it offers
///       lowers the offer to them, or removes it:
///       `share_transfer_transition_state_validation` `Some(0)` reads the sender's offer for
///       that, and `share_transfer_transition` `Some(0)` writes it where it changes. Shares an
///       identity receives are therefore never for sale under an offer it made before. Check
///       tx reserves the reads of all three actions (`share_transition_reservation`).
///     - The proof of a `setPrice` is of the signer's offer, and that of a purchase of the
///       holdings and the credit balances of the buyer and of the seller and of the seller's
///       offer, each proved absent where there is none. As for a transfer, the keys follow
///       from the item and its signer alone, and one proof is verified once, strictly.
///
/// 62. **Every withdrawal pays for the quorum's signature**. Each withdrawal becomes one asset
///     unlock transaction of its own, which the validator quorum signs with a threshold
///     signature, whichever kind of withdrawal queued it. An identity withdrawal has always paid
///     for that signature (`fee_version.processing.perform_network_threshold_signing`,
///     100,000,000 credits); an address withdrawal and a shielded withdrawal did not. From this
///     version all three pay the one number, once per withdrawal that goes on:
///     - The address credit withdrawal `transform_into_action`, 2 rather than 1
///       (`DRIVE_ABCI_VALIDATION_VERSIONS_V12`), adds the same validation operation the identity
///       withdrawal adds, so it is metered as processing and deducted by the withdrawal's fee
///       strategy with the rest of its fee. A refused withdrawal does not pay it.
///     - `compute_shielded_withdrawal_fee` 1 (`DPP_METHOD_VERSIONS_V5`) adds it to the flat fee
///       carved from the shielded pool, where it is booked as processing. The builders, the
///       minimum fee validation and the transform read that one function, so a client building
///       for this version carves the fee this version requires. The formula has its own
///       version slot from now on; it shared `compute_minimum_shielded_fee` before, and both
///       slots are 0 at every earlier version.
///
///     A shielded withdrawal signs the gross amount that leaves the pool, not a fee. One built
///     with the fee of an earlier version is therefore accepted, and pays out less by the
///     difference, unless what is left is below the least a withdrawal may pay out.
///
///     The minimum balance a withdrawal needs is a check, not a fee, and this does not change it.
///
/// 63. **An identity credit withdrawal must cover less beside its amount**. `credit_withdrawal` of
///     `STATE_TRANSITION_MIN_FEES_VERSION2` (`FEE_VERSION5`) is 340,000,000 credits, 400,000,000
///     before. It is what the identity must hold beside the amount before the withdrawal is
///     executed, not what it is charged, and wallets leave it behind when they withdraw
///     everything. The minimum of a withdrawal from Platform addresses does not change.
///
/// 64. **Balance pre-checks count the user fee increase**. `min_fee_with_user_fee_increase` 1
///     (`STATE_TRANSITION_VERSIONS_V6`) raises the minimum fee a payer has to cover before its
///     transition is executed by the transition's `user_fee_increase`, as the processing fee is
///     raised when it is charged. The refusal stays without a fee and names the raised amount.
///     - It covers every pre-check of a transition that carries an increase, whether an identity,
///       platform addresses or an asset lock pays. The batch already raised its own (note 35).
///       A transparent `Shield` has no such pre-check.
///     - The registration fee inside the minimum of a contract create or update is not raised, as
///       it is not when it is charged.
///     - The credits a transfer or a withdrawal moves are not raised. A minimum above the fee
///       that is charged, as that of a withdrawal is, now refuses payers who could pay the
///       raised fee but not hold the raised minimum.
///
/// 65. **A document pays for matching its texts against patterns, up to a limit**. A text of
///     a document is matched against the `pattern` its type declares for it and, on a create,
///     against the `regexPattern` of each contested index that names its property, which
///     takes time in proportion to the length of the text and to the size of the pattern.
///     Earlier versions charge nothing for it and do not bound it.
///     - `DataContract::document_pattern_match_fee` `Some(0)` (`CONTRACT_VERSIONS_V8`, `None`
///       before) counts the charge from the texts and the patterns' syntax, without matching
///       or compiling anything: for each text, its bytes plus one, times 100 credits and 8
///       for each step and for each class of the pattern (the `document_validation` group
///       of `FEE_VERSION5`, which every schedule carries and none before this version
///       reads). A part under a counted repetition counts once for each time it may occur.
///     - The batch `advanced_structure` 3 (`DRIVE_ABCI_VALIDATION_VERSIONS_V12`) charges a
///       batch for its creates, replaces and indexOnly deletes before it checks any of them,
///       so a document the check then refuses has paid, and refuses a batch whose documents
///       come to more than `max_state_transition_pattern_match_fee` together (50,000,000,
///       `SYSTEM_LIMITS_V6`, `None` before) with
///       `DocumentPatternMatchFeeLimitExceededError` (10436). The items of a batch are
///       judged one at a time and share the limit: the one that passes it is refused before
///       it is matched, and the refusal pays for the items matched before it and for the
///       nonce bump. Check tx runs the same step, and a recheck counts the charge too, so
///       both hold the payer to it and give the refusal.
///     - A moderator's change of a document's fields has the changed document checked the
///       same way, and is charged and held to the same limit (the field change of contract
///       user moderation `transform_into_action` 0 and 1, in place: the dpp method counts
///       nothing before this version).
///     - A contract registered before protocol version 15 keeps the patterns it registered
///       with. The charge is read from the pattern as stored, so the same limit holds for
///       its documents.
///
/// 66. **A document write pays for the list elements its type's rules look through**. A
///     `contains` condition looks for one value among the elements of an array, which takes
///     time in proportion to the array's length, and a document type may declare many.
///     Earlier versions charge nothing for it.
///     - `DataContract::validate_document` 3 (`CONTRACT_VERSIONS_V8`, which alone selects
///       it) judges `maxBytes`, `generatedFrom` and `propertyConstraints` once the schema
///       check has passed, where it computed them before that check and reported them after
///       it. Every document gets the same verdict and, refused, the same error. Every value
///       a rule reads then has the type its property declares, and no array holds more
///       elements than its `maxItems`.
///     - `property_constraint_list_reads` `Some(0)` (`CONTRACT_VERSIONS_V8`, `None` before)
///       counts, for every `contains` of every rule that judges a write, the elements of the
///       array it names, whether or not the judging reaches it, an array counting at most
///       `max_typed_array_items` elements. The write is charged
///       `rule_list_credits_per_element` for each (100 credits, in the `document_validation`
///       group of `FEE_VERSION5`, which every schedule carries and none before this version
///       reads), as processing, before the rules are judged, so a write they refuse has paid.
///     - The batch `advanced_structure` 3 (`DRIVE_ABCI_VALIDATION_VERSIONS_V12`) charges a
///       batch for the rules of `propertyConstraints` that judge its creates, replaces and
///       indexOnly deletes, and for those a transfer, a purchase or a price update can
///       break, before it checks any of them. A recheck counts the charge too.
///     - The rules judged once the state is read are charged where they are judged, in
///       place, the count being 0 before this version: those reading a document a reference
///       points at, over its lists too (create state validation 2, replace state validation
///       1), `deleteConstraints` (delete state validation 1), the `when` of an `immutable`
///       entry (replace state validation 1), a `retractedWhen` (the batch transformer), the
///       `when` of a permission rule (the permission resolver), and the rules a moderator's
///       change of fields or restore is judged against (contract user moderation state 0).
///       Check tx, which does not validate that state, reserves for each `contains` of the
///       rules that may judge the write there the charge for the longest array a typed array
///       may be: of the permission rules, those the decision selects without reads
///       (`permission_reservation` 0). A `retractedWhen` is judged before the schema check,
///       so every element of its arrays counts.
///
/// 67. **Each sub-query of a composite query walks its own way**. A composite query answers a
///     page and its sub-queries in one proof, and earlier versions walk every part of it in the
///     direction of the page's outermost index level. For a page with equality clauses only that
///     is ascending, whatever the page's `orderBy`, so a lookup ordered the other way was refused
///     on a first page and accepted on the next, and one with a limit and no ordering kept other
///     documents on each.
///     - `composite_sub_query_merge` 1 (`DRIVE_VERSION_V11`, 0 before): a lookup or sibling
///       walks as it is ordered, and a lookup that does not order its bound field walks it in
///       the direction of the page's `orderBy`. The page is read as before. The merged query
///       has the same shape, with the index level each sub-query reads walked in the direction of
///       that sub-query. Two that read the same index path in opposite orders are refused.
///     - A sub-query that reads the index below a key another one returns the documents or the
///       count of is refused, unless both count the same trees: a merged query holds one selection under a key, so one proof cannot hold both
///       in full.
///     - It changes no state and no app hash: it decides which composite queries a node answers,
///       which rows a limited lookup without an ordering returns, and the proof of both.
pub const PLATFORM_V16: PlatformVersion = PlatformVersion {
    protocol_version: PROTOCOL_VERSION_16,
    fee_version: FEE_VERSION5, // the time_range_ttl group is read: a write prepays the removal of the trees and queue entries it creates under a timeRange index with a ttl (note 58); the document_validation group is read: a document write pays for matching its texts against patterns (note 65); an identity credit withdrawal must cover 340,000,000 credits beside its amount (note 63)
    // changed in `drive` below: update_document_for_contract_operations 3 lets a changed document's
    // indexes over windows that expire see each other's operations (note 58)
    consensus: ConsensusVersions {
        // changed: full consensus parameter commitment and segregated witness (note 48)
        tenderdash_consensus_version: 3,
        segregated_witness_active: true,
        max_witness_bytes: 1_048_576,
        witness_retention: 100_000,
        block: Some(ConsensusBlockParams {
            max_bytes: 1_048_576,
            max_gas: 57_631_392_000,
        }),
        evidence: PLATFORM_V15.consensus.evidence,
    },
    drive: DRIVE_VERSION_V11, // changed: remove_from_identity_balance 1 estimates a removal of 0 credits (note 60), pool mint and burn conversion 1 (note 48), aggregate_index_shape Some(0) checks query coverage and validate_uniqueness_of_data 3 checks unique tuples and their lookups (note 50), fetch_withdrawal_destination_key 1 orders TRANSFER keys by numeric id (note 42); epoch query bounds and keyed storage updates (note 33), create_initial_state_structure 5 creates the archive fee pool, generation 1 epoch readers skip root items and include archive shares in totals; create_initial_state_structure 5 creates the emergency switches' storage, and register_identity_vote 2 and remove_all_votes_given_by_identities 2 (note 2); create_initial_state_structure 5 also creates the tree of the public keys stored for platform addresses, with the methods that write, read and prove one and for_address_balance_update 2 (note 12); insert_reference_to_non_unique_key 1 charges a key that is not unique for the hash computed from its data (note 5); insert_reference_to_unique_key 1 charges a unique key for it too (note 20); document_replace_transition 1 and document_update_price_transition 2 write in the document owner's name, and document_from_replace_transition_action 2 records the editor (note 28); verify_token_pre_programmed_distributions 1 and fetch pre_programmed_distributions 1 leave a token's last claims out of its schedule (note 38); update_keywords 1 replaces a contract's only search keyword, and update_contract 4 and update_description 1 delete the search entries of what a contract no longer lists (note 51); create_key_tree_with_keys 1 lists a masternode identity by its owner and payout keys (note 53); the time_range_ttl methods are Some(0): the queue of time range windows, what a write adds to it and prepays, and the removal of expired windows (note 58); insert_contract 4, update_contract 4 and the fee_shares methods Some(0) store the fee shares of a contract declaring them (note 61); share_transfer_transition Some(0) converts a transfer of fee shares to the nonce, the two holdings and the sender's offer where the transfer lowers it, and share_set_price_transition and share_purchase_transition Some(0) convert the sale of fee shares, with the fee_shares methods that read, write and remove an offer (note 61); composite_sub_query_merge 1 lets each sub-query of a composite query walk as it is ordered (note 67)
    drive_abci: DriveAbciVersion {
        methods: DRIVE_ABCI_METHOD_VERSIONS_V12, // changed: process_batch: Some(0) executes multi-item V1 batches atomically (note 34), witness handling and consensus parameters (note 48), execute_event 3 pays storage refunds only to registered identities and validate_fees_of_event 2 reserves the balance reads (note 44). masternode identity updates preserve payout kinds (note 39). add_distribute_block_fees_into_pools_operations 2 collects archive fees, add_process_epoch_change_operations 1 spreads them with add_distribute_archive_fee_to_epochs_operations Some(0), add_epoch_pool_to_proposers_payout_operations 2 widens payout products and add_distribute_fees_from_oldest_unpaid_epoch_pool_to_proposers_operations 2 records archive totals in finalized epochs. validate_fees_of_event (2) and execute_event (3) check and collect the archive fee (note 32). decode_raw_state_transitions 2 selects the wire limit by type (note 9), evaluate_emergency_switches Some(0) advances the switches once per block, and the withdrawal steps towards Core do nothing while StopTransfersToCore is paused or off (note 2); pool_withdrawals_into_transactions_queue 3 also passes over a queued withdrawal that does not fit the limits (note 19); drain_expired_time_range_windows Some(0) removes expired time range windows after a block's state transitions (note 58)
        // With archive pricing, validate_minimum_shielded_fee 1 and the transform_into_action
        // generations for unshield 1, identity_top_up_from_shielded_pool 1, shielded_withdrawal 2
        // and shield_from_asset_lock 3 include the byte charge. identity_create_from_shielded_pool.state
        // 2 includes it in the fallback penalty before the denomination cap.
        validation_and_processing: DRIVE_ABCI_VALIDATION_VERSIONS_V12, // changed: the batch advanced_structure 3 charges a batch for matching its documents' texts against patterns and holds it to a limit (note 65), document_reference_validation 2 treats a lookup no index can serve as not found (note 49); separate authorization (note 48), withdrawal transform_into_action 2 charges for destination reads (note 42); address credit withdrawal transform_into_action 2 charges for the quorum's signature (note 62); identity update state 2 refuses with a fee an added non-unique key the identity already holds (note 5); validate_state_transition_identity_signed 3 charges an identity signature for hashing the bytes it is checked over (note 9); validate_emergency_switches Some(0) refuses a gated state transition, and masternode vote transform_into_action 2 transforms a flip (note 2); validate_large_withdrawal_total_credits Some(0) refuses a withdrawal above 1500 Dash while Platform holds less than 50,000 Dash (note 19); validate_address_witnesses 2 verifies a P2pqkh witness that leaves its public key out with the key stored for its address (note 12); shielded_unshield_address_storage_bytes 246 covers a balance written to a new P2pqkh address (note 12); data_contract_reference_validation 1 checks local and foreign findBy index coverage (note 46) and the leaves of shared roles, and the batch document_reference_validation 2 checks a reference reading the actor with the identity signing, and the batch transform_into_action 3, contract_moderation_gate Some(1), create and replace structure 3 and 1, and create, replace, delete, erase, transfer, update price and purchase state 4, 3, 2, Some(1), 1, 1 and 1 enforce document permissions, and permission_reservation Some(0) reserves their reads in check tx (note 28); the batch transform_into_action 3 also refuses the actions on stored documents on an indexOnly type (note 59); the batch token_claim_to_pool_transition_structure_validation 1 bounds the signed amount of a claim to pool (note 29). Batch revision 1 checks the item count before reading contract nonces and matches Drive's merge rules and refusal reasons (note 34). Batch identity_minimum_balance_pre_check 2 applies the signer floor to multi-item batches (note 35); validate_identity_public_keys_limits Some(1) and the key limits update state and transformation 1 hold a temporary classical key to 14 days and 10 Dash (note 15); the batch advanced_structure 3 holds the key that pays a cost in another contract's token to what a transfer of it asks (note 47); contract update basic_structure 3 and the batch token_config_update_transition_structure_validation 1 hold added tokens and token changes to the rules of a new token (note 56); contract create basic_structure 4 and state 3 and update basic_structure 3 and state 2 judge declared fee shares (note 61); the batch share_transfer_transition_structure_validation and share_transfer_transition_state_validation Some(0) judge a transfer of fee shares, and the four share_set_price_transition and share_purchase_transition validations Some(0) judge the offer of fee shares for sale and its purchase (note 61)
        query: DRIVE_ABCI_QUERY_VERSIONS_V4, // changed: getIdentity and getIdentityByPublicKeyHash accept request V1 and getIdentityByNonUniquePublicKeyHash request V2, which say which keys of the identity they want, and getIdentityKeys accepts request V1, which pages all keys with a proof (note 21); getPrivateDocumentEntries accepts request V1, which names a bucket (note 27)
        ..PLATFORM_V15.drive_abci
    },
    dpp: DPPVersion {
        contract_versions: CONTRACT_VERSIONS_V8, // changed: property_constraint_list_reads Some(0) counts the list elements the rules judging a write look through, which it is charged for, and validate_document 3 judges those rules once the schema check has passed (note 66), document_pattern_match_fee Some(0) counts what matching a document's texts against patterns is charged (note 65), validate_distinct_index_properties Some(0) checks submitted indexes (note 50), max_serialized_size is 100,000 bytes (note 9), try_from_definition Some(1) builds a document type from its typed definition, and contract transitions carry format version 3 (note 3); validate_document 3 lets a type an elected team moderates hold larger values and measures a declared byte array as one value in either form (note 11); integer_type_names Some(0) reads the name of the type an integer property is stored as (note 18); parse_private_document 1 reads buckets from a schema (note 25); try_from_schema 5, parse_permission_condition, validate_permissions and compile_role Some(0), check_document_type_schema 3, apply_property_reference Some(2), validate_schema_compatibility 3, config up to V3 and compiled document type form 1 register document permissions, parse_property_constraints Some(2) reads the actor in a rule, and authorize_document_action Some(0) decides a document action under permissions (note 28); validate_new_contract_description 1 counts a new contract's description in characters (note 52); fill_generated_properties 1 limits the generated text written into one document (note 54); validate_added_tokens Some(0) checks the tokens an update adds (note 56)
        methods: DPP_METHOD_VERSIONS_V5, // changed: compute_shielded_withdrawal_fee 1 adds the charge for the quorum's signature to a shielded withdrawal's flat fee (note 62); max_withdrawal_amount_with_core_fee Some(0) applies the largest withdrawal after the Core fee, and daily_withdrawal_limit 3 floors the daily limit at the most one withdrawal may reserve (note 19)
        voting_versions: VOTING_VERSION_V4, // changed: the emergency switches exist and their status advances (note 2)
        validation: DPP_VALIDATION_VERSIONS_V7, // changed: document type update 3 reads two types held as typed definitions from those definitions (note 3); document type update 4 and config update 3 freeze permissions and shared roles (note 28). Document type update 4 checks new required properties against moderator abilities and immutable fields (note 45)
        state_transition_method_versions: STATE_TRANSITION_METHOD_VERSIONS_V4, // changed: validate_identity_public_keys_structure 2 refuses a new key of a classical type outside its exceptions, a MASTER key that rests on ML-DSA alone, and a temporary classical key without a budget of at most 10 Dash; an ECDSA_SECP256K1 key is still taken at every level (note 15); verify_p2sh_witness 1 takes exactly threshold signatures, each in its one form, so the witness of a script with distinct keys has one encoding (note 30); verify_token_payment_signing_key Some(0) checks the key a client signs a token payment with (note 47)
        // validate_withdrawal_structure 2 defers net bounds to the shielded fee gate.
        state_transitions: STATE_TRANSITION_VERSIONS_V6, // changed: min_fee_with_user_fee_increase 1 raises the minimum of a balance pre-check by the user fee increase (note 64). deprecated_output_address_types Some(0) refuses a P2pkh or a P2sh address a transition credits (note 13). Batch validate_base_structure 1 checks multi-item content (note 34)
        state_transition_serialization_versions: STATE_TRANSITION_SERIALIZATION_VERSIONS_V5, // changed: split form 0 (note 48), a private document create of version 1 names the stores it appends to, each a bucket of a private type (note 27), and the token claim to pool builder defaults to version 1 to sign the amount (note 29)
        ..PLATFORM_V15.dpp
    },
    system_data_contracts: SYSTEM_DATA_CONTRACT_VERSIONS_V5, // changed: DashPay v4, whose profile publishes a post-quantum Platform address and whose `privateContactRequestV2` goes through key exchanges (notes 22 and 26); the key exchange contract (note 25); the keyword search contract v2, whose documents may leave state (note 51)
    system_limits: SYSTEM_LIMITS_V6, // changed: max_state_transition_pattern_match_fee holds what one transition is charged for matching texts against patterns to 50,000,000 credits (note 65); max_referenced_contracts_per_document holds the references of one document write to 16 different contracts (note 57); max_transfer_keys_read_for_withdrawal bounds destination selection (note 42); max_contract_state_transition_size is 112,000 bytes and max_state_transition_size is 65,535 (note 9); max_expanded_definitions_size caps what a contract's document types expand to at 262,144 bytes (note 10); max_elected_moderated_field_value_size is 64,000 bytes (note 11); max_p2pqsh_keys holds a P2pqsh address to a set of at most 16 keys (note 12); max_withdrawal_amount is 4000 Dash, pooling considers 16 queued withdrawals per block, and large_withdrawal_min_total_credits holds a withdrawal above 1500 Dash to a Platform of 50,000 Dash (note 19); max_private_document_entry_size is 16,384 bytes, where protocol version 15 takes 4096 (note 24); max_private_document_buckets holds a private type to 256 buckets and max_private_document_stores_per_contract a contract's private types to 1024 stores, and max_private_document_targets_per_transition one private document create to 4 stores (note 27). max_transitions_in_documents_batch: 10 admits multi-item V1 batches (note 34); max_temporary_classical_key_lifetime_ms and max_temporary_classical_key_budget bound a temporary classical key (note 15); max_document_generated_bytes limits the generated text written into one document (note 54); min_time_range_ttl_drop_operations_per_write is None and max_time_range_ttl_drops_per_block is 1,024: expired time range windows are removed after a block, not inside writes (note 58)
};

#[cfg(test)]
mod tests {
    use crate::version::{PlatformVersion, PLATFORM_VERSIONS};

    #[test]
    fn should_select_index_shape_checks_from_protocol_version_16() {
        for version in PLATFORM_VERSIONS.iter().filter(|v| v.protocol_version < 16) {
            assert_eq!(
                version
                    .dpp
                    .contract_versions
                    .methods
                    .validate_distinct_index_properties,
                None
            );
            assert_eq!(
                version.drive.methods.document.query.aggregate_index_shape,
                None
            );
            assert!(
                version
                    .drive
                    .methods
                    .document
                    .index_uniqueness
                    .validate_uniqueness_of_data
                    < 3
            );
        }
        let version = PlatformVersion::latest();
        assert_eq!(
            version
                .dpp
                .contract_versions
                .methods
                .validate_distinct_index_properties,
            Some(0)
        );
        assert_eq!(
            version.drive.methods.document.query.aggregate_index_shape,
            Some(0)
        );
        assert_eq!(
            version
                .drive
                .methods
                .document
                .index_uniqueness
                .validate_uniqueness_of_data,
            3
        );
    }
}
