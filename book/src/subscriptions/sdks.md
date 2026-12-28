# Subscribing from Each SDK

Every SDK subscribes through the Rust SDK's `Sdk::subscribe_to_events`, so the rules of
[How Event Subscriptions Work](overview.md) hold in all of them: the same filters and limits,
the same sources and reconnects, the same proofs, the same checkpoints. The bindings only
translate the filters, hand events over, and let the app cancel and read the resume height.

| SDK | Open | Read | Stop | Resume height |
|---|---|---|---|---|
| Rust | `sdk.subscribe_to_events(filters, from, config)` | `subscription.next().await`, or `into_stream()` | drop it | `subscription.resume_height()` |
| Evo SDK (JS/TS) | `sdk.events.subscribe(filters, options)` | `for await (const event of subscription)` | leave the loop, or `close()` | `subscription.resumeHeight` (`bigint`) |
| WASM SDK | `await sdk.subscribeToEvents(filters, options)` | `await subscription.next()` (`undefined` once closed) | `close()` | `subscription.resumeHeight` |
| Swift | `try await sdk.subscribeToEvents(filters:fromBlockHeight:config:)` | `for try await event in subscription` | leave the loop, cancel the task, or `cancel()` | `try subscription.resumeHeight` |
| Kotlin | `sdk.subscribeToEvents(filters, fromBlockHeight, config)` | collect `subscription.events` | cancel the collector, or `cancel()` / `close()` | `subscription.resumeHeight` (a `StateFlow`) |
| React Native | `await subscribeToEvents(manager, filters, options, listener)` | the listener | `remove()` | `subscription.resumeHeight`; final value in `await subscription.ended` |
| C | `dash_sdk_subscription_open` | `dash_sdk_subscription_next` (blocks) | `dash_sdk_subscription_cancel`, then `dash_sdk_subscription_destroy` | `dash_sdk_subscription_resume_height` |

Every SDK has the same four events: a **state transition**, a **checkpoint**, **interrupted**
and **resumed**. The C interface adds a fifth kind, **cancelled**, which is not an error: a read
blocked in `dash_sdk_subscription_next` returns it once the subscription is cancelled. In the
other SDKs a cancel simply ends the loop.

Save the resume height when the subscription ends, on an error too, and pass it as the start
height of the next one. Leave the start height out for a live start.

## The same filter in every SDK

The examples below all subscribe to the same two things: new DashPay contact requests
addressed to one identity, and transitions that pay one Platform address.

### Rust

```rust
use dash_sdk::dash_platform_queries::subscriptions::{
    DocumentAction, DocumentActionMatch, DocumentFilter, Role, StateTransitionFilter,
};
use dash_sdk::drive::query::{WhereClause, WhereOperator};
use dash_sdk::platform::subscriptions::SubscriptionEvent;

let filters = vec![
    StateTransitionFilter::Documents(
        DocumentFilter::new(dashpay_contract_id)
            .with_document_type("contactRequest")
            .with_action(DocumentActionMatch::new(DocumentAction::Create).with_new_document_where(
                WhereClause {
                    field: "toUserId".into(),
                    operator: WhereOperator::Equal,
                    value: my_identity_id.into(),
                },
            )),
    ),
    StateTransitionFilter::Addresses { addresses: vec![my_address], role: Role::Recipient },
];

let mut subscription = sdk.subscribe_to_events(filters, saved_height, None).await?;
let result = loop {
    match subscription.next().await {
        Ok(SubscriptionEvent::StateTransition(event)) => {
            handle(event.block_height, event.state_transition_hash, &event.state_transition)
        }
        Ok(SubscriptionEvent::Checkpoint { .. }) => save(subscription.resume_height()),
        Ok(SubscriptionEvent::Interrupted) => start_polling(),
        Ok(SubscriptionEvent::Resumed) => stop_polling(),
        Err(error) => break error,
    }
};
save(subscription.resume_height()); // then open a new one from it
```

`SubscriptionConfig` changes the number of sources (default 2, at most 4), the idle timeout
(60 s), the longest wait between reconnects (30 s) and the failures before `Interrupted` (3).

### Evo SDK (JavaScript and TypeScript)

Filters are told apart by `type`, as every web SDK type is. Where clauses take the
`[field, operator, value]` form of `sdk.documents.query`.

```ts
const subscription = sdk.events.subscribe([
  {
    type: 'documents',
    dataContractId: dashpayContractId,
    documentTypeName: 'contactRequest',
    actions: [{ action: 'create', newDocumentWhere: [['toUserId', '==', myIdentityId]] }],
  },
  { type: 'addresses', addresses: [myPlatformAddress], role: 'recipient' },
], { fromBlockHeight: savedHeight }); // a bigint, or undefined for a live start

try {
  for await (const event of subscription) {
    switch (event.type) {
      case 'stateTransition':
        handle(event.blockHeight, event.stateTransitionHash, event.stateTransition);
        break;
      case 'checkpoint':
        save(subscription.resumeHeight);
        break;
      case 'interrupted':
        startPolling();
        break;
      case 'resumed':
        stopPolling();
        break;
    }
  }
} finally {
  if (subscription.resumeHeight !== undefined) save(subscription.resumeHeight);
}
```

The options are `fromBlockHeight`, `sources`, `idleTimeoutMs`, `maxBackoffMs` and
`interruptedAfterFailures`. An error that ends the subscription is thrown by the loop. The WASM
SDK underneath (`WasmSdk.subscribeToEvents`) takes the same filters and options and returns a
`StateTransitionSubscription` with `next()`, `close()`, `closed` and `resumeHeight`.

### Swift

Identifiers are base58 and addresses bech32m (`dash1…`, `tdash1…`). Clauses are JSON text in
the form the document queries take.

```swift
let filters: [PlatformEventFilter] = [
    .documents(DocumentEventFilter(
        dataContractId: dashpayContractId,
        documentTypeName: "contactRequest",
        actions: [DocumentEventActionMatch(
            action: .create,
            newDocumentWhereJSON: #"[{"field":"toUserId","operator":"==","value":"\#(myIdentityId)"}]"#
        )]
    )),
    .addresses(AddressEventFilter(addresses: [myPlatformAddress], role: .recipient)),
]

let subscription = try await sdk.subscribeToEvents(filters: filters, fromBlockHeight: savedHeight)
do {
    for try await event in subscription {
        switch event {
        case .stateTransition(let transition): handle(transition)
        case .checkpoint: save(try subscription.resumeHeight)
        case .interrupted: startPolling()
        case .resumed: stopPolling()
        }
    }
} catch {
    save(try subscription.resumeHeight) // the error is terminal: open a new subscription
}
```

Each read is one blocking call into Rust, run on the subscription's own serial queue, never on
Swift concurrency's cooperative pool. Nothing is buffered: a slow loop slows the read.
`transition.parsedStateTransition()` decodes the transition. `PlatformEventSubscriptionConfig`
holds the optional settings.

### Kotlin

```kotlin
val subscription = sdk.subscribeToEvents(
    filters = listOf(
        SubscriptionFilter.Documents(
            dataContractId = dashpayContractId,
            documentTypeName = "contactRequest",
            actions = listOf(DocumentActionMatch(
                action = DocumentAction.CREATE,
                newDocumentWhereJson = """[{"field":"toUserId","operator":"==","value":"$myIdentityId"}]""",
            )),
        ),
        SubscriptionFilter.Addresses(listOf(myPlatformAddress), AddressRole.RECIPIENT),
    ),
    fromBlockHeight = savedHeight,
)

try {
    subscription.events.collect { event ->
        when (event) {
            is SubscriptionEvent.StateTransition -> handle(event)
            is SubscriptionEvent.Checkpoint -> save(subscription.resumeHeight.value)
            SubscriptionEvent.Interrupted -> startPolling()
            SubscriptionEvent.Resumed -> stopPolling()
        }
    }
} finally {
    subscription.resumeHeight.value?.let(::save)
}
```

Collecting opens the subscription, so collect `events` once. Every read blocks a thread of the
subscription's own, never one of the shared dispatchers, since a read can wait for hours. An
SDK error ends the flow with a `DashSdkError`. `event.parse()` decodes the transition, and
`SubscriptionConfig` holds the optional settings.

### React Native

The filters are the web SDKs' (`type: 'documents' | 'addresses'`), but where clauses are JSON
text, as `queryDocuments` takes them, and 64-bit numbers are decimal strings.

```ts
import { subscribeToEvents } from '@dashevo/react-native-sdk';

const subscription = await subscribeToEvents(
  manager,
  [
    {
      type: 'documents',
      dataContractId: dashpayContractId,
      documentTypeName: 'contactRequest',
      actions: [{
        action: 'create',
        newDocumentWhere: JSON.stringify([{ field: 'toUserId', operator: '==', value: myIdentityId }]),
      }],
    },
    { type: 'addresses', addresses: [myPlatformAddress], role: 'recipient' },
  ],
  { fromBlockHeight: savedHeight }, // a decimal string, or left out for a live start
  (event) => {
    if (event.type === 'stateTransition') handle(event);
    if (event.type === 'checkpoint') save(subscription.resumeHeight);
    if (event.type === 'interrupted') startPolling();
    if (event.type === 'resumed') stopPolling();
  },
);

subscription.ended.then((end) => save(end.resumeHeight)); // 'removed', 'managerClosed' or 'failed'
// later: subscription.remove();
```

The listener gets one event at a time: native reads the next one only after the listener has
returned. `ended` never rejects; an SDK error is its `failed` outcome. A JavaScript reload
cancels the subscription natively.

### C

The filters are a JSON array in which each filter is an object with one key, `documents` or
`addresses`.

```c
const char *filters =
    "[{\"documents\": {\"dataContractId\": \"<dashpay id>\", \"documentTypeName\": \"contactRequest\","
    "  \"actions\": [{\"action\": \"create\","
    "    \"newDocumentWhere\": [{\"field\": \"toUserId\", \"operator\": \"==\", \"value\": \"<my id>\"}]}]}},"
    " {\"addresses\": {\"addresses\": [\"tdash1...\"], \"role\": \"recipient\"}}]";

DashSDKResult opened = dash_sdk_subscription_open(sdk, filters, has_saved, saved_height, NULL);
if (opened.error) { /* refused: handle and free the error */ }
DashSDKSubscriptionHandle *subscription = opened.data;

for (;;) {
    DashSDKResult read = dash_sdk_subscription_next(subscription); /* blocks */
    if (read.error) { /* terminal: save the resume height, open a new one */ break; }
    DashSDKSubscriptionEvent *event = read.data;
    bool cancelled = event->kind == SubscriptionEventKindCancelled;
    /* SubscriptionEventKindStateTransition, ...Checkpoint, ...Interrupted, ...Resumed */
    dash_sdk_subscription_event_free(event);
    if (cancelled) break;
}

uint64_t resume;
dash_sdk_subscription_resume_height(subscription, &resume);
dash_sdk_subscription_destroy(subscription);
```

`dash_sdk_subscription_cancel` may be called from any thread, and makes a blocked
`dash_sdk_subscription_next` return `SubscriptionEventKindCancelled` promptly. Destroy the
handle only after that read has returned. Two reads at once on one handle are refused with
`InvalidState`. `DashSDKSubscriptionConfig` changes a setting only where its `has_*` flag is
set; a null config keeps every default.

## Where the SDKs differ

- **The transition's bytes.** In Rust and the web SDKs, `stateTransitionBytes` are the bytes
  the block holds, the ones `stateTransitionHash` is the hash of. Swift, Kotlin, React Native
  and C hand over the transition serialized again after decoding, which their parsers read,
  because a block can hold a transition apart from its signatures. Hashing those bytes need
  not give `stateTransitionHash`. Use the hash the SDK gives, not one computed from these
  bytes.
- **A network below protocol version 16.** Rust gives `Error::ProtocolVersionNotActive`, and
  the web SDKs an error of that kind. Swift, Kotlin, React Native and C have no code of their
  own for it yet: it arrives as a protocol error (code 5), or as a network error when the
  network's version could not be read.
- **64-bit values.** `u64` in Rust and C, `bigint` in JavaScript, `UInt64` in Swift, `ULong`
  in Kotlin and decimal strings in React Native.
- **Who owns the read thread.** Rust and JavaScript read on the caller's task. Swift and
  Kotlin give each subscription a thread of its own for the blocking reads. C blocks the
  thread that calls `dash_sdk_subscription_next`.

## In the example apps

Each example app has a screen that opens a subscription from a form and lists what arrives:

- SwiftExampleApp: `LiveEventsView.swift` and `LiveEventsViewModel.swift`;
- KotlinExampleApp: `ui/diagnostics/LiveEventsScreen.kt`;
- the React Native example: `src/screens/platform/LiveEventsScreen.tsx`.

The address field of these screens takes the wallet's addresses as one filter, so a wallet with
more than 256 Platform addresses is refused there. The [wallet watch](wallet-watch.md) splits
them across filters.
