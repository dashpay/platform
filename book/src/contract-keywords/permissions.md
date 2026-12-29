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
| **On update** | Fixed: adding, removing or changing a rule is refused (`IncompatibleDocumentTypeSchemaError`, 10246). A document type an update adds may declare it. What an update may add as required depends on the rules ([below](#updating-a-type-with-permissions)). |
| **Errors** | `DocumentActionNotPermittedError` (40156) for an action the rules do not grant; at registration `InvalidContractStructure` (10231); on an update requiring what no rule covers `DataContractInvalidRequiredFieldsUpdateError` (10276) |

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
- The author's rights are written out. Without `authorEdits` and `authorDeletes` the author could neither edit nor delete their page; editors would keep their own grant.

### How it works

- **Default deny.** On a type that declares `permissions`, an action is allowed only if a rule grants it. `{}` locks the type, creation included.
- **Rules never widen what the type can do.** A rule may grant only what the type's capabilities allow (`documentsMutable`, `canBeDeleted`, `canBeErased`, `transferable`, `tradeMode`), and a permitted write still meets every data keyword of the type: `propertyConstraints`, `immutable`, references, unique indexes, `deleteConstraints`, token costs and action fees.
- **Who decides.** The candidates are the rules, in name order, that grant the action and, for a create or a replace, cover every top-level property it sets or changes. Rules never combine: a replace changing `title` and `text` needs one rule covering both. Among the candidates, the first whose subject needs no state read (`$contractOwner`, `$owner`, `$creator`, `$authenticated`) and names the actor, with a `when` that holds, permits. Otherwise each role the remaining candidates name is looked up at most once, and the first whose role the actor holds, with a `when` that holds, permits. A `when` that reads a value it is not given, or faults (an overflow, a division by zero), does not hold.
- **A refusal** is `DocumentActionNotPermittedError` (40156). It names the document, the type, the action and the actor, and why: no rule granting the action covers what it writes, or none permits the actor. A refusal certain without reading state (no rule granting the action covers what it writes, or none could name the actor whatever the roles and totals) is made when the transition is checked for the mempool: the transition never enters it, so nothing is paid and no nonce is spent. So is a refusal of a batch whose signer can pay only through a gas sponsor, which the mempool check judges in full, when it holds as the batch is broadcast. If the state changes while such a batch waits, for example when its signer loses a role, the recheck drops it unpaid, and that refusal does not come back to the broadcast: the wait for its result gets none. Any other refusal is made in the block, as a state error: the transition is paid for and its nonce is spent. A delete carries no owner, so until the stored document is read a rule naming `$owner` or `$creator` may name any signer: on a type whose only `delete` rules name `$owner` or `$creator`, a delete signed by someone else is refused in the block, unless its batch relies on a gas sponsor.
- **What a replace changes.** A replace is judged by the top-level properties it changes against the stored document. A `transient` property the replace sends is never stored, so it always counts as changed: a rule granting such a replace lists it in `fields` (or is `["*"]`). A replace that changes nothing still needs a rule granting `replace` that permits the actor.
- **Every replace and price update counts as a change.** Whoever signs it, a grantee like the owner, it takes the next `$revision` and sets `$updatedAt` where the type lists it in `required`, also when it changes nothing or sends only a `transient` property. A replace, transfer, price update or purchase that the owner or a buyer built on the earlier revision is then refused (`InvalidDocumentRevisionError`, 40106; a purchase with 40108 or 40109 instead when the write ended the listing or changed its price), and a moderators' `deleteWithin` window measured from `$updatedAt` opens again ([below](#moderation)). A grantee's transfer takes the next `$revision` too, but leaves `$updatedAt` as it was.
- **Contested creates.** A create that opens or joins a [contest](contested.md) is judged once, when it is submitted, with the roles and conditions as they are then. The award at the end of the contest inserts the winning document without judging the rules again.
- **The actor.** `$actorId` is always the identity that signs the transition: on a transfer the sender, on a purchase the buyer. A grantee signs with its own key and identity contract nonce. A replace, a delete or a price update leaves the document with its owner; a transfer makes the recipient its owner, whoever signs.
- **Who holds the storage.** The holder is who a delete by a user or a role refunds, whoever signs it: the document's owner, or the contract owner while it holds a document whose gas it [sponsored](token-cost.md#who-pays-the-gas-gasfeespaidby). A grantee's replace or price update leaves the storage with its holder: the grantee pays for the bytes it adds, and their refund goes to the holder. The owner's own replace or price update makes the owner the holder, as on a type without permissions: a contract owner who held the storage is refunded for all of it, and the owner pays for the whole document. A transfer or a purchase makes the new owner the holder. A write whose gas the contract owner sponsors makes the contract owner the holder, whoever signs. Two kinds of type differ. A document of a type with a [`ttl`](ttl.md) is stored without a holder and refunds nobody. On a type that [keeps history](history.md) a write adds a revision and leaves every revision already stored with the holder it has: a change of holder moves only the document's current entry and its index entries, a delete refunds only those, and an erase refunds each revision to its own holder.
- **Totals in a `when`** (`countOf`, `sumOf`) are read as they will be once the action is done, and each is a billed read, as in `propertyConstraints`.
- **What a `when` reads.** On a create, the written document. On a replace, the written document and, through `$old.`, the stored one; on a transfer, a purchase or a price update, the document as it will be and the stored one. On a delete, the stored document by plain paths, as `deleteConstraints` reads it, and on an erase, which is judged on its first transition only, the newest retained revision. A rule granting `delete` or `erase` beside another action may read no path of the document, since its plain paths would mean different documents.
- **The contract's moderation runs first.** A banned or suspended identity is refused before any rule is read, as on any moderated contract ([below](#bans-and-suspensions)).

### Rules at registration

All refusals are `InvalidContractStructure` (10231).

- At most 16 rules per type (`max_permission_rules_per_document_type`). Each role the rules name counts, by its leaves, against the type's budget of 256 references (`max_references_per_document`), beside the type's own references, whether or not an action reaches the lookup. The other contracts those leaves and the type's references name are at most 16 together (`max_referenced_contracts_per_document`). A rule's `roles`, `actions` and `fields` hold no repeats, every field names a top-level property of the type, `"*"` is not mixed with names, and no field is one the type's moderators change.
- The type's `properties` declare none of the [system properties](system-properties.md), such as `$updatedAt`: the rules cover the type's own properties, and the platform keeps the system ones. Naming one in `required`, in an index or in a condition is as on any type.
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

### Updating a type with permissions

The rules are fixed when the type is created, but its properties are not: an update may still add some. So decide at creation which rules cover what comes later.

**Which rules cover an addition.** The `fields` of a rule say so:

| The update adds | Covered by |
|---|---|
| a top-level property | a rule with `["*"]`. A rule naming its fields never covers it: the property did not exist when the rule was written. |
| a member inside an object the type has | a rule naming the object, or one with `["*"]` |
| a top-level [`generatedFrom`](generated-from.md) property | whatever covers its params, since the writer does not choose its value |

- **A `["*"]` rule widens by itself.** It covers every top-level property added later, so whoever holds it may write the new property though no rule changed. Give `["*"]` only to subjects you would trust with properties you have not thought of yet.
- **An optional property needs no permission to be added**, but one no rule covers can never be written. A create or a replace setting it is refused (`DocumentActionNotPermittedError`, 40156). The [rules for immutable properties](required-since.md#rules-at-registration) still apply if a required input forces a generated value to be present.
- **A required property needs rules that cover it**, or the update is refused (`DataContractInvalidRequiredFieldsUpdateError`, 10276). A document stored before has to gain the property on its next replace ([requiredSince](required-since.md)): without this check a replace leaving the property out would break the schema, one setting it would be refused by the rules, and no later update could repair either.

What a required addition needs, for each of the two actions:

- **`replace`**: one rule without a `when` that covers everything the next replace of a stored document has to set.
  - That is each top-level property the update adds as required, and each object that gains a required member. A required [`transient`](transient.md) property, which every replace sends, counts too.
  - Rules never combine, so one rule has to cover all of it together. What earlier updates added to other objects counts as well, since a document may be older than all of them.
  - Once the rule's holder has set the property on a stored document, the other rules work on that document again. Until then a grantee whose rule names other fields cannot replace it.
  - A rule with a `when` does not do, since the condition may never hold for some of the stored documents. The owner check is such a condition too: write `$owner` as the subject instead.
  - Without such a rule the update is still accepted if every replace rule covers all of it, conditions or not: each then still permits what it did.
- **`create`**: every rule that grants it, since each create has to set a required top-level property. A create rule that does not cover it would never permit a create again, so the update is refused even where another create rule has `["*"]`. A member added inside an object asks nothing more of a create.

An addition can also turn the `when` of a covering rule false for good, so a rule does not count, for a create or a replace, when its `when` reads in the written document what the addition moves:

- for a required member, whether its object, or anything in it, is `present` or `absent`, or counted by `countPresent`. Reading the value of another member is fine;
- for a required [`generatedFrom`](generated-from.md) property or member whose param is a new member of an object the type has, anything in that top-level object, since a write may then have to set what it could leave out.

The permission check skips an action no rule grants and a create rule that already leaves out a required property. A type with no replace rule needs only its create rules to cover an addition. Even a locked type (`{}`) must still meet the [update rules for `changeFields` and `immutable`](required-since.md#rules-at-registration).

Who holds the covering rule is not judged, so give the `["*"]` replace rule to someone who will act.

No rule covers the fields listed in [`moderatorAbilities.changeFields`](moderator-abilities.md#changefields). The list is fixed and names only optional properties. A type declaring it can gain only optional top-level properties and only optional members of existing objects. For example, the [`report` type](permissions-by-example.md) cannot gain a required property even though its create rule covers `["*"]` and it has no replace rule. A moderator changing the status must still satisfy the whole schema on an older report.

For example, an `item` type with these rules:

```json
"permissions": {
  "anyoneLists": { "roles": "$authenticated", "actions": ["create"], "fields": ["*"] },
  "ownerEditsTitle": { "roles": "$owner", "actions": ["replace"], "fields": ["title"] },
  "editorsReview": { "roles": "@editor", "actions": ["replace"], "fields": ["curation"] }
}
```

can never gain a required `category`: no replace rule covers it, so the update is refused. Had the type been created with a third replace rule,

```json
"contractOwnerMaintains": { "roles": "$contractOwner", "actions": ["replace"], "fields": ["*"] }
```

the update would be accepted. The contract owner sets `category` on each item stored before, and from then on the owner and the editors edit that item as they did.

**If a type may ever need a new required property**, leave out `moderatorAbilities.changeFields` when creating it. Give a subject you trust a `["*"]` replace rule without a `when`, and use `["*"]` in every create rule. A create rule may have a `when` to hold what a creator sets. Otherwise add the property as optional where a rule covers it, or add a new document type.

## `config.roles`

A role is declared once, in the contract's config, and every document type of the contract may name it as `@<name>`.

| | |
|---|---|
| **Where** | `config` (config version 3) |
| **Value** | An object of at most 16 roles (`max_contract_roles`) by name (a letter, then up to 63 letters, digits, `_` or `-`). Each role is a declaration in the grammar of an `ownerRefersTo`, with its own `"$formatVersion": "0"` |
| **Default** | Absent: no roles |
| **Since** | protocol version 16 |
| **On update** | Fixed: adding, removing or changing a role is refused (`DataContractConfigUpdateError`, 40002). An update's config is the whole new config, and one without `roles` declares none, which removes them, so an update resends every role unchanged in a config of version 3. A role's keywords may come in any order and an integer in any width. Everything else is resent [exactly as registered](#resending-a-role). |
| **Errors** | At registration `InvalidContractStructure` (10231), and for a role reading another contract the reference errors of [`findBy`](refers-to-lookup.md) and [`inList`](refers-to-list-element.md) (40121, 40126, 40137, 40138, 40146, 40150) |

A role holds the actor when its lookup finds a document for them:

| Leaf | Finds |
|---|---|
| `findBy` through a unique index of `documentType` | the document whose index holds the actor (`"$actorId"`) and, as further keys, properties of the document acted on |
| `findBy: { "$id": "<property>" }` | the document whose id an identifier property of the document acted on holds; its `where` must hold exactly one equality valued `"$actorId"` |
| `inList` | a typed array of identifiers the actor must be an element of, as a [list element reference](refers-to-list-element.md) finds it |
| `anyOf`, `allOf` | any, or every, of up to the nesting depth of a reference expression (4) |

- **`$actorId` names the actor.** Write `"$actorId"` wherever a role names who acts: a `findBy` source, a `where` value, a `notEqual` or `contains` bound. Roles refuse `"."` and refuse `"$ownerId"` and `"$creatorId"` as values, since on a type with permissions those mean the document's owner and creator. As keys on the found side they are fine, compared with the actor only: `{ "$ownerId": "$actorId" }` reads "the found document belongs to the actor", and a found-side `$ownerId` or `$creatorId` compared with a property, a constant or a condition is refused. At most one `where` equality of a leaf names the actor.
- **No `type`.** Whether the membership type's documents are permanent or deletable is inferred from it. A deletable membership is looked up on every action, so deleting a member's document removes the role at once.
- **A membership with a `ttl`** stops holding the role at its expiry: a role source document past its [`ttl`](ttl.md) no longer counts for the role, even before the cleanup removes it, as an expired document is already refused for writes: a leaf that finds it evaluates to false, and another branch of an `anyOf` can still grant the role. An ordinary `refersTo` existence check still finds the document until removal. Other conditions, including `chooseFirst`, continue to apply.
- **A role only looks up who holds it.** A leaf declaring `type`, `consume` or `constraints` is refused, and so is a `findBy` computed by a function (a commitment, not a membership), a contract or type named from the acted-on document (`"$self.<property>"`), and the keywords of other reference targets (`contractRequirements`, `keyIdProperty`, `identityProperty`, `keyRequirements`, `documentTypeRequirements`). A `findBy` reads each property of the acted-on document for one key at most, and no `where` ordering compares `"$actorId"`.
- **Values from the document acted on** come from the written document on a create and from the stored one on every other action, so a grantee cannot repoint the role in the same write. Every such property must be stored (not `transient`), required, frozen once written, and not a field the type's moderators change.
- **Times of the document acted on.** A `where` may bound a value by a time or height of the acted-on document only through `$createdAt`, `$createdAtBlockHeight` or `$createdAtCoreBlockHeight`, which never change, and only one the type naming the role lists in `required`.
- **`where`** takes the entries of a [`refersTo` `where`](refers-to.md#where). All entries must hold. `notEqual` a constant holds when the found document lacks the property.
- **`contractId`** on a leaf names another contract ([below](#roles-in-another-contract)).
- A role's lookup is billed like a reference's, at most once per role per action.

### Resending a role

Apart from the order of its keywords and the width of its integers, an update compares each role with the registered one as it is written, not by what it means. These are a changed role (`DataContractConfigUpdateError`, 40002), though the role would find the same members:

- the entries of a `findBy` or a `where`, the operands of an `anyOf` or `allOf`, or the values of an `in` in another order;
- a `contractId` written as text where the registered role holds its 32 bytes, or the reverse;
- a `contractId` naming the contract itself where the registered leaf omits it, or the reverse;
- a whole number written with a fraction, `2.0` where the registered role holds `2`, or the reverse.

### The membership type

The document type a leaf finds its members in, the **membership type**, is held to rules of its own at registration (`InvalidContractStructure`, 10231; for a role naming another contract they are checked against that contract's stored state, with the reference errors listed [above](#configroles), for example `ReferencedDocumentLookupInvalidError` (40137) for a key that may change):

- It is permanent or deletable: not `indexOnly`, not `private`, and not a type whose documents leave state only through a moderator's recorded removal (see the three document references in [References](refers-to.md)).
- The keys a `findBy` finds members by are frozen once written on it: its documents are never replaced, or `immutable` lists each key without a condition. `$id`, `$creatorId` and the creation times never change; `$ownerId` counts as frozen only on a type whose documents never change hands.
- `immutable` has [one exception](mutability.md#immutable): a property holding an optional `deletableDocument` reference by id may still be cleared by a replace once the document it points at is deleted. A role that reads such a property sees that change.
- Nothing the role reads of it, a `findBy` key, a `where` property or an `inList` list, sits under a field its moderators change (`moderatorAbilities.changeFields`), or moderators could grant or revoke the role on documents they do not own. Such a role is refused, not made open.
- Its moderators may delete its documents ([`moderatorAbilities.delete`](deletion.md#moderatorabilitiesdelete)) where the first rule holds: the documents can leave state another way too, or a moderator's removal leaves no record. Registration accepts such a type for a closed role too. Moderation is then an authority over the membership beside the type's own `delete` rules: a moderator who deletes a member's document takes the role away with it. Only a type holding an `inList` list may not declare it, since its documents are never deleted.
- A `where` equality valued `"$actorId"` faces `$ownerId`, `$creatorId` or an identifier property of the membership type; a `notEqual` bounded by `"$actorId"` faces an identifier property, and a `contains` an array of identifiers.
- An optional `deletableDocument` reference by id, which a replace may clear once its document is deleted, does not count as frozen though `immutable` lists it: it may not be a `findBy` key, and a role whose `where` reads one is [closed](#open-and-closed-roles) only when trusted subjects alone may replace it.
- These rules, and that a `findBy` through an index names exactly the properties of a unique one, hold for every declared role, whether or not a type names it.

### Open and closed roles

A role is only as strong as the type its members' documents live in. A leaf is **closed** when only trusted subjects can put a member into it or change what it reads:

- its membership type is in this contract and never changes hands;
- every rule that may create a membership document, or change or clear a property the leaf reads, names only `$contractOwner` or closed roles (on a type without permissions: `creationRestrictionMode: 1`). `$owner` and `$creator` in those rules count as trusted only when every create rule of the membership type names only `$contractOwner`: only then is every membership document's owner the contract owner;
- a property the leaf reads that a `generatedFrom` function fills, unless that property is frozen once written, changes with the function's parameters, which then count as read too, and none of them is a field the membership type's moderators change.

A by-id leaf (`findBy: { "$id": ... }` without `inList`) is never closed for the whole contract: at most it is closed [within a scope](#roles-closed-within-a-scope). An `inList` leaf finds the document holding its list by the same `findBy`, but it is judged by the three points above: such a list is fixed once written, so the leaf is closed when only trusted subjects create the documents holding one and change what its `where` reads. A role is closed when every leaf is. Every other role is **open**, a profile anyone creates for themselves included. A closed role may be closed through other closed roles, the contract owner appointing admins and admins enrolling members, up to a chain of 4. A longer chain or a cycle (members enrolling members) makes a role open; it is not an error.

An open role may appear in any `create` rule: a self-made membership lets its holder create their own documents. In any other rule it must carry the **owner check**, the rule's whole `when` or a direct child of a top-level `allOf`, so that it acts only on the actor's own documents:

| Actions of the rule | Owner check |
|---|---|
| `replace`, `update_price` | `{ "equal": ["$actorId", "$old.$ownerId"] }` |
| `transfer` | `{ "equal": ["$actorId", "$old.$ownerId"] }` (on a transfer `$ownerId` is the recipient) |
| `delete`, `erase` | `{ "equal": ["$actorId", "$ownerId"] }` |
| `purchase` | refused: an owner never buys their own document |

A rule naming an open role lists actions from one row only.

- **No cascade.** Removing an admin does not remove the members that admin enrolled; their documents stay until someone with the right deletes them or, on a membership type that declares a `ttl`, until they expire. A role whose `where` holds `{ "$ownerId": "$actorId" }` admits the owner of the found document, and keeps admitting someone who created such a document as an admin after they stop being one, until the document is deleted or, where its type declares a `ttl`, expires.

### Roles closed within a scope

A role may be closed relative to a scope document instead of the whole contract: the owner of a repository or a team appoints staff who act on documents naming that scope only. Two kinds of leaf make such a role:

- **The scope owner.** A by-id leaf, alone in its role: `findBy: { "$id": "<scope property>" }` with exactly `where: { "$ownerId": "$actorId" }` (a further entry leaves the role open), finding a type of this contract whose documents never disappear (`canBeDeleted: false`, no `ttl`, no moderator delete) and never change hands. The scope property is the role's **scope key**.
- **Staff.** A `findBy` leaf that binds the scope: one of its keys is filled from the scope key of the acted-on document (`"repositoryId": "repositoryId"`), beside the actor (`"identityId": "$actorId"`). The staff type is a type of this contract that never changes hands, and on it that key is required, frozen once written and not a field its moderators change. Every rule that may create a staff document, or change what the leaf reads, names only `$contractOwner`, roles closed contract-wide, or roles closed relative to that same key on the staff type, the scope owner's role included. `$owner` and `$creator` count there only when every create rule of the staff type names only the scope owner's role. A staff lookup that does not bind the scope key is not closed relative to it, so a staff document of one repository never answers for another.

What follows from it:

- **Where a scope role acts.** A role closed relative to a scope key acts on other people's documents of a type that holds that key required and frozen, as every type naming the role must ([above](#configroles)), and is looked up with the scope that document names. Elsewhere it counts as open: as a subject in the rules of another membership type, a role closed only within a scope does not close a role for the whole contract.
- **Several leaves.** An `anyOf` or `allOf` role is closed relative to a scope key only when every leaf is closed contract-wide or relative to that same key: staff leaves closed relative to different keys leave the role open.
- **Chains.** The scope owner counts as 1 in the chain of 4. Staff appointing staff of the same role is a cycle, which makes that role open: "maintainers add maintainers" needs a second role, such as a lead maintainer the scope owner appoints, whose holders appoint maintainers.
- **The contract's authority.** Roles closed contract-wide may also appoint staff within any scope: that is the one authority over a scope besides its owner.
- **No cascade.** The scope type never changes hands or disappears, so a scope owner can neither hand a scope over nor lose it. A staff leaf stops matching when its document is deleted, expires (where the staff type declares a `ttl`) or no longer meets its `where` conditions; another branch of an `anyOf` may still grant the role. Deleting other staff does not end a membership. A document joins a scope by naming it, and leaves only by being deleted.

The [forge example](#a-forge-repository-owners-appoint-maintainers) puts it together.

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
- **Checked against the stored contract**, as a cross-contract `refersTo` is. At registration: the contract and type exist, `findBy` names a unique index, `where` can hold, and the found type meets the rules of a role. On an update, which may add a document type naming the role, each type naming it, a new one included, is checked against the role again (a refusal is paid): its values must fill the role's keys and let its `where` entries hold. That reads the other contract's type as it is stored then: the type exists and is neither `private` nor `indexOnly`, and the `where` entries can hold. For a leaf that finds its document through an index, `findBy` names a unique index whose keys never change. For an `inList` leaf, the list holds identifiers, is fixed once written, and sits on a type whose documents never disappear. A by-id leaf has no index to check. No update of the other contract can take any of this away, so a later change there does not make this contract un-updatable. The other rules of [the membership type](#the-membership-type), and every check of a role no type names, run at registration only.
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

- **Moderator-owned fields.** `moderatorAbilities.changeFields` stays allowed. No rule may name those fields, and `["*"]` leaves them out. An owner who moderates may still set them in their own create or replace. A writer who does not moderate, the owner or anyone else, is refused before the rules are judged (`DocumentModeratorFieldNotWritableError`, 41124; see [Owners who moderate](moderator-abilities.md#owners-who-moderate)). A non-owner who does moderate passes that check, and a replace of theirs that changes one is refused by the rules (`DocumentActionNotPermittedError`, 40156: no rule covers it), since moderators write other people's documents only through the moderation transition.
- **Moderation is judged by its own authority.** A moderator's field change and a restore are decided by the contract's moderation config, not by the type's rules: a rule or condition reading `$actorId` is not applied to them, so an owner-only condition such as `{ "equal": ["$actorId", "$ownerId"] }` does not lock a type's moderators out. Every other rule still binds them, and a signer who neither owns the document nor moderates is refused as before.
- **Moderator deletes** go through moderation only (`moderatorAbilities.delete`); a `delete` rule names users and roles.
- **The moderators' window.** A type's [`deleteWithin`](deletion.md#moderatorabilitiesdeletewithin) window is measured from `$updatedAt` where the type records it, which a type with a window must when its documents can be replaced. A grantee's replace or price update then opens the window again, as the owner's does; a window measured from `$createdAt` never opens again. So whoever a rule lets replace or reprice other people's documents, even in one field, can bring a settled one back into the window, where a single moderator may delete it, under [the usual checks](deletion.md#moderatorabilitiesdelete): grant `replace` and `update_price` on such a type with that in mind.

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

The rules do not say what a **data trigger** refuses either. A few types of Platform's own system contracts have one: a check in Platform's code, run on a document transition the type's keywords have let through. By its keywords anyone creates a `rewardShare` of the masternode reward shares contract, and its owner replaces and deletes it, but its triggers refuse all three, whoever signs (`DataTriggerConditionError`, 40500). No other contract has any.

Where the decision is the same, three things differ:

- **Errors.** `ReferencedEntityNotFoundError` (40120), `ReferencedDocumentPropertyMismatchError` (40127) and `DocumentCreationNotAllowedError` (10416) become `DocumentActionNotPermittedError` (40156).
- **When.** `creationRestrictionMode` is refused in advanced structure, so the mempool turns it away. A create rule refuses in the mempool too when no rule could permit the create whatever the roles and totals, and nothing is paid; a refusal that depends on a role or a total is a paid state error in the block, unless the signer can pay only through a gas sponsor, when the mempool check refuses it unpaid too, at broadcast or, if the state changes while it waits, by dropping it on recheck.
- **Cost.** A role reads state on every action it judges, where `ownerRefersTo` with a permanent target reads nothing on replace.

## More examples

For step-by-step walkthroughs of who can do what on each contract below, plus a community forum, public grants and team tasks, see [Permissions by Example](permissions-by-example.md).

### A collectible marketplace

Anyone lists an item, curators the contract owner appoints review it, and an item changes hands only once it is cleared:

```json
"config": {
  "roles": {
    "curator": { "$formatVersion": "0", "documentType": "curators", "findBy": { "identityId": "$actorId" } }
  }
},
"documentSchemas": {
  "curators": {
    "type": "object",
    "documentsMutable": false,
    "canBeDeleted": true,
    "indices": [{ "name": "byIdentity", "properties": [{ "identityId": "asc" }], "unique": true }],
    "properties": { "identityId": { "type": "identifier", "position": 0 } },
    "required": ["identityId"],
    "additionalProperties": false,
    "permissions": {
      "ownerAppoints": { "roles": "$contractOwner", "actions": ["create"], "fields": ["*"] },
      "ownerRemoves": { "roles": "$contractOwner", "actions": ["delete"] }
    }
  },
  "item": {
    "type": "object",
    "documentsMutable": true,
    "canBeDeleted": false,
    "transferable": 1,
    "tradeMode": 1,
    "properties": {
      "title": { "type": "string", "maxLength": 120, "position": 0 },
      "curation": { "type": "string", "enum": ["unreviewed", "cleared", "rejected"], "maxLength": 10, "position": 1 }
    },
    "required": ["title", "curation"],
    "additionalProperties": false,
    "propertyConstraints": {
      "changesHandsOnlyWhenCleared": {
        "ifThen": [
          { "allOf": [{ "greaterThan": ["$old.$revision", 0] }, { "notEqual": ["$ownerId", "$old.$ownerId"] }] },
          { "equal": ["curation", { "const": "cleared" }] }
        ]
      }
    },
    "permissions": {
      "anyoneLists": {
        "roles": "$authenticated",
        "actions": ["create"],
        "fields": ["*"],
        "when": { "equal": ["curation", { "const": "unreviewed" }] }
      },
      "ownerEditsTitle": { "roles": "$owner", "actions": ["replace"], "fields": ["title"] },
      "curatorsReview": { "roles": "@curator", "actions": ["replace"], "fields": ["curation"] },
      "ownerTransfers": { "roles": "$owner", "actions": ["transfer"] },
      "ownerReprices": {
        "roles": "$owner",
        "actions": ["update_price"],
        "when": { "equal": ["$old.curation", { "const": "cleared" }] }
      },
      "anyoneBuys": { "roles": "$authenticated", "actions": ["purchase"] }
    }
  }
}
```

- `curatorsReview` lets curators set `curation` on items they do not own. Owning an item alone does not permit changing its `curation`: no owner rule covers it. A curator who sets it on someone else's item leaves the item with its owner and is recorded as its `$editorId`.
- `ownerReprices` conditions the repricing itself: only the owner reprices, and only a cleared item.
- "Changes hands only when cleared" binds everyone, the owner who transfers and the buyer who purchases alike, so it is a `propertyConstraints` rule on the change of owner, not a `when`. The `$old.$revision` guard keeps it off creates. A create has no stored version: `$old.$ownerId` equals no identifier, so the `notEqual` holds on every create, while `$old.$revision` reads 0. Without the guard every create would need `curation` to be `cleared`, which `anyoneLists` refuses, and no item could ever be listed.
- Both replace rules name their fields, so no update can ever add a required property to `item`, and an optional one can be set only when an item is listed. A marketplace that expects to need more adds a `["*"]` replace rule without a `when`, for someone it trusts, when it creates the type ([Updating a type with permissions](#updating-a-type-with-permissions)). The same holds for the club's `member` and the forge's `issue` below.

### A club: admins enrol members

The contract owner appoints admins, admins enrol members, and members post events:

```json
"config": {
  "roles": {
    "admin": { "$formatVersion": "0", "documentType": "admin", "findBy": { "identityId": "$actorId" } },
    "member": { "$formatVersion": "0", "documentType": "member", "findBy": { "identityId": "$actorId" } }
  }
},
"documentSchemas": {
  "admin": {
    "type": "object",
    "documentsMutable": false,
    "canBeDeleted": true,
    "indices": [{ "name": "byIdentity", "properties": [{ "identityId": "asc" }], "unique": true }],
    "properties": { "identityId": { "type": "identifier", "position": 0 } },
    "required": ["identityId"],
    "additionalProperties": false,
    "permissions": {
      "ownerAppoints": { "roles": "$contractOwner", "actions": ["create"], "fields": ["*"] },
      "ownerRemoves": { "roles": "$contractOwner", "actions": ["delete"] }
    }
  },
  "member": {
    "type": "object",
    "documentsMutable": true,
    "canBeDeleted": true,
    "indices": [{ "name": "byIdentity", "properties": [{ "identityId": "asc" }], "unique": true }],
    "immutable": ["identityId"],
    "properties": {
      "identityId": { "type": "identifier", "position": 0 },
      "nickname": { "type": "string", "maxLength": 32, "position": 1 }
    },
    "required": ["identityId"],
    "additionalProperties": false,
    "permissions": {
      "adminsEnrol": { "roles": "@admin", "actions": ["create"], "fields": ["*"] },
      "adminsRename": { "roles": "@admin", "actions": ["replace"], "fields": ["nickname"] },
      "adminsRemove": { "roles": "@admin", "actions": ["delete"] }
    }
  },
  "event": {
    "type": "object",
    "documentsMutable": true,
    "canBeDeleted": true,
    "properties": {
      "title": { "type": "string", "maxLength": 120, "position": 0 },
      "startsAt": { "type": "u64", "minimum": 0, "position": 1 }
    },
    "required": ["title", "startsAt"],
    "additionalProperties": false,
    "permissions": {
      "membersPost": { "roles": "@member", "actions": ["create"], "fields": ["*"] },
      "organiserEdits": { "roles": "$owner", "actions": ["replace"], "fields": ["*"] },
      "organiserCancels": { "roles": "$owner", "actions": ["delete"] },
      "adminsCancel": { "roles": "@admin", "actions": ["delete"] }
    }
  }
}
```

- `admin` is closed directly: only the contract owner creates admin documents.
- `member` is closed through `admin`, a chain of 2: only admins create member documents, and nobody can change `identityId`, the only property the role reads. Admins may rename members, but `nickname` is not read by the role.
- Both roles are closed, so they may act on other people's documents: `adminsCancel` deletes any member's event.
- Removing an admin leaves the members they enrolled in place. Another admin may remove them.

### A forge: repository owners appoint maintainers

Anyone creates a repository and becomes its owner. The owner appoints maintainers, who triage every issue of that repository and never one of another. Issue authors edit their own issues:

```json
"config": {
  "roles": {
    "repoOwner": {
      "$formatVersion": "0",
      "documentType": "repository",
      "findBy": { "$id": "repositoryId" },
      "where": { "$ownerId": "$actorId" }
    },
    "maintainer": {
      "$formatVersion": "0",
      "documentType": "maintainer",
      "findBy": { "repositoryId": "repositoryId", "identityId": "$actorId" }
    }
  }
},
"documentSchemas": {
  "repository": {
    "type": "object",
    "documentsMutable": true,
    "canBeDeleted": false,
    "properties": {
      "name": { "type": "string", "maxLength": 100, "position": 0 },
      "description": { "type": "string", "maxLength": 500, "position": 1 }
    },
    "required": ["name"],
    "additionalProperties": false,
    "permissions": {
      "anyoneCreates": { "roles": "$authenticated", "actions": ["create"], "fields": ["*"] },
      "ownerEdits": { "roles": "$owner", "actions": ["replace"], "fields": ["*"] }
    }
  },
  "maintainer": {
    "type": "object",
    "documentsMutable": false,
    "canBeDeleted": true,
    "indices": [
      { "name": "byRepoAndIdentity", "properties": [{ "repositoryId": "asc" }, { "identityId": "asc" }], "unique": true }
    ],
    "properties": {
      "repositoryId": { "type": "identifier", "position": 0 },
      "identityId": { "type": "identifier", "position": 1 }
    },
    "required": ["repositoryId", "identityId"],
    "additionalProperties": false,
    "permissions": {
      "repoOwnerAppoints": { "roles": "@repoOwner", "actions": ["create"], "fields": ["*"] },
      "repoOwnerRemoves": { "roles": "@repoOwner", "actions": ["delete"] }
    }
  },
  "issue": {
    "type": "object",
    "documentsMutable": true,
    "canBeDeleted": true,
    "immutable": ["repositoryId"],
    "properties": {
      "repositoryId": { "type": "identifier", "position": 0 },
      "title": { "type": "string", "maxLength": 200, "position": 1 },
      "body": { "type": "string", "maxLength": 20000, "position": 2 },
      "labels": { "type": "array", "items": { "type": "string", "maxLength": 32 }, "maxItems": 10, "position": 3 },
      "state": { "type": "string", "enum": ["open", "closed"], "maxLength": 6, "position": 4 }
    },
    "required": ["repositoryId", "title", "state"],
    "additionalProperties": false,
    "permissions": {
      "anyoneOpens": {
        "roles": "$authenticated",
        "actions": ["create"],
        "fields": ["*"],
        "when": { "equal": ["state", { "const": "open" }] }
      },
      "authorEdits": { "roles": "$owner", "actions": ["replace"], "fields": ["title", "body"] },
      "authorDeletes": { "roles": "$owner", "actions": ["delete"] },
      "staffTriage": { "roles": ["@repoOwner", "@maintainer"], "actions": ["replace"], "fields": ["labels", "state"] },
      "staffRemoves": { "roles": ["@repoOwner", "@maintainer"], "actions": ["delete"] }
    }
  }
}
```

Both roles are [closed relative to `repositoryId`](#roles-closed-within-a-scope):

- `repoOwner` is the scope owner: it finds the repository by id and names the actor as its owner. `repository` documents are never deleted, carry no `ttl`, have no moderators and never change hands.
- `maintainer` binds `repositoryId` and finds the actor by `identityId`. On `maintainer`, which never changes hands, `repositoryId` is required and frozen, since the type is not mutable. Its only create rule names `@repoOwner`, looked up with the maintainer document's own `repositoryId`, so only the owner of a repository appoints its maintainers.
- `issue` holds `repositoryId` required and immutable, so `staffTriage` and `staffRemoves` may act on other people's issues. An appointment in one repository alone does not let a maintainer triage an issue of another: the lookup keys on the issue's repository. An issue's `repositoryId` binds the staff lookup only; nothing checks on create that the repository exists unless `repositoryId` also declares a [`refersTo`](refers-to.md).
- The maintainer role alone does not let anyone appoint maintainers. Adding `@maintainer` to `repoOwnerAppoints` would make the role open, and `staffTriage` and `staffRemoves` would then be refused at registration. That needs a second role, a lead maintainer `@repoOwner` appoints, named in the maintainer type's create rule.

## In the client SDKs

- **Reading the rules.** The JavaScript SDK's `DataContract.documentTypePermissions(name)` returns a type's rules in name order, each with its subjects, actions, fields and `when`, and the roles they name; `undefined` for a type without permissions, whose shortcuts decide. `contract.config.roles` returns the shared roles as declared. In Rust, `DocumentTypePermissionsGetters::permissions` gives a type's parsed rules and roles, and `DataContractConfigGettersV3::roles` the roles as declared.
- **Who may do what, on any type.** The JavaScript SDK's `DataContract.documentTypeAccess(name, platformVersion?)` and, in Rust, `sdk.document_type_access(&contract, name)` give one read-only view for a type with or without permissions. The Rust SDK derives it at the protocol version it runs; `DocumentTypeAccess::of(contract, name, platform_version)` in dpp takes the version from its caller. `source` says where the rules come from: the declared rules, or for a type without permissions the rules its keywords mean, as [Shortcuts as rules](#shortcuts-as-rules) describes. There an `ownerRefersTo` or `creatorRefersTo` in membership form becomes a role named for the keyword, declared as `config.roles` would declare it. The create rule names it (beside `creationRestrictionMode` `1` with a `when` naming the contract owner). A replace rule names it, with the owner check, only where the reference is checked again on every replace, as a deletable membership or a `where` reading the writer is; otherwise the shortcut leaves a replace to the owner, and so does the view. The view lists the role only where one of its rules names it. A role is derived only when registration would take it: compiled as a declared role is and judged against the type naming it and, in this contract, the type it finds. A keyword with no rule equivalent is listed with why, and keeps deciding beside the rules shown: among others a membership whose type in this contract declares a `ttl` (a role stops holding at expiry, a reference at removal), and a `creatorRefersTo` checked again on every replace, which reads the stored creator. A membership in another contract is judged against that contract at registration, which the view does not read. The view also lists the data keywords that read the writer (`$ownerId` or `$actorId` in a reference, a contract reference's `owner` requirement, `consume`, `identityProperty`, `distinctFrom`, `encryptedFor.recipient`, `propertyConstraints`, and a writer or creator reference in commitment form), which narrow creation but never widen it, and the type's moderator abilities. It does not say whether a replace keeps a listed document's price, which reads the actor's roles. Nor does it hold the [data triggers](#shortcuts-as-rules) of the system contracts: it lists the rules a type's keywords mean, also for an action a trigger always refuses, such as every create, replace and delete of a `rewardShare`.
- **Signing as a grantee.** The transition builders take `signer_identity_id` (`signerIdentityId` in JavaScript): the identity that signs a replace, delete, transfer or price update of a document it does not own. The batch is signed with its key and identity contract nonce. A replace, a delete or a price update leaves the document with its owner; a transfer makes the recipient its owner, whoever signs. An erase names the identity that signs it as `identityId` in JavaScript: the first erase of a document comes from its owner, or on a type with permissions from an identity a rule grants `erase`. Without either, the owner signs. A create is always signed by the document's owner: the builders refuse one naming another signer before anything is sent, and a document put at its first revision is a create. The wallet signs a replace, transfer or price update of another identity's document only on a type with permissions.
- **The error.** Code 40156 (`DocumentPermissionErrorCode.DocumentActionNotPermitted` in JavaScript) means the document's permissions refused the action. When the node supplies the verdict, read `error.documentActionNotPermitted` in JavaScript and React Native or `error.consensusError?.documentActionNotPermitted` in Swift and Kotlin. It gives `documentId`, `documentTypeName`, `action`, `actorId` and `reason` (`FieldsNotGranted` or `NotPermitted`). Swift and Kotlin expose the reason as an enum and the IDs as base58 strings. React Native uses lowercase hex IDs. A code alone carries no detail. For a refused batch, read `refusal.hint.documentActionNotPermitted` in Swift or `refusal.hints.documentActionNotPermitted` in Kotlin. Kotlin also exposes the detail through `BatchException.underlying.consensusError`. The node supplies these fields as hints. The receipt does not prove them.
- **What a proof proves.** On a type with permissions, a replace, a price update or a transfer may come from the owner or a grantee and leaves the same document either way: the editor and revision it records do not tell which write left it. So the SDKs wait for the state the write leaves, checked against the editor and listing at the revision it gave the document, and report it as the affected state, not as proof that this very transition executed. A successful replace, transfer or price update in the JavaScript SDK, the wallet and the mobile SDKs means that state was proved, not that this submission was: they return no execution receipt. Read the document's history to see who wrote each revision.

## See also

- [requiredSince](required-since.md), for adding a required property in an update
- [System Properties](system-properties.md#editorid), for `$editorId`
- [Contract-Level Keys and config](contract-config.md#config), for config version 3
- [Writer and Creator References](owner-refers-to.md), the shortcuts for "only members write"
- [Creation, Transfers and Trading](ownership-and-trading.md), for the capabilities a rule cannot widen
- [Deletion](deletion.md), for `deleteConstraints`, which every batch delete meets
- [Moderator Abilities](moderator-abilities.md) and [Contract Moderation](../data-model/contract-moderation.md), for the system beside permissions
- [propertyConstraints](property-constraints.md), for the grammar of `when`
