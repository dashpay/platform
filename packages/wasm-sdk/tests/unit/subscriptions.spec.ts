import { expect } from './helpers/chai.ts';
import init, * as sdk from '../../dist/sdk.compressed.js';

const CONTRACT_ID = 'GWRSAVFMjXx8HpQFaNJMqBV7MBgMK4br5UESsB4S31Ec';
const OWNER_ID = new Uint8Array(32).fill(7);
// A P2PKH Platform address: its type byte, then a 20-byte hash.
const ADDRESS = Uint8Array.from([0, ...new Uint8Array(20).fill(1)]);

// Compiled, not run: the declarations tell the events apart by `type`.
export function describeEvent(event: sdk.SubscriptionEvent): string {
  switch (event.type) {
    case 'stateTransition':
      return `${event.blockHeight}:${event.stateTransition.actionType}:${event.stateTransitionBytes.length}`
        + `:${event.stateTransitionHash.length}:${event.matchedFilters.join()}`
        + `:${event.matchedBatchPositions.join()}:${event.blockTimeMs}:${event.protocolVersion}`;
    case 'checkpoint':
      return `checkpoint ${event.blockHeight + 1n}`;
    case 'interrupted':
    case 'resumed':
      return event.type;
    default:
      return event satisfies never;
  }
}

describe('WasmSdk.subscribeToEvents()', () => {
  let client: sdk.WasmSdk;
  let requested: string[];
  let originalFetch: typeof globalThis.fetch;

  before(async () => {
    await init();
  });

  beforeEach(() => {
    originalFetch = globalThis.fetch;
    requested = [];
    globalThis.fetch = async (input) => {
      requested.push(input instanceof Request ? input.url : String(input));
      throw new Error('offline');
    };
    // Offline, the SDK cannot prove the network runs protocol version 16: its probe fails, so
    // every request that gets through the filters and options is refused before it is sent.
    client = sdk.WasmSdkBuilder
      .withAddresses(['https://node-1.test:1443'], 'local')
      .withVersion(16)
      .withProofs(false)
      .build();
  });

  afterEach(() => {
    globalThis.fetch = originalFetch;
    client.free();
  });

  async function refusal(
    filters: unknown,
    options?: unknown,
  ): Promise<sdk.WasmSdkError> {
    let caught: unknown;
    try {
      await client.subscribeToEvents(
        filters as sdk.StateTransitionFilter[],
        options as sdk.SubscribeToEventsOptions,
      );
    } catch (error) {
      caught = error;
    }
    expect(caught).to.be.instanceOf(sdk.WasmSdkError);
    expect(requested.filter((url) => url.endsWith('/subscribeToEvents'))).to.deep.equal([]);
    return caught as sdk.WasmSdkError;
  }

  /** Refused before anything at all was sent: while the filters and options were read. */
  async function refusalBeforeSending(
    filters: unknown,
    options?: unknown,
  ): Promise<sdk.WasmSdkError> {
    const error = await refusal(filters, options);
    expect(requested).to.deep.equal([]);
    return error;
  }

  it('should expose next, close, closed and resumeHeight on the subscription class', () => {
    const { prototype } = sdk.StateTransitionSubscription;
    expect(prototype.next).to.be.a('function');
    expect(prototype.close).to.be.a('function');
    expect(prototype.free).to.be.a('function');
    expect(Object.getOwnPropertyDescriptor(prototype, 'resumeHeight')?.get).to.be.a('function');
    expect(Object.getOwnPropertyDescriptor(prototype, 'closed')?.get).to.be.a('function');
  });

  it('should read every filter kind, action and role, and send nothing until protocol version 16 is proven', async () => {
    const filters: sdk.StateTransitionFilter[] = [
      { type: 'documents', dataContractId: CONTRACT_ID },
      {
        type: 'documents',
        dataContractId: new sdk.Identifier(CONTRACT_ID),
        documentTypeName: 'domain',
        batchOwnerId: OWNER_ID,
        actions: [
          { action: 'create', newDocumentWhere: [['normalizedParentDomainName', '==', 'dash']] },
          { action: 'replace', newDocumentWhere: [['records.identity', '==', CONTRACT_ID]] },
          { action: 'delete', originalDocumentWhere: [['$id', 'in', [CONTRACT_ID]]] },
          { action: 'transfer', ownerIds: [OWNER_ID, CONTRACT_ID] },
          { action: 'updatePrice', price: ['<=', 100000n] },
          { action: 'purchase' },
        ],
      },
      { type: 'addresses', addresses: [ADDRESS] },
      { type: 'addresses', addresses: [ADDRESS], role: 'any' },
      { type: 'addresses', addresses: [ADDRESS], role: 'sender' },
      { type: 'addresses', addresses: [ADDRESS], role: 'recipient' },
    ];
    const error = await refusal(filters, {
      fromBlockHeight: 2n ** 53n + 1n,
      sources: 2,
      idleTimeoutMs: 30_000,
      maxBackoffMs: 5_000n,
      interruptedAfterFailures: 2,
    });
    expect(error.kind).to.equal(sdk.WasmSdkErrorKind.ProtocolVersionNotActive);
  });

  it('should take every option as optional', async () => {
    const filters: sdk.StateTransitionFilter[] = [{ type: 'documents', dataContractId: CONTRACT_ID }];
    for (const options of [undefined, null, {}, { fromBlockHeight: 42 }]) {
      const error = await refusal(filters, options);
      expect(error.kind).to.equal(sdk.WasmSdkErrorKind.ProtocolVersionNotActive);
    }
  });

  it('should refuse malformed filters before sending', async () => {
    const documents = (fields: object) => [{ type: 'documents', dataContractId: CONTRACT_ID, ...fields }];
    const cases: Array<[unknown, string]> = [
      ['not a list', "'filters' must be an array"],
      [[{}], "'type' is required"],
      [[{ type: 'events' }], 'unknown filter type "events"'],
      [[{ type: 'documents', dataContractId: CONTRACT_ID, addresses: [ADDRESS] }], 'unknown documents key "addresses"'],
      [[{ type: 'documents' }], 'dataContractId'],
      [documents({ documentType: 'domain' }), 'unknown documents key "documentType"'],
      [documents({ actions: [{ action: 'erase' }] }), 'unknown action "erase"'],
      [documents({ actions: [{ action: 'create', where: [] }] }), 'unknown action match key "where"'],
      [documents({ actions: [{ action: 'create', newDocumentWhere: [['label', '~', 1]] }] }), 'Unknown operator'],
      [documents({ actions: [{ action: 'updatePrice', price: 5 }] }), 'price must be an array'],
      [[{ type: 'addresses', addresses: ['not an address'] }], 'filters[0]'],
      [[{ type: 'addresses', addresses: [ADDRESS], role: 'both' }], 'unknown role "both"'],
    ];
    for (const [filters, expected] of cases) {
      const error = await refusalBeforeSending(filters);
      expect(error.kind, expected).to.equal(sdk.WasmSdkErrorKind.InvalidArgument);
      expect(error.message).to.include(expected);
    }
  });

  it('should refuse malformed options before sending', async () => {
    const filters = [{ type: 'documents', dataContractId: CONTRACT_ID }];
    const cases: Array<[unknown, string]> = [
      // Past Number.MAX_SAFE_INTEGER a number is no longer exact.
      [{ fromBlockHeight: 2 ** 53 + 2 }, 'MAX_SAFE_INTEGER'],
      [{ fromBlockHeight: -1 }, 'non-negative'],
      [{ idleTimeout: 1000 }, 'unknown option "idleTimeout"'],
      [[], 'options must be an object'],
    ];
    for (const [options, expected] of cases) {
      const error = await refusalBeforeSending(filters, options);
      expect(error.kind, expected).to.equal(sdk.WasmSdkErrorKind.InvalidArgument);
      expect(error.message).to.include(expected);
    }
  });

  it('should refuse filters no node takes before sending', async () => {
    const documents = (fields: object) => ({ type: 'documents', dataContractId: CONTRACT_ID, ...fields });
    const label = [['label', '==', 'a']];
    const cases: Array<[unknown[], string]> = [
      [[], 'takes 1 to 16 filters, got 0'],
      [Array.from({ length: 17 }, () => documents({})), 'takes 1 to 16 filters, got 17'],
      [
        [documents({}), documents({ actions: [{ action: 'create', newDocumentWhere: label }] })],
        'invalid subscription filter 1: action clauses need a document type',
      ],
      [
        [documents({ documentTypeName: 'domain', actions: [{ action: 'delete', newDocumentWhere: label }] })],
        'new document clauses apply only to create and replace',
      ],
      [
        [documents({ documentTypeName: 'domain', actions: [{ action: 'create', ownerIds: [OWNER_ID] }] })],
        'owner ids apply only to transfer and purchase',
      ],
      [[{ type: 'addresses', addresses: [] }], 'takes 1 to 256 addresses, got 0'],
    ];
    for (const [filters, expected] of cases) {
      const error = await refusalBeforeSending(filters);
      expect(error.kind, expected).to.equal(sdk.WasmSdkErrorKind.InvalidArgument);
      expect(error.message).to.include(expected);
    }
  });

  it("should surface the SDK's own check of the number of sources", async () => {
    const filter = { type: 'documents', dataContractId: CONTRACT_ID };
    for (const sources of [0, 5]) {
      const error = await refusalBeforeSending([filter], { sources });
      expect(error.kind).to.equal(sdk.WasmSdkErrorKind.Config);
    }
  });
});
