import type * as wasm from '../wasm.js';
import type { EvoSDK } from '../sdk.js';
import { EventSubscription } from './subscription.js';

export class EventsFacade {
  private sdk: EvoSDK;

  constructor(sdk: EvoSDK) {
    this.sdk = sdk;
  }

  /**
   * Subscribe to committed state transitions that match any of `filters` (1 to 16), block by
   * block, as an async iterable of `SubscriptionEvent`s. The subscription opens in the
   * background; a request that is refused (malformed filters, or a network not yet proven at
   * protocol version 16) is thrown by the first read.
   *
   * Only transitions that executed successfully are delivered. Save `resumeHeight` (on each
   * `checkpoint`, and once the subscription ends) and pass it as `fromBlockHeight` to resume
   * after a restart. On `interrupted`, read what you watch another way until `resumed`.
   * Resuming from an old height can end the subscription with an error, because nodes no
   * longer replay it or the key of the quorum that signed it is not available: read the
   * current state with a proof and subscribe from the height after that read's.
   * `matchedFilters` and `matchedBatchPositions` are the node's word, not proved.
   */
  subscribe(
    filters: wasm.StateTransitionFilter[],
    options?: wasm.SubscribeToEventsOptions,
  ): EventSubscription {
    return new EventSubscription(
      this.sdk.getWasmSdkConnected().then((w) => w.subscribeToEvents(filters, options)),
    );
  }
}
