import type { EvoSDK } from '../sdk.js';
import type {
  BatchIntent, BatchItem, BatchOptions,
} from '../wasm.js';
import { BatchBuilder } from './builder.js';

export class BatchFacade {
  constructor(private readonly sdk: EvoSDK) {}

  builder(options: BatchOptions): BatchBuilder {
    return new BatchBuilder(this.sdk, options);
  }

  /** The Rust SDK handles signing, the fee floor and nonce reservations atomically. */
  async build(items: readonly BatchItem[], options: BatchOptions): Promise<BatchIntent> {
    const input = { ...options, items: [...items] };
    const sdk = await this.sdk.getWasmSdkConnected();
    return sdk.buildBatch(input);
  }
}
