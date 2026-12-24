---
name: dash-qa
description: Record and coordinate Dash Platform QA on the on-chain QA contract - see who is testing what, find tests nobody has run on a build, claim them, record results, renew or release the claim, and manage admins and the test catalog. Use for "what is left to test", "claim these tests", "record this run", "who is testing", "add a QA admin", "seed the test plan", "/dash-qa", or before testing any app plan when other agents may be testing too.
argument-hint: "[status | remaining | start | record <testId> <result> | finish | admin | seed] [app] [build]"
---

# Dash QA

- The QA contract stores the test catalog and results for Dash Platform apps.
- The catalog identifies a test by `(app, testId)`.
- Runs are public and permanent. Verify the result and its app, network and build before recording it.
- Sessions are advisory leases. They reserve tests for one identity and expire by block time.
- The [QA dashboard](https://dashpay.github.io/qa-dashboard-site/) shows the catalog, runs and sessions.

## Authority

A request to test and record authorizes the session lifecycle and run submission on the testnet QA contract with your own identity. A request to test alone permits read-only checks of the QA contract. Get explicit authorization for mainnet writes, owner writes (`register.mjs`, `update.mjs --broadcast`, `admin.mjs add/remove`, `seed.mjs`), and `start --force` over someone else's live claim. In the QA fix loop, the coordinator is the only session and run signer.

## Setup

- Use Node.js 22 and `npm install` inside `qa-contract/`. The JSON extraction below uses `jq`.
- Set up `qa-contract/.env` from `.env.example` with `NETWORK=testnet`. Keep the file private. Never print or paste a private key. For writes, use your own `QA_IDENTITY_ID` and `QA_PRIVATE_KEY` and check that the identity appears in `node src/admin.mjs list`. Use one identity per concurrent agent.
- Use a checkout and contract-id file that match the deployed QA schema. If the published SDK is older than the network protocol, point `EVO_SDK_BUNDLE` and, for schema validation, `WASM_DPP2_BUNDLE` at matching workspace bundles.

## Inspect, claim, record and finish

Run `git rev-parse --short=10 HEAD` in the checkout that produced the tested build. Substitute that output for `<build>` throughout. Run the following from the repo containing the matching QA schema. Replace placeholders before executing anything.

```sh
cd qa-contract
node src/session.mjs list
# Without --ranOn, remaining and start use the contract network (testnet here).
# For devnet or local tests, add --ranOn devnet or --ranOn local to both commands.
node src/session.mjs remaining --app SwiftExampleApp --buildRef "<build>"
node src/session.mjs start --agent "<who>/<device>" --app SwiftExampleApp --buildRef "<build>" --remaining --limit 20 --json > "<fresh claim JSON path>"
```

`list` shows live claims. `list --all` also shows recently updated sessions. The build's `remaining` output has `remaining`, `claimed` and `notImplemented`. It reports tests with no run for that app, network and build, omitting live claims and unimplemented rows. To include rows whose latest run failed, add `--include fail`. For a specific set of catalog rows, use `--ids "<comma-separated test IDs>"` in place of `--remaining --limit 20`. A `start --dry-run` checks the scope without creating a claim.

Check the exit code of `start` before reading the output file. On exit 0 from a real start, extract the actual `session.id` and first test from `session.scope.testIds` (a comma-separated string for these claims):

```sh
jq -er '.session | .id, (.scope.testIds | split(",") | .[0])' "<fresh claim JSON path>"
```

Use the first output line as `<session>` and the second as the first `<testId>`. Test only IDs in the returned claim. Keep stderr from the start and each submission for recovery.

```sh
node src/session.mjs heartbeat --session "<session>" --current "<testId>"
# Run the row and verify the result.
node src/submit-run.mjs --session "<session>" --testId "<testId>" --result pass --evidence "<txid or URL>" --json
```

Heartbeat before each row and every 10 minutes during a long one. Repeat for each claimed row. After each submission, check `lease`. A successful response with `recorded: true` and `runId` confirms a permanent run. If `lease` is anything other than `live`, stop testing, follow the `reason` to `show`, and claim the remaining work again. Release your old claim first if it still holds those rows. A confirmed run stays recorded even if renewal failed.

```sh
node src/session.mjs show --session "<session>"
node src/session.mjs remaining --session "<session>"
node src/session.mjs finish --session "<session>" --status completed
```

`show` reports the session and its `progress`. The session-specific `remaining` lists tests with no run under that session. Finish as completed after recording all intended results. Check the returned `session.status`; a completion with missing tests includes a warning.

| Result | When to use it |
|---|---|
| `pass` | You observed the expected result. |
| `fail` | You observed a different result. Include `--evidence`. |
| `blocked` | A prerequisite prevented execution or verification. Supply `--blockerReason`. |
| `skipped` | The row was deliberately left out. Supply `--blockerReason`. |

Evidence, run notes (`--notes`) and session notes (`--note`) are public. Keep secrets, credentials and private defect details out of them and out of logs.

## Recover before continuing

These codes apply to `session.mjs` and `submit-run.mjs`. With `--json` the response body is on stdout even on failure. Keep stderr, which carries the create attempt handle.

| Exit | Meaning and action |
|---|---|
| 3 | Another session holds overlapping rows. Run `remaining` and select again. If keyless reconciliation prints an abandonment command for your losing session, have its owner run it and confirm release first. |
| 5 | The outcome is unknown. Do not resend. Run the printed `command`, which is `reconcile` for an uncertain create or `show` for an uncertain session update or release. |
| 0 | The operation succeeded. A real `start` or successful session reconciliation confirms the claim. A successful submission confirms the run, with lease state reported separately. |
| 1 | The operation failed or was refused. Read the error and fix the cause. A refused write can still cost a fee. |
| 2 | Invalid input. Correct the arguments. |
| 4 | The session is missing, belongs to another identity, or cannot be used for that operation. Check its status, then claim any remaining work if needed. |

```sh
node src/session.mjs reconcile --attempt "<attempt handle>" --json
```

- For a session, continue only on `claim: "acquired"`. Use the returned `id`, then `show` to read the claim scope. `exists: true` alone only proves a create. For `lost`, follow the owner cleanup command if present. For `ended`, select remaining work. For `undecided`, keep the attempt and follow the printed read command.
- For a run, exit 0 with `exists: true` and `type: "testRun"` confirms the run with the returned `id`. The response reports `lease: "unknown"`; use the printed `show` command when there is a `sessionId`. Keep that run recorded in your report and do not resubmit it.
- For an uncertain finish, check `show` for the requested terminal `session.status` before treating the session as finished.
- If `start` exits 5 and prints a `show` command, another session won the race and withdrawal of your losing claim is unconfirmed. Stop even if `show` reports `session.state: "live"`. If it is live, run `node src/session.mjs finish --session "<session>" --status abandoned --network "<contract network>"` with the network from the printed command and confirm abandonment. Select remaining rows again once `show` confirms abandonment or expiry.

## Handoff

```sh
node src/session.mjs finish --session "<session>" --status abandoned --note "<public summary of work left>"
```

Confirm abandonment. Share the app, tested build and remaining work. The next agent starts a fresh session with `--remaining` using its own identity.

## Owner tasks

- Review admins with `node src/admin.mjs list`. With authorization, run `node src/admin.mjs add "<identityId>" --label "<label>"` or `node src/admin.mjs remove "<identityId>"` using the contract owner's credentials.
- Seed catalog rows with `node src/seed.mjs --app SwiftExampleApp`. To revise selected rows, use `node src/seed.mjs --app SwiftExampleApp --update --ids "<comma-separated test IDs>"`. When the plan commit changes, an unfiltered `--update` rewrites every row because each stores `planCommit`.
- Dry-run the schema update with `node src/update.mjs`. Once authorized, use `node src/update.mjs --broadcast` with the owner's enabled matching CRITICAL authentication key, then verify the read-back and saved contract-id file. Use `node src/register.mjs` only for an authorized registration.

## Traps

- For results published to the testnet QA contract, add `--ranOn devnet` for devnet tests or `--ranOn local` for local-network tests. Use the flag for the app/build `remaining` and `start` commands and for submissions without a session. A session-linked run inherits the run network from its session.
- An expired session cannot be renewed, and its tests may now belong to someone else. Results already observed can still be recorded while its stored status is `active`. Claim the remaining tests again before continuing on the device.
- For a submission without `--session`, pass both `--app` and `--buildRef`. Omitting `--app` files the run under SwiftExampleApp. Use the claim for coordinated QA.
