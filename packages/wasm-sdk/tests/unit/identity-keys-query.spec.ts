import { expect } from './helpers/chai.ts';
import init, * as sdk from '../../dist/sdk.compressed.js';

const DAPI_URL = 'https://dapi.test:1443';
const RPC_PATH = '/org.dash.platform.dapi.v0.Platform';
const IDENTITY_ID = new Uint8Array(32).fill(7);
const NOT_FOUND = 5;
const INVALID_ARGUMENT = 3;

/** Runs `call` on an SDK whose node refuses every request with the gRPC status `status`. */
async function refusedBy(
  status: number,
  call: (client: sdk.WasmSdk) => Promise<unknown>,
): Promise<{ error: sdk.WasmSdkError; requests: { method: string; body: number[] }[] }> {
  const originalFetch = globalThis.fetch;
  const requests: { method: string; body: number[] }[] = [];
  globalThis.fetch = async (input, options) => {
    const request = input instanceof Request ? input : new Request(input, options);
    const body = new Uint8Array(await request.arrayBuffer());
    // The five bytes before the message are its gRPC frame.
    requests.push({
      method: request.url.replace(`${DAPI_URL}${RPC_PATH}/`, ''),
      body: Array.from(body.subarray(5)),
    });
    const response = new Response(new Uint8Array(), {
      headers: {
        'content-type': 'application/grpc-web+proto',
        'grpc-status': String(status),
        'grpc-message': 'refused by the node',
      },
    });
    Object.defineProperty(response, 'url', { value: request.url });
    return response;
  };
  let client: sdk.WasmSdk | undefined;
  try {
    client = await sdk.WasmSdkBuilder.withAddresses([DAPI_URL], 'local')
      .withVersion(15)
      .withSettings(1000, 1000, 0, true)
      .build();
    const error = await call(client).then(
      () => { throw new Error('the call must be refused'); },
      (refusal: unknown) => refusal,
    );
    expect(error).to.be.instanceOf(sdk.WasmSdkError);
    return { error: error as sdk.WasmSdkError, requests };
  } finally {
    globalThis.fetch = originalFetch;
    client?.free();
  }
}

describe('Reading the keys of an identity', () => {
  before(async () => {
    await init();
  });

  // GetIdentityKeysRequestV0 { identity_id, request_type: AllKeys, prove: true }: no limit and
  // no offset, which a node refuses to prove.
  const allKeysRequest = [10, 40, 10, 32, ...IDENTITY_ID, 18, 2, 10, 0, 40, 1];

  for (const method of ['getIdentityKeys', 'getIdentityKeysWithProofInfo'] as const) {
    describe(`${method}()`, () => {
      it('should accept the documented search and read every key with a proof', async () => {
        const { error, requests } = await refusedBy(INVALID_ARGUMENT, (client) => client[method]({
          identityId: IDENTITY_ID,
          request: { type: 'search', purposeMap: { 0: { 0: 'current', 2: 'all' }, 3: { 1: 'all' } } },
          limit: 1,
          offset: 1,
        }));
        expect(error.message).to.include('refused by the node');
        expect(requests).to.deep.equal([{ method: 'getIdentityKeys', body: allKeysRequest }]);
      });

      it('should not send limit and offset, which are applied to the verified keys', async () => {
        const { requests } = await refusedBy(INVALID_ARGUMENT, (client) => client[method]({
          identityId: IDENTITY_ID,
          request: { type: 'all' },
          limit: 1,
          offset: 1,
        }));
        expect(requests).to.deep.equal([{ method: 'getIdentityKeys', body: allKeysRequest }]);
      });

      it('should refuse an unknown purpose or security level before sending', async () => {
        const queries: sdk.IdentityKeysQuery[] = [
          { identityId: IDENTITY_ID, request: { type: 'search', purposeMap: { 7: { 0: 'all' } } } },
          { identityId: IDENTITY_ID, request: { type: 'search', purposeMap: { 0: { 4: 'all' } } } },
        ];
        for (const query of queries) {
          const { error, requests } = await refusedBy(
            INVALID_ARGUMENT,
            (client) => client[method](query),
          );
          expect(error.name).to.equal('InvalidArgument');
          expect(requests).to.deep.equal([]);
        }
      });
    });
  }

  for (const method of ['getIdentitiesContractKeys', 'getIdentitiesContractKeysWithProofInfo'] as const) {
    describe(`${method}()`, () => {
      const CONTRACT_ID = new Uint8Array(32).fill(9);
      const documentTypeName = 'contactRequest';
      // GetIdentitiesContractKeysRequestV0 { identities_ids, contract_id, .., purposes: [1, 2],
      // prove: true }, with document_type_name (field 3) between when the query names one.
      const request = (documentType: number[]) => {
        const message = [
          10, 32, ...IDENTITY_ID, 18, 32, ...CONTRACT_ID, ...documentType, 34, 2, 1, 2, 40, 1,
        ];
        return [10, message.length, ...message];
      };

      it('should ask for the keys bound to the named document type', async () => {
        const { requests } = await refusedBy(INVALID_ARGUMENT, (client) => client[method]({
          identityIds: [IDENTITY_ID], contractId: CONTRACT_ID, documentTypeName, purposes: [1, 2],
        }));
        const documentType = [26, documentTypeName.length, ...Buffer.from(documentTypeName)];
        expect(requests).to.deep.equal([
          { method: 'getIdentitiesContractKeys', body: request(documentType) },
        ]);
      });

      it('should ask for the keys bound to the contract when no document type is named', async () => {
        for (const unnamed of [{}, { documentTypeName: undefined }]) {
          const { requests } = await refusedBy(INVALID_ARGUMENT, (client) => client[method]({
            identityIds: [IDENTITY_ID], contractId: CONTRACT_ID, purposes: [1, 2], ...unnamed,
          }));
          expect(requests).to.deep.equal([
            { method: 'getIdentitiesContractKeys', body: request([]) },
          ]);
        }
      });
    });
  }

  describe('getIdentityUnproved()', () => {
    it('should reject an unknown identity with the kind NotFound', async () => {
      const { error, requests } = await refusedBy(
        NOT_FOUND,
        (client) => client.getIdentityUnproved(IDENTITY_ID),
      );
      expect(requests.map(({ method }) => method)).to.deep.equal(['getIdentity']);
      expect(error.kind).to.equal(sdk.WasmSdkErrorKind.NotFound);
      expect(error.name).to.equal('NotFound');
      expect(error.message).to.equal('Identity not found');
    });

    it('should keep the text of any other refusal', async () => {
      const { error } = await refusedBy(
        INVALID_ARGUMENT,
        (client) => client.getIdentityUnproved(IDENTITY_ID),
      );
      expect(error.name).to.equal('Generic');
      expect(error.message).to.include('refused by the node');
    });
  });
});
