# Contract-Level Keys and config

The document types sit inside a data contract, which has keys of its own: its id, its owner, its version, the shared definitions its types may point at, its tokens and groups, and a search description. One of them, `config`, holds contract-wide settings: whether the contract can ever change, whether it keeps its history, the defaults its document types inherit, how integers are stored, and whether and how it is moderated. Almost every `config` setting is chosen once, at registration, and kept for the contract's life.

## Example

```json
{
  "$formatVersion": "1",
  "id": "AY6xWncZUFv2GCrS5seqKthUfbW9yYyUXtF8diSuHQ4g",
  "ownerId": "AtirhSVpAWF7dEt6dLAmesC4Sr1MsJ9bFC1nLAoNnq2S",
  "version": 1,
  "config": {
    "$formatVersion": "2",
    "canBeDeleted": false,
    "readonly": false,
    "keepsHistory": false,
    "documentsKeepHistoryContractDefault": false,
    "documentsMutableContractDefault": true,
    "documentsCanBeDeletedContractDefault": true,
    "sizedIntegerTypes": true,
    "moderation": {
      "banlist": true,
      "suspensions": true,
      "moderators": { "$type": "contractOwner" }
    }
  },
  "documentSchemas": {
    "post": {
      "type": "object",
      "properties": {
        "text": { "type": "string", "minLength": 1, "maxLength": 280, "position": 0 }
      },
      "required": ["text"],
      "additionalProperties": false
    }
  },
  "keywords": ["social", "microblog"],
  "description": "Short public posts"
}
```

A first version of a small social contract. Its config states the defaults explicitly, stores integers in the smallest width their bounds allow, and keeps a banlist and a suspension list that the owner edits. `keywords` and `description` make it findable through the keyword search contract.

## Contract keys

| Key | Value | What it is | Since |
|---|---|---|---|
| `$formatVersion` | `"0"`, `"1"` or `"3"` | The contract's serialization format. Format 1 is the default from protocol version 9 and is the one that carries `groups`, `tokens`, `keywords`, `description` and the timestamps. Format 3 holds what format 1 holds, with typed definitions (`documentDefinitions`, `definitions`) in place of `documentSchemas` and `schemaDefs`. A create or update transition carries format 3 from protocol version 16, and formats 0 and 1 only before it. From the same version a contract registered or updated is stored as format 3, the contracts stored before it are rewritten to it where that leaves them unchanged, and a query gives a contract held as definitions in format 3 and one still held with its schemas in format 1 (see [What a contract transition carries](../data-model/data-contracts.md#what-a-contract-transition-carries)). | 1 |
| `id` | identifier | The contract's id: a hash of `ownerId` and the identity nonce of the create transition. A create whose id is not that hash is refused (`InvalidDataContractIdError`, 10204). | 1 |
| `ownerId` | identifier | The identity that registers the contract, and the only one that can update it. | 1 |
| `version` | integer | 1 when the contract is created; each update must raise it by exactly one (`InvalidDataContractVersionError`, 10212). | 1 |
| `config` | object | Contract-wide settings: see [`config`](#config) below. Absent means the defaults. | 1 |
| `documentSchemas` | object | The document types, by name. See [`documentSchemas`](#documentschemas). | 1 |
| `schemaDefs` | object | Definitions every document type may point at with `$ref`. An update may add definitions, not remove them (`IncompatibleDataContractSchemaError`, 10213). | 1 |
| `groups` | object | Groups of identities that act together, each member with a voting power, whose approval some token actions need. See [Data Contracts](../data-model/data-contracts.md#what-v1-added). Not the same thing as a [contract group](../data-model/contract-groups.md), a set of contracts. | 9 |
| `tokens` | object | The contract's tokens, keyed by position `0`, `1`, and so on. Document types may charge them with [`tokenCost`](token-cost.md). | 9 |
| `keywords` | array of strings | Search keywords. See [`keywords` and `description`](#keywords-and-description). | 9 |
| `description` | string | A short description for search. See [`keywords` and `description`](#keywords-and-description). | 9 |
| `createdAt`, `updatedAt`, `createdAtBlockHeight`, `updatedAtBlockHeight`, `createdAtEpoch`, `updatedAtEpoch` | numbers | When the contract was created and last updated. The platform sets them; a contract does not write them. | 9 |

### `documentSchemas`

| | |
|---|---|
| **Where** | contract |
| **Value** | object mapping each document type name to its schema |
| **Since** | protocol version 1 |
| **On update** | Document types may be added; none may be removed (`DocumentTypeUpdateError`, 40212). Each existing type follows the update rules of its keywords. |
| **Errors** | `DocumentTypesAreMissingError` (10214), `InvalidDocumentTypeNameError` (10415), at registration |

A contract has at least one document type, unless it defines tokens (`DocumentTypesAreMissingError`, 10214). A name is 1 to 64 ASCII letters, digits, `_` or `-`; from protocol version 14 a name may not contain `-` (`InvalidDocumentTypeNameError`, 10415). The keywords a schema takes are the subject of the rest of this part: see [Contract Keywords](../contract-keywords.md).

### `keywords` and `description`

| | |
|---|---|
| **Where** | contract |
| **Value** | `keywords`: array of at most 50 strings; `description`: string |
| **Default** | no keywords, no description |
| **Since** | protocol version 9 |
| **On update** | May be changed; the search entries are replaced |
| **Errors** | `TooManyKeywordsError` (10262), `InvalidKeywordLengthError` (10270), `InvalidKeywordCharacterError` (10269), `DuplicateKeywordsError` (10263), `InvalidDescriptionLengthError` (10264) |

The keyword search system contract indexes each contract by its keywords and description, so applications can find contracts by topic. The rules, checked on every create and update:

- At most 50 keywords (10262).
- Each keyword is 3 to 50 bytes of UTF-8 (10270) and contains no whitespace or control character (10269).
- No keyword appears twice (10263).
- A description is 3 to 100 characters (10264). Before protocol version 16 a new contract's description is counted in bytes of UTF-8 instead, which differs for text that is not ASCII; an update counts characters at every version.

An update that lists keywords sets the whole list: keywords it leaves out are removed from the search index. Before protocol version 16 the only keyword of a contract cannot be replaced in one update: add one of the new keywords beside the old one, then set the whole new list in a second update. From protocol version 16 one update does it.

From protocol version 16 an update that lists no keywords removes the contract's keywords from the search index, and one without a description removes its description. This also removes what an earlier update left there. Before protocol version 16 both stay in the search index. The search contract holds a description twice, as `shortDescription` and `fullDescription`. Both are written when the contract is registered and removed together. An update that changes or adds a description writes the `shortDescription` alone.

To set the search entries, an update first looks up the ones the search contract holds of its contract. From protocol version 16 the update pays for these lookups as part of its processing fee, also when they find nothing to change. Before protocol version 16 they are not charged.

A document of another contract may refer to a search entry, which can disappear this way. From protocol version 16 the reference has to say so: it is a [`deletableDocument`](refers-to.md#deletabledocument) one, and a `permanentDocument` reference to a `contractKeywords`, `shortDescription` or `fullDescription` document is refused (40122). Before protocol version 16 the search contract declared its documents permanent, though dropping a keyword already deleted its document.

## `config`

| | |
|---|---|
| **Where** | contract |
| **Value** | object: `$formatVersion` and the keys below |
| **Default** | absent: every key takes its default |
| **Since** | protocol version 1 |
| **On update** | The keys below are fixed, with the exceptions each one names (`DataContractConfigUpdateError`, 40002) |
| **Errors** | `DataContractConfigUpdateError` (40002), `DataContractIsReadonlyError` (40001) |

`$formatVersion` is the config's own version: `"0"` before protocol version 9, `"1"` from 9, `"2"` from 14, which adds `moderation`, and `"3"` from 16, which adds `roles`, the shared roles that document types' `permissions` name, and `feeShares`. From protocol version 14 version 2 is the default, the version a contract built at the running protocol version (by a client SDK or the contract factory) gives a config that names none, moderated or not, and version 1 stays admitted; a `config` in a serialized contract always names its `$formatVersion`. From protocol version 16 a config declaring `roles` or `feeShares` is version 3, and the default stays version 2. A config of a lower version that declares either is refused, not read without it. From that version an update never lowers a contract's config version.

### `canBeDeleted`

| | |
|---|---|
| **Where** | `config` |
| **Value** | boolean |
| **Default** | `false` |
| **Since** | protocol version 1 |
| **On update** | Fixed (40002) |

Whether the contract itself may ever be deleted. No transition deletes a contract today, so the flag has no effect yet beyond being recorded.

### `readonly`

| | |
|---|---|
| **Where** | `config` |
| **Value** | boolean |
| **Default** | `false` |
| **Since** | protocol version 1 |
| **On update** | Cannot be set by an update (40002) |
| **Errors** | `DataContractIsReadonlyError` (40001) |

`true` freezes the contract at its first version: every update of it is refused with `DataContractIsReadonlyError` (40001). Only a create can set it, so a contract is read-only from the start or never. Its tokens' configurations are part of it, so from protocol version 15 a `TokenConfigUpdate` of one of its tokens is refused with the same error, charged and checked in check_tx, a group member's vote included; before that a performed update (one with no group, or the vote that closes the group action) passed validation and was left out of its block when executed. A token on a read-only contract keeps the configuration it was created with. A document reference can require its target contract to be read-only (`contractRequirements.readonly`, see [References](refers-to.md)).

### `keepsHistory`

| | |
|---|---|
| **Where** | `config` |
| **Value** | boolean |
| **Default** | `false` |
| **Since** | protocol version 1 |
| **On update** | Fixed (40002) |

`true` makes Drive keep every version of the contract, not only the latest, so a client can read and prove the contract as it was at an earlier version.

### Document type defaults

| | |
|---|---|
| **Where** | `config` |
| **Value** | `documentsKeepHistoryContractDefault`, `documentsMutableContractDefault`, `documentsCanBeDeletedContractDefault`: boolean each |
| **Default** | `false`, `true`, `true` |
| **Since** | protocol version 1 |
| **On update** | Fixed (40002) |

The value of `documentsKeepHistory`, `documentsMutable` and `canBeDeleted` for each document type that does not set it itself. A type that sets the keyword overrides the default. Changing a default would change every type that relies on it, so all three are fixed. See [History](history.md), [Mutability](mutability.md) and [Deletion](deletion.md).

### Bounded key requirements

| | |
|---|---|
| **Where** | `config` |
| **Value** | `requiresIdentityEncryptionBoundedKey`, `requiresIdentityDecryptionBoundedKey`: `0` unique, `1` multiple, `2` multiple with a pointer to the latest |
| **Default** | absent |
| **Since** | protocol version 1 |
| **On update** | Fixed (40002) |

Let identities add encryption, or decryption, keys bound to the whole contract, and say how they are kept: one key that cannot be replaced, several, or several with a pointer to the latest. The document type keywords of the same names do this for keys bound to one document type. See [Signing and Keys](signing-keys.md) and [Contract Bounds](../sdk/identity-keys.md#contract-bounds).

### `sizedIntegerTypes`

| | |
|---|---|
| **Where** | `config` |
| **Value** | boolean |
| **Default** | `true` in config version 1 and later; config version 0 has no such key and behaves as `false` |
| **Since** | protocol version 9 |
| **On update** | May be turned on, not off (40002) |

From protocol version 16 a property names its integer type (`"type": "u16"`; see [Integer types](property-schemas.md#integer-types)), and this key no longer decides anything for a contract registered or updated from that version: the type is the one named, with the key on or off. The key stays in the config, and may still be turned on and not off.

Before protocol version 16, with `true`, each integer property was stored in the smallest width its `minimum`, `maximum` or `enum` allow: `"minimum": 0, "maximum": 100` took one byte. With `false`, every integer was a signed 8-byte value. The first block of protocol version 16 writes into each registered contract the type each of its integer properties is stored as under this rule, so an `integer` of a contract with the key off becomes an `i64`. Turning the key off would have made stored documents unreadable, so it is refused. Turning it on was allowed by the config check, but it changed the width of every bounded integer of the existing document types, and an update that changes how an existing property's values are stored is refused (`DocumentTypeUpdateError`, 40212).

The width also decides what a summed property may be: see [Counts, Sums and Averages](aggregates.md#documentssummable).

### `moderation`

| | |
|---|---|
| **Where** | `config` (config version 2 or later) |
| **Value** | object: `banlist`, `suspensions`, `warnings` (booleans, default `false`) and `moderators` |
| **Default** | absent: the contract is not moderated |
| **Since** | protocol version 14 |
| **On update** | Which lists are kept is fixed, and an elected team can be neither declared, changed nor left; otherwise the moderators may change (40002) |
| **Errors** | `InvalidContractModerationConfigError` (10900), `ContractModeratorIdentityNotFoundError` (41110) |

Declares which moderation lists the contract keeps and who edits them. An identity on the banlist, or suspended, cannot act on the contract's documents; a warning is a record that bars nothing. `moderators` is one of:

- `{ "$type": "contractOwner" }`: the owner moderates alone.
- `{ "$type": "appointedModerators", "identities": [...] }`: the owner and 1 to 16 named identities, each acting alone. Every named identity must exist (`ContractModeratorIdentityNotFoundError`, 41110).
- `{ "$type": "elected", ... }`: a team elected by masternodes moderates, with the abilities the declaration gives it. See [Elected Moderation](../data-model/contract-moderation.md#elected-moderation).

A declaration keeps at least one list, unless a document type gives its moderators an ability (`moderatorAbilities`: deleting its documents or writing the fields it keeps for them), and is refused otherwise (`InvalidContractModerationConfigError`, 10900). An unknown key is refused rather than ignored, so a misspelled list name cannot silently leave the contract without it. Because the lists are fixed, a contract that will ever need moderation declares it when it is created.

`moderation` is what [`moderatorAbilities`](moderator-abilities.md) and the moderators' share of [`actionFees`](action-fees.md) require.

### `roles`

| | |
|---|---|
| **Where** | `config` (config version 3) |
| **Value** | object: role name → a role, each a lookup in the grammar of `ownerRefersTo` with its own `"$formatVersion": "0"` |
| **Default** | absent: no roles |
| **Since** | protocol version 16 |
| **On update** | Fixed: adding, removing or changing a role is refused (40002); an update resends every role unchanged (see [`config.roles`](permissions.md#configroles)) |
| **Errors** | `InvalidContractStructure` (10231) |

The contract's shared roles, which the [`permissions`](permissions.md) of its document types name as `@<name>`: whoever a lookup into a membership document type finds for the identity acting holds the role. See [`config.roles`](permissions.md#configroles).

### `feeShares`

| | |
|---|---|
| **Where** | `config` (config version 3) |
| **Value** | object: `$formatVersion` (`"0"`), `total` (1 to 1,000,000), an optional `lockedUntil` (milliseconds, 1,000,000,000,000 to 9,999,999,999,999) and `allocations` (1 to 64, each with `identity`, `shares` and an optional `release` rule) |
| **Default** | absent: the contract owner alone claims the owner pot |
| **Since** | protocol version 16 |
| **On update** | May be added once, by an update to a contract that declares none. A declaration the contract holds can be neither changed nor removed (40002), so an update resends it unchanged |
| **Errors** | `InvalidContractFeeSharesError` (10906), `ContractFeeShareIdentityNotFoundError` (41125), `DataContractConfigUpdateError` (40002) |

Divides the contract's owner pot, where the `owner` parts of its [`actionFees`](action-fees.md) collect, into shares held by identities. Each holder claims what its shares earned, and may transfer or sell them.

```json
"feeShares": {
  "$formatVersion": "0",
  "total": 1000000,
  "allocations": [
    { "identity": "CEdQs3fgYcjH7RTEoTSQT3dwqz5BH1W5wiPm52jwKvzK", "shares": 600000 },
    { "identity": "DExjoWfFfQ6YC5QCp7JrRYdFjHCCuC4BjreMHYwBeGee", "shares": 400000 }
  ]
}
```

Because the declaration never changes, choose the total, the holders, the lock and the release rules for the life of the contract. [Fee Shares](../data-model/fee-shares.md) has every key and rule, and how the shares earn, move and are sold.

## See also

- [Data Contracts](../data-model/data-contracts.md) for the contract structure and its versions.
- [Contract Moderation](../data-model/contract-moderation.md) for the lists, the moderation transition and elected teams.
- [Fee Shares](../data-model/fee-shares.md) for `feeShares`: the shares of the owner pot.
- [Contract Groups](../data-model/contract-groups.md) for contract groups, sets of contracts, which a create transition may register or join (not the contract's `groups`).
- [Contract Keywords](../contract-keywords.md) for the document type keywords.
