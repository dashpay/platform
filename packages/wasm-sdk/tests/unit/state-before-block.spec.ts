import { expect } from './helpers/chai.ts';
import init, * as sdk from '../../dist/sdk.compressed.js';
import vectors from '../fixtures/state-transition-waits/signed-responses.json' with { type: 'json' };

// The state before a transition's block, as a JS caller reads it from a wait. The recorded
// `pair` answers the note create with the note's keys at block 99 beside its own proof of
// block 100 and the create's receipt in block 100; the other recorded answers carry no state
// before the block, so they show the ordinary `notInResponse` result and the request flag the
// settings give. A pair that does not verify is covered by state-transition-waits.spec.ts.

const DAPI_URL = 'https://dapi.test:1443';
const QUORUM_URL = 'https://quorums.test:22444';
// The transport joins the address and the RPC path with a single slash.
const RPC_PATH = '/org.dash.platform.dapi.v0.Platform';

interface Recorded {
  transition_bytes: number[];
  response_bytes: number[];
}

function frame(flag: number, bytes: Uint8Array): Uint8Array {
  const result = new Uint8Array(5 + bytes.length);
  result[0] = flag;
  new DataView(result.buffer).setUint32(1, bytes.length);
  result.set(bytes, 5);
  return result;
}

function grpcResponse(bytes: Uint8Array): Response {
  const data = frame(0, bytes);
  const trailer = frame(0x80, new TextEncoder().encode('grpc-status:0\r\n'));
  const body = new Uint8Array(data.length + trailer.length);
  body.set(data);
  body.set(trailer, data.length);
  return new Response(body, { headers: { 'content-type': 'application/grpc-web+proto' } });
}

function hex(bytes: number[]): string {
  return bytes.map((byte) => byte.toString(16).padStart(2, '0')).join('');
}

// The version 1 wait: the transition hash (field 1), prove (field 2) and, when asked,
// prove_state_before_block (field 4).
function v1WaitRequest(hash: Uint8Array, proveStateBeforeBlock: boolean): number[] {
  const body = [10, 32, ...hash, 16, 1, ...(proveStateBeforeBlock ? [32, 1] : [])];
  return [18, body.length, ...body];
}

// A recorded answer in the version 1 form the wait asks for. Both versions carry the proof,
// the metadata and the state before the block under the same field numbers.
function v1Answer(bytes: number[]): Uint8Array {
  return Uint8Array.from(bytes[0] === 10 ? [18, ...bytes.slice(1)] : bytes);
}

async function withRecordedWait(
  recorded: Recorded,
  run: (client: sdk.WasmSdk, transition: sdk.StateTransition, waits: number[][]) => Promise<void>,
): Promise<void> {
  const originalFetch = globalThis.fetch;
  const OriginalDate = globalThis.Date;
  const waits: number[][] = [];
  let client: sdk.WasmSdk | undefined;
  let transition: sdk.StateTransition | undefined;
  let context: sdk.WasmTrustedContext | undefined;

  try {
    // The answer's signed timestamp is fixed; chrono constructs Date rather than calling now.
    globalThis.Date = new Proxy(OriginalDate, {
      construct(target, args) {
        return Reflect.construct(target, args.length ? args : [vectors.inputs.time_ms]);
      },
      apply() {
        return new OriginalDate(vectors.inputs.time_ms).toString();
      },
      get(target, property, receiver) {
        return property === 'now' ? () => vectors.inputs.time_ms : Reflect.get(target, property, receiver);
      },
    });
    globalThis.fetch = async (input, options) => {
      const request = input instanceof Request ? input : new Request(input, options);
      const respond = (response: Response): Response => {
        // Synthetic Fetch responses must carry the request URL, as real responses do.
        Object.defineProperty(response, 'url', { value: request.url });
        return response;
      };
      const json = (data: unknown): Response => respond(new Response(
        JSON.stringify({ success: true, data }),
        { headers: { 'content-type': 'application/json' } },
      ));
      if (request.url === `${QUORUM_URL}/quorums`) {
        return json([{
          quorum_hash: '46'.repeat(32),
          key: hex(vectors.quorum_public_key),
          height: 1,
          valid_members_count: 100,
        }]);
      }
      if (request.url === `${QUORUM_URL}/previous`) {
        return json({ height: 1, quorums: [] });
      }
      if (request.url === `${DAPI_URL}${RPC_PATH}/broadcastStateTransition`) {
        return respond(grpcResponse(new Uint8Array()));
      }
      if (request.url === `${DAPI_URL}${RPC_PATH}/waitForStateTransitionResult`) {
        const bytes = new Uint8Array(await request.arrayBuffer());
        waits.push(Array.from(bytes.subarray(5)));
        return respond(grpcResponse(v1Answer(recorded.response_bytes)));
      }
      throw new Error(`Unexpected fixture request: ${request.method} ${request.url}`);
    };

    context = await sdk.WasmTrustedContext.prefetchLocalWithUrl(QUORUM_URL, false);
    client = await sdk.WasmSdkBuilder.withAddresses([DAPI_URL], 'local')
      .withVersion(vectors.protocol_version)
      .withTrustedContext(context)
      .withSettings(1000, 1000, 0, true)
      .build();
    const contract = sdk.DataContract.fromBytes(
      Uint8Array.from(vectors.contract_bytes),
      false,
      vectors.protocol_version,
    );
    client.addKnownContract(contract);
    contract.free();
    transition = sdk.StateTransition.fromBytes(Uint8Array.from(recorded.transition_bytes));
    await run(client, transition, waits);
  } finally {
    globalThis.fetch = originalFetch;
    globalThis.Date = OriginalDate;
    transition?.free();
    client?.free();
    context?.free();
  }
}

async function transitionHash(recorded: Recorded): Promise<Uint8Array> {
  return new Uint8Array(await crypto.subtle.digest('SHA-256', Uint8Array.from(recorded.transition_bytes)));
}

describe('The state before the transition\'s block', () => {
  before(async () => {
    await init();
  });

  for (const method of ['waitForResponse', 'broadcastAndWait'] as const) {
    it(`should ask for it by default and report an answer without it as notInResponse through ${method}`, async () => {
      await withRecordedWait(vectors.execution, async (client, transition, waits) => {
        const wait = await client[method](transition);
        const { result, metadata, stateBeforeBlock } = wait;
        try {
          expect(waits).to.deep.equal([v1WaitRequest(await transitionHash(vectors.execution), true)]);
          // The block's own result is unchanged beside it
          expect(result).to.be.instanceOf(sdk.VerifiedDocuments);
          expect(wait.executionProved).to.equal(true);
          expect(metadata.height).to.equal(100n);
          expect(stateBeforeBlock).to.be.instanceOf(sdk.StateBeforeBlockVerification);
          expect(stateBeforeBlock.type).to.equal('notInResponse');
          expect(stateBeforeBlock.verified).to.equal(undefined);
        } finally {
          stateBeforeBlock.free();
          result.free();
          metadata.free();
          wait.free();
        }
      });
    });
  }

  for (const method of ['waitForResponse', 'broadcastAndWait', 'waitForRawStateTransition'] as const) {
    it(`should return the verified state before the block beside the block's own result through ${method}`, async () => {
      await withRecordedWait(vectors.pair, async (client, transition) => {
        const raw = new sdk.RawStateTransition(transition.toBytes());
        const wait = method === 'waitForRawStateTransition'
          ? await client.waitForRawStateTransition(raw)
          : await client[method](transition);
        const {
          result, metadata, receipt, stateBeforeBlock,
        } = wait;
        const before = stateBeforeBlock.verified;
        try {
          // The block's own result and receipt, as without it
          expect(result).to.be.instanceOf(sdk.VerifiedDocuments);
          expect(metadata.height).to.equal(100n);
          expect(receipt?.blockHeight).to.equal(100n);
          expect(stateBeforeBlock.type).to.equal('verified');
          if (before === undefined) {
            throw new Error('Expected a verified state before the block');
          }
          expect(before).to.be.instanceOf(sdk.StateBeforeBlock);
          expect(before.metadata.height).to.equal(99n);
          // The owner already held its balance in block 99
          expect(before.ownerBalance).to.equal(1000000n);
          if (!(before.result instanceof sdk.VerifiedBatchFinalState)) {
            throw new Error('Expected the batch read per item');
          }
          const { items } = before.result;
          expect(items).to.have.lengthOf(1);
          expect(items[0].kind.type).to.equal('documentCreate');
          // The note is absent before the block that creates it
          expect(items[0].entries).to.not.have.lengthOf(0);
          expect(items[0].entries.map((entry) => entry.state.type))
            .to.deep.equal(items[0].entries.map(() => 'absent'));
        } finally {
          before?.free();
          stateBeforeBlock.free();
          receipt?.free();
          result.free();
          metadata.free();
          wait.free();
          raw.free();
        }
      });
    });
  }

  it('should send the proveStateBeforeBlock setting through the full-transition and raw waits', async () => {
    await withRecordedWait(vectors.execution, async (client, transition, waits) => {
      const raw = new sdk.RawStateTransition(transition.toBytes());
      const hash = await transitionHash(vectors.execution);
      try {
        for (const [settings, asked] of [
          [undefined, true],
          [{ proveStateBeforeBlock: true }, true],
          [{ proveStateBeforeBlock: false }, false],
        ] as const) {
          const sent = waits.length;
          const waited = [
            await client.waitForResponse(transition, settings),
            await client.waitForRawStateTransition(raw, undefined, settings),
          ];
          expect(waits.slice(sent)).to.deep.equal([v1WaitRequest(hash, asked), v1WaitRequest(hash, asked)]);
          waited.forEach((wait) => {
            expect(wait.stateBeforeBlock.type).to.equal('notInResponse');
            wait.free();
          });
        }
      } finally {
        raw.free();
      }
    });
  });

  it('should carry it on an affected-state wait', async () => {
    await withRecordedWait(vectors.snapshot, async (client, transition, waits) => {
      const wait = await client.waitForAffectedState(transition, { proveStateBeforeBlock: false });
      try {
        expect(waits).to.deep.equal([v1WaitRequest(await transitionHash(vectors.snapshot), false)]);
        expect(wait.guarantee).to.equal('AffectedState');
        expect(wait.stateBeforeBlock.type).to.equal('notInResponse');
        expect(wait.stateBeforeBlock.verified).to.equal(undefined);
      } finally {
        wait.free();
      }
    });
  });
});
