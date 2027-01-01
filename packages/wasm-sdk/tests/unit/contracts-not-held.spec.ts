import { expect } from './helpers/chai.ts';
import init, * as sdk from '../../dist/sdk.compressed.js';

const NODES = ['https://node-a.test:1443', 'https://node-b.test:1443'];
const QUORUM_URL = 'https://quorums.test:22444';
const RPC_PATH = '/org.dash.platform.dapi.v0.Platform';

/** A gRPC-web answer: one message, or none, and the status. */
function grpcResponse(url: string, status: number, message?: number[]): Response {
  const trailer = new TextEncoder().encode(`grpc-status:${status}\r\ngrpc-message:refused\r\n`);
  const frames = [...(message ? [{ flag: 0, bytes: Uint8Array.from(message) }] : []),
    { flag: 0x80, bytes: trailer }];
  const body: number[] = [];
  for (const { flag, bytes } of frames) {
    const length = new Uint8Array(4);
    new DataView(length.buffer).setUint32(0, bytes.length);
    body.push(flag, ...length, ...bytes);
  }
  const response = new Response(Uint8Array.from(body), {
    headers: { 'content-type': 'application/grpc-web+proto' },
  });
  // Synthetic Fetch responses must carry the request URL, as real responses do.
  Object.defineProperty(response, 'url', { value: url });
  return response;
}

/** A protobuf varint. */
function varint(value: number): number[] {
  const low = value % 128;
  return value < 128 ? [low] : [low + 128, ...varint(Math.floor(value / 128))];
}

describe('Reads with a contract the client does not hold', () => {
  before(async () => {
    await init();
  });

  // https://github.com/dashpay/platform/issues/8335: each call took the node that answered, and
  // those asked after it, out of use, until every request failed with no node left.
  it('should fetch the contract of a contest and keep every node in use', async () => {
    const calls = 5;
    const sent: string[] = [];
    const originalFetch = globalThis.fetch;
    let client: sdk.WasmSdk | undefined;

    globalThis.fetch = async (input, options) => {
      const { url } = input instanceof Request ? input : new Request(input, options);
      if (url.startsWith(QUORUM_URL)) {
        const data = url.endsWith('/previous') ? { height: 1, quorums: [] } : [];
        const response = new Response(JSON.stringify({ success: true, data }), {
          headers: { 'content-type': 'application/json' },
        });
        Object.defineProperty(response, 'url', { value: url });
        return response;
      }
      const method = url.slice(url.indexOf(RPC_PATH) + RPC_PATH.length + 1);
      sent.push(method);
      if (method === 'getContestedResourceVoteState') {
        // A version 0 answer with an empty proof and a current block time: the contract it is
        // read with is looked up before the proof is. A stale answer would be its node's fault.
        const metadata = [32, ...varint(Date.now()), 40, 16];
        const answer = [18, 0, 26, metadata.length, ...metadata];
        return grpcResponse(url, 0, [10, answer.length, ...answer]);
      }
      // The contract is refused as an invalid request, which takes no node out of use either.
      return grpcResponse(url, 3);
    };

    try {
      const context = await sdk.WasmTrustedContext.prefetchLocalWithUrl(QUORUM_URL, false);
      client = await sdk.WasmSdkBuilder.withAddresses(NODES, 'local')
        .withVersion(16)
        .withTrustedContext(context)
        .withSettings(1000, 1000, 2, true)
        .build();

      for (let call = 0; call < calls; call += 1) {
        const error = await client.getContestedResourceVoteStateWithProofInfo({
          dataContractId: new Uint8Array(32).fill(9),
          documentTypeName: 'domain',
          indexName: 'parentNameAndLabel',
          indexValues: ['dash', 'quantum'],
          resultType: 'documentsAndVoteTally',
        }).catch((cause: unknown) => cause);
        if (!(error instanceof sdk.WasmSdkError)) {
          throw new Error(`Expected a typed error, got ${String(error)}`);
        }
        expect(error.message, `call ${call + 1}`).to.not.include('no available addresses');
        expect(error.isRetriable).to.equal(false);
        error.free();
      }
      // Each call asks one node for the vote state, then for the contract, and no other node.
      expect(sent).to.deep.equal(Array.from({ length: calls }, () => [
        'getContestedResourceVoteState', 'getDataContract',
      ]).flat());
    } finally {
      globalThis.fetch = originalFetch;
      client?.free();
    }
  });
});
