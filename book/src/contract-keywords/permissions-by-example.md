# Permissions by Example

[Permissions](permissions.md) states the rules for `permissions` and `config.roles`. This page walks through what happens when people act on seven contracts: a community forum in full, two new examples (public grants and team tasks), and walkthrough tables for the four contracts already shown in [Permissions](permissions.md). Each contract snippet uses config version 3.

## Community forum

Members are enrolled by the contract owner, post in threads, and report posts. Authors edit and delete their own posts. Appointed tag editors fix tags on any post, without touching the post's text. Moderators resolve reports, remove posts, and maintain a banlist through the contract's moderation system.

```json
"config": {
  "moderation": {
    "moderators": { "$type": "contractOwner" },
    "banlist": true
  },
  "roles": {
    "member": {
      "$formatVersion": "0",
      "documentType": "members",
      "findBy": { "identityId": "$actorId" }
    },
    "tagEditor": {
      "$formatVersion": "0",
      "documentType": "members",
      "findBy": { "identityId": "$actorId" },
      "where": { "tagEditor": { "const": true } }
    }
  }
},
"documentSchemas": {
  "members": {
    "type": "object",
    "documentsMutable": true,
    "canBeDeleted": true,
    "indices": [{ "name": "byIdentity", "properties": [{ "identityId": "asc" }], "unique": true }],
    "immutable": ["identityId"],
    "properties": {
      "identityId": { "type": "identifier", "position": 0 },
      "displayName": { "type": "string", "maxLength": 64, "position": 1 },
      "tagEditor": { "type": "boolean", "position": 2 }
    },
    "required": ["identityId", "displayName"],
    "additionalProperties": false,
    "permissions": {
      "ownerEnrols": { "roles": "$contractOwner", "actions": ["create"], "fields": ["*"] },
      "ownerEdits": { "roles": "$contractOwner", "actions": ["replace"], "fields": ["displayName", "tagEditor"] },
      "ownerRemoves": { "roles": "$contractOwner", "actions": ["delete"] }
    }
  },
  "posts": {
    "type": "object",
    "documentsMutable": true,
    "canBeDeleted": true,
    "moderatorAbilities": { "delete": true },
    "properties": {
      "threadId": { "type": "identifier", "position": 0 },
      "body": { "type": "string", "maxLength": 10000, "position": 1 },
      "tags": { "type": "array", "items": { "type": "string", "maxLength": 32 }, "maxItems": 8, "position": 2 }
    },
    "required": ["threadId", "body"],
    "additionalProperties": false,
    "permissions": {
      "membersPost": { "roles": "@member", "actions": ["create"], "fields": ["*"] },
      "authorEdits": { "roles": "$owner", "actions": ["replace"], "fields": ["body", "tags"] },
      "authorDeletes": { "roles": "$owner", "actions": ["delete"] },
      "editorsFixTags": { "roles": "@tagEditor", "actions": ["replace"], "fields": ["tags"] }
    }
  },
  "report": {
    "type": "object",
    "documentsMutable": false,
    "canBeDeleted": true,
    "moderatorAbilities": { "changeFields": ["status", "resolution"] },
    "indices": [{ "name": "byStatus", "properties": [{ "status": "asc" }, { "$createdAt": "asc" }] }],
    "properties": {
      "postId": { "type": "identifier", "refersTo": { "type": "deletableDocument", "documentType": "posts" }, "position": 0 },
      "reason": { "type": "u8", "minimum": 0, "maximum": 8, "position": 1 },
      "status": { "type": "u8", "minimum": 1, "maximum": 3, "position": 2 },
      "resolution": { "type": "string", "maxLength": 200, "position": 3 }
    },
    "required": ["$createdAt", "postId", "reason"],
    "additionalProperties": false,
    "permissions": {
      "membersReport": { "roles": "@member", "actions": ["create"], "fields": ["*"] },
      "reporterWithdraws": { "roles": "$owner", "actions": ["delete"] }
    }
  }
}
```

**People:** **Owen** owns the contract (and, under `"moderators": { "$type": "contractOwner" }`, is its moderator). **Alice**, **Dave** and **Erin** are members Owen enrols; **Carol** is a member Owen enrols with `tagEditor: true`; **Bob** is never enrolled.

| Step | Who | Does what | Result | Why |
|---|---|---|---|---|
| 1 | Owen | Enrols Alice (creates a `members` document for Alice) | Allowed | `ownerEnrols` (`$contractOwner` on `members`) |
| 2 | Alice | Creates a `posts` document | Allowed | `membersPost` (`@member` finds Alice's `members` document) |
| 3 | Bob | Tries to create a `posts` document | Refused | `DocumentActionNotPermittedError` (40156): Bob holds no `members` document, so `@member` does not match |
| 4 | Alice | Replaces her post's `body` | Allowed | `authorEdits` (`$owner` covers `body` and `tags`) |
| 5 | Carol | Replaces Alice's post's `tags` | Allowed | `editorsFixTags` (`@tagEditor` matches Carol's `members` document with `tagEditor: true`; Alice stays `$ownerId`, Carol becomes `$editorId`) |
| 6 | Carol | Tries to replace the same post's `body` | Refused | `DocumentActionNotPermittedError` (40156): `editorsFixTags` covers only `tags`; `authorEdits` names `$owner`, not Carol |
| 7 | Dave | Creates a `report` naming Alice's post (`postId` and `reason` only) | Allowed | `membersReport` (`@member` on `report`; `postId` refers to an existing post) |
| 8 | Dave | Tries to create a `report` with `status` already set | Refused | `DocumentModeratorFieldNotWritableError` (41124): `status` is under `moderatorAbilities.changeFields`, so only a moderator may set it |
| 9 | Owen | Sets `status` and `resolution` on Dave's report (`changeDocumentFields`) | Allowed | `moderatorAbilities.changeFields` (contract user moderation transition, judged by `config.moderation`, not `permissions`) |
| 10 | Owen | Removes Alice's post (`deleteDocument`) | Allowed | `moderatorAbilities.delete` (contract user moderation transition, separate from `permissions`) |
| 11 | Erin | After Owen bans Erin, tries to create a `posts` document (while still enrolled in `members`) | Refused | `ContractUserBannedError` (41107): the moderation banlist runs before `permissions` are checked |
| 12 | Alice | Deletes another post she created | Allowed | `authorDeletes` (`$owner` on `posts`) |
| 13 | Dave | Deletes his report (even after Alice's post was removed) | Allowed | `reporterWithdraws` (`$owner` on `report`) |
| 14 | Owen | Updates Carol's `members` document to `tagEditor: false` | Allowed | `ownerEdits` (`$contractOwner` covers `displayName` and `tagEditor`) |
| 15 | Carol | Tries to replace `tags` on a new post by Alice | Refused | `DocumentActionNotPermittedError` (40156): `@tagEditor`'s `where` (`tagEditor: true`) no longer holds |

- `member` and `tagEditor` are [closed roles](permissions.md#open-and-closed-roles): only `$contractOwner` creates `members` documents or edits `tagEditor`, and `identityId` is `immutable`. That is why `editorsFixTags` may act on other people's posts.
- Carol pays for the bytes her tags add to Alice's post in step 5, and the post's storage stays Alice's ([who holds the storage](permissions.md#how-it-works)). If Alice deleted that post herself, as she deletes another one in step 12, its refund, Carol's bytes included, would be hers. Owen's removal of it in step 10 refunds nobody, because `posts` does not set [`deleteRefundsOwner`](deletion.md#moderatorabilitiesdeleterefundsowner).
- `posts` allows `moderatorAbilities.delete` because `membersPost` grants creation to `@member`, not only to `$contractOwner`.
- `report`'s `membersReport` uses `fields: ["*"]`, which excludes `moderatorAbilities.changeFields` (`status` and `resolution`). On a create, the signer is the document's owner, so trying to set `status` as a non-moderator is refused with `DocumentModeratorFieldNotWritableError` (41124).

## Public grants

The contract owner appoints a board. Any board member publishes awards, corrects any award's amount, decision or reason, and removes awards. After withdrawal, `immutable` freezes the amount and decision; the board can still edit the reason or delete the award. Only the contract owner can start erasing a deleted award's history; any identity may continue an erasure already started.

```json
"config": {
  "roles": {
    "board": {
      "$formatVersion": "0",
      "documentType": "boardMember",
      "findBy": { "identityId": "$actorId" }
    }
  }
},
"documentSchemas": {
  "boardMember": {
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
  "award": {
    "type": "object",
    "documentsMutable": true,
    "documentsKeepHistory": true,
    "canBeDeleted": true,
    "canBeErased": true,
    "immutable": [
      { "property": "amountCredits", "when": { "equal": ["$old.decision", { "const": "withdrawn" }] } },
      { "property": "decision", "when": { "equal": ["$old.decision", { "const": "withdrawn" }] } }
    ],
    "properties": {
      "projectTitle": { "type": "string", "maxLength": 160, "position": 0 },
      "amountCredits": { "type": "u32", "minimum": 1, "maximum": 1000000000, "position": 1 },
      "decision": { "type": "string", "enum": ["awarded", "withdrawn"], "position": 2 },
      "publicReason": { "type": "string", "maxLength": 2000, "position": 3 }
    },
    "required": ["projectTitle", "amountCredits", "decision", "publicReason"],
    "additionalProperties": false,
    "permissions": {
      "boardPublishes": {
        "roles": "@board",
        "actions": ["create"],
        "fields": ["*"],
        "when": { "equal": ["decision", { "const": "awarded" }] }
      },
      "boardCorrects": { "roles": "@board", "actions": ["replace"], "fields": ["amountCredits", "decision", "publicReason"] },
      "boardRemoves": { "roles": "@board", "actions": ["delete"] },
      "contractOwnerErases": { "roles": "$contractOwner", "actions": ["erase"] }
    }
  }
}
```

**People:** **Owen** owns the contract and appoints **Alice** and **Bob** as `boardMember`.

| Step | Who | Does what | Result | Why |
|---|---|---|---|---|
| 1 | Alice | Creates an `award` with `decision: "awarded"` | Allowed | `boardPublishes` (`@board`; `when` holds) |
| 2 | Alice | Tries to create an `award` with `decision: "withdrawn"` | Refused | `DocumentActionNotPermittedError` (40156): `boardPublishes` requires `decision` to be `"awarded"` |
| 3 | Bob | Replaces `decision` with `"withdrawn"` and updates `publicReason` on Alice's award | Allowed | `boardCorrects` (`@board` acts on another member's award; Alice stays `$ownerId`, Bob becomes `$editorId`) |
| 4 | Bob | Tries to change `decision` back to `"awarded"` on the withdrawn award | Refused | `DocumentImmutablePropertyChangedError` (40128): `boardCorrects` covers `decision`, but `immutable` freezes `amountCredits` and `decision` once `$old.decision` is `"withdrawn"` |
| 5 | Alice | After Owen deletes Alice's `boardMember` document, tries to delete her own award | Refused | `DocumentActionNotPermittedError` (40156): `award` has no `$owner` rule, and Alice no longer holds `@board` |
| 6 | Bob | Deletes Alice's award | Allowed | `boardRemoves` (`@board` on `delete`) |
| 7 | Owen | Erases the deleted award's history | Allowed | `contractOwnerErases` (`$contractOwner` on `erase`, even though Alice owned the award) |

- `projectTitle` is omitted from `boardCorrects`, so any replace changing `projectTitle` is refused (`DocumentActionNotPermittedError`, 40156).
- Removing a member from `boardMember` revokes their rights at once, including over awards they published.

## Team tasks

The contract owner places identities into teams through `membership`. Team members create and reassign tasks within their own team. A task's creator edits or deletes it. Any assignee can close the task, even outside the team; only the task's owner can reopen it.

```json
"config": {
  "roles": {
    "teamMember": {
      "$formatVersion": "0",
      "documentType": "membership",
      "findBy": { "teamId": "teamId", "memberId": "$actorId" }
    }
  }
},
"documentSchemas": {
  "membership": {
    "type": "object",
    "documentsMutable": false,
    "canBeDeleted": true,
    "indices": [{ "name": "byTeamMember", "properties": [{ "teamId": "asc" }, { "memberId": "asc" }], "unique": true }],
    "properties": {
      "teamId": { "type": "identifier", "position": 0 },
      "memberId": { "type": "identifier", "position": 1 }
    },
    "required": ["teamId", "memberId"],
    "additionalProperties": false,
    "permissions": {
      "ownerAdds": { "roles": "$contractOwner", "actions": ["create"], "fields": ["*"] },
      "ownerRemoves": { "roles": "$contractOwner", "actions": ["delete"] }
    }
  },
  "task": {
    "type": "object",
    "documentsMutable": true,
    "canBeDeleted": true,
    "immutable": ["teamId"],
    "properties": {
      "teamId": { "type": "identifier", "position": 0 },
      "title": { "type": "string", "maxLength": 200, "position": 1 },
      "assignee": { "type": "identifier", "position": 2 },
      "state": { "type": "string", "enum": ["open", "done"], "position": 3 }
    },
    "required": ["teamId", "title", "assignee", "state"],
    "additionalProperties": false,
    "permissions": {
      "teamCreates": { "roles": "@teamMember", "actions": ["create"], "fields": ["*"] },
      "ownerEdits": { "roles": "$owner", "actions": ["replace"], "fields": ["title", "assignee", "state"] },
      "teamReassigns": { "roles": "@teamMember", "actions": ["replace"], "fields": ["assignee"] },
      "assigneeCloses": {
        "roles": "$authenticated",
        "actions": ["replace"],
        "fields": ["state"],
        "when": {
          "allOf": [
            { "equal": ["$actorId", "$old.assignee"] },
            { "equal": ["state", { "const": "done" }] }
          ]
        }
      },
      "ownerDeletes": { "roles": "$owner", "actions": ["delete"] }
    }
  }
}
```

**People:** **Owen** owns the contract and adds **Alice** and **Bob** to Team A, and **Carol** to Team B. **Dave** is in neither team.

| Step | Who | Does what | Result | Why |
|---|---|---|---|---|
| 1 | Alice | Creates an `"open"` task in Team A assigned to Dave | Allowed | `teamCreates` (`@teamMember` finds `(Team A, Alice)`) |
| 2 | Carol | Tries to create a task in Team A | Refused | `DocumentActionNotPermittedError` (40156): `@teamMember` finds no `(Team A, Carol)` membership |
| 3 | Bob | Reassigns Alice's task to Carol (`assignee`) | Allowed | `teamReassigns` (`@teamMember` finds `(Team A, Bob)`; Alice stays `$ownerId`, Bob becomes `$editorId`) |
| 4 | Bob | Tries to change the task's `title` | Refused | `DocumentActionNotPermittedError` (40156): `teamReassigns` covers only `assignee`; `ownerEdits` names `$owner` (Alice) |
| 5 | Carol | Sets `state` to `"done"` on the task assigned to her | Allowed | `assigneeCloses` (`$authenticated`; `$actorId` equals `$old.assignee` and `state` is `"done"`; Carol becomes `$editorId`) |
| 6 | Carol | Tries to set `state` back to `"open"` | Refused | `DocumentActionNotPermittedError` (40156): `assigneeCloses` requires `state` to be `"done"`, and Carol is not `$owner` |
| 7 | Alice | Sets `state` back to `"open"` | Allowed | `ownerEdits` (`$owner` covers `title`, `assignee` and `state`; clears `$editorId`) |

- `teamId` is required and `immutable` on `task`, so `@teamMember` always reads the team the task belongs to.
- `assigneeCloses` checks `$actorId` against the stored `$old.assignee`. Anyone currently assigned can close the task regardless of team membership, and a team member can assign the task to themselves through `teamReassigns` and close it in a later replace.

## Walkthroughs for the contracts in Permissions

The four tables below walk through the contracts already shown in [Permissions](permissions.md).

### Wiki

Contract schema: [Example](permissions.md#example).

**People:** **Owen** owns the contract and appoints **Bob** as `@editor`. **Alice** is an author.

| Step | Who | Does what | Result | Why |
|---|---|---|---|---|
| 1 | Alice | Creates a `page` with `status: "draft"` | Allowed | `anyoneDrafts` (`$authenticated`; `when` holds) |
| 2 | Bob | Tries to replace `text` on Alice's `"draft"` page | Refused | `DocumentActionNotPermittedError` (40156): `editorsFixText` requires `$old.status` to be `"published"` |
| 3 | Alice | Replaces `status` with `"published"` | Allowed | `authorEdits` (`$owner`, `fields: ["*"]`) |
| 4 | Bob | Replaces `text` on the `"published"` page | Allowed | `editorsFixText` (`@editor`, `fields: ["text"]`, `$old.status` is `"published"`; Alice stays `$ownerId`, Bob becomes `$editorId`) |
| 5 | Bob | Tries to replace `title` on the `"published"` page | Refused | `DocumentActionNotPermittedError` (40156): `editorsFixText` covers only `text`; `authorEdits` names `$owner` |
| 6 | Alice | After setting `status` to `"locked"`, tries to replace `text` | Refused | `DocumentImmutablePropertyChangedError` (40128): `authorEdits` grants `replace`, but `immutable` freezes all three fields once `$old.status` is `"locked"` |

### Collectible marketplace

Contract schema: [A collectible marketplace](permissions.md#a-collectible-marketplace).

**People:** **Owen** owns the contract and appoints **Bob** as `@curator`. **Alice** lists an item; **Carol** is a buyer.

| Step | Who | Does what | Result | Why |
|---|---|---|---|---|
| 1 | Alice | Creates an `item` with `curation: "unreviewed"` | Allowed | `anyoneLists` (`$authenticated`; `when` holds) |
| 2 | Alice | Tries to replace `curation` with `"cleared"` herself | Refused | `DocumentActionNotPermittedError` (40156): `ownerEditsTitle` covers only `title`; `curatorsReview` names `@curator` |
| 3 | Alice | Tries to transfer the `"unreviewed"` item to Carol | Refused | `DocumentPropertyConstraintViolatedError` (10422): `ownerTransfers` permits the action, but `changesHandsOnlyWhenCleared` rejects an owner change while `curation` is not `"cleared"` |
| 4 | Bob | Replaces `curation` with `"cleared"` on Alice's item | Allowed | `curatorsReview` (`@curator`, `fields: ["curation"]`; Alice stays `$ownerId`, Bob becomes `$editorId`) |
| 5 | Alice | Sets a price (`update_price`) on the `"cleared"` item | Allowed | `ownerReprices` (`$owner`; `$old.curation` is `"cleared"`; clears `$editorId`) |
| 6 | Carol | Buys (`purchase`) the listed item | Allowed | `anyoneBuys` (`$authenticated`; `changesHandsOnlyWhenCleared` holds; Carol becomes `$ownerId`, `$editorId` stays unset) |

Trying `update_price` before Bob clears the item is also refused (`DocumentActionNotPermittedError`, 40156), because `ownerReprices`'s `when` requires `$old.curation` to be `"cleared"`.

### Club: admins enrol members

Contract schema: [A club: admins enrol members](permissions.md#a-club-admins-enrol-members).

**People:** **Owen** owns the contract and appoints **Alice** as `@admin`. **Bob** is enrolled as `@member`; **Carol** is never enrolled.

| Step | Who | Does what | Result | Why |
|---|---|---|---|---|
| 1 | Alice | Enrols Bob (creates a `member` document for Bob) | Allowed | `adminsEnrol` (`@admin`, closed directly through `$contractOwner`) |
| 2 | Bob | Creates an `event` | Allowed | `membersPost` (`@member`, closed through `@admin`, a chain of 2) |
| 3 | Carol | Tries to create an `event` | Refused | `DocumentActionNotPermittedError` (40156): Carol holds no `member` document |
| 4 | Alice | Deletes Bob's `event` | Allowed | `adminsCancel` (`@admin` is closed, so it may delete another identity's document) |
| 5 | Bob | After Owen removes Alice's `admin` document, creates another `event` | Allowed | `membersPost`: removing an admin does not cascade to members they enrolled, so Bob's `member` document still holds |

### Forge: repository owners appoint maintainers

Contract schema: [A forge: repository owners appoint maintainers](permissions.md#a-forge-repository-owners-appoint-maintainers).

**People:** **Alice** owns Repo 1 and appoints **Bob** as a `@maintainer` of Repo 1. **Carol** owns Repo 2. **Dave** opens an issue on each repository; **Erin** is another user.

| Step | Who | Does what | Result | Why |
|---|---|---|---|---|
| 1 | Alice | Appoints Bob as a `maintainer` of Repo 1 | Allowed | `repoOwnerAppoints` (`@repoOwner` finds Repo 1 by `repositoryId` and matches Alice as `$ownerId`) |
| 2 | Dave | Opens an `issue` on Repo 1 (`state: "open"`) | Allowed | `anyoneOpens` (`$authenticated`; `when` holds) |
| 3 | Bob | Sets `labels` and `state: "closed"` on Dave's Repo 1 issue | Allowed | `staffTriage` (`@maintainer` finds `(Repo 1, Bob)`; Dave stays `$ownerId`, Bob becomes `$editorId`) |
| 4 | Bob | Tries to replace `title` on Dave's Repo 1 issue | Refused | `DocumentActionNotPermittedError` (40156): `staffTriage` covers only `labels` and `state`; `authorEdits` names `$owner` (Dave) |
| 5 | Bob | Tries to close Dave's issue on Carol's Repo 2 | Refused | `DocumentActionNotPermittedError` (40156): `@maintainer` looks up `(Repo 2, Bob)` and finds nothing |
| 6 | Bob | Tries to appoint Erin as a `maintainer` of Repo 1 | Refused | `DocumentActionNotPermittedError` (40156): `repoOwnerAppoints` names only `@repoOwner` (Alice) |

## See also

- [Permissions](permissions.md), for the full rule and role reference
- [Moderator Abilities](moderator-abilities.md) and [Contract Moderation](../data-model/contract-moderation.md), for `changeFields`, moderator deletes and banlists
- [Mutability](mutability.md), for conditional `immutable`
- [propertyConstraints](property-constraints.md), for `when` conditions and owner-change constraints
