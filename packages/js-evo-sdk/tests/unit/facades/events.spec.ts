import type { SinonSandbox, SinonStub } from 'sinon';
import init, * as wasmSDKPackage from '@dashevo/wasm-sdk';
import { EvoSDK } from '../../../dist/sdk.js';

type Event = wasmSDKPackage.SubscriptionEvent;

/**
 * Stands in for the WASM `StateTransitionSubscription`: gives the scripted events, then the
 * scripted error, if any, and otherwise waits, until `close()` settles the waiting read with
 * `undefined`, as the WASM one does.
 */
class FakeSubscription {
  readonly events: Event[];

  readonly error?: Error;

  resumeHeight = 1n;

  closeCalls = 0;

  freeCalls = 0;

  /**
   * The resume height once a read that was waiting at `close()` has settled: the WASM
   * subscription moves it as that read gives the subscription back, after `close()` returned.
   */
  resumeHeightAfterWaitingRead?: bigint;

  private waiting: Array<(event: undefined) => void> = [];

  constructor(events: Event[], error?: Error) {
    this.events = [...events];
    this.error = error;
  }

  next(): Promise<Event | undefined> {
    if (this.closeCalls > 0) {
      return Promise.resolve(undefined);
    }
    const event = this.events.shift();
    if (event) {
      if (event.type === 'checkpoint') {
        this.resumeHeight = event.blockHeight + 1n;
      }
      return Promise.resolve(event);
    }
    if (this.error) {
      return Promise.reject(this.error);
    }
    return new Promise((resolve) => { this.waiting.push(resolve); });
  }

  close(): void {
    this.closeCalls += 1;
    const waiting = this.waiting.splice(0);
    if (waiting.length === 0) {
      return;
    }
    Promise.resolve().then(() => {
      if (this.resumeHeightAfterWaitingRead !== undefined) {
        this.resumeHeight = this.resumeHeightAfterWaitingRead;
      }
      waiting.forEach((resolve) => resolve(undefined));
    });
  }

  free(): void {
    this.freeCalls += 1;
  }
}

describe('EventsFacade', () => {
  let wasmSdk: wasmSDKPackage.WasmSdk;
  let client: EvoSDK;

  const filters: wasmSDKPackage.StateTransitionFilter[] = [
    { type: 'documents', dataContractId: 'GWRSAVFMjXx8HpQFaNJMqBV7MBgMK4br5UESsB4S31Ec' },
  ];
  const events: Event[] = [
    { type: 'checkpoint', blockHeight: 2n ** 53n + 1n },
    { type: 'interrupted' },
    { type: 'resumed' },
    { type: 'checkpoint', blockHeight: 2n ** 53n + 2n },
  ];

  before(() => init());

  beforeEach(async () => {
    const builder = wasmSDKPackage.WasmSdkBuilder.testnet();
    wasmSdk = await builder.build();
    client = EvoSDK.fromWasm(wasmSdk);
  });

  function stubSubscription(sinon: SinonSandbox, fake: FakeSubscription): SinonStub {
    return sinon.stub(wasmSdk, 'subscribeToEvents')
      .resolves(fake as unknown as wasmSDKPackage.StateTransitionSubscription);
  }

  it('should forward the filters and options to subscribeToEvents', async function test() {
    const fake = new FakeSubscription([]);
    const subscribe = stubSubscription(this.sinon, fake);
    const options = { fromBlockHeight: 42n, sources: 2 };
    const subscription = client.events.subscribe(filters, options);
    const read = subscription.next();
    subscription.close();
    expect(await read).to.deep.equal({ done: true, value: undefined });
    expect(subscribe).to.be.calledOnceWithExactly(filters, options);
  });

  it('should yield the events in order', async function test() {
    const fake = new FakeSubscription(events);
    stubSubscription(this.sinon, fake);
    const subscription = client.events.subscribe(filters);
    const seen: Event[] = [];
    for await (const event of subscription) {
      seen.push(event);
      if (seen.length === events.length) {
        break;
      }
    }
    expect(seen).to.deep.equal(events);
    expect(subscription.resumeHeight).to.equal(2n ** 53n + 3n);
  });

  it('should close and free the subscription when the loop is left', async function test() {
    const fake = new FakeSubscription(events);
    stubSubscription(this.sinon, fake);
    const subscription = client.events.subscribe(filters);
    const seen: Event[] = [];
    for await (const event of subscription) {
      seen.push(event);
      if (event.type === 'checkpoint') {
        break;
      }
    }
    expect(seen).to.deep.equal(events.slice(0, 1));
    expect(fake.closeCalls).to.equal(1);
    expect(fake.freeCalls).to.equal(1);
    expect(subscription.closed).to.equal(true);
    // Read before the WASM object was freed.
    expect(subscription.resumeHeight).to.equal(2n ** 53n + 2n);
    expect(await subscription.next()).to.deep.equal({ done: true, value: undefined });
  });

  it('should end the iteration by throwing the error that ended the subscription', async function test() {
    const failure = new Error('the subscription ended');
    const fake = new FakeSubscription(events.slice(0, 1), failure);
    stubSubscription(this.sinon, fake);
    const subscription = client.events.subscribe(filters);
    const seen: Event[] = [];
    let thrown: unknown;
    try {
      for await (const event of subscription) {
        seen.push(event);
      }
    } catch (error) {
      thrown = error;
    }
    expect(thrown).to.equal(failure);
    expect(seen).to.deep.equal(events.slice(0, 1));
    expect(fake.closeCalls).to.equal(1);
    expect(fake.freeCalls).to.equal(1);
    expect(subscription.resumeHeight).to.equal(2n ** 53n + 2n);
  });

  it('should end the iteration without an error when closed during a pending read', async function test() {
    const fake = new FakeSubscription(events.slice(0, 1));
    stubSubscription(this.sinon, fake);
    const subscription = client.events.subscribe(filters);
    const seen: Event[] = [];
    const loop = (async () => {
      for await (const event of subscription) {
        seen.push(event);
        // The next read waits: nothing more is scripted.
        setTimeout(() => subscription.close(), 0);
      }
    })();
    await loop;
    expect(seen).to.deep.equal(events.slice(0, 1));
    expect(fake.closeCalls).to.equal(1);
    expect(fake.freeCalls).to.equal(1);
    expect(subscription.resumeHeight).to.equal(2n ** 53n + 2n);
  });

  it('should throw a refused subscription from the first read', async function test() {
    const refusal = new Error('ProtocolVersionNotActive');
    this.sinon.stub(wasmSdk, 'subscribeToEvents').rejects(refusal);
    const subscription = client.events.subscribe(filters);
    let thrown: unknown;
    try {
      for await (const event of subscription) {
        expect.fail(`no event comes from a refused subscription, got ${event.type}`);
      }
    } catch (error) {
      thrown = error;
    }
    expect(thrown).to.equal(refusal);
    expect(subscription.closed).to.equal(true);
    expect(subscription.resumeHeight).to.equal(undefined);
  });

  it('should close a subscription that opens after close() was called', async function test() {
    const fake = new FakeSubscription(events);
    stubSubscription(this.sinon, fake);
    const subscription = client.events.subscribe(filters);
    subscription.close();
    expect(await subscription.next()).to.deep.equal({ done: true, value: undefined });
    // Let the subscription finish opening.
    await new Promise((resolve) => { setTimeout(resolve, 0); });
    expect(fake.closeCalls).to.equal(1);
    expect(fake.freeCalls).to.equal(1);
    // The height it opened at is still the one to resume from.
    expect(subscription.resumeHeight).to.equal(1n);
  });

  it('should end a read at once when closed while the subscription opens', async function test() {
    let failOpening: (error: Error) => void = () => {};
    this.sinon.stub(wasmSdk, 'subscribeToEvents').returns(
      new Promise((_resolve, reject) => { failOpening = reject; }),
    );
    const subscription = client.events.subscribe(filters);
    const read = subscription.next();
    // Let the read reach the opening it waits on.
    await new Promise((resolve) => { setTimeout(resolve, 0); });
    subscription.close();
    expect(await read).to.deep.equal({ done: true, value: undefined });
    // An opening that fails after the close is nobody's error.
    failOpening(new Error('refused after the close'));
    await new Promise((resolve) => { setTimeout(resolve, 0); });
    expect(await subscription.next()).to.deep.equal({ done: true, value: undefined });
    expect(subscription.resumeHeight).to.equal(undefined);
  });

  it('should keep the resume height a waiting read leaves when closed', async function test() {
    const fake = new FakeSubscription([]);
    fake.resumeHeightAfterWaitingRead = 77n;
    stubSubscription(this.sinon, fake);
    const subscription = client.events.subscribe(filters);
    const read = subscription.next();
    // Let the read reach the WASM subscription and wait there.
    await new Promise((resolve) => { setTimeout(resolve, 0); });
    subscription.close();
    expect(await read).to.deep.equal({ done: true, value: undefined });
    expect(subscription.resumeHeight).to.equal(77n);
    expect(fake.closeCalls).to.equal(1);
    expect(fake.freeCalls).to.equal(1);
  });
});
