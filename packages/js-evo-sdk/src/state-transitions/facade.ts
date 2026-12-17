import type * as wasm from '../wasm.js';
import type { EvoSDK } from '../sdk.js';

export class StateTransitionsFacade {
  private sdk: EvoSDK;

  constructor(sdk: EvoSDK) {
    this.sdk = sdk;
  }

  async broadcastStateTransition(
    stateTransition: wasm.StateTransition,
    settings?: wasm.PutSettings,
  ): Promise<void> {
    const w = await this.sdk.getWasmSdkConnected();
    return w.broadcastStateTransition(stateTransition, settings);
  }

  /**
   * Verifies that this specific transition executed. For a merged batch,
   * a verified success receipt proves execution and the returned `BatchResult`
   * keeps the snapshot and receipt at their respective block heights.
   * A snapshot alone or a batch refusal without a verified receipt yields
   * `ExecutionNotProved`. Use `waitForAffectedState` when a snapshot is sufficient.
   */
  async waitForResponse(
    stateTransition: wasm.StateTransition,
    settings?: wasm.PutSettings,
  ): Promise<wasm.StateTransitionProofResultType | wasm.BatchResult> {
    const w = await this.sdk.getWasmSdkConnected();
    return w.waitForResponse(stateTransition, settings);
  }

  /**
   * Broadcasts and waits for execution evidence as in `waitForResponse`.
   * A merged batch returns a `BatchResult` with its verified receipt.
   * After `ExecutionNotProved`, wait again on the same transition or use
   * `waitForAffectedState` to read a snapshot without resubmitting.
   */
  async broadcastAndWait(
    stateTransition: wasm.StateTransition,
    settings?: wasm.PutSettings,
  ): Promise<wasm.StateTransitionProofResultType | wasm.BatchResult> {
    const w = await this.sdk.getWasmSdkConnected();
    return w.broadcastAndWait(stateTransition, settings);
  }

  /**
   * Like `waitForResponse`, but accepts proofs that only authenticate the
   * state the transition affects (balance top-ups, credit transfers and
   * withdrawals, address funds movements, shields, no-history token
   * operations, key limits updates, contract updates, contract moderation
   * and fee claims, and creates and deletes of indexOnly documents).
   * Execution-proved outcomes are accepted too. A snapshot authenticates
   * state at the proof's block; it does not prove this transition executed.
   * For a merged batch the BatchResult preserves the guarantee, proof height,
   * owner balance and optional verified receipt.
   */
  async waitForAffectedState(
    stateTransition: wasm.StateTransition,
    settings?: wasm.PutSettings,
  ): Promise<wasm.StateTransitionProofResultType | wasm.BatchResult> {
    const w = await this.sdk.getWasmSdkConnected();
    return w.waitForAffectedState(stateTransition, settings);
  }

  /**
   * Like `broadcastAndWait`, but accepts affected-state snapshot outcomes
   * (see `waitForAffectedState`).
   */
  async broadcastAndWaitForAffectedState(
    stateTransition: wasm.StateTransition,
    settings?: wasm.PutSettings,
  ): Promise<wasm.StateTransitionProofResultType | wasm.BatchResult> {
    const w = await this.sdk.getWasmSdkConnected();
    return w.broadcastAndWaitForAffectedState(stateTransition, settings);
  }

  /**
   * Looks up a transition's status by hash. This method does not authenticate
   * a returned proof; use a full-transition wait for verified results.
   */
  async waitForStateTransitionResult(stateTransitionHash: string): Promise<wasm.StateTransitionResult> {
    const w = await this.sdk.getWasmSdkConnected();
    return w.waitForStateTransitionResult(stateTransitionHash);
  }
}
