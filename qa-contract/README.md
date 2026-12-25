# QA Contract — on-chain QA framework storage layer

A dedicated Dash Platform data contract that stores **test definitions**,
**test sessions** and **test-run results** on-chain, so QA status is queryable and proof-verifiable
and a website can render it. Complements GitHub issue
[#3897](https://github.com/dashpay/platform/issues/3897) and the iOS test plan at
[`packages/swift-sdk/SwiftExampleApp/TEST_PLAN.md`](../packages/swift-sdk/SwiftExampleApp/TEST_PLAN.md).

This package is the **storage layer only**: the schema, registration and update scripts, a
seed script (kept in sync with `TEST_PLAN.md`), an admin-list tool, a submit-run
helper, session commands, and a read/verify tool. The website that consumes the contract is a separate task and
only needs the contract ID below.

## Contract ID

The live contract ID for each network is committed in
`contract-id.<network>.json` (e.g. [`contract-id.testnet.json`](contract-id.testnet.json)),
written by the register and update scripts. Read it from there — testnet resets periodically,
so the ID changes when the contract is re-registered (see
[Testnet reset / re-seed](#testnet-reset--re-seed)).

> The keywords that say who may write a document type cannot change once the
> type exists, so a change to them is a fresh registration with a new id.
> Consumers pinned to an older id must re-pin. History:
> `2qEVUbg4znNgNRs3FJQ4kof4NKpB8q4fGtYa7qBouLzw` (v1) →
> `2gevmsNEaWnWQURQpuWeN5QnLfC2ufrZG4SXkVMqeUgZ` (v2: integer `network` +
> `$ownerId` testRun indices) → `4PtPYwYJcjuPXgKigkficzcrpKLG9yucqkNKKK9UVmiv`
> (v3: normalized `app`/`tier`/`category` lookup types with integer foreign keys,
> `(testId, app)` unique) → `67ctgcKJgCs7U4hhAxGj1QQUVq15xkkvMk88CT2AbjCF`
> (v4: hardening) → `9tshSfq5TU3gAEJCVa6KWxmb7cS7kkzRSmSSTmteKGcU` (v5: tags,
> immutable lookups) → the current contract id (v6: an `admin` list the owner
> keeps, and runs recorded by the identities on it; needs protocol version 14).

```jsonc
// contract-id.testnet.json (shape)
{
  "network": "testnet",
  "contractId": "<base58 contract id>",
  "ownerId": "<base58 QA identity id>",
  "version": 2,
  "updatedAt": "<ISO timestamp or null at registration>",
  "documentTypes": ["admin", "app", "tier", "category", "testCase", "testRun", "testSession"],
  "schemaSha": "<sha256 prefix of the schema>",
  "planCommit": "<TEST_PLAN.md git short-sha at register time>",
  "registeredAt": "<ISO timestamp>"
}
```

## Schema

Seven document types (full schema in
[`schema/qa-contract.documents.json`](schema/qa-contract.documents.json)). The
catalog is **normalized**: `app`, `tier`, and `category` are lookup tables, and
`testCase`/`testRun` reference them by an integer **foreign key** (`code`). Dash
Platform has no joins, so consumers fetch the (tiny) lookup tables once and
resolve `code → name` client-side; the canonical codes live in
[`src/codes.mjs`](src/codes.mjs).

### `admin` — who may record runs

`{ identity: identifier (unique), label?: string }`. Only the contract owner
creates and deletes these (`creationRestrictionMode: 1`); creating one adds an
admin, deleting it removes one. `identity` must be an existing identity
(`refersTo`). `testRun` reads this list through `ownerRefersTo`, so the platform
itself refuses a run from anyone not on it, the contract owner included:
`register.mjs` lists the owner right after registering. Manage the list with
[`src/admin.mjs`](src/admin.mjs).

### Lookup tables: `app`, `tier`, `category`

Each is `{ code: integer (unique), name: string (unique) }` (`app` also has
optional `platform` + `description`). Indices: `byCode` (unique), `byName`
(unique). **Immutable** (`documentsMutable: false`, `canBeDeleted: false`) — a
stable code table, so a `code` referenced by an immutable testRun can't be
orphaned *or relabeled*; owner-only creation — add a new tier/category/app by
creating a doc with the next `code`, **no contract update needed**. Canonical codes:

- **app**: `0`=SwiftExampleApp, `1`=KotlinExampleApp, `2`=ReactNativeExampleApp-iOS, `3`=ReactNativeExampleApp-Android, `4`=PlatformProtocol, `5`=Dashmate, `6`=DashEvoTool, `7`=JSEvoSDK

Because an `app` document can never change or be deleted, `src/codes.mjs` must
name exactly what is stored under each code; the parser test pins the codes
already stored on testnet. The React Native example is two apps because each
platform gets its own result: both read the one React Native plan, each its own
status column.
- **tier**: `0`=Essential, `1`=Common, `2`=Thorough, `3`=Uncommon, `4`=Manual, `5`=Unspecified
- **category**: `0`=Core, `1`=Identity, `2`=Address, `3`=DPNS, `4`=Voting, `5`=Contract, `6`=Document, `7`=Token, `8`=Shielded, `9`=DashPay, `10`=System

### `testCase` — a test definition (mirrors one test-plan row)

| Field | Type | Notes |
|---|---|---|
| `testId` | string (≤32) | e.g. `CORE-05`. Unique **per app**. |
| `app` | integer | FK → `app.code`. **Indexed.** |
| `tier` | integer | FK → `tier.code`. **Indexed.** |
| `category` | integer | FK → `category.code`. **Indexed.** |
| `title` | string (≤255) | the plan's *Action* column |
| `layer` | string (≤16) | Core / Platform / Cross / Shielded |
| `implStatus` | string (≤32) | status glyph (✅ 🧪 ⚠️ 🔌 🚫) |
| `description` | string (≤2048) | entry point & test notes (last plan column) |
| `entryPoint` | string (≤512) | primary view / FFI entry point |
| `prerequisites` | string (≤1024) | fixtures/preconditions |
| `planCommit` | string (≤64) | source-plan commit this row was seeded from |

- Indices: **`(testId, app)` unique** · `(app, tier)` · `(app, category)`.
- **Mutable** + deletable (impl-status / entry-point updates; removing dropped rows).
- `additionalProperties: false`.

### `testRun` — an append-only run record

| Field | Type | Notes |
|---|---|---|
| `testId` | string (≤32) | the run's test (pairs with `app`). **Indexed.** |
| `app` | integer | FK → `app.code`. **Indexed.** |
| `result` | string (≤16) | `pass` / `fail` / `blocked` / `skipped`. **Indexed.** |
| `network` | integer | `0`=mainnet, `1`=testnet, `2`=devnet, `3`=regtest. **Indexed.** |
| `buildRef` | string (≤63) | build under test. **Indexed.** |
| `device` | string (≤128) | device / simulator |
| `evidence` | string (≤512) | txid / on-chain id / screenshot path / URL |
| `notes` | string (≤2048) | free-form notes |
| `blockerReason` | string (≤512) | why blocked/skipped |
| `sessionId` | optional identifier | Session that recorded the run. Unindexed and retained even after session deletion. |
| `$createdAt` | system | **run time**, stamped by the platform; required + indexed |

- Recorded by an admin: `creationRestrictionMode: 0` with
  `ownerRefersTo: { type: deletableDocument, documentType: admin, findBy: { identity: "." } }`,
  so the writer must have an `admin` document when the run is created. `$ownerId`
  is the admin that recorded the run. A run stays after its admin is removed.
- Indices (all `asc`). A test is the pair `app` and `testId`:
  - `appTestNetworkCreated` — `app`, `testId`, `network`, `$createdAt` (also serves the equality-only `…, network` prefix)
  - `appTestResultCreated` — `app`, `testId`, `result`, `$createdAt`
  - `appTestCreated` — `app`, `testId`, `$createdAt`
  - `buildRefCreated` — `buildRef`, `$createdAt`
  - `ownerCreated` — `$ownerId`, `$createdAt` (one admin's runs)
- "Most recent run first" is done at query time with `orderBy [['$createdAt','desc']]`.
- **Immutable + non-deletable** (`documentsMutable: false`, `canBeDeleted: false`):
  it is an audit log. `additionalProperties: false`.
- `result` is constrained on-chain to `enum:[pass,fail,blocked,skipped]` and
  `network` to `0..3`, so out-of-vocabulary values can't enter the immutable log.
  `submit-run.mjs` additionally refuses an unknown `(testId, app)` (the run would
  be a permanent orphan) unless `--force`.

> **Platform schema constraints baked into this schema:**
> - Indexed string properties are capped at `maxLength ≤ 63`, which is why the
>   indexed fields are short.
> - Index property sort direction must be **`asc`** in the contract definition
>   (drive-abci rejects `desc` with `JsonSchemaError: "desc" is not one of ["asc"]`).
>   Descending order is requested at *query* time instead — the index is traversed
>   in reverse — so `testRun` queries still return newest-first via
>   `orderBy [['$createdAt','desc']]`.
>
> The schema is validated against `rs-dpp` (`new DataContract({ …, fullValidation: true })`)
> before broadcast. The update dry run checks the document schemas and runs
> `validateUpdate`. Signature, nonce, balance and actual fees still depend on the live write.

### `testSession` — a time-limited claim

A listed admin can claim part of an app's test plan. The session owner can
renew, finish or delete it. Every replace checks the admin listing again.
The immutable fields are `agent`, `app`, `network`, `buildRef`, `tier`, `category`,
`testIds` and `plannedCount`. A heartbeat may update `currentTestId`, `note`
and `ttlMinutes`. The optional `device` defaults into session runs.

The `statusUpdated` index orders sessions by status and last update.
`ownerCreated` orders one owner's sessions by creation time. The lease lasts
until block time reaches `$updatedAt + ttlMinutes * 60000`. Missing times
count as held. The contract refuses late renewals and reopening finished
sessions (10422). An expired session may still be marked complete or abandoned.

## Identities: the owner and the admins

Two roles sign documents:

- The **contract owner** registers the contract, seeds the lookups and the
  `testCase` catalog (all `creationRestrictionMode: 1`, **OwnerOnly**), and keeps
  the `admin` list.
- An **admin** is any identity the owner listed. Admins record `testRun`s, each
  with its own key, so nobody needs the owner's key to record a run and every
  run says who recorded it. The owner is an admin too.

```sh
node src/admin.mjs list                                   # no key needed
node src/admin.mjs add <identityId> --label "CI runner"   # signed by the owner
node src/admin.mjs remove <identityId>                    # signed by the owner
```

The catalog stays with the owner on purpose: a document can be replaced only by
the identity that created it, so a test case one admin created could not be
corrected by another, nor by the owner.

Whichever role you sign as, you need:

1. A registered testnet identity with a **credit balance** (registration + each
   document create costs credits). Create/fund one with the SwiftExampleApp
   (`ID-01`) or any Platform wallet.
2. The **private key** of an `AUTHENTICATION` key on that identity with **HIGH or
   CRITICAL** security level (WIF or 64-char hex). Contract updates require **CRITICAL**.

Provide them via env vars or a gitignored `.env` (copy `.env.example`):

```sh
export NETWORK=testnet
export QA_IDENTITY_ID=<base58 identity id>
export QA_PRIVATE_KEY=<WIF or hex>     # testnet key only
# optional: export QA_IDENTITY_KEY_ID=2   # pin the signing key id
```

The scripts auto-detect the matching key. An update also checks the match
when `QA_IDENTITY_KEY_ID` is set explicitly.

**Recovering the key from a wallet mnemonic.** If the identity was registered by a
wallet whose mnemonic you control (e.g. created/restored in SwiftExampleApp, which
mints identities via the Core asset-lock flow that the JS SDK can't do on its own),
set `QA_MNEMONIC` + `QA_IDENTITY_ID` and run:

```sh
node src/derive-identity-key.mjs --write
```

It fetches the identity, derives candidate keys from the mnemonic at the
platform-wallet DIP13 path `m/9'/<coin>'/5'/0'/<keyType>'/<identityIndex>'/<keyIndex>'`,
matches them to the on-chain public keys, and writes `QA_PRIVATE_KEY` +
`QA_IDENTITY_KEY_ID` into `.env`.

## Install & run

The scripts use the recommended **`@dashevo/evo-sdk`** (js-evo-sdk) in trusted
mode (required so state-transition responses are proof-verified). Node ≥ 22.

**Option A — standalone (published SDK):**

```sh
cd qa-contract
npm install
```

> Use `npm`, not `yarn`, here: `qa-contract` is intentionally *not* a member of
> the repo's Yarn workspaces, and Yarn 4 aborts when run from a non-member dir.
> (Option B builds the workspace SDK instead and needs no install in this dir.)
>
> The published SDK knows the protocol versions of its release. On a network
> that runs a later one (a devnet or a local network built from a development
> branch), use Option B: the scripts that sign refuse to run when the network
> is ahead of the SDK, because a write could land while the SDK fails to read
> the proof that confirms it. `register.mjs` also refuses while the network is
> voting for a version the SDK does not know, and on a network older than
> protocol version 14, which does not accept the schema.

**Option B — in-repo (workspace build):** build the workspace SDK once and point
the scripts at the bundle (no `yarn install` in this dir needed):

```sh
yarn workspace @dashevo/wasm-sdk build && yarn workspace @dashevo/evo-sdk build
yarn workspace @dashevo/wasm-dpp2 build
export WASM_DPP2_BUNDLE="$PWD/../packages/wasm-dpp2/dist/dpp.js"
export EVO_SDK_BUNDLE="$PWD/../packages/js-evo-sdk/dist/evo-sdk.module.js"
```

Then:

```sh
# 1. Register the contract on testnet (writes contract-id.testnet.json and
#    lists the owner as the first admin)
node src/register.mjs                 # --force to re-register a fresh contract

# 2. Seed testCases from each app's TEST_PLAN.md (idempotent; skips existing)
node src/seed.mjs                                # all rows of SwiftExampleApp
node src/seed.mjs --app KotlinExampleApp         # packages/kotlin-sdk/KotlinExampleApp/TEST_PLAN.md
node src/seed.mjs --app ReactNativeExampleApp-iOS      # packages/react-native-sdk/example/TEST_PLAN.md, iOS column
node src/seed.mjs --app ReactNativeExampleApp-Android  # the same plan, Android column
node src/seed.mjs --app PlatformProtocol         # qa-contract/plans/PLATFORM_PROTOCOL_TEST_PLAN.md
node src/seed.mjs --app Dashmate                 # packages/dashmate/TEST_PLAN.md
node src/seed.mjs --app DashEvoTool              # qa-contract/plans/DASH_EVO_TOOL_TEST_PLAN.md
node src/seed.mjs --app JSEvoSDK                 # packages/js-evo-sdk/TEST_PLAN.md
node src/seed.mjs --ids CORE-01,ID-04            # a subset
node src/seed.mjs --tier Essential               # filter by tier / --category / --limit
node src/seed.mjs --update                       # push changed rows (replace)
# planCommit is part of each row, so after any commit to a plan a bare
# --update rewrites every row of that plan (each replace costs credits).
# Pass the rows that changed: --update --ids ID-21,ID-31

# 3. Let other identities record runs (owner only), then submit a result as
#    the owner or as any listed admin
node src/admin.mjs add <identityId> --label "Sam's laptop"
node src/submit-run.mjs --testId CORE-05 --result pass --buildRef 45fdf33901 \
  --device "iPhone 16 (iOS 18.2)" --evidence "txid:30010050…17f840fc" --notes "2-output send credited both recipients"
# a test that ran on a devnet or a local network is still recorded on the
# testnet contract; --ranOn stamps where it ran
node src/submit-run.mjs --app PlatformProtocol --testId PQ-05 --result pass --buildRef <sha> --ranOn devnet

# 4. Read back / verify indices (read-only; no key needed)
node src/query.mjs                    # self-check: exercises every index
node src/query.mjs --type testCase --tier Essential
node src/query.mjs --type testRun --testId CORE-05 --proof
node src/query.mjs --type testRun --recordedBy <identityId>
```

`--result` must be one of `pass | fail | blocked | skipped`. Add `--proof` to any
`query.mjs` call to fetch with a verified Platform proof, `--json` for raw output.

## Updating in place

Run `node src/update.mjs` first. It needs no signer, sends nothing and writes
no file. It reads the live contract with proof, validates both versions with
`@dashevo/wasm-dpp2` at the network protocol version and checks compatibility.
The estimate covers registration of the entire updated schema again, about
0.41 Dash for seven types and 17 indexes, plus storage. Batch compatible changes.

Only after approval, the owner can pass `--broadcast` to apply the update.
The script refuses unsupported protocol upgrades, read-only contracts,
missing types and mismatched owners. After sending it verifies the next version
and schema with proof before replacing the id file. If confirmation fails,
run the dry run again. If the update landed, `--broadcast` repairs a stale
file without signing or resending. Verify all 17 queries with `node src/query.mjs`
and commit the updated file before merging the schema. The contract id,
catalog, admins and history stay in place. For incompatible changes, such as
adding an index to an existing type, see [Moving to a new contract](#moving-to-a-new-contract).

## Working in a session

Run these commands in `qa-contract/`. Substitute the same build reference
throughout (use `git rev-parse --short=10 HEAD`) and the session id returned
by start. Only record a genuine result. Every run is permanent.

```sh
node src/session.mjs list --app SwiftExampleApp
node src/session.mjs remaining --app SwiftExampleApp --buildRef 45fdf33901 --tier Essential
node src/session.mjs start --agent ios-a --app SwiftExampleApp --buildRef 45fdf33901 --remaining --limit 20 --dry-run
node src/session.mjs start --agent ios-a --app SwiftExampleApp --buildRef 45fdf33901 --ids CORE-05 --ttl 30
node src/session.mjs heartbeat --session SESSION_ID --current CORE-05
node src/submit-run.mjs --session SESSION_ID --testId CORE-05 --result pass --json
node src/session.mjs show --session SESSION_ID
node src/session.mjs remaining --session SESSION_ID
node src/session.mjs finish --session SESSION_ID --status completed
```

- `--network` selects the contract network. `--ranOn` selects where testing
  runs and defaults to that network. Read commands and `start --dry-run` are keyless.
  `list --all` includes expired and finished sessions updated in the last 24 hours.
  For raw documents use `query.mjs --type testSession` with either `--status`
  or `--recordedBy`. Raw active status includes expired leases.
- An app claim follows catalog changes. Narrow it with `--tier`, `--category`
  or both. Alternatively use `--ids A,B` for an exact, case-sensitive list
  (4096 UTF-8 bytes maximum). `--remaining --limit 20` claims the first 20
  available tests as an exact list. Remaining excludes 🚫 rows, live claims
  on the same build and tests run by anyone on the exact app, network and
  build. Use `remaining --include fail,blocked,skipped` to include those latest results.
- Same-build overlap blocks a claim even for the same owner. Hex references
  of at least seven characters match by prefix. Other builds give warnings.
  Simultaneous starts are ordered by creation time then base58 id. A loser
  abandons its entire claim. `start --force` accepts overlap deliberately.
- Renew every third of the TTL, at most ten minutes apart. Default is 30
  minutes, allowed range 10–480. There is no background renewal. A confirmed
  session run also tries to renew and clears the current test if it matches.
  Check `lease` before continuing. If lost or unknown, stop and check `show`.
  An expired active session still accepts a result. Standalone runs need no session.
- Progress counts distinct tests using the latest result per test, breaking
  ties by greatest base58 id. Only the owner's matching session, app, network,
  build and current scope count. The planned denominator stays fixed.
  Finish with `completed` (warns about missing tests) or `abandoned`.
  Repeating the same finish is safe.

### Exit codes and recovery

Add `--json` for one object on stdout. Keep stderr for the public attempt
handle printed before each create. If interrupted, use
`node src/session.mjs reconcile --attempt HANDLE` to look up the exact
document by id without a key. Never resend an uncertain create.

| Code | Meaning and next step |
|---|---|
| 0 | Success. A recorded run can still lose its lease. Check it before testing more. |
| 1 | Refused or failed. Check the message. |
| 2 | Bad arguments. Correct the flags. |
| 3 | Conflict. Release any losing session named by reconciliation, then check remaining tests again. |
| 4 | Unusable session. Start a new one for the remaining tests. |
| 5 | Outcome unknown. Follow the returned command. For uncertain withdrawal, check status with `show` and finish as abandoned if still live. |

### Files

```text
qa-contract/
├── schema/qa-contract.documents.json   # the seven document types (the contract schema)
├── contract-id.testnet.json            # committed: live contract ID per network
├── plans/
│   ├── PLATFORM_PROTOCOL_TEST_PLAN.md   # PlatformProtocol test plan, protocol versions 14 to 16
│   └── DASH_EVO_TOOL_TEST_PLAN.md       # DashEvoTool test plan, protocol versions 14 to 16
├── src/
│   ├── sdk.mjs                          # SDK load, connect, signer, identity-key, networkId, config
│   ├── codes.mjs                        # canonical app/tier/category integer codes + tags
│   ├── parse-test-plan.mjs              # TEST_PLAN.md §4 catalog parser (7-col, and 8-col with one status column per platform)
│   ├── session.mjs                      # claims, heartbeats, progress and recovery
│   ├── update.mjs                       # validate or apply an in-place contract update
│   ├── register.mjs                     # register the contract
│   ├── seed.mjs                         # seed lookups + testCases from the plan (idempotent)
│   ├── case-document.mjs                # the testCase a plan row is stored as, and the --update replacement
│   ├── admin.mjs                        # list / add / remove the admins who record runs
│   ├── submit-run.mjs                   # create one testRun
│   ├── migrate-runs.mjs                 # copy the previous contract's runs onto a new one
│   ├── query.mjs                        # read back + verify indices
│   └── derive-identity-key.mjs          # recover signing key from a wallet mnemonic
├── test/
│   ├── parse-test-plan.test.mjs         # automated parser + schema-bounds verification across all apps
│   └── case-document.test.mjs           # --update clears dropped fields, keeps planCommit, skips unchanged rows
├── .env.example
└── README.md
```

## Testnet reset / re-seed

Public testnet resets periodically; the old contract ID stops resolving and all
documents are gone. To rebuild:

```sh
# 1. Re-register (auto-detected: register.mjs re-registers when the committed
#    contractId no longer resolves; --force to force it). Overwrites contract-id.testnet.json.
node src/register.mjs

# 2. Re-seed every app's testCases from its current plan (with no --app,
#    seed.mjs seeds only SwiftExampleApp; the lookups are written either way)
for app in SwiftExampleApp KotlinExampleApp ReactNativeExampleApp-iOS ReactNativeExampleApp-Android \
  PlatformProtocol Dashmate DashEvoTool JSEvoSDK; do node src/seed.mjs --app "$app"; done

# 3. List the admins again: the list is gone with the old contract
node src/admin.mjs add <identityId> --label "..."

# 4. (testRun history does not survive a reset — it is re-accumulated as runs happen.)
```

Re-running `register.mjs` while the committed contract still resolves is a no-op
(it prints the existing ID). Re-running `seed.mjs` skips testCases that already
exist, so both scripts are safe to run repeatedly. Commit the updated
`contract-id.testnet.json` after a re-register so consumers (the website) pick up
the new ID.

## Moving to a new contract

A schema change that a contract update cannot carry (see [Contract ID](#contract-id))
needs a new contract. Until its id is committed, `contract-id.<network>.json`
still names the previous contract, and `submit-run.mjs`, `admin.mjs`, the
`query.mjs` self-check and its `admin` and `testRun` reads refuse to run against
it: they compare the schema hash saved at registration or update with the committed
schema. The contract owner moves over in this order:

```sh
# 1. Publish the committed schema as a new contract. Writes the new id to
#    contract-id.<network>.json and lists the owner as the first admin.
node src/register.mjs --force

# 2. Seed the lookups and the testCases, once per app. Each app reads its own
#    TEST_PLAN.md; --plan <path> overrides it.
node src/seed.mjs
node src/seed.mjs --app KotlinExampleApp

# 3. Stop recording runs on the previous contract and let the last ones land.
#    A run recorded there after its test was copied stays behind.

# 4. Copy the previous contract's runs, once per app (they get a new $createdAt).
#    Do this before anyone records a run on the new contract: the copy tells a
#    copied run by its content, so a new run that repeats an old one exactly
#    would be taken for its copy. The dry run needs no key.
node src/migrate-runs.mjs --dry-run
node src/migrate-runs.mjs
node src/migrate-runs.mjs --app KotlinExampleApp

# 5. Run the copy again. It skips what is already there, so it should report
#    "0 migrated"; if it copies more, a writer was still recording.
node src/migrate-runs.mjs
node src/migrate-runs.mjs --app KotlinExampleApp

# 6. Only now list everyone else who records runs, and start recording
node src/admin.mjs add <identityId> --label "..."

# 7. Check every index, then commit contract-id.<network>.json
node src/query.mjs
```

Consumers (the website) re-pin to the new id from the committed file. The
previous contract stays readable; nothing is deleted from it.

## How it maps to the test plan

`seed.mjs` first ensures the `app`/`tier`/`category` lookup docs exist (codes from
[`src/codes.mjs`](src/codes.mjs)), then parses the §4 catalog tables of
`TEST_PLAN.md` — `ID`, `Action`, `Layer`, `Tier`, `Status` columns plus the
section's `Domain=` (→ `category`) — and creates one `testCase` per row under
app `SwiftExampleApp`, mapping tier/category names to their integer codes. Seed
another app's plan with `--app <name>` (add the app to `src/codes.mjs` and its
plan to `APP_TEST_PLANS` in `src/parse-test-plan.mjs` first). The `simulator-control` QA runs then post results
with `submit-run.mjs` (`--app` defaults to SwiftExampleApp), so the on-chain
`testRun` log mirrors what the automated QA agent actually executed.
