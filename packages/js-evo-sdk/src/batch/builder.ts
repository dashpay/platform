import type { EvoSDK } from '../sdk.js';
import type {
  BatchIntent, BatchItem, BatchOptions,
} from '../wasm.js';

/** Collect items in wire order and sign once. Keep the intent for retries and recovery. */
export class BatchBuilder {
  private readonly items: BatchItem[] = [];

  constructor(private readonly sdk: EvoSDK, private readonly options: BatchOptions) {}

  add(item: BatchItem): this {
    this.items.push(item);
    return this;
  }

  /** Reserves a new nonce range. Retry an existing submission via its intent. */
  build(): Promise<BatchIntent> {
    return this.sdk.batch.build(this.items, this.options);
  }
}
