# Example app of @dashevo/react-native-sdk

A React Native 0.86 app (new architecture, iOS and Android) that calls
`@dashevo/react-native-sdk` from this checkout. It holds a button for each of
the package's calls, laid out like the Swift and Kotlin example apps: five
bottom tabs (Sync, Wallets, Identities, DashPay, Settings), each a home list
of screens. The screens so far, by tab:

- **Sync** (home): the event stream (`addListener`).
- **Wallets > Manager and wallets** (`wallet`): `openManager`,
  `closeManager`, `configureShielded`, `loadWallets`, `generateMnemonic`,
  `validateMnemonic`, `createWallet`, `deleteWallet`,
  `unlockWalletWithMnemonic`, `lockWallet`, `walletIdentityIds`,
  `discoverIdentities`.
- **Wallets > Pending operations** (`walletPendingOperations`, also from Wallet
  detail): `pendingOperationStoreStatus`, `pendingOperations` and
  `abandonPendingOperation`: the writes whose outcome the wallet does not know,
  and giving one up. A `pendingOperationResolved` event is counted there, and the
  list is read again with its button.
- **Identities > DPNS names** (`names`): `resolveName`, `searchNames`.
- **DashPay > Profiles and DashPay sync** (`profiles`): `getOwnProfile`,
  `getContactProfile`, `fetchProfile`, `paymentAddressString`, and the DashPay
  sync (`startDashPaySync`, `stopDashPaySync`, `setDashPaySyncInterval`,
  `dashPaySyncNow`) that refreshes the cache the first two read.
- **Wallets > Shielded pool** (`shielded`): `bindShielded`, `startShieldedSync`, `stopShieldedSync`,
  `setShieldedSyncInterval`, `syncShieldedNow`, `shieldedBalance`,
  `shieldedActivity`, `shieldedDefaultAddress`,
  `prepareShieldedIdentityAddress`, `shieldedIdentityBalance`,
  `receivedShieldedPayments`,
  `parseShieldedTipAmount`, `reviewShieldedTip`, `sendShieldedTip`,
  `shieldedTransfer`, `shieldFromPlatformAddress`, `shieldFromIdentity`. While
  an earlier shielded transfer of unknown outcome holds the wallet, the screen
  shows it (`ShieldedTransferHoldNotice.tsx`) with its release, and the shielded
  transfers are off. The hold is the wallet's (`shieldedTransferHold`): the app
  reads it when the screen opens, after every shielded sync and after every
  send, and keeps none of its own. Fund from Core and, above `deleteWallet`,
  Manager and wallets show it too, and turn nothing off.
- **DashPay > Contacts** (`contacts`): `sendContactRequest`, `sendPrivateContactRequest`,
  `syncContactRequests`, `syncContactRequestsReporting`,
  `syncPrivateContactRequests`, `syncKeyExchangeContactRequests`,
  `contactRequestRoute`,
  `sendKeyExchangeContactRequest`, `acceptContactRequestThroughKeyExchange`,
  `latestContactRequests`, `contactLists`,
  `acceptContactRequest`, `acceptPublicContactRequest`, `privateContact`,
  `reserveContactPaymentAddress`.
- **DashPay > Add contact** (`dashpay-add-contact`): a first contact request the
  way Rust says the contact is reached. See
  [Requests through a key exchange](#requests-through-a-key-exchange).
- **Wallets > Platform addresses** (`addresses`): Platform addresses
  (`platformAddresses`, `platformAddressBalances`,
  `platformAddressTotalCredits`, with a detail screen per stored row),
  Balance history (`platformAddressBalanceHistory`), Transfer between
  addresses (`platformAddressMinAmounts`, `transferPlatformCredits`,
  `transferPlatformCreditsToDestinations`), Withdraw to Core
  (`defaultWithdrawalCoreFeePerByte`, `nextCoreReceiveAddress`, the three
  preflights, `withdrawalPayout`, `withdrawPlatformCredits`, `withdrawPlatformCreditsAmount`),
  Top up from Core (`fundPlatformAddressesFromAssetLock`,
  `fundPlatformAddressesFromAssetLockToDestinations`), Asset-lock top-ups
  (`walletAssetLocks`, each resumable lock opening Resume top-up with the two
  `resumeFundPlatformAddresses…` calls), Post-quantum addresses (the
  seven `postQuantum…` calls and `discoverPostQuantumAddresses`; open the
  manager with `storesPostQuantumAddresses: true`, and the app searches each
  wallet by itself once `loadWallets`, `createWallet` or
  `unlockWalletWithMnemonic` returns, never in the background, and a failed
  one once more after a Platform address sync pass succeeded for its wallet).
  Run the Sync tab's Platform address
  sync before reading balances, and start SPV before a top-up.
- **Settings > Platform queries** (`addresses`): Address info
  (`platformAddressStorageBytes`, `getAddressInfo`, `getAddressInfos`,
  `getAddressPublicKeys`), Address sync queries (`getAddressTrunkState`,
  `getRecentAddressBalanceChanges`, `getCompactedAddressBalanceChanges`) and
  Address branch state (`addressBranchQueryDepth`, `getAddressBranchState`).

- **Identities > Masternodes** (`trackedMasternodes`, `trackedMasternodeDetail`,
  `trackedMasternodeCalls`): Tracked Masternodes and the masternode's own
  screen follow the reference apps' screens (find a masternode by IP,
  proTxHash or key, track it, refresh, rename, stop tracking, and withdraw an
  evonode's credits with a typed owner or payout address key); Tracked
  masternode calls holds the same ten calls one `Action` each. See
  [Tracked masternodes](#tracked-masternodes).

Each call's `Action` button makes exactly one call of the package with what
the form holds and shows what came back, unchanged. It validates nothing,
adds no defaults, retries nothing and caches nothing, so a wrong or missing
value reaches the module, and the module's error is what the screen shows.

Where a reference app guards a flow (register a name only after a check
found it available, hold further trades after a payment that may have been
sent, a seed backup quiz), the screen carries that app logic in TypeScript,
kept small and in its area's folder. Such a guard runs on its own button, or
refuses inside a call's `run` only after an earlier result set it, so each
call's own button still reaches the module once on a freshly opened screen,
as `Coverage.test.tsx` checks.

A screen that needs another area's call makes it the same way: from a flow
button of its own (`Flow` in `src/screens/wallet/parts.tsx`; testIDs
`<name>-button`, `<name>-status`, `<name>-output`) whose name is not a
call's, while the call keeps its one `Action` on its own area's screen.
Examples are the Start SPV shortcut (`src/screens/sync/StartSpv.tsx`) on the
screens that spend Core funds, and the wallet masternode picker of the
contest screen. What such a flow read for one manager, wallet or identity is
not shown once the session names another (`useScoped`, `src/scoped.ts`).
`__tests__/CrossArea.test.tsx` tests these flows.

### Accepts that are paid for

Every accept that is paid from the shielded balance asks "Accept privately?" first,
whichever private kind the request is, on every screen
(`src/screens/dashpay/AcceptQuestion.tsx`): **Accept** on a request's page,
`acceptPrivateContactRequest`, `acceptContactRequestThroughKeyExchange`, and
`acceptContactRequest` where the wallet answers privately. That last button asks the
wallet first (`privateContact`). For a public request it asks nothing and calls
`acceptPublicContactRequest`, which cannot pay from the shielded balance: where the
wallet finds a private request only then, it sends nothing (`code` 68), and another
press asks. The call is made once the user agrees. After Cancel, another
press, or once the screen is left, none is made, and the output says so.

### Requests through a key exchange

Add contact, Add contact from a contact code, **Accept** on a request's page and
**Send a new private address** on a contact's page send contact requests that are paid from the shielded balance
(protocol version 16), with the rules and words of SwiftExampleApp and
KotlinExampleApp. They are flows, not single calls: each reads the requests
through key exchanges, asks `contactRequestRoute`, and only then makes the one
call that pays.

- **They outlive their screen.** What runs and how it ended is kept in
  `src/screens/dashpay/contactRequests.ts`, outside the React tree. One call at a
  time runs for an identity and a contact, whatever its kind. Meanwhile no screen
  offers another one, and the calls' own buttons for that pair make no call: their
  output says so. A line on the DashPay tab's home, on Contacts and requests and on
  Add contact says what runs and how it ended, until it is dismissed.
- **The wallet's one answer decides what is offered.** Every control that sends to a
  contact, and the sentence beside it, follows `latestContactRequests`
  (`src/screens/dashpay/contactStanding.ts`). The app keeps no hold of its own but
  that a call of this session still runs. A first request and an accept are offered
  where the wallet says that nothing is on its way, also where it has not read every
  request yet, as each reads them before it decides. A rotation is offered only for
  `possible`. `privatePairHeld`, `keyExchangeRequestPending` and
  `publicContactRequestUnconfirmed` only word the text of a request that is not
  settled. The calls' own buttons are refused here only while a call runs, or where
  the wallet, asked again, says that an earlier request is not settled.
- **These screens ask by themselves**, unlike most of this app: as one is shown with a
  whole contact id, when a call ended on any screen, and whenever a sync ended,
  whoever started it (`contactRequestWatch.ts`). The shielded and the DashPay sync
  tell by their events, and the app asks after every sync that it starts itself. A
  recurring DashPay pass of less than about a second sends no event, so its last time is
  read every five seconds, and only while such a screen is shown.
- **How a call ended is text alone.** After the call that pays was made, only the
  wallet's own `notSent` says that nothing went out; an error with no class counts as
  possibly sent, and is told so. Once the wallet says that nothing is on its way, what
  became of the request takes the place of that text on every screen: it was sent, it
  did not arrive and can be sent again, or the earlier one that stood in its way is
  settled. **Sync private requests** beside such a text runs every sync that can
  settle a request, in the order they need (`settleRequests` in `refresh.ts`).
- **A contact code** is pasted, as the app has no camera library. **Read the code**
  has the wallet read it, looks its username up and checks how its owner is reached,
  with the same form as Add contact (`FirstRequestForm.tsx`). The request is sent
  from the code, and what is said of it is what the wallet says: whether it carries
  the proof that it came from the code. The code is kept by the form alone.
- **Requests that came from the identity's own code** stand first under Incoming
  requests, marked **From your code**. The wallet is asked for them with every
  Refresh and whenever the list is shown. A mark stays only on the row it was read
  for: `dashPayContactRequests` alone does not ask the wallet, so it marks no new
  one. They wait for a tap like any other.
- **A reload loses the store**, as the end of the app does, and deleting a wallet
  forgets what is kept of it. The wallet's answer decides then as before.
- **How far the requests were read** is kept in
  `src/screens/dashpay/contactRequestReads.ts`. A list is called empty only after
  a read that went to the end.

The testIDs of these parts are the reference apps' own (`dashpay.addContact.send`,
`dashpay.request.accept`, `dashpay.detail.rotate`, `dashpay.requests.read`).

## Tracked masternodes

Three screens, all under Identities > Masternodes. The Identities screen
also links to the first (`identities.trackedMasternodes`).

**Tracked Masternodes** (`trackedMasternodes`) and **Tracked Masternode**
(`trackedMasternodeDetail`) are the reference apps' screens
(`TrackedMasternodesView.swift`, `TrackedMasternodeDetailView.swift` and
their Kotlin ports), and differ from every other screen of this app:

- They call by themselves. The list reads the tracked set each time it is
  shown; the masternode's screen reads its record, refreshes it once and,
  for an evonode, reads its claimable balance when it opens. With no
  `managerId` in the session they call nothing.
- A button runs a flow, not one call, and is off while it cannot run. There
  is no `<call>-output`: the screen shows the SDK's message.
- Their testIDs are the reference apps' identifiers: `trackedMasternodes.…`
  on the list, `trackedMasternode.…` on the masternode's screen,
  `trackedMasternode.withdraw.…` on its withdrawal form. `<short>` in an id
  is the proTxHash as explorers print it, first six and last six characters
  with `…` between. On iOS a container is no element of its own, so drive
  `trackedMasternode.withdraw.rolePicker.owner` and `.ownerPayout`, not
  `trackedMasternode.withdraw.rolePicker`.
- A question that the reference apps ask in a dialog (stop tracking, release
  a held withdrawal) is asked in place, with `….confirm` and `….cancel`.
- The amount of a withdrawal is typed in credits, where the reference apps
  take DASH.

**Tracked masternode calls** (`trackedMasternodeCalls`) holds the ten calls
as every other screen does, one `Action` each with the raw result.

What the screens decide by themselves is in
`src/screens/sync/trackedMasternodeLogic.ts`:

- **The search text and the key are secrets.** Both fields are masked. The
  text lives in the screen's component state only: never in navigation
  params (a row passes the proTxHash alone), a store, a log or the
  clipboard. The search text is dropped once a search returned a result; the
  key after every withdrawal attempt, whatever its outcome, and when the
  form closes. Both are dropped when the session's manager changes and when
  the screen is no longer the one shown (another tab, a screen pushed over
  it, back). JavaScript cannot zero a string: see the package's README for
  what each native side does with its copy.
- **The key check.** Before the withdrawal the form calls
  `verifyMasternodeKey` and uses only whether it throws (text that is not a
  key, a WIF of another network): it then shows "Nothing was sent." with the
  SDK's message, and holds nothing. Its verdict is not used, since it
  prefers a loaded wallet's record over the tracked one; a key that does not
  match is refused by the withdraw call itself, as not sent and not
  retryable: the right key can be typed for a new attempt at once.
- **A withdrawal that may have been sent holds the form.** Every failure of
  the withdraw call holds, except one the wallet classed as not sent
  (`delivery` `notSent`): wallet code 42, `maybeSent`, a failure with no
  `delivery`, and anything thrown that is not an SDK error. While it holds,
  no withdrawal of that masternode is submitted, from the form or from
  `trackedMasternodeWithdraw`'s own button. Nothing releases it but the
  user: "Withdrawal checked: release", then a confirmation. A balance read
  only informs ("Balance when submitted: X. Balance now: Y."), and only a
  read that began after the withdrawal was held is shown as "now". The hold
  is kept per network and masternode and outlives the screen. Whether a
  withdrawal may start, and what its end may change, is decided by the hold
  store (`withdrawalHolds`), never from what a screen rendered: of two
  submits in one tick one sends nothing, and an attempt's end touches only
  its own hold.
- **The hold lives in JavaScript memory only.** A JavaScript reload, the app
  being killed or a crash drops it, a withdrawal that was still running
  included. After any of those, check the last withdrawal (for example that
  its payout arrived on Core) before submitting another: the app no longer
  knows about it. The app has no storage dependency to keep it in.
- **Where the rule comes from.** This follows the app's marketplace trade hold
  (`src/screens/names/state.ts`: held on a payment that may have been sent,
  released by the user only), with the Kotlin app's confirmation added and
  without the trade hold's end when its screens close.
- **A change of manager or network starts all three screens over**, the
  calls screen included: what was typed is dropped (a key typed for one
  manager is never sent with another), and an answer to a call made before
  the change is not shown. A hold that such a late
  answer leaves is kept for the network it belongs to.

The wallet-owned masternode screen (`masternodeDetail`) is unchanged: its
warning after a withdrawal that was not confirmed still ends with a
successful balance read, as SwiftExampleApp's does.

`__tests__/TrackedMasternodeLogic.test.ts` and
`__tests__/TrackedMasternodeScreens.test.tsx` test all of it.

## Layout

- **Tabs.** The bottom bar's five tabs (`src/navigation/tabs.ts`). Each tab
  keeps its own stack of screens while another tab is shown.
- **Home.** A tab shows a home list: its sections and, in each, one row per
  screen. A row pushes its screen. The Sync tab's home also shows the event
  log, so a subscription lasts while the app is used elsewhere, and the
  DashPay tab's home the session wallet's unlock banner and what the session
  identity received from contacts.
- **Screens.** A pushed screen shows a back control in the bar above it.
  Screens can push further screens (detail views) with parameters
  (`useNavigation().push(key, params)`). Every screen of a stack stays
  mounted, with its fields and outputs, while deeper screens are pushed over
  it; a screen that is popped is unmounted and starts empty next time.
- **Session bar.** Above every tab: the handles every call uses, the calls
  still running and the reload button.

The navigation is in-house (`src/navigation/Navigator.tsx`), with no native
dependency. Screens come from one registry per area,
`src/screens/<area>/index.ts`, for the package's ten areas (`wallet`,
`sync`, `addresses`, `identities`, `names`, `dashpay`, `shielded`,
`contracts`, `tokens`, `platform`); `src/navigation/registry.ts` reads all
ten.

### Adding a screen

1. Write the screen in its area's folder, `src/screens/<area>/MyScreen.tsx`:
   a component taking `{ params }` (`ScreenProps`) and rendering one
   `Action` (`src/components/Action.tsx`) per call, with its fields. It must
   render with any params, missing ones included: start its fields from
   them and keep them editable.
2. Add an entry to the area's `src/screens/<area>/index.ts`: `tab`,
   `section` (the home section its row goes in; leave it out for a detail
   screen only other screens push), a `key` unique in the app, `title` and
   `Component`. Rows appear in registry order; a tab's sections in the order
   they first appear, areas in the order of `registry.ts`.
3. A query screen (a read of Platform state, as in the reference apps'
   Platform Queries list) goes on the `settings` tab in section
   `Platform queries`, and a screen that makes a state transition from the
   reference apps' State Transitions list in section `State transitions`, so
   each list holds every area's entries in one place.
4. A call whose result is a secret (a mnemonic, a private key) passes
   `secret` to its `Action`, which masks the output until revealed.
5. A call that another press pays for again passes `pays` to its `Action` (or
   `Flow`): a press closes the keyboard, and the screen scrolls to what the
   call came to. A text of the screen's own that answers such a press goes in
   an `AnswerInView` (`src/components/answers.tsx`), or a user who does not see
   it presses again.
6. If a fill-in of the screen reads a result's shape (a list, an object),
   give `__tests__/Coverage.test.tsx` that result in
   `jest/results/<area>.ts`; every other call resolves `null` there.

No shared file changes: `Coverage.test.tsx` finds every screen in the
registry, and every native module of the package is mocked in every test
(`jest/setup.js`).

## How the screens work

**Handles.** The bar above every screen holds the active `managerId`,
`walletId` and `identityId` as plain text, used by every call that takes them.
They are never checked and can always be edited, to try a call with a wrong
handle. `identityId` is the wallet's own identity in every call that takes
one: the profile owner, a tip's or a shielding's source identity, the sender
of a contact request, the identity that accepts one or pays a contact. The
other party of a call is a field of that call. As a convenience a few results
fill in a handle or a field, which stays editable:

| Call | Fills |
|---|---|
| `openManager` | `managerId` |
| `createWallet` | `walletId` |
| `loadWallets` | `walletId`, with the first id, when the list is not empty |
| `walletIdentityIds`, `discoverIdentities` | `identityId`, with the first id, when the list is not empty |
| `parseShieldedTipAmount` | `sendShieldedTip`'s `amount`, with the credits returned |
| `provisionNewIdentity` | the registrations' `identityIndex` and keys on Create identity (not the resume's `keySet.identityIndex`) |
| `prepareClassicalDashPayKeys`, `prepareKeyExchangeKeys` | `updateIdentity`'s `addPublicKeys` on Add or disable keys, unless the screen names another identity, wallet or manager by then |
| `prepareShieldedIdentityKeys` (this app's step: one `provisionNewIdentity` call) | `shieldedIdentityCreateFromPool`'s `identityIndex` and `keys`. Changing `managerId` or `walletId` clears them, and so does a creation that succeeds or that sent nothing (`notSent`) |
| `reviewShieldedTip` | `sendShieldedTip`'s `expectedRecipient`, with the JSON of the `recipient` returned |
| `masternodeWithdrawalKeys` | `masternodeWithdraw`'s `signingKey`, with the result's `preferredSigningKey` (the Swift SDK's choice; `omitted` when it names none). Its `destinationAddress` stays empty, so the SDK pays the registered payout address unless one is typed. Changing `managerId`, `walletId`, `proTxHash` or `ownerKeyIndexHint` clears the keys, the key and the destination |

**Fields.** Text is passed exactly as typed, the empty string included. An
optional field left empty is left out of the call, so the SDK applies its own
default. A number field is passed as `Number(text)`, so `1.5`, `-1` and `abc`
(`NaN`) reach the module as they are; a required number left empty is passed
as `undefined`. A choice of `omitted` leaves that option out.

A JSON field (`sendShieldedTip`'s `expectedRecipient`) is passed as
`JSON.parse(text)` when the text parses and as the text itself when it does
not, so the module's refusal of a wrong value is what shows. Left empty it is
left out, and as `expectedRecipient` is required on both platforms, the
module refuses the call (`args.expectedRecipient is required`). A list of numbers
(`bindShielded`'s `accounts`) is a JSON field when it starts with `[`, so
`["a"]` reaches the module, and otherwise numbers separated by commas: `0, 1`
is `[0, 1]`. `sendShieldedTip`'s `source` is `{ kind: 'account', account }`
from its account field, or `{ kind: 'identity', identityId }` with the
session's `identityId`; `reviewShieldedTip` passes the same `source`, so pick
the payer before the review.

**Devnets.** On Wallets > Manager and wallets, `openManager-network-devnet`
shows two more fields: `openManager-devnetName-input` (for example `mezcal`)
and `openManager-devnetQuorumUrl-input`, left out when empty. SPV needs no
peers typed there. The testnet faucet is not shown for a manager on another
network. All devnets share the app's stored rows: delete the wallets and clear
the app's data before opening another one, and never use one phrase on two
devnets.

**Mnemonics.** Use disposable test mnemonics only, never one that holds real
funds: this is a development app, and the phrase crosses the JavaScript
bridge as plain text. The `createWallet` and `unlockWalletWithMnemonic` fields
mask it (single line, no autofill) and are cleared once the call succeeds; a
failed call keeps it, to try again. `generateMnemonic` fills `createWallet`'s
field with the phrase it returns, and masks its own output until `reveal` is
pressed. On Android a masked field is a password field (`secureTextEntry`).
On iOS the app masks it instead: the native field holds only bullets, whether
the text was typed or filled in by the app, and its accessibility value is
those bullets. iOS takes a secure field for a password, opens its strong
password sheet on focus, and once that sheet is dismissed can show the field's
text in clear (`src/masking.ts`). Unlike a secure field, an iOS masked field
does not keep third-party keyboards out: such a keyboard receives what is
typed. Type secrets with the system keyboard, and use disposable test
mnemonics and keys only.

`createWallet`'s `mnemonicStorage` choice is left out, `stored` or
`hostHeld`. A `hostHeld` wallet has no stored mnemonic: after the app is
started again (or the manager closed and opened), `loadWallets` lists it,
calls that need the mnemonic reject, and `unlockWalletWithMnemonic` with the
same phrase makes them work again. `lockWallet` wipes the phrase from memory.

The suggested values are `configureShielded`'s `dbPath`,
`<files folder>/shielded-<network>.db`, and `startSpv`'s `dataDir`,
`<files folder>/SPV/<network>`, each following the network of the open
manager until it is edited. For a devnet `<network>` is `devnet-<name>`. The rescan buttons of `rescanSpvFilters` fill
its `fromHeight` with a height counted back from the SPV progress shown; the
two that count back are off while no height is known. The files folder is the iOS Documents
directory or Android's `Context.getFilesDir()`, passed by the native side at
launch as the root component's `filesDirectory` prop (the `SceneDelegate` in
`ios/DashSdkExample/AppDelegate.swift`, `MainActivity.kt`).

**Output.** Each call shows the JSON of its last result:

```json
{ "call": 3, "ok": true, "value": "…" }
```

`value` is what native resolved, unchanged: left out for `undefined`, `null`
for `null`. A call that returns nothing differs by platform: the iOS module
resolves `nil`, which reaches JavaScript as `undefined`, so `value` is left
out; the Android module resolves `null`, so the output shows `"value": null`.
`call` numbers the presses of that button: every press makes a
call, also while an earlier one is still running, and the output is that of
the last call to end. `updateIdentity` is an exception: while an update of the
same identity runs, a press makes no call and its output says so, as two
updates at once would be given the same key ids. The calls that send a contact
request or answer one are the other: see
[Requests through a key exchange](#requests-through-a-key-exchange). A failure shows every field of the `DashSdkError`:

```json
{
  "call": 1,
  "ok": false,
  "error": {
    "kind": "DashSdkError",
    "domain": "bridge",
    "code": null,
    "consensusCode": null,
    "consensusKind": null,
    "delivery": null,
    "heldAssetLock": null,
    "retryable": false,
    "platformRefusal": false,
    "message": "…"
  }
}
```

Anything else that was thrown, for example the plain `Error` React Native
throws on Android for a top-level argument of the wrong type, shows as
`"kind": "other"` with its `name`, `message`, `code`, `userInfo` and text.

**Events.** `subscribe` calls `addListener` once and `unsubscribe` removes the
newest subscription; with two subscriptions every event shows twice. The log
shows the newest 50 events, newest first, and counts all of them.

**Reload and calls in flight.** The bar's reload button calls
`DevSettings.reload()`, which reloads the JavaScript bundle (debug builds) and
so tears the native module down: both SDKs close their managers, and
`openManager` can be tried again. Next to it the bar lists every call still
running, as `<call> #<press>`, oldest first, until it settles. The package
has no cancel call, so a running call ends by itself or with a reload, and
this list is what a reload would drop.

## testIDs

Every element a test drives has a stable `testID`, the same on iOS
(accessibility identifier) and Android (resource id):

| Element | testID |
|---|---|
| Tab, home | `tab-<tab>`, `home-<tab>`, for `sync`, `wallets`, `identities`, `dashpay`, `settings` |
| Screen | `open-<screen>` (its row on the home), `screen-<screen>`, `back-button`, `header-title`; `<screen>` is the registry key, such as `wallet`, `names`, `profiles`, `shielded`, `contacts` |
| Handles | `session-managerId-input`, `session-walletId-input`, `session-identityId-input` |
| Reload | `dev-reload-button` |
| Calls in flight | `inflight-status` (`in flight: <n>`), `inflight-output` (a JSON list such as `["syncShieldedNow #1"]`; empty when none runs) |
| A call | `<call>-button`, `<call>-status` (`idle`, `running`, `ok`, `error`), `<call>-output`; `<call>-reveal-button` for a call whose result is a secret |
| A call's field | `<call>-<field>-input`, for example `createWallet-mnemonic-input` |
| A call's choice | `<call>-<field>-<option>`, for example `openManager-network-mainnet` or `sendShieldedTip-sourceKind-identity` |
| Events | `events-subscribe-button`, `events-unsubscribe-button`, `events-clear-button`, `events-status` (`subscriptions: <n>`), `events-count` (`received: <n>`), `events-types` (`types: <type> <n>, ...`), `events-output` |

`<call>` is the package's function name, such as `openManager`. Each call on
a screen is an `Action` (`src/components/Action.tsx`), which gives it these
testIDs.

On iOS a testID is an accessibility identifier only on an accessibility
element, and a `Text` is not one: React Native gives the accessibility tree
its own element for the text, without the identifier. A text a test reads is
therefore an `IdText` and a list row or other leaf view an `IdView`
(`src/components/identified.tsx`): on iOS the testID goes on an accessible
view whose label is the text, on Android nothing changes.
`__tests__/IdentifiedElements.test.tsx` fails when a screen renders a `Text`
with a testID. iOS shows no element inside another, so a testID inside a
button or a list row is part of that row's label there, and a screen, section
or list is no element of its own: read its rows.

## Requirements

The package's own (see its README): iOS 18 and an Apple silicon Mac for the
simulator (the simulator library is arm64 only); Android API 29 and a 64-bit
device or emulator (`arm64-v8a` or `x86_64`). Then Node 22.13 or a later 22,
24.3 or a later 24, or 25 or later (`^22.13.0 || ^24.3.0 || >=25.0.0`, what
both React Native 0.86 and the package accept), Xcode and CocoaPods, and JDK
17 with an Android SDK that has platform 36 and NDK 27.1.

## Install

This folder is not a Yarn workspace, like the package itself: it installs on
its own with npm, and takes the package from the folder above (`file:..`).

```bash
cd packages/react-native-sdk/example
npm ci
```

Metro bundles the package's TypeScript sources (`../src`), so a change there
shows on the next reload without a build.

## iOS

The package's pod compiles the Swift SDK sources and links
`DashSDKFFI.xcframework`. Neither is in git: they go in
`packages/react-native-sdk/ios/vendor/`, from this checkout.

1. Build the xcframework (`packages/swift-sdk/README.md` has the details):

   ```bash
   cd packages/swift-sdk
   ./build_ios.sh --target sim
   ```

   It writes `packages/swift-sdk/DashSDKFFI.xcframework`. Keep the default
   release profile: a `--profile dev` build has debug assertions that abort
   the app.

2. Copy it and the Swift SDK sources into `ios/vendor/` of the package, then
   install the pods:

   ```bash
   cd packages/react-native-sdk/example
   npm run prepare:ios:local
   cd ios
   pod install          # or: bundle install && bundle exec pod install
   ```

   `pod install` stops with a message if `ios/vendor/` is not filled. With
   `DASH_SDK_PREPARE_IOS=local pod install` it runs the copy itself first:
   use that after changing the Swift SDK's sources, since the pod compiles a
   copy of them. After rebuilding the xcframework, run either again.

3. Run it on a simulator:

   ```bash
   npm start            # Metro, in its own terminal
   npm run ios
   ```

   or open `ios/DashSdkExample.xcworkspace` in Xcode.

To build without a simulator, for example on a Mac whose simulator runtime
does not work:

```bash
cd ios
xcodebuild -workspace DashSdkExample.xcworkspace -scheme DashSdkExample \
  -sdk iphonesimulator -destination 'generic/platform=iOS Simulator' ARCHS=arm64 build
```

The app adopts the UIScene lifecycle, without which UIKit stops an app built
with the iOS 27 SDK or later at launch. `Info.plist` names the
`SceneDelegate` of `ios/DashSdkExample/AppDelegate.swift`, which makes the
window from the scene and starts React Native in it, with the
`filesDirectory` prop and, as launch options, the URL or user activity the
app was opened with. A host app does the same: see the package's README,
[iOS: adopt the UIScene lifecycle](../README.md#ios-adopt-the-uiscene-lifecycle).
`__tests__/iosSceneLifecycle.test.js` checks the manifest and the scene
delegate without Xcode.

## Android

The package's Android library depends on `org.dashj:dash-sdk-android`, which
is not on Maven Central yet. The app resolves it from the local Maven
repository (`mavenLocal()`, for the `org.dashj` group only, in
`android/build.gradle`) at the version `dashSdkAndroidVersion` names in
`android/gradle.properties`, `5.2.0-local`.

1. Build the Kotlin SDK's native library and publish the SDK under that
   version (`packages/kotlin-sdk/README.md` has the details):

   ```bash
   cd packages/kotlin-sdk
   ./build_android.sh   # libdash_sdk_jni.so for arm64-v8a and x86_64
   ./gradlew :sdk:publishToMavenLocal -PsdkVersion=5.2.0-local
   ```

   To build against another version, publish it under that version and pass
   `-PdashSdkAndroidVersion=<version>` to the app's Gradle build.

2. Run it on an emulator or a device:

   ```bash
   cd packages/react-native-sdk/example
   npm start            # Metro, in its own terminal
   npm run android
   ```

Checking that the app compiles needs no native library: publish with
`-PallowMissingJni` into a scratch repository and build against that one, so
the local repository never holds a library-less SDK. An app built this way
cannot make SDK calls: the SDK's native library is missing from it.

```bash
cd packages/kotlin-sdk
./gradlew :sdk:publishToMavenLocal -PsdkVersion=5.2.0-local -PallowMissingJni \
  -Dmaven.repo.local=/tmp/dash-sdk-m2
cd ../react-native-sdk/example/android
./gradlew :app:assembleDebug -Dmaven.repo.local=/tmp/dash-sdk-m2
```

`androidKeySecurityPolicy` is fixed per install (see the package's README):
to try the other policy, uninstall the app first. With `authGated`, signing
needs a device unlock or authentication within the last 30 seconds, and the
module never shows a prompt.

## QA test plan

[`TEST_PLAN.md`](TEST_PLAN.md) is the app's QA test plan: one row per flow,
with a status for iOS and one for Android, the screen and buttons to press,
the fixtures a row needs and what counts as a pass. Its rows follow the
Kotlin and Swift example apps' plans, so a result here can be set beside the
native app's result for the same row. When a screen, a call or a platform's
support changes, change its row in the same pull request.

## Checks

```bash
npm run typecheck
npm run lint
npx prettier --check src __tests__ jest e2e
npm test             # jest, the native module mocked
```

`__tests__/Coverage.test.tsx` reads the package's exports, from every module,
and opens every screen of the registry: it fails when a call has no button,
or a button on more than one screen, and when a listed screen does not open
from its row. It also presses every button once and checks it makes exactly
one native call of the same name. `__tests__/SmokeFlow.test.tsx` replays the
smoke test below on the app, tap by tap, and fails when a step names a testID
that is not shown at that step. The tests drive the app as a device does: the
harness (`jest/harness.tsx`) presses and types only into what is shown.

## Smoke test

`e2e/smoke.yaml` drives the installed app on an emulator or a simulator
against testnet, through the package and the real SDKs, with no mocks. The
same flow runs on Android and iOS:

1. Launches a Release build with no data of an earlier run. Its JavaScript
   is bundled: no Metro runs. On iOS it also resets the simulator's
   Keychain, every app's (Maestro's `clearKeychain`), since the Swift SDK
   keeps the mnemonic there: run it on a simulator of its own.
2. Subscribes to the event stream on the Sync tab's home. The app does not
   call `addListener` at launch: the flow presses `events-subscribe-button`.
3. On Wallets > Manager and wallets, `openManager` on testnet, with `androidKeySecurityPolicy` `deviceBound`, so
   nothing waits for a biometric prompt on a headless emulator (iOS ignores
   it).
4. `configureShielded` with the suggested path.
5. `createWallet` with the mnemonic in `DASH_SMOKE_MNEMONIC`.
6. On Identities > DPNS names, `searchNames` for names starting with `a`,
   then `resolveName` of the first one, which must return the identity the
   search listed.
7. On Wallets > Shielded pool, `bindShielded` of account 0 and
   `syncShieldedNow`, and waits for a shielded event in the Sync tab's event
   log and for the pass to end; then `shieldedBalance`.
8. Back on Wallets > Manager and wallets, `deleteWallet` and `closeManager`.

Every call must end `ok`. On a failure Maestro saves a screenshot, which
shows the call's output under its status.

It is driven by [Maestro](https://maestro.dev), at the version
`e2e/install-maestro.sh` pins with its checksum. One YAML flow serves both
platforms: Maestro's `id` selector matches the testID, which React Native gives
Android as the resource id and iOS as the accessibility identifier. It needs
no test target and no change to the app, it drives the Release build as
installed, and it installs as one checksum-pinned download that runs on
Java 17. Detox needs its own native test build on each platform, Appium a
server, drivers and a client, and XCUITest with Espresso two suites to keep
in step.

To run it, build and install a Release build (the README sections above
build the SDKs; the app's own build is below), boot one emulator or
simulator, then:

```bash
npm run e2e:install-maestro          # once: into e2e/.maestro (git-ignored)
npm run e2e:smoke -- android         # or: ios
```

`e2e/run-smoke.sh` takes `--device <adb serial or UDID>` when more than one
runs, `--app <apk or .app>` to install that build first, and
`--output <dir>` for Maestro's JUnit report and debug output (default
`e2e/output/`), where a failure also leaves the device's log. Maestro needs
Java 17 or later (`JAVA_HOME`).

Unlock the device first: Maestro does not enter a screen-lock PIN. On a Mac,
Maestro lists the iOS simulators (`xcrun simctl list`) also for an Android
run, so a `simctl` that hangs (see "On iOS" below) holds an Android run
before its first step too. Repair Xcode's first-launch setup, or for an
Android run put an `xcrun` first on `PATH` that answers
`simctl` with `{"devicetypes":[],"runtimes":[],"devices":{},"pairs":{}}`
and passes everything else to `/usr/bin/xcrun`.

The Release builds:

```bash
# Android, for an emulator of the Mac's architecture (x86_64 elsewhere)
cd android
./gradlew :app:assembleRelease -PreactNativeArchitectures=arm64-v8a
# app/build/outputs/apk/release/app-release.apk, signed with the debug key

# iOS, after the pods (see iOS above)
cd ios
xcodebuild -workspace DashSdkExample.xcworkspace -scheme DashSdkExample \
  -configuration Release -sdk iphonesimulator \
  -destination 'generic/platform=iOS Simulator' ARCHS=arm64 \
  -derivedDataPath build build
# build/Build/Products/Release-iphonesimulator/DashSdkExample.app
```

**The mnemonic.** `DASH_SMOKE_MNEMONIC` is the phrase `createWallet` restores.
Left unset, it is BIP-39's first test vector (`abandon` eleven times, then
`about`), which is public. Use only a disposable phrase that holds no funds:
the flow only reads, but the phrase crosses the JavaScript bridge as text.

**On iOS,** `e2e/ios-simulator.js` creates, boots and deletes simulators with
a time limit on every `simctl` call. Run `node e2e/ios-simulator.js
preflight` first on a new machine: a CoreSimulator that does not match the
installed Xcode makes `simctl` hang instead of failing, which the preflight
reports in seconds (`xcodebuild -checkFirstLaunchStatus` exits with 69;
`sudo xcodebuild -runFirstLaunch` installs it).

**In CI,** `.github/workflows/react-native-example-smoke.yml` runs it nightly
and by hand (`workflow_dispatch`, with a choice of platform), never on pull
requests. Each job runs `npm test` and `maestro check-syntax` before its
native builds, so a flow out of step with the app fails in a minute. The
Android job builds the Kotlin SDK's x86_64 library in the dev
profile, as the Kotlin SDK's nightly does, whose Cargo cache it reuses; a
dispatch can ask for the release profile. The Android profiles keep
`panic = unwind`, so a debug assertion that fires fails its call instead of
ending the app. The iOS job runs on the self-hosted macOS runner and builds
the xcframework in the release profile: `dev-ios` aborts the app on a debug
assertion. On a runner without CocoaPods it installs the versions pinned in
`e2e/cocoapods/` with `e2e/install-cocoapods.sh`, which needs neither
Homebrew nor administrator rights.
