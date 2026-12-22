import * as wasm from '../wasm.js';
import type { EvoSDK } from '../sdk.js';

/** The questions a node answers about contracts with code. */
export type SmartContractQuestion = keyof wasm.SmartContractAnswers;

/** The query that asks the question `Q`. */
export type SmartContractQueryOf<Q extends SmartContractQuestion> =
  Extract<wasm.SmartContractQuery, { $type: Q }>;

/** Contracts with code (protocol version 17 and later). */
export class SmartContractsFacade {
  private sdk: EvoSDK;
  constructor(sdk: EvoSDK) { this.sdk = sdk; }

  /**
   * Asks a node about contracts with code: their state, versions, modules, buckets, receipts
   * and scheduled calls, and the evonodes' polls about them. `$type` names the question and
   * decides the type of the answer, which is proved.
   */
  async query<Q extends SmartContractQuestion>(
    query: SmartContractQueryOf<Q>,
  ): Promise<wasm.SmartContractAnswers[Q]> {
    const w = await this.sdk.getWasmSdkConnected();
    return await w.getContractExecution(query) as wasm.SmartContractAnswers[Q];
  }

  async queryWithProof<Q extends SmartContractQuestion>(
    query: SmartContractQueryOf<Q>,
  ): Promise<wasm.ProofMetadataResponseTyped<wasm.SmartContractAnswers[Q]>> {
    const w = await this.sdk.getWasmSdkConnected();
    return await w.getContractExecutionWithProofInfo(query) as
      wasm.ProofMetadataResponseTyped<wasm.SmartContractAnswers[Q]>;
  }

  /**
   * Which versions of a contract run and wait, and whether its code may run at all.
   * `undefined` for a contract without code, and for one that does not exist.
   */
  async state(contractId: wasm.IdentifierLike): Promise<wasm.ContractExecutionState | undefined> {
    return this.query({ $type: 'state', contractId });
  }

  /**
   * Calls a method of a contract and waits for the proof of what it did. A call that fails in
   * the contract rejects, and is charged for. `cargo dash-contract build` generates a client
   * with a typed method for each method of a contract, which calls this with `convert` to turn
   * what the method returned into its declared type.
   */
  async call<T = unknown>(
    options: wasm.SmartContractCallOptions,
    convert?: (returned: any) => T,
  ): Promise<wasm.ContractCallReceipt<T>> {
    const w = await this.sdk.getWasmSdkConnected();
    const receipt = await w.smartContractCall(options);
    const { returned } = receipt;
    return {
      ...receipt,
      returned: convert && returned !== undefined ? convert(returned) : returned as T | undefined,
    };
  }

  /**
   * Does anything else with a contract: stores its code, deploys and manages its versions,
   * cancels its jobs, gives it something, or proposes that the network acts against it.
   */
  async act(options: wasm.SmartContractActOptions): Promise<wasm.SmartContractActionOutcome> {
    const w = await this.sdk.getWasmSdkConnected();
    return w.smartContractAct(options);
  }

  /**
   * Casts an evonode's vote in a poll about a contract: that its node is ready to run a
   * version, or that the network should act against the contract. The vote is free, and only
   * an evonode's is accepted.
   */
  async vote(options: wasm.ContractVoteOptions): Promise<wasm.Vote> {
    const w = await this.sdk.getWasmSdkConnected();
    return w.contractVote(options);
  }

  /**
   * The id the tokens of a contract's bucket are held under: what the token balance queries
   * take in place of an identity's id. The main bucket's are held under the contract's own id.
   */
  async tokenHolderId(contractId: wasm.IdentifierLike, bucket: string): Promise<string> {
    await wasm.ensureInitialized();
    return wasm.WasmSdk.contractTokenHolderId(contractId, bucket);
  }
}
