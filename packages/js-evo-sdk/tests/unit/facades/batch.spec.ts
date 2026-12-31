import { expect } from 'chai';
import init, * as wasm from '@dashevo/wasm-sdk';
import { EvoSDK, BatchBuilder } from '../../../dist/sdk.js';
import type {
  BatchIntent, BatchItem, BatchOptions, StateTransitionWaitResult,
} from '../../../dist/sdk.js';

function mint(nonce: bigint): wasm.TokenTransition {
  return new wasm.TokenTransition(new wasm.TokenMintTransition({
    base: new wasm.TokenBaseTransition({
      identityContractNonce: nonce,
      tokenContractPosition: 0,
      dataContractId: new Uint8Array(32),
      tokenId: new Uint8Array(32),
    }),
    amount: 1n,
    issuedToIdentityId: new Uint8Array(32),
  }));
}

function batch(...nonces: bigint[]): wasm.StateTransition {
  return wasm.BatchTransition.fromBatchedTransitions(
    nonces.map((nonce) => new wasm.BatchedTransition(mint(nonce))),
    new Uint8Array(32),
    0,
  ).toStateTransition();
}

describe('BatchFacade', () => {
  let binding: wasm.WasmSdk;
  let sdk: EvoSDK;
  let options: BatchOptions;
  let items: BatchItem[];

  before(() => init());

  beforeEach(() => {
    binding = wasm.WasmSdkBuilder.testnet().build();
    sdk = EvoSDK.fromWasm(binding);
    options = {
      ownerId: new Uint8Array(32),
      identityKey: new wasm.IdentityPublicKey({
        keyId: 1, purpose: 'authentication', keyType: 'ecdsa_hash160', securityLevel: 'critical', data: new Uint8Array(20),
      }),
      signer: new wasm.IdentitySigner(),
      balance: 1n,
    };
    items = [mint(0n), mint(0n)].map((transition) => ({ type: 'token', transition }));
  });

  (['broadcastAndWait', 'waitForResponse'] as const).forEach((method) => {
    it(`should preserve the verified batch receipt from ${method}`, async function test() {
      const transition = batch(1n, 2n);
      const result = {
        guarantee: 'AffectedState',
        executionProved: true,
        result: { items: [{ itemIndex: 0 }, { itemIndex: 1 }], batchEntries: [] },
        ownerBalance: 100n,
        metadata: { height: 42n },
        receipt: { blockHeight: 41n, code: 0, gasUsed: 500n },
      } as unknown as StateTransitionWaitResult;
      const wait = this.sinon.stub(binding, method).resolves(result);
      expect(await sdk.stateTransitions[method](transition)).to.equal(result);
      expect(wait).to.be.calledOnceWithExactly(transition, undefined);
    });

    it(`should propagate strict batch errors from ${method} without a snapshot fallback`, async function test() {
      const transition = batch(1n, 2n);
      const wait = this.sinon.stub(binding, method);
      const snapshot = this.sinon.spy(binding, 'waitForAffectedState');
      const combined = this.sinon.spy(binding, 'broadcastAndWaitForAffectedState');
      for (const error of [
        { kind: wasm.WasmSdkErrorKind.StateTransitionBroadcastError, code: 10431 },
        { kind: wasm.WasmSdkErrorKind.ExecutionNotProved, code: -1 },
      ]) {
        wait.rejects(error);
        expect(await sdk.stateTransitions[method](transition).catch((e) => e)).to.equal(error);
      }
      expect(wait.callCount).to.equal(2);
      expect(snapshot.callCount).to.equal(0);
      expect(combined.callCount).to.equal(0);
    });
  });

  it('should propagate a typed Rust count refusal while the protocol cap is one', async () => {
    const error = await sdk.batch.build(items, options).catch((e) => e);
    expect(error).to.be.instanceOf(wasm.BatchError);
    expect(error.kind).to.equal('Refused');
    expect(error.refusal.consensusError).to.be.instanceOf(wasm.ConsensusError);
    expect(error.refusal.provedIncludedPaid).to.equal(false);
    expect(error.refusal.receipt).to.equal(undefined);
  });

  it('should_fail_locally_below_the_floor_and_never_split_a_batch', async function test() {
    const failure = { kind: 'InsufficientBalance', required: 53n, found: 1n };
    const build = this.sinon.stub(binding, 'buildBatch').rejects(failure);
    const send = this.sinon.spy(binding, 'broadcastStateTransition');
    const builder = sdk.batch.builder(options);
    expect(builder).to.be.instanceOf(BatchBuilder);
    const error = await builder.add(items[0]).add(items[1]).build().catch((e) => e);
    expect(error).to.equal(failure);
    expect(build).to.be.calledOnceWithExactly({ ...options, items });
    expect(send.callCount).to.equal(0);
  });

  it('should take a fee share transition as an item of a batch, as a token transition is', async function test() {
    const share = new wasm.ShareTransition(new wasm.ShareTransferTransition({
      base: new wasm.ShareBaseTransition({ identityContractNonce: 0n, dataContractId: new Uint8Array(32) }),
      recipientId: new Uint8Array(32).fill(1),
      shares: 100000,
    }));
    const mixed: BatchItem[] = [items[0], { type: 'share', transition: share }];
    const intent = {} as BatchIntent;
    const build = this.sinon.stub(binding, 'buildBatch').resolves(intent);

    const built = await sdk.batch.builder(options).add(mixed[0]).add(mixed[1]).build();

    expect(built).to.equal(intent);
    expect(build).to.be.calledOnceWithExactly({ ...options, items: mixed });
    // The item is handed on as it was given: nonce 0 asks the builder to number it.
    const handed = build.firstCall.args[0].items[1];
    expect(handed.type).to.equal('share');
    expect(handed.transition).to.equal(share);
    expect(share.identityContractNonce).to.equal(0n);
  });

  it('should_return_the_outcome_in_two_parts', async function test() {
    const transition = batch(1n, 2n);
    const wait = this.sinon.stub(binding, 'waitForAffectedState');
    const combined = this.sinon.stub(binding, 'broadcastAndWaitForAffectedState');
    for (const receipt of [undefined, { blockHeight: 41n, code: 0, gasUsed: 500n }]) {
      const result = {
        guarantee: 'AffectedState',
        executionProved: receipt !== undefined,
        result: {
          items: ['tokenMint', 'tokenMint'].map((type, itemIndex) => ({
            itemIndex, kind: { type }, entries: [{ state: { type: 'absent' } }],
          })),
          batchEntries: [],
        },
        ownerBalance: 100n,
        metadata: { height: 42n },
        receipt,
      } as unknown as StateTransitionWaitResult;
      wait.resolves(result);
      combined.resolves(result);
      expect(await sdk.stateTransitions.waitForAffectedState(transition)).to.equal(result);
      expect(await sdk.stateTransitions.broadcastAndWaitForAffectedState(transition)).to.equal(result);
    }
  });

  it('should_deliver_a_kind_the_sdk_does_not_model_as_other', async function test() {
    const item = {
      kind: { type: 'other', tag: 201 },
      entries: [{
        key: { type: 'other', path: [new Uint8Array([3])], key: new Uint8Array([4]) },
        state: { type: 'present', value: { type: 'other', tag: 202, bytes: new Uint8Array([5]) } },
      }],
    };
    const result = { result: { items: [item] } } as unknown as StateTransitionWaitResult;
    this.sinon.stub(binding, 'waitForAffectedState').resolves(result);
    const outcome = await sdk.stateTransitions.waitForAffectedState(batch(1n, 2n));
    const payload = outcome.result as wasm.VerifiedBatchFinalState;
    expect(payload.items[0].kind.tag).to.equal(201);
    expect(payload.items[0].entries[0].key.type).to.equal('other');
    expect(payload.items[0].entries[0].state.value?.tag).to.equal(202);
  });
});
