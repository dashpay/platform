---
name: simulator-control
description: How to build, launch, drive and check SwiftExampleApp ("Dash Developer Pro", `packages/swift-sdk/SwiftExampleApp`) in the iOS Simulator. Load it yourself, without being asked, before the first simulator step whenever a task asks to run the app, click through a flow, verify a pull request or a fix, reproduce a bug, or run TEST_PLAN.md rows. Covers a simulator of your own, the build, testnet and a local network, wallets and test funds, identities, SwiftData and logs. Uses your client's simulator tool, with `idb` as the fallback. Not for KotlinExampleApp (`emulator-control`), the iOS Dash Wallet, or unit tests alone.
---

# SwiftExampleApp in the iOS Simulator

Drive the app with the Claude desktop app's tool `mcp__Claude_Code_iOS_Simulator__control`; read logs with `mcp__Claude_Code_iOS_Simulator__logs` (load it with ToolSearch). No simulator tool in your client (Codex, a plain terminal): tap and type with `idb`, see [references/idb.md](references/idb.md); everything here except the tool's own calls still applies.

The bundle id is `org.dashfoundation.DashDeveloperPro`, but the product on disk is `SwiftExampleApp.app`. Below, `$U` is your simulator's UDID, `$B` the bundle id, `$D` the app's data container and `$S` a scratch folder outside the repository (create it first: `mkdir -p`). Shell variables do not survive between tool calls: set them again in each.

## 1. Get your own simulator

```bash
U=$(xcrun simctl create <task-name> "iPhone 17"); echo $U     # newest installed runtime
```

- Do not reuse a simulator that holds another task's data. A build with a different SwiftData schema can crash at launch with "Failed to create ModelContainer"; if that happens on your own simulator, uninstall the app and install it again.
- Call `attach` with `device: <UDID>` at once, before building. The user has to grant access to a new simulator in the panel; they can do that while you build. `attach` boots the simulator only once access is granted.
- `attach` can be refused without the user being asked: after an unanswered question, also one about another device, the app asks nothing for a while (its messages say from "at least ten" to "up to 16 minutes"). Tell the user that they can allow your simulator in the app's simulator panel at any time, go on with the build, and call `attach` again when it is done. After "another request for access came only a short time before", try again in a minute or two.
- Pass `device: <UDID>` in every call. Without it a call fails when several simulators run.
- Run `xcodebuild test` on another simulator: it can shut its device down.

## 2. Build

```bash
cd <checkout>/packages/swift-sdk && ./build_ios.sh --target sim > $S/build.log 2>&1     # in the background
grep -E "error:|BUILD (SUCCEEDED|FAILED)" $S/build.log | sort -u
```

- This builds the Rust framework (`DashSDKFFI.xcframework`, release profile) and then the app (Debug, warnings as errors). A cold build takes about 15 to 25 minutes, the longer the more other builds run on the Mac; a warm one takes a few. Run it as a background task and wait for its notification, not in a `sleep` loop.
- `--profile dev` builds Rust with debug assertions. Use it for the crash points in `TEST_PLAN.md`; a failed debug assertion aborts the app. `--target mac` leaves no simulator slice.
- After a Swift-only change, rebuild only the app, into a DerivedData folder of your own:

```bash
cd <checkout>/packages/swift-sdk/SwiftExampleApp && xcodebuild -project SwiftExampleApp.xcodeproj -scheme SwiftExampleApp \
  -sdk iphonesimulator -destination 'generic/platform=iOS Simulator' EXCLUDED_ARCHS=x86_64 -derivedDataPath $S/dd build > $S/app.log 2>&1
```

- Know which app you launch. Your own build is `$S/dd/Build/Products/Debug-iphonesimulator/SwiftExampleApp.app`. `build_ios.sh` uses the shared `~/Library/Developer/Xcode/DerivedData`, which has one `SwiftExampleApp-<hash>` folder per checkout: take the path from your build log, or check `plutil -extract WorkspacePath raw <folder>/info.plist`. Never launch the first hit of a search. `SKIP_EXAMPLE_APP_BUILD=1` makes the script stop after the framework.
- Never run two builds on one checkout or one DerivedData folder at once.

## 3. Launch and choose the network

- `launch` with `app_path` and `device` installs and starts the app. Launch again after every build, or you test the old one. A new build over the old one keeps the data.
- Relaunch without installing: `xcrun simctl terminate $U $B; xcrun simctl launch $U $B`. If the home screen still shows, launch once more.
- A fresh install starts on **testnet**; use it unless the task says otherwise. To change it: Settings tab (its title is "Options") → "Current Network" → Mainnet, Testnet, Devnet or Local.

**Local dashmate network.** Ask the user which network to use and whether you may change it. Its nodes must run a protocol version that this build supports.

1. Pick Local, then turn on "Use Docker Setup" (tap the right end of the row). A change here stops Core sync; start it again on the Sync tab.
2. "Faucet RPC Password" comes from that network's own config. The user supplies it. The field shows it in clear, so take no screenshot or `inspect` of Settings after it is filled in.
3. The built-in addresses are DAPI `http://127.0.0.1:2443`, Core peer `127.0.0.1:20301` (fixed while "Use Docker Setup" is on) and faucet RPC port `20302`, user `dashmate`. They were chosen for three masternodes. With four, which Core funds need (see below), DAPI and the Core peer stay as they are (20301 is then the masternode `local_4`), and the faucet needs `faucetRPCPort` `20402`, the RPC port of the seed node (`20002` plus 100 for each masternode).
4. Other addresses go into the app's preferences: `platformDAPIAddresses`, `faucetRPCPort`, `faucetRPCUser` (all strings). Write them to the file in the data container while the app is terminated; a write by bundle id did not reach keys that the app had already stored.

```bash
D=$(xcrun simctl get_app_container $U $B data)
xcrun simctl spawn $U defaults write "$D/Library/Preferences/$B" platformDAPIAddresses -string "<url>"
```

Anything that needs Core funds (faucet, Core sends, registration and top-up from Core) needs a network made with `dashmate setup local --node-count=4` or more. With three masternodes Core cannot answer the wallet's `getqrinfo`: "Core Sync Status" stays at 0 masternodes and registration stays on "Waiting for InstantSend proof" and then "Waiting for ChainLock proof". That is the network's problem, not the app's. A network keeps its node count, so ask before you set up another one.

## 4. Tapping and typing

- Take one `screenshot` after each launch, before you tap by x/y or type, and send the input in the next reply. In auto mode, input on a screen that was never captured is refused.
- `marker` is the element's **whole** label, and rows join their texts ("Pending Operations, 1"). Give `marker` or x/y, never both.
- Use x/y when two elements share a label ("Create Wallet", "Identities", "Confirm") or when the tool says that another element covers the centre. The toolbar's "Create" is such a case. Take the frame from `inspect`; if a tap at its centre misses, look at a `screenshot`.
- A toggle row ("Use Docker Setup", "I wrote it down") reacts only at its right end. A tap on its label does nothing.
- Menus ("Platform Balance Actions", the "+" on Identities, whose label is "Add"): tap, read the screen again, then tap the item.
- `read_screen: true` on a tap returns the next screen as text and saves an `inspect`. Do not use it before the recovery phrase shows (section 6).
- Tap a field before `text`. If the keyboard covers the next control, press `return` or swipe. There is no `zoom` or `wait` action.
- The tool shows labels, never accessibility identifiers. An identifier in `TEST_PLAN.md` tells you which control is meant: find its label in the Swift source by that identifier.
- Tab bar, left to right: Sync, Wallets, Identities, DashPay, Settings. On an iPhone 17 with a tap space of 721×1568 they are at y 1474, x 121, 238, 360, 482 and 599. Each result states the tap space; on another device read the frames instead.

## 5. Wallet and test funds

1. Wallets tab → "Create Wallet", or "Add" at the top, which is always there → "Wallet Name" (one you will recognise in the store), a PIN of 4 to 6 digits, twice (both fields have the same placeholder, so x/y) → "Create" (x/y, without `read_screen`).
2. The recovery phrase now shows: read section 6 first. **Then stop and ask the user** to write the phrase down from the simulator panel, or to confirm that this wallet is disposable, and wait for the answer. The simulator holds the only copy, and deleting it loses the wallet and its funds. Skip the question only if the task already says that the wallet is a throwaway on a test network. After that, get the switch's frame with `inspect` and `marker: "I wrote it down"`, tap the right end of the row, then tap the "Create Wallet" button at the bottom right by x/y. `inspect` cannot find that button: the marker returns the back button, which has the same label. On an iPhone 17 (tap space 721×1568) it is at x 530, y 1442.
3. Sync tab → "Start" under "Core Sync Status". Core sync starts by itself only at a launch with a wallet on the active network, so not on a fresh install and not after a network switch.
4. Wallets → the wallet → "Receive" → Core tab. Funding works before sync ends, but the balance appears only when sync reaches the transaction.
   - Testnet: "Get 1 tDASH — Testnet Faucet". **The user taps this one, not you**: the app then solves the faucet's captcha, and an agent must not set that off. Open the screen, ask the user to tap the button in the simulator panel, and watch the store meanwhile. The button shows "Solving captcha…", then "Sent … tDASH!" for about 5 s.
   - Local with "Use Docker Setup": "Get 10 DASH from Faucet". "Auth failed" means a wrong RPC password.
5. "opened web faucet (address copied)" means that nothing was sent. Ask the user to fund the address, or to try the button again later. Do not solve a captcha on the web page either.

Wait for the money in the store, in the background (the sum is in duffs):

```sql
SELECT COALESCE(SUM(ZAMOUNT),0) FROM ZPERSISTENTTXO WHERE ZISSPENT=0
  AND ZWALLETID=(SELECT ZWALLETID FROM ZPERSISTENTWALLET WHERE ZNAME='<wallet name>' AND ZNETWORKRAW=1);   -- 1 testnet, 3 local
```

Do not wait for `ZISCONFIRMED`: a payment with only an InstantSend lock already counts in "Core Balance" while that column is 0 and the transaction list says "Pending". Spend only test funds; on mainnet look, but send nothing.

## 6. Secrets

- While a recovery phrase shows: no `screenshot`, no whole-screen or x/y `inspect`, no `read_screen`, no `marker` tap. **A `marker` that matches nothing returns the whole screen, phrase included, for `inspect` as well as for a tap.** On that screen use `inspect` only with `marker: "I wrote it down"`, and do not try other markers. Keep the default of 12 words, so that the switch stays on screen.
- To see whether that screen has closed, repeat the same `inspect`. It has closed when the switch is not found and the returned tree is the wallet list. If the switch is still there, wait. If an alert shows, the phrase can be behind it: ask the user. A wallet row in the store proves nothing, because the app writes it before it closes the screen.
- Never put a phrase, PIN, private key or RPC password in a reply, file, log or commit, test wallets included. Read single keys of the preferences file, never all of it: it holds the RPC password.
- If a task needs an existing wallet, the user enters its phrase.
- Deleting the simulator loses its wallets. Before you do, report what stays on the network: funds, identities, names, contracts.

## 7. Where things are

The full list of flows, with pass criteria, is [TEST_PLAN.md](../../../packages/swift-sdk/SwiftExampleApp/TEST_PLAN.md).

- **Register an identity**: Identities → "Create Identity" (once one exists, "Add" → "Create Identity") → "Source Wallet", "Funding Source", "Amount" → "Create Identity" at the bottom. An interrupted one is under "Resumable Registrations" with "Resume". On protocol version 16 a registration at the minimum amount waits for a ChainLock on purpose (`registration_proof` in `rs-platform-wallet`), so give it a few minutes before you call it stuck.
- **Identity**: open its row for keys ("Identity Keys" → "Add Identity Key"), names ("Register a name" → "Register Name") and "Top Up Balance", which spends Platform addresses. A top-up from Core funds is Settings → "State Transitions" → "Top Up Identity".
- **Wallet**: "Platform Balance Actions" holds "Top Up from Core", "Transfer Credits", "Withdraw to Core" and "Post-Quantum Addresses". "Pending Operations" lists writes that were interrupted.
- **Ask Platform directly**: Settings → "Queries" → a query → "Execute Query".
- **See or reset stored data**: Settings → "Storage Explorer", "Manage Local Data"; Sync → "Rescan", "Clear".

## 8. Data and logs

```bash
D=$(xcrun simctl get_app_container $U $B data)                                   # changes with each install
sqlite3 -readonly -header -column "$D/Library/Application Support/default.store" "<query>"
ls -d "$D/Library/Logs/SwiftDashSDK/"*/ | tail -1                                # latest session: <crate>/run.log
packages/swift-sdk/get_logs.sh --device $U --session latest --out $S/logs        # the same, copied out; needs jq
```

| Table (`ZPERSISTENT…`) | Useful columns |
|---|---|
| `WALLET` | `ZWALLETID`, `ZNAME`, `ZNETWORKRAW`, `ZSYNCEDHEIGHT` |
| `TXO` | `ZAMOUNT`, `ZADDRESS`, `ZISSPENT`, `ZISCONFIRMED`, `ZWALLETID` |
| `TRANSACTION` | `ZTXID` (bytes reversed against an explorer), `ZCONTEXT`, `ZTRANSACTIONTYPEKIND`, `ZNETAMOUNT`, `ZBLOCKHEIGHT` |
| `ASSETLOCK` | `ZOUTPOINTHEX`, `ZSTATUSRAW`, `ZIDENTITYINDEXRAW`, `ZAMOUNTDUFFS`, `ZPROOFBYTES` |
| `IDENTITY` | `ZIDENTITYID`, `ZIDENTITYINDEX`, `ZBALANCE`, `ZNETWORKRAW` |
| `PUBLICKEY` | `ZIDENTITYID`, `ZKEYID`, `ZPURPOSE`, `ZSECURITYLEVEL`, `ZKEYTYPE` |
| `DPNSNAME` | `ZLABEL`, `ZISOWNED` |
| `COREADDRESS`, `PLATFORMADDRESS` | `ZADDRESS`, `ZWALLETID`, `ZBALANCE`, `ZDERIVATIONPATH`, `ZISUSED`; the second also `ZNONCE`. Filter by wallet: two wallets can hold the same address |
| `PENDINGOPERATION` | `ZOPERATIONID`, `ZISOPEN`, `ZCREATEDAT`, `ZCLOSEDAT` |

- `ZNETWORKRAW`: 0 mainnet, 1 testnet, 2 devnet, 3 local. `ZCONTEXT`: 0 mempool, 1 InstantSend, 2 in a block, 3 in a chain-locked block. `ZSTATUSRAW`: 0 built, 1 broadcast, 2 InstantSend-locked, 3 chain-locked, 4 consumed, 5 recovered from chain, 6 drain completed, 7 refunded to the wallet. `ZTRANSACTIONTYPEKIND`: 0 standard, 6 asset lock, 7 asset unlock.
- `Z_PK` changes with each install; identify rows by wallet, identity or outpoint. Query only, never write to the store.
- Log folders: `swift`, `platform_wallet`, `dash_spv` (sync), `dash_sdk`, `key_wallet`, `grpc`. For an app started with `launch`, `logs` with `action: read` also shows Rust lines (`console:`); use `filter` and `tail`.
- More detail from Rust: run `SIMCTL_CHILD_RUST_LOG=<filter> xcrun simctl launch --console-pty --terminate-running-process $U $B > $S/console.log 2>&1` in the background. The filter changes this output, not the log files. `simctl spawn $U log show` is slow and noisy.
- Mac crash reports: `~/Library/Logs/DiagnosticReports/SwiftExampleApp-*.ips`.

## 9. Check, record, clean up

- Check a write in the UI **and** in the store or with a query. If the screen looks wrong, relaunch and read the store: that tells a stale screen from wrong data.
- For a fix, reproduce the bug on the "before" build, then launch the "after" build over it. Rows written by the old build next to a new row are good evidence.
- Restart tests: terminate and launch again. Kill at an exact stage: `SIMCTL_CHILD_PLATFORM_WALLET_CRASH_AT=<stage>`, dev profile only, stages in `TEST_PLAN.md`.
- An asset lock that looks stuck on testnet: take the txid from `ZOUTPOINTHEX` (before the `:`) and compare with `https://insight.testnet.networks.dash.org/insight-api/tx/<txid>`.

| Store | Chain | Meaning |
|---|---|---|
| 1, no proof | mined, `txlock` true | the wallet missed a signature that exists: a sync gap |
| 1, no proof | mined, no `txlock` | still waiting for the masternodes |
| 1, no proof | not found | dropped or never sent |
| 2 or 3, UI still "Waiting…" | any | the screen did not update: a UI bug |

- In zsh do not name a variable `status`: it is read-only.
- Evidence: `xcrun simctl io $U screenshot $S/<name>.png`. Keep it outside the repository, which is public.
- Report the commit, Rust profile, network, what you saw and what you did not check.
- Delete only what you made: `xcrun simctl shutdown $U; xcrun simctl delete $U`. Check `git status --short`.
- A build also leaves about 5 GB that Git ignores or never sees: `target/`, `packages/swift-sdk/DashSDKFFI.xcframework` and the DerivedData folder of your checkout. When you are done with a checkout of your own, delete them; in a shared one leave them.

## Not verified

- The simulator tool's own `build` action with this project (sessions used `build_ios.sh` and `xcodebuild`).
- Devnet and mainnet flows, and a local network from start to finish: registration was seen blocked with three masternodes, and with four a Core top-up was seen to progress, not to end.
- The in-app faucet when it is rate limited: what it does is taken from the code.
- The recovery phrase screen with more than 12 words.
- The coordinates in sections 4 and 5 on any device other than the one named above.
- `references/idb.md` as a whole.
