/**
 * `contractTransferFeeShares`, `contractOfferFeeShares`, `contractWithdrawFeeShareOffer` and
 * `contractPurchaseFeeShares`: which options each takes, and which it refuses before anything
 * reaches the network. A write that was taken shows as the fetch of its contract, which the
 * verifier of its proof reads: the node of these tests refuses every request, so nothing is
 * ever signed or broadcast. What is signed, what the Rust SDK asks the network first and what
 * a write resolves to are checked in Rust: the mock tests of `dash-sdk` and the wasm32 tests of
 * `src/state_transitions/fee_shares/tests.rs`.
 */
import { expect } from './helpers/chai.ts';
import init, * as sdk from '../../dist/sdk.compressed.js';

const DAPI_URL = 'https://dapi.test:1443';
const RPC_PATH = '/org.dash.platform.dapi.v0.Platform';
const CONTRACT_ID = new Uint8Array(32).fill(7);
const SIGNER_ID = new Uint8Array(32).fill(9);
const OTHER_ID = new Uint8Array(32).fill(11);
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

/** The write was taken: the SDK went on to fetch the contract, and sent nothing else. */
function expectTaken({ error, methods }: Refusal): void {
  expect(error.name).to.not.equal('InvalidArgument');
  expect(methods).to.not.have.lengthOf(0);
  expect([...new Set(methods)]).to.deep.equal(['getDataContract']);
  // Nothing was signed, so nothing may have been sent.
  expect(error.isResultUnconfirmed).to.equal(false);
}

/** The write was refused as the caller's mistake, and nothing reached the network. */
function expectRefused({ error, methods }: Refusal, naming?: string): void {
  expect(error.name).to.equal('InvalidArgument');
  expect(methods).to.deep.equal([]);
  expect(error.isResultUnconfirmed).to.equal(false);
  if (naming !== undefined) {
    expect(error.message).to.include(naming);
  }
}

describe('contract fee share writes', () => {
  let identityKey: sdk.IdentityPublicKey;
  let signer: sdk.IdentitySigner;

  before(async () => {
    await init();
    identityKey = new sdk.IdentityPublicKey({
      keyId: 1,
      purpose: 'authentication',
      keyType: 'ecdsa_hash160',
      securityLevel: 'critical',
      data: new Uint8Array(20),
    });
    signer = new sdk.IdentitySigner();
  });

  const forms: Array<[string, (id: Uint8Array) => sdk.IdentifierLike]> = [
    ['Identifier instances', (id) => new sdk.Identifier(id)],
    ['base58 strings', (id) => new sdk.Identifier(id).toBase58()],
    ['Uint8Arrays', (id) => id],
  ];

  const without = <T extends object>(options: T, field: keyof T): T => {
    const rest = { ...options };
    delete rest[field];
    return rest;
  };

  describe('contractTransferFeeShares()', () => {
    const options = (as: (id: Uint8Array) => sdk.IdentifierLike): sdk.ContractTransferFeeSharesOptions => ({
      contractId: as(CONTRACT_ID),
      senderId: as(SIGNER_ID),
      recipientId: as(OTHER_ID),
      shares: 100000,
      identityKey,
      signer,
    });

    for (const [form, as] of forms) {
      it(`should take options naming their ids by ${form}`, async () => {
        expectTaken(await refusedBy((client) => client.contractTransferFeeShares(options(as))));
      });
    }

    it('should refuse options that miss a field, before anything is fetched', async () => {
      const fields = ['contractId', 'senderId', 'recipientId', 'shares', 'identityKey', 'signer'] as const;
      for (const field of fields) {
        expectRefused(
          await refusedBy((client) => client.contractTransferFeeShares(without(options((id) => id), field))),
          field,
        );
      }
    });

    it('should refuse a malformed id, shares that are not a whole number, and no options at all', async () => {
      const bad: unknown[] = [
        { ...options((id) => id), recipientId: OTHER_ID.slice(1) },
        { ...options((id) => id), shares: 1.5 },
        { ...options((id) => id), shares: -1 },
        { ...options((id) => id), shares: 2 ** 32 },
      ];
      for (const written of bad) {
        expectRefused(await refusedBy((client) => client.contractTransferFeeShares(written as never)));
      }
      expectRefused(await refusedBy((client) => client.contractTransferFeeShares(undefined as never)));
    });

    it('should leave the number of shares to dpp: an amount of none is taken here', async () => {
      // The Rust SDK holds the item to dpp's rules once the network was asked for its version;
      // this binding repeats none of them.
      expectTaken(await refusedBy(
        (client) => client.contractTransferFeeShares({ ...options((id) => id), shares: 0 }),
      ));
    });
  });

  describe('contractOfferFeeShares()', () => {
    const options = (as: (id: Uint8Array) => sdk.IdentifierLike): sdk.ContractOfferFeeSharesOptions => ({
      contractId: as(CONTRACT_ID),
      sellerId: as(SIGNER_ID),
      shares: 200000,
      // Above what a JavaScript number holds exactly.
      pricePerShare: 9007199254740993n,
      identityKey,
      signer,
    });

    for (const [form, as] of forms) {
      it(`should take options naming their ids by ${form}`, async () => {
        expectTaken(await refusedBy((client) => client.contractOfferFeeShares(options(as))));
      });
    }

    it('should refuse options that miss a field, before anything is fetched', async () => {
      for (const field of ['contractId', 'sellerId', 'shares', 'pricePerShare', 'identityKey', 'signer'] as const) {
        expectRefused(
          await refusedBy((client) => client.contractOfferFeeShares(without(options((id) => id), field))),
          field,
        );
      }
    });

    it('should refuse a price that is no amount of credits', async () => {
      for (const pricePerShare of [-1n, 2n ** 64n, 'a lot', 1.5]) {
        expectRefused(await refusedBy((client) => client.contractOfferFeeShares({
          ...options((id) => id), pricePerShare,
        } as never)), 'pricePerShare');
      }
    });
  });

  describe('contractWithdrawFeeShareOffer()', () => {
    const options = (as: (id: Uint8Array) => sdk.IdentifierLike): sdk.ContractWithdrawFeeShareOfferOptions => ({
      contractId: as(CONTRACT_ID),
      sellerId: as(SIGNER_ID),
      identityKey,
      signer,
    });

    for (const [form, as] of forms) {
      it(`should take options naming their ids by ${form}`, async () => {
        expectTaken(await refusedBy((client) => client.contractWithdrawFeeShareOffer(options(as))));
      });
    }

    it('should refuse options that miss a field, before anything is fetched', async () => {
      for (const field of ['contractId', 'sellerId', 'identityKey', 'signer'] as const) {
        expectRefused(
          await refusedBy((client) => client.contractWithdrawFeeShareOffer(without(options((id) => id), field))),
          field,
        );
      }
    });
  });

  describe('contractPurchaseFeeShares()', () => {
    const options = (as: (id: Uint8Array) => sdk.IdentifierLike): sdk.ContractPurchaseFeeSharesOptions => ({
      contractId: as(CONTRACT_ID),
      buyerId: as(SIGNER_ID),
      sellerId: as(OTHER_ID),
      shares: 50000,
      totalAgreedPrice: 60000000n,
      identityKey,
      signer,
    });

    for (const [form, as] of forms) {
      it(`should take options naming their ids by ${form}`, async () => {
        expectTaken(await refusedBy((client) => client.contractPurchaseFeeShares(options(as))));
      });
    }

    it('should refuse options that miss a field, before anything is fetched', async () => {
      for (const field of ['contractId', 'buyerId', 'sellerId', 'shares', 'identityKey', 'signer'] as const) {
        expectRefused(
          await refusedBy((client) => client.contractPurchaseFeeShares(without(options((id) => id), field))),
          field,
        );
      }
    });

    it('should refuse a purchase that names no total, and read no offer to make one up', async () => {
      const refusal = await refusedBy(
        (client) => client.contractPurchaseFeeShares(without(options((id) => id), 'totalAgreedPrice')),
      );

      // Nothing was asked of the network: not the contract, and not the seller's offer.
      expectRefused(refusal, 'totalAgreedPrice');
    });

    it('should refuse a total that is no amount of credits', async () => {
      for (const totalAgreedPrice of [-1n, 2n ** 64n, 'everything']) {
        expectRefused(await refusedBy((client) => client.contractPurchaseFeeShares({
          ...options((id) => id), totalAgreedPrice,
        } as never)), 'totalAgreedPrice');
      }
    });
  });
});
