# Permissions

Without this keyword, only a document's owner may replace, transfer, reprice, delete or erase it, and who may create one is said by `creationRestrictionMode` and, for members of something, by [`ownerRefersTo` and `creatorRefersTo`](owner-refers-to.md). `permissions` says it all in one place, from protocol version 16: named rules, each granting document actions to subjects, limited to the top-level fields a write may set and to a condition. With it an identity other than the owner may write a document in the owner's name: a wiki editor fixes the text of someone else's page, a curator sets the `curation` of an item it does not own, a board removes a member's post.

Rules name subjects. Besides the contract owner, the document's owner and creator, and any signer, a subject may be a **shared role** the contract declares once in its config (`config.roles`): whoever a lookup into a membership document type finds for the identity acting.

## `permissions`

| | |
|---|---|
| **Where** | document type |
| **Value** | An object of rules. Each key is the rule's name (1 to 64 letters, digits or underscores); each value holds `roles`, `actions`, and where needed `fields` and `when` (below). `{}` declares no rule. |
| **Default** | Absent: the shortcut keywords and the owner's implicit rights decide ([below](#shortcuts-as-rules)) |
| **Since** | protocol version 16 |
| **On update** | Fixed: adding, removing or changing a rule is refused (`IncompatibleDocumentTypeSchemaError`, 10246). A document type an update adds may declare it. |
| **Errors** | `DocumentActionNotPermittedError` (40156) for an action the rules do not grant; at registration `InvalidContractStructure` (10231) |

| Key of a rule | Takes | Meaning |
|---|---|---|
| `roles` | one subject, or a non-empty list without repeats | Who the rule is for. Any one listed qualifies. |
| `actions` | a non-empty list of `create`, `replace`, `delete`, `erase`, `transfer`, `update_price`, `purchase`, without repeats | What the rule grants, spelled as the [`tokenCost`](token-cost.md) and [`actionFees`](action-fees.md) keys spell them, and `erase`. |
| `fields` | top-level property names, or exactly `["*"]` | What a create the rule grants may set, or a replace may change. Required when the rule grants `create` or `replace`, refused otherwise. `["*"]` is every top-level property but those the type's moderators change (`moderatorAbilities.changeFields`). A [`generatedFrom`](generated-from.md) property needs no grant of its own: at the top level it follows its params, and inside an object it is covered by the grant on that object, which changing its params needs anyway. |
| `when` | one condition in the grammar of [`propertyConstraints`](property-constraints.md#conditions) | The rule grants only while it holds. It may also read `$actorId`, the identity signing the transition. |

| Subject | Who it is |
|---|---|
| `$contractOwner` | the contract's owner |
| `$owner` | the document's owner: the stored owner, or on a create the writer |
| `$creator` | the document's creator; on a type that never changes hands the owner, who never changes; on a create the writer |
| `$authenticated` | any identity that signs the transition |
| `@<role>` | a member of the shared role of that name in [`config.roles`](#configroles) |

There is no subject for the contract's moderators: moderation stays a [separate system](#moderation) with its own transition.

### Example

A wiki whose pages anyone may draft and whose authors keep their pages, while editors the contract owner appoints fix the text of published pages:

```json
"config": {
  "roles": {
    "editor": {
      "$formatVersion": "0",
      "documentType": "editor",
      "findBy": { "identityId": "$actorId" }
    }
  }
},
"documentSchemas": {
  "editor": {
    "type": "object",
    "documentsMutable": false,
    "canBeDeleted": true,
    "indices": [{ "name": "byIdentity", "properties": [{ "identityId": "asc" }], "unique": true }],
    "properties": { "identityId": { "type": "identifier", "position": 0 } },
    "required": ["identityId"],
    "additionalProperties": false,
    "permissions": {
      "ownerAppoints": { "roles": "$contractOwner", "actions": ["create"], "fields": ["*"] },
      "ownerDismisses": { "roles": "$contractOwner", "actions": ["delete"] }
    }
  },
  "page": {
    "type": "object",
    "documentsMutable": true,
    "canBeDeleted": true,
    "properties": {
      "title": { "type": "string", "maxLength": 120, "position": 0 },
      "text": { "type": "string", "maxLength": 20000, "position": 1 },
      "status": { "type": "string", "enum": ["draft", "published", "locked"], "maxLength": 9, "position": 2 }
    },
    "required": ["title", "text", "status"],
    "additionalProperties": false,
    "immutable": [
      { "property": "title", "when": { "equal": ["$old.status", { "const": "locked" }] } },
      { "property": "text", "when": { "equal": ["$old.status", { "const": "locked" }] } },
      { "property": "status", "when": { "equal": ["$old.status", { "const": "locked" }] } }
    ],
    "permissions": {
      "anyoneDrafts": {
        "roles": "$authenticated",
        "actions": ["create"],
        "fields": ["*"],
        "when": { "equal": ["status", { "const": "draft" }] }
      },
      "authorEdits": { "roles": "$owner", "actions": ["replace"], "fields": ["*"] },
      "authorDeletes": { "roles": "$owner", "actions": ["delete"] },
      "editorsFixText": {
        "roles": "@editor",
        "actions": ["replace"],
        "fields": ["text"],
        "when": { "equal": ["$old.status", { "const": "published" }] }
      }
    }
  }
}
```

- Only the contract owner creates `editor` documents and nobody can change one, so the `editor` role is [closed](#open-and-closed-roles) and may act on other people's pages. Deleting an editor's document removes the role at once.
- "Nobody edits a locked page" binds the author and the editors alike, so it is an `immutable` condition, which every writer meets, not a `when`. "Editors only on published pages" concerns editors alone, so it is the `when` of their rule.
- The author's rights are written out. Without `authorEdits` and `authorDeletes`, nobody could edit or delete a page.

### How it works

- **Default deny.** On a type that declares `permissions`, an action is allowed only if a rule grants it. `{}` locks the type, creation included.
- **Rules never widen what the type can do.** A rule may grant only what the type's capabilities allow (`documentsMutable`, `canBeDeleted`, `canBeErased`, `transferable`, `tradeMode`), and a permitted write still meets every data keyword of the type: `propertyConstraints`, `immutable`, references, unique indexes, `deleteConstraints`, token costs and action fees.
- **Who decides.** The candidates are the rules, in name order, that grant the action and, for a create or a replace, cover every top-level property it sets or changes. Rules never combine: a replace changing `title` and `text` needs one rule covering both. Among the candidates, the first whose subject needs no state read (`$contractOwner`, `$owner`, `$creator`, `$authenticated`) and names the actor, with a `when` that holds, permits. Otherwise each role the remaining candidates name is looked up once, and the first whose role the actor holds, with a `when` that holds, permits. A `when` that reads a value it is not given, or faults (an overflow, a division by zero), does not hold.
- **A refusal** is `DocumentActionNotPermittedError` (40156). It names the document, the type, the action and the actor, and why: no rule granting the action covers what it writes, or none permits the actor. A refusal certain without reading state (no rule granting the action covers what it writes, or none could name the actor whatever the roles and totals) is made when the transition is checked for the mempool: the transition never enters it, so nothing is paid and no nonce is spent. So is a refusal of a batch whose signer can pay only through a gas sponsor, which the mempool check judges in full, when it holds as the batch is broadcast. If the state changes while such a batch waits, for example when its signer loses a role, the recheck drops it unpaid, and that refusal does not come back to the broadcast: the wait for its result gets none. Any other refusal is made in the block, as a state error: the transition is paid for and its nonce is spent.
- **The actor.** `$actorId` is always the identity that signs the transition: on a transfer the sender, on a purchase the buyer. A grantee signs with its own key and identity contract nonce, and storage stays with whoever held it. A replace, a delete or a price update leaves the document with its owner; a transfer makes the recipient its owner, whoever signs.
- **Totals in a `when`** (`countOf`, `sumOf`) are read as they will be once the action is done, and each is a billed read, as in `propertyConstraints`.
- **What a `when` reads.** On a create, the written document. On a replace, the written document and, through `$old.`, the stored one; on a transfer, a purchase or a price update, the document as it will be and the stored one. On a delete, the stored document by plain paths, as `deleteConstraints` reads it, and on an erase, which is judged on its first transition only, the newest retained revision. A rule granting `delete` or `erase` beside another action may read no path of the document, since its plain paths would mean different documents.
- **The contract's moderation runs first.** A banned or suspended identity is refused before any rule is read, as on any moderated contract ([below](#bans-and-suspensions)).

### Rules at registration

All refusals are `InvalidContractStructure` (10231).

- At most 16 rules per type. A rule's `roles`, `actions` and `fields` hold no repeats, every field names a top-level property of the type, `"*"` is not mixed with names, and no field is one the type's moderators change.
- Every action is a capability of the type: `replace` needs `documentsMutable`, `delete` needs `canBeDeleted: true`, `erase` needs `canBeErased`, `transfer` needs `transferable`, `update_price` and `purchase` need a `tradeMode`.
- `$owner` and `$creator` are refused in a rule granting `create`, since on a create both are the writer: use `$authenticated`. `$creator` is refused on a transferable or tradeable type that records no creator id (see [System Properties](system-properties.md)).
- Every `@<role>` names a role of `config.roles`, which must meet the rules of [roles](#configroles) for this type. A rule naming an [open role](#open-and-closed-roles) outside `create` must carry the owner check.
- Every `when` is written in the grammar of a `propertyConstraints` rule, plus `$actorId`, within the same limits on nodes and totals, but it may read less:
  - no value of a referenced document (`referenced`);
  - no total in a rule granting `create` on a type with a contested index, whose document a later award inserts;
  - no property that may be absent without a guard, since the value an absent property reads as (0, or equal to nothing) must not decide a grant. A read of a property that is not `required`, or under an object that is not, must sit inside `ifAbsent` with an explicit default, or come after a guard that makes it irrelevant when the property is absent: `{ "present": p }` before it in an `allOf`, `{ "absent": p }` before it in an `anyOf`, or `{ "present": p }` as the condition of an `ifThen` or `ifThenElse` whose `then` holds it (`{ "absent": p }` with its `else`). The guard tests the same path, `$old.` included.
- Not on an `indexOnly` type, whose deletes rebuild its entries with the signer as owner, nor on a `private` type, whose documents nobody replaces or deletes.
- Not beside the keywords that answer who: `creationRestrictionMode`, even at its default value, and an `ownerRefersTo` or `creatorRefersTo` in membership form ([below](#shortcuts-as-rules)). A commitment-form reference, such as DPNS's preorder reveal, stays and is checked on create in addition to the rules.
- Not with `canBeDeleted: "onlyWhenConsumed"`. A `refersTo` with `consume` may target a type with permissions only when that type has a rule naming `$owner` that grants `delete` with no `when`: a consume deletes as the owner would, without a delete transition to judge.
- On a type with permissions `$ownerId` always means the document's owner, never the writer. A reference that reads the writer through `"$ownerId"` (a `findBy` source, a `where` value, a function param) is refused; write `"$actorId"`.
- A type whose moderators delete (`moderatorAbilities.delete`) needs a create rule naming someone besides `$contractOwner`, as a shortcut type needs a `creationRestrictionMode` of `0`.

## `config.roles`

A role is declared once, in the contract's config, and every document type of the contract may name it as `@<name>`.

| | |
|---|---|
| **Where** | `config` (config version 3) |
| **Value** | An object of roles by name (a letter, then up to 63 letters, digits, `_` or `-`). Each role is a declaration in the grammar of an `ownerRefersTo`, with its own `"$formatVersion": "0"` |
| **Default** | Absent: no roles |
| **Since** | protocol version 16 |
| **On update** | Fixed: adding, removing or changing a role is refused (`DataContractConfigUpdateError`, 40002). Roles are compared as written, key order and number forms included, so leave `roles` out of an update's config: the contract keeps its own. |
| **Errors** | At registration `InvalidContractStructure` (10231), and for a role reading another contract the reference errors of [`findBy`](refers-to-lookup.md) and [`inList`](refers-to-list-element.md) (40121, 40126, 40137, 40138) |

A role holds the actor when its lookup finds a document for them:

| Leaf | Finds |
|---|---|
| `findBy` through a unique index of `documentType` | the document whose index holds the actor (`"$actorId"`) and, as further keys, properties of the document acted on |
| `findBy: { "$id": "<property>" }` | the document whose id an identifier property of the document acted on holds; its `where` must hold exactly one equality valued `"$actorId"` |
| `inList` | a typed array of identifiers the actor must be an element of, as a [list element reference](refers-to-list-element.md) finds it |
| `anyOf`, `allOf` | any, or every, of up to the nesting depth of a reference expression (4) |

- **`$actorId` names the actor.** Write `"$actorId"` wherever a role names who acts: a `findBy` source, a `where` value, a `notEqual` or `contains` bound. Roles refuse `"."` and refuse `"$ownerId"` and `"$creatorId"` as values, since on a type with permissions those mean the document's owner and creator. As keys on the found side they are fine: `{ "$ownerId": "$actorId" }` reads "the found document belongs to the actor".
- **No `type`.** Whether the membership type's documents are permanent or deletable is inferred from it. A deletable membership is looked up on every action, so deleting a member's document removes the role at once.
- **A membership with a `ttl`** stops holding the role at its expiry: a role source document past its [`ttl`](ttl.md) no longer counts for the role, even before the cleanup removes it, as an expired document is already refused for writes: a leaf that finds it evaluates to false, and another branch of an `anyOf` can still grant the role. An ordinary `refersTo` existence check still finds the document until removal. Other conditions, including `chooseFirst`, continue to apply.
- **Values from the document acted on** come from the written document on a create and from the stored one on every other action, so a grantee cannot repoint the role in the same write. Every such property must be required, frozen once written, and not a field the type's moderators change.
- **`where`** takes the entries of a [`refersTo` `where`](refers-to.md#where). All entries must hold. `notEqual` a constant holds when the found document lacks the property.
- **`contractId`** on a leaf names another contract ([below](#roles-in-another-contract)).
- A role's lookup is billed like a reference's, once per role per action.

### Open and closed roles

A role is only as strong as the type its members' documents live in. A leaf is **closed** when only trusted subjects can put a member into it or change what it reads:

- its membership type is in this contract and never changes hands;
- every rule that may create a membership document, or change a property the leaf reads, names only `$contractOwner` or closed roles (on a type without permissions: `creationRestrictionMode: 1`);
- none of those properties is a field the type's moderators change.

A role is closed when every leaf is. Every other role is **open**, a profile anyone creates for themselves included. A closed role may be closed through other closed roles, the contract owner appointing admins and admins enrolling members, up to a chain of 4. A longer chain or a cycle (members enrolling members) makes a role open; it is not an error.

An open role may appear in any `create` rule: a self-made membership lets its holder create their own documents. In any other rule it must carry the **owner check**, the rule's whole `when` or a direct child of a top-level `allOf`, so that it acts only on the actor's own documents:

| Actions of the rule | Owner check |
|---|---|
| `replace`, `update_price` | `{ "equal": ["$actorId", "$old.$ownerId"] }` |
| `transfer` | `{ "equal": ["$actorId", "$old.$ownerId"] }` (on a transfer `$ownerId` is the recipient) |
| `delete`, `erase` | `{ "equal": ["$actorId", "$ownerId"] }` |
| `purchase` | refused: an owner never buys their own document |

A rule naming an open role lists actions from one row only.

- **No cascade.** Removing an admin does not remove the members that admin enrolled; their documents stay until someone with the right deletes them or, on a membership type that declares a `ttl`, until they expire. A role whose `where` holds `{ "$ownerId": "$actorId" }` admits the owner of the found document, and keeps admitting someone who created such a document as an admin after they stop being one, until the document is deleted or, where its type declares a `ttl`, expires.
- **Scopes.** A role may be closed relative to a scope document instead: the owner of a repository or a team, found by id (`findBy: { "$id": "<scope property>" }` with `where: { "$ownerId": "$actorId" }`), appoints staff who act on documents naming that scope only. The scope type must never change hands or disappear. Staff outlive nothing: deleting a staff document removes that member, as does its expiry where the staff type declares a `ttl`, and nothing else does. A document joins a scope by naming it, and leaves only by being deleted. Roles closed contract-wide may also appoint staff within any scope.

### Roles in another contract

A leaf may name `contractId`, so that membership lives in another contract: "only DashPay profile holders post".

```json
"hasProfile": {
  "$formatVersion": "0",
  "contractId": "Bwr4WHCPz5rFVAD87RqTs3izo4zpzwsEdKPWUT1NS1C7",
  "documentType": "profile",
  "findBy": { "$ownerId": "$actorId" }
}
```

- **Always open.** The other contract's owner and rules decide who is a member, so such a role may gate `create`, and with the owner check the actor's own documents, never other people's.
- **Checked against the stored contract**, as a cross-contract `refersTo` is. At registration: the contract and type exist, `findBy` names a unique index, `where` can hold, and the found type meets the rules of a role. On an update, which may add a document type naming the role, the checks of each naming type against the role run again, a new type included: its values must fill the role's keys and let its `where` entries hold (a refusal is paid). The checks of the other contract's own type run at registration only, so a later change there never makes this contract un-updatable.
- **A veto over your users' own documents.** If a type's only `replace` or `delete` grant runs through such a role, the other contract's owner can freeze your users' rights over their own documents by removing their memberships, and with no delete left their storage is stranded. Grant `$owner` an unconditional `delete` beside any rule gated by another contract.

## `$actorId`

From protocol version 16, `$actorId` names the identity that signs the transition, in a `when`, in a role, and in the conditions and references of any document type: [`propertyConstraints`](property-constraints.md), [`deleteConstraints`](deletion.md#deleteconstraints), `immutable` conditions and `refersTo` `findBy` and `where`. On a type with permissions `$ownerId` always means the document's owner, so a condition saying "only the owner may set this field" is `{ "equal": ["$actorId", "$ownerId"] }`.

| Action | `$actorId` |
|---|---|
| create | the signer, who becomes the owner |
| replace, update_price, delete, erase | the signer: the owner, or an identity a rule grants the action |
| transfer | the sender |
| purchase | the buyer |

A rule reading `$actorId` is not judged on a write moderation decides ([below](#moderation)). A client checking a document before it signs one, as `checkDocumentPropertyConstraints` in the JavaScript SDK does, judges such a rule with the identity the SDK will sign as: on a create the document's owner, whatever signer is named; on a replace the named signer, or the owner of the document sent. Told neither which write it is nor a signer both writes share, it does not judge the rule, so a check that reports nothing has not judged every rule.

## `$editorId`

A revision written by an identity other than the document's owner records that identity as [`$editorId`](system-properties.md#editorid): set by a grantee's replace, price update or transfer, cleared by the owner's and by a purchase, and left as it was by a moderator's field change. It cannot be indexed and no rule reads it.

## Price on replace

On a type without permissions an owner's replace of a listed document takes it off sale. On a type with permissions a replace takes a listed document off sale only when the actor may also reprice it: when a rule granting `update_price` on the stored document permits the same actor, with the totals as they are before the replace. Otherwise the listing stays and the price is written again. This holds for the owner too: an owner whose rules grant no `update_price` keeps the listing through an edit. An editor who may change the text of a listed item, but not its price, cannot take it off sale by editing it.

## Moderation

Moderation is a separate system, with its own transition, reasons, records and elections, and it sits beside permissions:

- **Moderator-owned fields.** `moderatorAbilities.changeFields` stays allowed. No rule may name those fields, and `["*"]` leaves them out. An owner who moderates may still set them in their own create or replace; a non-owner's write that changes one is refused (`DocumentActionNotPermittedError`, 40156: no rule covers it), since moderators write other people's documents only through the moderation transition.
- **Moderation is judged by its own authority.** A moderator's field change and a restore are decided by the contract's moderation config, not by the type's rules: a rule or condition reading `$actorId` is not applied to them, so an owner-only condition such as `{ "equal": ["$actorId", "$ownerId"] }` does not lock a type's moderators out. Every other rule still binds them, and a signer who neither owns the document nor moderates is refused as before.
- **Moderator deletes** go through moderation only (`moderatorAbilities.delete`); a `delete` rule names users and roles.

### Bans and suspensions

A ban or a suspension follows the identity that acts, not the documents it owns. `contract_moderation_gate` runs before the rules: a barred identity cannot act on the contract's documents, and is refused as on any moderated contract, except for deletes and, on a `retractedWhen` type, retractions of documents it owns; on a type with permissions that exemption holds only when it is the stored owner. A ban on a document's owner does not freeze the document: a grantee acting on it, a replace, transfer, price update or delete by an identity the rules name, is judged by the rules as usual.

## Granting asset actions to others

Granting `transfer`, `delete`, `erase` or `update_price` on a transferable or tradeable type to anyone but `$owner` keeps working after the document changes hands: the grantee keeps that power over every later owner's item. A grantee's `update_price` followed by a purchase amounts to a transfer. Registration refuses neither; write such grants only where every future owner should live with them.

## Shortcuts as rules

Each access keyword is a special case of a rule set. A type without `permissions` keeps its own engine, and the rules below are what it means:

- **No access keyword.** Anyone creates; the owner replaces, deletes, erases, transfers and reprices; anyone buys. Each rule appears only where the type has the capability:

  ```json
  "permissions": {
    "anyoneCreates":   { "roles": "$authenticated", "actions": ["create"], "fields": ["*"] },
    "ownerEdits":      { "roles": "$owner", "actions": ["replace"], "fields": ["*"] },
    "ownerDeletes":    { "roles": "$owner", "actions": ["delete"] },
    "ownerErases":     { "roles": "$owner", "actions": ["erase"] },
    "ownerTransfers":  { "roles": "$owner", "actions": ["transfer"] },
    "ownerPrices":     { "roles": "$owner", "actions": ["update_price"] },
    "anyoneBuys":      { "roles": "$authenticated", "actions": ["purchase"] }
  }
  ```

- **`creationRestrictionMode`** replaces the create rule: `0` is `$authenticated`, `1` is `$contractOwner`, `2` is no create rule.
- **`ownerRefersTo` or `creatorRefersTo` in membership form**, "only someone with a profile may write", becomes a role. The writer must hold it on create and on replace, and delete stays the owner's:

  ```json
  "config": {
    "roles": {
      "hasProfile": { "$formatVersion": "0", "documentType": "profile", "findBy": { "$ownerId": "$actorId" } }
    }
  },
  "permissions": {
    "postsCreate": { "roles": "@hasProfile", "actions": ["create"], "fields": ["*"] },
    "postOwnerEdits": {
      "roles": "@hasProfile",
      "actions": ["replace"],
      "fields": ["*"],
      "when": { "equal": ["$actorId", "$old.$ownerId"] }
    },
    "ownerDeletes": { "roles": "$owner", "actions": ["delete"] }
  }
  ```

  `hasProfile` is open, so its replace rule carries the owner check, which is also what makes it mean "owner and member": subjects of one rule are alternatives. `creatorRefersTo` maps to the create rule alone. A reference into another contract maps to a [role in that contract](#roles-in-another-contract), and a `where` entry valued `"$ownerId"` (the writer) to one valued `"$actorId"`.
- **Commitment form stays.** A reference whose `findBy` function hashes the document's own values and finds the writer's own document of a type that never changes hands, such as DPNS's `domain.creatorRefersTo` finding its preorder, binds the content, not a person. It is allowed beside `permissions` and checked on create as before.
- **`deleteConstraints` stays.** It is data: it binds every delete, whoever deletes ([Deletion](deletion.md#deleteconstraints)).

Not every membership form has a rule set yet. A type whose reference reads a property of the document that can change (`ownerRefersTo` re-checks it with the new value on replace), or mixes membership and commitment leaves in one expression, stays a shortcut type.

Where the decision is the same, three things differ:

- **Errors.** `ReferencedEntityNotFoundError` (40120), `ReferencedDocumentPropertyMismatchError` (40127) and `DocumentCreationNotAllowedError` (10416) become `DocumentActionNotPermittedError` (40156).
- **When.** `creationRestrictionMode` is refused in advanced structure, so the mempool turns it away. A create rule refuses in the mempool too when no rule could permit the create whatever the roles and totals, and nothing is paid; a refusal that depends on a role or a total is a paid state error in the block, unless the signer can pay only through a gas sponsor, when the mempool check refuses it unpaid too, at broadcast or, if the state changes while it waits, by dropping it on recheck.
- **Cost.** A role reads state on every action it judges, where `ownerRefersTo` with a permanent target reads nothing on replace.

## In the client SDKs

- **Reading the rules.** The JavaScript SDK's `DataContract.documentTypePermissions(name)` returns a type's rules in name order, each with its subjects, actions, fields and `when`, and the roles they name; `undefined` for a type without permissions, whose shortcuts decide. `contract.config.roles` returns the shared roles as declared. In Rust, `DocumentTypePermissionsGetters::permissions` gives a type's parsed rules and roles, and `DataContractConfigGettersV3::roles` the roles as declared.
- **Signing as a grantee.** The transition builders take `signer_identity_id` (`signerIdentityId` in JavaScript): the identity that signs a replace, delete, transfer or price update of a document it does not own. The batch is signed with its key and identity contract nonce. A replace, a delete or a price update leaves the document with its owner; a transfer makes the recipient its owner, whoever signs. An erase names the identity that signs it as `identityId` in JavaScript: the first erase of a document comes from its owner, or on a type with permissions from an identity a rule grants `erase`. Without either, the owner signs. A create is always signed by the document's owner, and the wallet signs a replace, transfer or price update of another identity's document only on a type with permissions.
- **The error.** `DocumentPermissionErrorCode.DocumentActionNotPermitted` (40156) in JavaScript.
- **What a proof proves.** On a type with permissions, a replace, a price update or a transfer may come from the owner or a grantee and leaves the same document either way: the editor and revision it records do not tell which write left it. So the SDKs wait for the state the write leaves, checked against the editor and listing at the revision it gave the document, and report it as the affected state, not as proof that this very transition executed. A successful replace, transfer or price update in the JavaScript SDK, the wallet and the mobile SDKs means that state was proved, not that this submission was: they return no execution receipt. Read the document's history to see who wrote each revision.

## See also

- [System Properties](system-properties.md#editorid), for `$editorId`
- [Contract-Level Keys and config](contract-config.md#config), for config version 3
- [Writer and Creator References](owner-refers-to.md), the shortcuts for "only members write"
- [Creation, Transfers and Trading](ownership-and-trading.md), for the capabilities a rule cannot widen
- [Deletion](deletion.md), for `deleteConstraints`, which every batch delete meets
- [Moderator Abilities](moderator-abilities.md) and [Contract Moderation](../data-model/contract-moderation.md), for the system beside permissions
- [propertyConstraints](property-constraints.md), for the grammar of `when`
