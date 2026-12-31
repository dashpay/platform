import type { SinonStub } from 'sinon';
import init, * as wasmSDKPackage from '@dashevo/wasm-sdk';
import { EvoSDK } from '../../../dist/sdk.js';

describe('StateTransitionsFacade', () => {
  let wasmSdk: wasmSDKPackage.WasmSdk;
  let client: EvoSDK;

  // Stub references for type-safe assertions
  let broadcastStateTransitionStub: SinonStub;
  let waitForResponseStub: SinonStub;
  let broadcastAndWaitStub: SinonStub;
  let waitForAffectedStateStub: SinonStub;
  let broadcastAndWaitForAffectedStateStub: SinonStub;
  let waitForStateTransitionResultStub: SinonStub;

  before(() => init());

  beforeEach(async function setup() {
    const builder = wasmSDKPackage.WasmSdkBuilder.testnet();
    wasmSdk = await builder.build();
    client = EvoSDK.fromWasm(wasmSdk);

    broadcastStateTransitionStub = this.sinon.stub(wasmSdk, 'broadcastStateTransition').resolves();
    waitForResponseStub = this.sinon.stub(wasmSdk, 'waitForResponse').resolves('ok');
    broadcastAndWaitStub = this.sinon.stub(wasmSdk, 'broadcastAndWait').resolves('ok');
    waitForAffectedStateStub = this.sinon.stub(wasmSdk, 'waitForAffectedState').resolves('snapshot');
    broadcastAndWaitForAffectedStateStub = this.sinon.stub(wasmSdk, 'broadcastAndWaitForAffectedState').resolves('snapshot');
    waitForStateTransitionResultStub = this.sinon.stub(wasmSdk, 'waitForStateTransitionResult').resolves('ok');
  });

  it('should expose both opaque arrays and the Rust transaction id', () => {
    const transaction = Uint8Array.of(97, 98, 99);
    const witness = Uint8Array.of(5, 6);
    const split = new wasmSDKPackage.RawStateTransition(transaction, witness);
    const legacy = new wasmSDKPackage.RawStateTransition(transaction);
    try {
      expect(split.transaction).to.deep.equal(transaction);
      expect(split.witness).to.deep.equal(witness);
      expect(legacy.witness).to.equal(undefined);
      expect(split.id()).to.deep.equal(legacy.id());
      const id = Array.from(split.id(), (byte) => byte.toString(16).padStart(2, '0')).join('');
      expect(id).to.equal('ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad');
    } finally {
      legacy.free();
      split.free();
    }
  });

  it('should forward the pair, wait policy and receipt settings to WASM', async function test() {
    const broadcast = this.sinon.stub(wasmSdk, 'broadcastRawStateTransition').resolves();
    const wait = this.sinon.stub(wasmSdk, 'waitForRawStateTransition').resolves();
    const combined = this.sinon.stub(wasmSdk, 'broadcastRawStateTransitionAndWait').resolves();
    const receipt = this.sinon.stub(wasmSdk, 'verifiedTransitionReceipt').resolves();
    const raw = new wasmSDKPackage.RawStateTransition(Uint8Array.of(1), Uint8Array.of(2));
    const settings = { retries: 2 };
    try {
      await client.stateTransitions.broadcastRawStateTransition(raw, settings);
      await client.stateTransitions.waitForRawStateTransition(raw);
      await client.stateTransitions.broadcastRawStateTransitionAndWait(raw, 'AffectedState', settings);
      await client.stateTransitions.verifiedTransitionReceipt(raw, settings);
      expect(broadcast).to.be.calledOnceWithExactly(raw, settings);
      expect(wait).to.be.calledOnceWithExactly(raw, undefined, undefined);
      expect(combined).to.be.calledOnceWithExactly(raw, 'AffectedState', settings);
      expect(receipt).to.be.calledOnceWithExactly(raw, settings);
    } finally {
      raw.free();
    }
  });

  it('should return the state before the block and forward proveStateBeforeBlock', async function test() {
    const wait = {
      stateBeforeBlock: { type: 'verified', verified: { ownerBalance: 7n } },
    } as unknown as wasmSDKPackage.StateTransitionWaitResult;
    const rawWait = this.sinon.stub(wasmSdk, 'waitForRawStateTransition').resolves(wait);
    waitForResponseStub.resolves(wait);
    broadcastAndWaitForAffectedStateStub.resolves(wait);
    const st = {} as wasmSDKPackage.StateTransition;
    const raw = {} as wasmSDKPackage.RawStateTransition;
    const settings: wasmSDKPackage.PutSettings = { proveStateBeforeBlock: false };
    const results = [
      await client.stateTransitions.waitForResponse(st, settings),
      await client.stateTransitions.broadcastAndWaitForAffectedState(st, settings),
      await client.stateTransitions.waitForRawStateTransition(raw, 'AffectedState', settings),
    ];
    results.forEach((result) => {
      expect(result).to.equal(wait);
      expect(result.stateBeforeBlock.type).to.equal('verified');
      expect(result.stateBeforeBlock.verified?.ownerBalance).to.equal(7n);
    });
    expect(waitForResponseStub).to.be.calledOnceWithExactly(st, settings);
    expect(broadcastAndWaitForAffectedStateStub).to.be.calledOnceWithExactly(st, settings);
    expect(rawWait).to.be.calledOnceWithExactly(raw, 'AffectedState', settings);
  });

  it('should return the WASM identity intent directly', async function test() {
    const intent = {} as wasmSDKPackage.IdentityTransitionIntent;
    const sign = this.sinon.stub(wasmSdk, 'signIdentityTransition').resolves(intent);
    const transition = {} as wasmSDKPackage.StateTransition;
    const key = {} as wasmSDKPackage.IdentityPublicKey;
    const signer = {} as wasmSDKPackage.IdentitySigner;
    const result = await client.stateTransitions.signIdentityTransition(transition, key, signer, 1024n);
    expect(sign).to.be.calledOnceWithExactly(transition, key, signer, 1024n);
    expect(result).to.equal(intent);
  });

  describe('broadcastStateTransition()', () => {
    it('should forward to broadcastStateTransition', async () => {
      const st = {} as wasmSDKPackage.StateTransition;
      await client.stateTransitions.broadcastStateTransition(st);
      expect(broadcastStateTransitionStub).to.be.calledOnceWithExactly(st, undefined);
    });

    it('should pass settings when provided', async () => {
      const st = {} as wasmSDKPackage.StateTransition;
      const settings = { retries: 3 } as wasmSDKPackage.PutSettings;
      await client.stateTransitions.broadcastStateTransition(st, settings);
      expect(broadcastStateTransitionStub).to.be.calledOnceWithExactly(st, settings);
    });
  });

  describe('waitForResponse()', () => {
    it('should forward to waitForResponse', async () => {
      const st = {} as wasmSDKPackage.StateTransition;
      await client.stateTransitions.waitForResponse(st);
      expect(waitForResponseStub).to.be.calledOnceWithExactly(st, undefined);
    });

    it('should pass settings when provided', async () => {
      const st = {} as wasmSDKPackage.StateTransition;
      const settings = { retries: 5 } as wasmSDKPackage.PutSettings;
      await client.stateTransitions.waitForResponse(st, settings);
      expect(waitForResponseStub).to.be.calledOnceWithExactly(st, settings);
    });
  });

  describe('broadcastAndWait()', () => {
    it('should forward to broadcastAndWait', async () => {
      const st = {} as wasmSDKPackage.StateTransition;
      await client.stateTransitions.broadcastAndWait(st);
      expect(broadcastAndWaitStub).to.be.calledOnceWithExactly(st, undefined);
    });

    it('should pass settings when provided', async () => {
      const st = {} as wasmSDKPackage.StateTransition;
      const settings = { retries: 2 } as wasmSDKPackage.PutSettings;
      await client.stateTransitions.broadcastAndWait(st, settings);
      expect(broadcastAndWaitStub).to.be.calledOnceWithExactly(st, settings);
    });

    it('should propagate a strict refusal without falling back to a snapshot wait', async () => {
      const st = {} as wasmSDKPackage.StateTransition;
      const refusal = {
        kind: wasmSDKPackage.WasmSdkErrorKind.ExecutionNotProved,
        code: -1,
        isRetriable: false,
        message: 'verified snapshot does not prove execution',
      };
      broadcastAndWaitStub.rejects(refusal);
      let caught: unknown;
      try {
        await client.stateTransitions.broadcastAndWait(st);
      } catch (error) {
        caught = error;
      }
      expect(caught).to.equal(refusal);
      expect(broadcastAndWaitStub).to.be.calledOnceWithExactly(st, undefined);
      expect(waitForAffectedStateStub).not.to.be.called();
      expect(broadcastAndWaitForAffectedStateStub).not.to.be.called();
    });
  });

  describe('waitForAffectedState()', () => {
    it('should forward an explicit snapshot wait and its settings', async () => {
      const st = {} as wasmSDKPackage.StateTransition;
      const settings = { retries: 2 } as wasmSDKPackage.PutSettings;
      const result = await client.stateTransitions.waitForAffectedState(st, settings);
      expect(result).to.equal('snapshot');
      expect(waitForAffectedStateStub).to.be.calledOnceWithExactly(st, settings);
      expect(broadcastStateTransitionStub).not.to.be.called();
    });
  });

  describe('broadcastAndWaitForAffectedState()', () => {
    it('should forward the explicit combined snapshot policy and its settings', async () => {
      const st = {} as wasmSDKPackage.StateTransition;
      const settings = { retries: 2 } as wasmSDKPackage.PutSettings;
      const result = await client.stateTransitions.broadcastAndWaitForAffectedState(st, settings);
      expect(result).to.equal('snapshot');
      expect(broadcastAndWaitForAffectedStateStub).to.be.calledOnceWithExactly(st, settings);
      expect(broadcastAndWaitStub).not.to.be.called();
    });
  });

  describe('waitForStateTransitionResult()', () => {
    it('should forward to waitForStateTransitionResult', async () => {
      await client.stateTransitions.waitForStateTransitionResult('h');
      expect(waitForStateTransitionResultStub).to.be.calledOnce();
    });
  });
});
