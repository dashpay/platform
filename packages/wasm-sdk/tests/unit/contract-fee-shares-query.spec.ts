/**
 * `getContractFeeShareHolding`, `getContractFeeShareHolders`, `getContractFeeShareOffers` and
 * `getContractFeeShareOffer`: which queries each takes, and which it refuses before sending
 * anything. Nodes serve them from protocol version 16, so the SDK asks the network for its
 * version before it sends one: a query that was taken shows as that question. The requests and
 * the answers are checked in Rust, by the mock tests of `dash-sdk` and by
 * `packages/rs-drive-abci/tests/contract_fee_shares_proof.rs`.
 */
import { expect } from './helpers/chai.ts';
import init, * as sdk from '../../dist/sdk.compressed.js';

const DAPI_URL = 'https://dapi.test:1443';
const RPC_PATH = '/org.dash.platform.dapi.v0.Platform';
const CONTRACT_ID = new Uint8Array(32).fill(7);
const IDENTITY_ID = new Uint8Array(32).fill(9);
const INVALID_ARGUMENT = 3;

interface Refusal {
  error: sdk.WasmSdkError;
  /** The gRPC methods the SDK called, in order. */
  methods: string[];
}

/** Runs `call` on an SDK whose node refuses every request it is sent. */
async function refusedBy(call: (client: sdk.WasmSdk) => Promise<unknown>): Promise<Refusal> {
  const originalFetch = globalThis.fetch;
  const methods: string[] = [];
  globalThis.fetch = async (input, options) => {
    const request = input instanceof Request ? input : new Request(input, options);
    methods.push(request.url.replace(`${DAPI_URL}${RPC_PATH}/`, ''));
    const response = new Response(new Uint8Array(), {
      headers: {
        'content-type': 'application/grpc-web+proto',
        'grpc-status': String(INVALID_ARGUMENT),
        'grpc-message': 'refused by the node',
      },
    });
    Object.defineProperty(response, 'url', { value: request.url });
    return response;
  };
  let client: sdk.WasmSdk | undefined;
  try {
    client = await sdk.WasmSdkBuilder.withAddresses([DAPI_URL], 'local')
      .withVersion(16)
      .withSettings(1000, 1000, 0, true)
      .build();
    const error = await call(client).then(
      () => { throw new Error('the call must be refused'); },
      (refusal: unknown) => refusal,
    );
    expect(error).to.be.instanceOf(sdk.WasmSdkError);
    return { error: error as sdk.WasmSdkError, methods };
  } finally {
    globalThis.fetch = originalFetch;
    client?.free();
  }
}

/** The query was taken: the SDK went on to ask the network for its protocol version. */
function expectTaken({ error, methods }: Refusal): void {
  expect(error.name).to.not.equal('InvalidArgument');
  expect(methods).to.not.have.lengthOf(0);
  expect([...new Set(methods)]).to.deep.equal(['getEpochsInfo']);
}

/** The query was refused as the caller's mistake, and nothing reached the network. */
function expectRefused({ error, methods }: Refusal): void {
  expect(error.name).to.equal('InvalidArgument');
  expect(methods).to.deep.equal([]);
}

describe('contract fee share queries', () => {
  before(async () => {
    await init();
  });

  const forms: Array<[string, (id: Uint8Array) => sdk.IdentifierLike]> = [
    ['Identifier instances', (id) => new sdk.Identifier(id)],
    ['base58 strings', (id) => new sdk.Identifier(id).toBase58()],
    ['Uint8Arrays', (id) => id],
  ];

  for (const method of ['getContractFeeShareHolding', 'getContractFeeShareHoldingWithProofInfo'] as const) {
    describe(`${method}()`, () => {
      for (const [form, as] of forms) {
        it(`should take a query naming its ids by ${form}`, async () => {
          expectTaken(await refusedBy((client) => client[method]({
            contractId: as(CONTRACT_ID),
            identityId: as(IDENTITY_ID),
          })));
        });
      }

      it('should refuse a query without an identity, with a malformed id or without anything', async () => {
        const queries: unknown[] = [
          { contractId: CONTRACT_ID },
          { contractId: CONTRACT_ID.slice(1), identityId: IDENTITY_ID },
          undefined,
        ];
        for (const query of queries) {
          expectRefused(await refusedBy((client) => client[method](query as never)));
        }
      });
    });
  }

  for (const method of ['getContractFeeShareHolders', 'getContractFeeShareHoldersWithProofInfo'] as const) {
    describe(`${method}()`, () => {
      for (const [form, as] of forms) {
        it(`should take a query naming its ids by ${form}`, async () => {
          expectTaken(await refusedBy((client) => client[method]({
            contractId: as(CONTRACT_ID),
            startAfter: as(IDENTITY_ID),
            limit: 10,
          })));
        });
      }

      it('should take a query for the first page without a limit', async () => {
        expectTaken(await refusedBy((client) => client[method]({ contractId: CONTRACT_ID })));
      });

      it('should refuse a query without a contract, with a malformed cursor or a limit no page can have', async () => {
        const queries: unknown[] = [
          { limit: 10 },
          { contractId: CONTRACT_ID, startAfter: IDENTITY_ID.slice(1) },
          { contractId: CONTRACT_ID, limit: 65537 },
        ];
        for (const query of queries) {
          expectRefused(await refusedBy((client) => client[method](query as never)));
        }
      });
    });
  }

  for (const method of ['getContractFeeShareOffers', 'getContractFeeShareOffersWithProofInfo'] as const) {
    describe(`${method}()`, () => {
      for (const [form, as] of forms) {
        it(`should take a query naming its ids by ${form}`, async () => {
          expectTaken(await refusedBy((client) => client[method]({
            contractId: as(CONTRACT_ID),
            startAfter: as(IDENTITY_ID),
            limit: 10,
          })));
        });
      }

      it('should take a query for the first page without a limit', async () => {
        expectTaken(await refusedBy((client) => client[method]({ contractId: CONTRACT_ID })));
      });

      it('should refuse a query without a contract, with a malformed cursor or a limit no page can have', async () => {
        const queries: unknown[] = [
          { limit: 10 },
          { contractId: CONTRACT_ID, startAfter: IDENTITY_ID.slice(1) },
          { contractId: CONTRACT_ID, limit: 65537 },
        ];
        for (const query of queries) {
          expectRefused(await refusedBy((client) => client[method](query as never)));
        }
      });
    });
  }

  for (const method of ['getContractFeeShareOffer', 'getContractFeeShareOfferWithProofInfo'] as const) {
    describe(`${method}()`, () => {
      for (const [form, as] of forms) {
        it(`should take a query naming its ids by ${form}`, async () => {
          expectTaken(await refusedBy((client) => client[method]({
            contractId: as(CONTRACT_ID),
            sellerId: as(IDENTITY_ID),
          })));
        });
      }

      it('should take a query for the seller with the first id there is', async () => {
        expectTaken(await refusedBy((client) => client[method]({
          contractId: CONTRACT_ID,
          sellerId: new Uint8Array(32),
        })));
      });

      it('should refuse a query without a seller, with a malformed id or without anything', async () => {
        const queries: unknown[] = [
          { contractId: CONTRACT_ID },
          { contractId: CONTRACT_ID, sellerId: IDENTITY_ID.slice(1) },
          undefined,
        ];
        for (const query of queries) {
          expectRefused(await refusedBy((client) => client[method](query as never)));
        }
      });
    });
  }
});
