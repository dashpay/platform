import type * as wasm from '../wasm.js';
import type { EvoSDK } from '../sdk.js';

/**
 * Every wait returns a `StateTransitionWaitResult`. From protocol version 16 its
 * `stateBeforeBlock` says whether the node proved the transition's keys at the block
 * before the one that executed it, and `stateBeforeBlock.verified` holds that state when
 * it did. Pass `{ proveStateBeforeBlock: false }` in the settings to not ask for it.
 */
export class StateTransitionsFacade {
  private sdk: EvoSDK;

  constructor(sdk: EvoSDK) {
    this.sdk = sdk;
  }

  async broadcastRawStateTransition(
    raw: wasm.RawStateTransition,
    settings?: wasm.PutSettings,
  ): Promise<void> {
    const w = await this.sdk.getWasmSdkConnected();
    return w.broadcastRawStateTransition(raw, settings);
  }

  async waitForRawStateTransition(
    raw: wasm.RawStateTransition,
    guarantee?: wasm.ProofGuarantee,
    settings?: wasm.PutSettings,
  ): Promise<wasm.StateTransitionWaitResult> {
    const w = await this.sdk.getWasmSdkConnected();
    return w.waitForRawStateTransition(raw, guarantee, settings);
  }

  async broadcastRawStateTransitionAndWait(
    raw: wasm.RawStateTransition,
    guarantee?: wasm.ProofGuarantee,
    settings?: wasm.PutSettings,
  ): Promise<wasm.StateTransitionWaitResult> {
    const w = await this.sdk.getWasmSdkConnected();
    return w.broadcastRawStateTransitionAndWait(raw, guarantee, settings);
  }

  async verifiedTransitionReceipt(
    raw: wasm.RawStateTransition,
    settings?: wasm.RequestSettings,
  ): Promise<wasm.VerifiedTransactionReceipt | undefined> {
    const w = await this.sdk.getWasmSdkConnected();
    return w.verifiedTransitionReceipt(raw, settings);
  }

  async signIdentityTransition(
    transition: wasm.StateTransition,
    key: wasm.IdentityPublicKey,
    signer: wasm.IdentitySigner,
    verifiedMaxWitnessBytes?: bigint,
  ): Promise<wasm.IdentityTransitionIntent> {
    const w = await this.sdk.getWasmSdkConnected();
    return w.signIdentityTransition(transition, key, signer, verifiedMaxWitnessBytes);
  }

  async broadcastStateTransition(
    stateTransition: wasm.StateTransition,
    settings?: wasm.PutSettings,
  ): Promise<void> {
    const w = await this.sdk.getWasmSdkConnected();
    return w.broadcastStateTransition(stateTransition, settings);
  }

  /**
   * Requires execution evidence from the state proof or a verified success
   * receipt. Use `waitForAffectedState` to accept a snapshot alone.
   */
  async waitForResponse(
    stateTransition: wasm.StateTransition,
    settings?: wasm.PutSettings,
  ): Promise<wasm.StateTransitionWaitResult> {
    const w = await this.sdk.getWasmSdkConnected();
    return w.waitForResponse(stateTransition, settings);
  }

  /**
   * Broadcasts once and requires proof of execution. A transition whose proof
   * only authenticates the affected state (a merged batch, a balance transfer,
   * an identity create or a document delete from protocol version 16, among
   * others) needs a verified success receipt alongside its state proof. After
   * `ExecutionNotProved`, reconcile the original transition before resubmitting.
   */
  async broadcastAndWait(
    stateTransition: wasm.StateTransition,
    settings?: wasm.PutSettings,
  ): Promise<wasm.StateTransitionWaitResult> {
    const w = await this.sdk.getWasmSdkConnected();
    return w.broadcastAndWait(stateTransition, settings);
  }

  /**
   * Like `waitForResponse`, but accepts proofs that only authenticate the
   * state the transition affects (balance top-ups, credit transfers and
   * withdrawals, address funds movements, shields, no-history token
   * operations, key limits updates, contract updates, contract moderation
   * and fee claims, creates and deletes of indexOnly documents, and from
   * protocol version 16 identity creates and deletes of any document).
   * Execution-proved outcomes are accepted too. A snapshot authenticates
   * state at the proof's block; it does not prove this transition executed.
   * The StateTransitionWaitResult preserves the guarantee, proof height,
   * owner balance and optional verified receipt.
   */
  async waitForAffectedState(
    stateTransition: wasm.StateTransition,
    settings?: wasm.PutSettings,
  ): Promise<wasm.StateTransitionWaitResult> {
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
  ): Promise<wasm.StateTransitionWaitResult> {
    const w = await this.sdk.getWasmSdkConnected();
    return w.broadcastAndWaitForAffectedState(stateTransition, settings);
  }

  /**
   * Waits for a transition by its hash and reports its status, for a batch of several
   * items too. The status is the node's word: no proof is asked for, so use a
   * full-transition wait for verified results.
   */
  async waitForStateTransitionResult(stateTransitionHash: string): Promise<wasm.StateTransitionResult> {
    const w = await this.sdk.getWasmSdkConnected();
    return w.waitForStateTransitionResult(stateTransitionHash);
  }
}
