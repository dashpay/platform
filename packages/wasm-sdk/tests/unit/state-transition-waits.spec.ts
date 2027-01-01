import { expect } from './helpers/chai.ts';
import init, * as sdk from '../../dist/sdk.compressed.js';
import batchResponses from '../fixtures/state-transition-waits/batch-responses.json' with { type: 'json' };
import vectors from '../fixtures/state-transition-waits/signed-responses.json' with { type: 'json' };

const DAPI_URL = 'https://dapi.test:1443';
const QUORUM_URL = 'https://quorums.test:22444';
// The transport joins the address and the RPC path with a single slash.
const RPC_PATH = '/org.dash.platform.dapi.v0.Platform';

function frame(flag: number, bytes: Uint8Array): Uint8Array {
  const result = new Uint8Array(5 + bytes.length);
  result[0] = flag;
  new DataView(result.buffer).setUint32(1, bytes.length);
  result.set(bytes, 5);
  return result;
}

function grpcResponse(bytes: number[]): Response {
  const data = frame(0, Uint8Array.from(bytes));
  const trailer = frame(0x80, new TextEncoder().encode('grpc-status:0\r\n'));
  const body = new Uint8Array(data.length + trailer.length);
  body.set(data);
  body.set(trailer, data.length);
  return new Response(body, { headers: { 'content-type': 'application/grpc-web+proto' } });
}

function hex(bytes: number[]): string {
  return bytes.map((byte) => byte.toString(16).padStart(2, '0')).join('');
}

async function checkRequest(request: Request, expected: number[]): Promise<void> {
  expect(request.method).to.equal('POST');
  const bytes = new Uint8Array(await request.arrayBuffer());
  expect(bytes[0]).to.equal(0);
  expect(new DataView(bytes.buffer).getUint32(1)).to.equal(bytes.length - 5);
  expect(Array.from(bytes.subarray(5))).to.deep.equal(expected);
}

function deleteBatch(owner = 7): sdk.StateTransition {
  const ownerId = new Uint8Array(32).fill(owner);
  const actions = [1, 2].map((nonce) => {
    const document = new sdk.Document({
      ownerId,
      dataContractId: 'GWRSAVFMjXx8HpQFaNJMqBV7MBgMK4br5UESsB4S31Ec',
      documentTypeName: 'domain',
      properties: {},
      entropy: new Uint8Array(32).fill(nonce),
    });
    return new sdk.BatchedTransition(new sdk.DocumentDeleteTransition({
      document, identityContractNonce: BigInt(nonce),
    }).toDocumentTransition());
  });
  return sdk.BatchTransition.fromBatchedTransitions(actions, ownerId, 0).toStateTransition();
}

async function withFixture(
  run: (
    client: sdk.WasmSdk,
    transition: sdk.StateTransition,
    counts: { broadcasts: number; waits: number },
  ) => Promise<void>,
  batch?: sdk.StateTransition,
  reply?: 'paid' | 'unverified' | 'legacy' | 'success' | 'execution' | 'pair' | 'tampered-pair',
  hungWaits = 0,
): Promise<void> {
  const pair = reply === 'pair' || reply === 'tampered-pair';
  let vector = vectors.snapshot;
  if (reply === 'execution') {
    vector = vectors.execution;
  } else if (pair) {
    vector = vectors.pair;
  }
  // The pair answers the document create with the state before its block; the tampered one
  // signs that state over a root its proof does not have.
  const responseBytes = reply === 'tampered-pair'
    ? vectors.pair.tampered_response_bytes
    : vector.response_bytes;
  const originalFetch = globalThis.fetch;
  const OriginalDate = globalThis.Date;
  const counts = { broadcasts: 0, waits: 0 };
  let client: sdk.WasmSdk | undefined;
  let transition: sdk.StateTransition | undefined;

  try {
    // The fixture's signed timestamp is fixed; chrono constructs Date rather than calling now.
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
      if (request.url === `${QUORUM_URL}/quorums`) {
        expect(request.method).to.equal('GET');
        return respond(new Response(JSON.stringify({
          success: true,
          data: [{
            quorum_hash: batch ? batchResponses.quorum_hash : '46'.repeat(32),
            key: batch ? batchResponses.quorum_public_key : hex(vectors.quorum_public_key),
            height: 1,
            valid_members_count: 100,
          }],
        }), { headers: { 'content-type': 'application/json' } }));
      }
      if (request.url === `${QUORUM_URL}/previous`) {
        expect(request.method).to.equal('GET');
        return respond(new Response(
          JSON.stringify({ success: true, data: { height: 1, quorums: [] } }),
          { headers: { 'content-type': 'application/json' } },
        ));
      }
      if (request.url === `${DAPI_URL}${RPC_PATH}/broadcastStateTransition`) {
        if (batch) {
          const bytes = batch.toBytes();
          // The broadcast request has one length-delimited transaction field.
          const wire = new Uint8Array(await request.arrayBuffer());
          expect(Array.from(wire.slice(-bytes.length))).to.deep.equal(Array.from(bytes));
        } else {
          await checkRequest(request, vector.broadcast_request_bytes);
        }
        counts.broadcasts += 1;
        return respond(grpcResponse([]));
      }
      if (request.url === `${DAPI_URL}${RPC_PATH}/waitForStateTransitionResult`) {
        if (batch) {
          // The request carries the original transaction hash and prove = true. From protocol
          // version 16 it is version 1 and asks for the state before the block
          // (prove_state_before_block = true); on 15 it is version 0 and asks for neither.
          const hash = await crypto.subtle.digest('SHA-256', Uint8Array.from(batch.toBytes()));
          await checkRequest(request, reply === 'legacy'
            ? [10, 36, 10, 32, ...new Uint8Array(hash), 16, 1]
            : [18, 38, 10, 32, ...new Uint8Array(hash), 16, 1, 32, 1]);
          counts.waits += 1;
          // Both refusal versions report code 10431 without consensus detail.
          // The signed vector uses block_proof::fixtures::owner_answer for
          // this batch at height 42, with empty result data and gas used 123.
          if (reply === 'paid') {
            return respond(grpcResponse(batchResponses.paid_refusal));
          }
          return respond(grpcResponse([reply === 'legacy' ? 10 : 18, 5, 10, 3, 8, 191, 81]));
        }
        await checkRequest(request, vector.wait_request_bytes);
        counts.waits += 1;
        if (counts.waits <= hungWaits) {
          return new Promise<Response>(() => {});
        }
        return respond(grpcResponse(responseBytes));
      }
      throw new Error(`Unexpected fixture request: ${request.method} ${request.url}`);
    };

    const context = await sdk.WasmTrustedContext.prefetchLocalWithUrl(QUORUM_URL, false);
    if (batch && reply === 'success') {
      // The one-item protocol limit rules out a real merged proof. Stub only
      // the snapshot, retaining receipt verification against this transaction.
      client = await sdk.WasmSdk.mockBatchWait(context, batch, Uint8Array.from(batchResponses.success));
    } else {
      client = await sdk.WasmSdkBuilder.withAddresses([DAPI_URL], 'local')
        .withVersion(reply === 'legacy' ? 15 : vectors.protocol_version)
        .withTrustedContext(context)
        .withSettings(1000, 1000, 0, true)
        .build();
    }
    if (reply === 'execution' || pair) {
      const contract = sdk.DataContract.fromBytes(
        Uint8Array.from(vectors.contract_bytes),
        false,
        vectors.protocol_version,
      );
      client.addKnownContract(contract);
      contract.free();
    }
    transition = batch ?? sdk.StateTransition.fromBytes(Uint8Array.from(vector.transition_bytes));
    await run(client, transition, counts);
  } finally {
    globalThis.fetch = originalFetch;
    globalThis.Date = OriginalDate;
    transition?.free();
    client?.free();
  }
}

describe('Verified state transition waits', () => {
  before(async () => {
    await init();
  });

  it('should reject witness limits outside the bigint u64 range', async () => {
    await withFixture(async (client) => {
      const privateKey = sdk.PrivateKey.fromHex('01'.repeat(32), 'testnet');
      const publicKey = privateKey.getPublicKey();
      const key = new sdk.IdentityPublicKey({
        keyId: 1,
        purpose: 'transfer',
        securityLevel: 'critical',
        keyType: 'ecdsa_secp256k1',
        data: publicKey.toBytes(),
      });
      const signer = new sdk.IdentitySigner();
      signer.addKey(privateKey);
      const transfer = new sdk.IdentityCreditTransfer({
        senderId: new Uint8Array(32).fill(1),
        recipientId: new Uint8Array(32).fill(2),
        amount: 1000000n,
        nonce: 1n,
      });
      const transition = transfer.toStateTransition();
      try {
        for (const limit of [-1n, 1n << 64n, 0.5 as unknown as bigint]) {
          const error = await client.signIdentityTransition(transition, key, signer, limit)
            .catch((cause: unknown) => cause);
          if (!(error instanceof sdk.WasmSdkError)) {
            throw new Error('Expected a typed invalid witness limit');
          }
          expect(error.kind).to.equal(sdk.WasmSdkErrorKind.InvalidArgument);
          expect(error.message).to.include('verifiedMaxWitnessBytes');
          error.free();
        }
        for (const limit of [0n, 1024n]) {
          const intent = await client.signIdentityTransition(transition, key, signer, limit);
          const { firstAttempt } = intent;
          expect(firstAttempt.transaction.length).to.be.greaterThan(0);
          firstAttempt.free();
          intent.free();
        }
      } finally {
        transition.free();
        transfer.free();
        signer.free();
        key.free();
        publicKey.free();
        privateKey.free();
      }
    });
  });

  it('should return a verified raw outcome with a nonzero waitTimeoutMs', async () => {
    await withFixture(async (client, transition, counts) => {
      const raw = new sdk.RawStateTransition(transition.toBytes());
      try {
        const wait = await client.waitForRawStateTransition(raw, 'AffectedState', { waitTimeoutMs: 500 });
        expect(wait.guarantee).to.equal('AffectedState');
        expect(counts).to.deep.equal({ broadcasts: 0, waits: 1 });
        wait.free();
      } finally {
        raw.free();
      }
    });
  });

  for (const method of ['waitForRawStateTransition', 'broadcastRawStateTransitionAndWait'] as const) {
    it(`should return a typed timeout from ${method} on the JS executor`, async () => {
      await withFixture(async (client, transition, counts) => {
        const raw = new sdk.RawStateTransition(transition.toBytes());
        try {
          const error = await client[method](raw, 'AffectedState', { waitTimeoutMs: 100 })
            .catch((cause: unknown) => cause);
          if (!(error instanceof sdk.WasmSdkError)) {
            throw new Error('Expected a typed timeout');
          }
          expect(error.kind).to.equal(sdk.WasmSdkErrorKind.TimeoutReached);
          expect(error.message).to.include('Timeout waiting for result');
          const combined = method === 'broadcastRawStateTransitionAndWait';
          if (combined) {
            expect(error.message).to.include('broadcast accepted or possibly delivered');
            expect(error.isRetriable).to.equal(false);
          }
          expect(counts).to.deep.equal({ broadcasts: Number(combined), waits: 1 });
          error.free();
        } finally {
          raw.free();
        }
      }, undefined, undefined, 1);
    });
  }

  // A panic in the timer never settles the wait and keeps the client borrowed. The second wait and
  // the fixture's `client.free()` both need the first to have ended cleanly.
  it('should complete a second wait on the same client after a timeout', async () => {
    await withFixture(async (client, transition, counts) => {
      const error = await client.waitForAffectedState(transition, { waitTimeoutMs: 100 })
        .catch((cause: unknown) => cause);
      if (!(error instanceof sdk.WasmSdkError)) {
        throw new Error('Expected a typed timeout');
      }
      expect(error.kind).to.equal(sdk.WasmSdkErrorKind.TimeoutReached);
      error.free();

      const wait = await client.waitForAffectedState(transition, { waitTimeoutMs: 500 });
      expect(wait.guarantee).to.equal('AffectedState');
      expect(counts).to.deep.equal({ broadcasts: 0, waits: 2 });
      wait.free();
    }, undefined, undefined, 1);
  });

  // The timer underneath a wait is `setTimeout`, whose delay the HTML standard keeps in a signed
  // 32-bit integer. A caller reaching for a very large `waitTimeoutMs` means "wait indefinitely",
  // so neither value may fire early, and neither may panic the module.
  for (const waitTimeoutMs of [2 ** 31, Number.MAX_SAFE_INTEGER]) {
    it(`should wait for the answer with waitTimeoutMs ${waitTimeoutMs}`, async () => {
      await withFixture(async (client, transition) => {
        const answer = globalThis.fetch;
        // Hold the answer back, so a timer that fires early beats it to the wait.
        globalThis.fetch = async (...args: Parameters<typeof fetch>) => {
          const response = await answer(...args);
          await new Promise((resolve) => { setTimeout(resolve, 200); });
          return response;
        };
        try {
          const wait = await client.waitForAffectedState(transition, { waitTimeoutMs });
          expect(wait.guarantee).to.equal('AffectedState');
          wait.free();
        } finally {
          globalThis.fetch = answer;
        }
      });
    });
  }

  // The timer a wait sets runs in a task of its own, detached from the future that awaits it, so
  // it outlives the wait: an answer that arrives first used to leave the `setTimeout` armed for
  // the rest of `waitTimeoutMs`. Node holds its event loop open for an armed timer, so a script
  // that already had its answer still sat out the whole limit before it could exit. Clearing the
  // timer is what dropping it does, so the fix is visible as a `clearTimeout` for the one the
  // wait armed.
  it('should clear the wait timer when the answer arrives first', async () => {
    const waitTimeoutMs = 30_000;
    const realSetTimeout = globalThis.setTimeout;
    const realClearTimeout = globalThis.clearTimeout;
    const outstanding = new Set<unknown>();
    let armed = 0;

    globalThis.setTimeout = ((...args: Parameters<typeof globalThis.setTimeout>) => {
      const id = realSetTimeout(...args);
      // The wait is the only caller asking for exactly its own limit.
      if (args[1] === waitTimeoutMs) {
        armed += 1;
        outstanding.add(id);
      }
      return id;
    }) as typeof globalThis.setTimeout;
    globalThis.clearTimeout = ((id?: Parameters<typeof globalThis.clearTimeout>[0]) => {
      outstanding.delete(id);
      return realClearTimeout(id);
    }) as typeof globalThis.clearTimeout;

    try {
      await withFixture(async (client, transition) => {
        const wait = await client.waitForAffectedState(transition, { waitTimeoutMs });
        expect(wait.guarantee).to.equal('AffectedState');
        wait.free();
      });
      // The task holding the timer still has to be polled to drop it; a macrotask turn runs it.
      await new Promise((resolve) => { realSetTimeout(resolve, 0); });
    } finally {
      globalThis.setTimeout = realSetTimeout;
      globalThis.clearTimeout = realClearTimeout;
    }

    expect(armed, 'the wait armed no timer of its own, so this test proves nothing').to.equal(1);
    expect(outstanding.size, 'the wait left its timer armed').to.equal(0);
  });
  it('should authenticate and return an affected-state result through the public JS API', async () => {
    await withFixture(async (client, transition, counts) => {
      const wait = await client.broadcastAndWaitForAffectedState(transition);
      const { result, metadata } = wait;
      try {
        expect(result).to.be.instanceOf(sdk.VerifiedContractModerationListStatuses);
        if (!(result instanceof sdk.VerifiedContractModerationListStatuses)) {
          throw new Error('Expected the authenticated moderation list wrapper');
        }
        expect(result.banned).to.equal(false);
        expect(result.lists).to.deep.equal(['banlist']);
        expect(wait).to.be.instanceOf(sdk.StateTransitionWaitResult);
        expect(wait.executionProved).to.equal(false);
        expect(wait.guarantee).to.equal('AffectedState');
        expect(metadata.height).to.equal(100n);
        expect(wait.receipt).to.equal(undefined);
        expect(counts).to.deep.equal({ broadcasts: 1, waits: 1 });
      } finally {
        result.free();
        metadata.free();
        wait.free();
      }
    });
  });

  for (const method of ['waitForRawStateTransition', 'broadcastRawStateTransitionAndWait'] as const) {
    const broadcasts = Number(method === 'broadcastRawStateTransitionAndWait');

    it(`should verify an affected-state snapshot through ${method}`, async () => {
      await withFixture(async (client, transition, counts) => {
        const raw = new sdk.RawStateTransition(transition.toBytes());
        try {
          const wait = await client[method](raw, 'AffectedState');
          const { result, metadata } = wait;
          try {
            expect(result).to.be.instanceOf(sdk.VerifiedContractModerationListStatuses);
            expect(wait.guarantee).to.equal('AffectedState');
            expect(wait.executionProved).to.equal(false);
            expect(metadata.height).to.equal(100n);
            expect(counts).to.deep.equal({ broadcasts, waits: 1 });
          } finally {
            result.free();
            metadata.free();
            wait.free();
          }
        } finally {
          raw.free();
        }
      });
    });

    it(`should require execution proof by default through ${method}`, async () => {
      await withFixture(async (client, transition, counts) => {
        const raw = new sdk.RawStateTransition(transition.toBytes());
        try {
          const error = await client[method](raw).catch((e: unknown) => e);
          if (!(error instanceof sdk.WasmSdkError)) {
            throw new Error('Expected the raw wait to require execution evidence');
          }
          try {
            expect(error.kind).to.equal(sdk.WasmSdkErrorKind.ExecutionNotProved);
            expect(error.isRetriable).to.equal(false);
            expect(counts).to.deep.equal({ broadcasts, waits: 1 });
          } finally {
            error.free();
          }
        } finally {
          raw.free();
        }
      });
    });
  }

  for (const method of [
    'broadcastAndWait', 'waitForResponse', 'broadcastAndWaitForAffectedState', 'waitForAffectedState',
  ] as const) {
    const isCombined = method.startsWith('broadcast');

    it(`should use Wait V0 on protocol 15 through ${method}`, async () => {
      await withFixture(async (client, transition, counts) => {
        const error = await client[method](transition).catch((e: unknown) => e);
        if (!(error instanceof sdk.WasmSdkError)) {
          throw new Error('Expected a V0 refusal');
        }
        try {
          // A wait after a separate send gives the error of the call that sends and waits: the
          // refusal's own kind and code, unconfirmed (no proof settles a V0 refusal), never
          // retriable. Only the message differs, as it did not broadcast.
          expect(error.kind).to.equal(sdk.WasmSdkErrorKind.StateTransitionBroadcastError);
          expect(error.code).to.equal(10431);
          expect(error.isResultUnconfirmed).to.equal(true);
          expect(error.isRetriable).to.equal(false);
          expect(error.refusalReceipt).to.equal(undefined);
          expect(error.refusalStateAroundBlock).to.equal(undefined);
          if (isCombined) {
            expect(error.message).to.include('Failed to wait for state transition result: broadcast accepted');
          } else {
            expect(error.message).to.match(/^state transition outcome is unconfirmed: /);
            expect(error.message).not.to.include('broadcast accepted');
          }
          expect(counts).to.deep.equal({ broadcasts: Number(isCombined), waits: 1 });
        } finally {
          error.free();
        }
      }, deleteBatch(), 'legacy');
    });
  }

  for (const method of ['broadcastAndWait', 'waitForResponse'] as const) {
    it(`should expose a signed single-document result and owner balance through ${method}`, async () => {
      await withFixture(async (client, transition, counts) => {
        const wait = await client[method](transition);
        const { result, metadata } = wait;
        try {
          expect(wait).to.be.instanceOf(sdk.StateTransitionWaitResult);
          expect(result).to.be.instanceOf(sdk.VerifiedDocuments);
          expect(wait.executionProved).to.equal(true);
          expect(wait.guarantee).to.equal('ExecutionProved');
          expect(wait.ownerBalance).to.equal(1000000n);
          expect(wait.receipt).to.equal(undefined);
          expect(metadata.height).to.equal(100n);
          expect(counts).to.deep.equal({ broadcasts: Number(method === 'broadcastAndWait'), waits: 1 });
        } finally {
          result.free();
          metadata.free();
          wait.free();
        }
      }, undefined, 'execution');
    });

    it(`should verify an answer carrying the state before the block through ${method}`, async () => {
      await withFixture(async (client, transition, counts) => {
        const wait = await client[method](transition);
        const { result, metadata, receipt } = wait;
        try {
          // The state before the block is verified against its own block's signature, beside
          // the receipt of the create in the block between the two; the result is the state
          // after it, as without one.
          expect(result).to.be.instanceOf(sdk.VerifiedDocuments);
          expect(wait.executionProved).to.equal(true);
          expect(wait.guarantee).to.equal('ExecutionProved');
          expect(wait.ownerBalance).to.equal(1000000n);
          expect(metadata.height).to.equal(100n);
          expect(receipt?.blockHeight).to.equal(100n);
          expect(receipt?.code).to.equal(0);
          expect(counts).to.deep.equal({ broadcasts: Number(method === 'broadcastAndWait'), waits: 1 });
        } finally {
          result.free();
          metadata.free();
          receipt?.free();
          wait.free();
        }
      }, undefined, 'pair');
    });

    it(`should fail the whole wait when the state before the block does not verify through ${method}`, async () => {
      await withFixture(async (client, transition, counts) => {
        const error = await client[method](transition).catch((e: unknown) => e);
        if (!(error instanceof sdk.WasmSdkError)) {
          throw new Error('Expected a proof error');
        }
        try {
          // Not the state after the block on its own, and not a refusal of the transition: the
          // receipt is there, and the signature of the state before the block fails
          expect(error.kind).to.equal(sdk.WasmSdkErrorKind.Proof);
          expect(error.message).to.include('signature');
          expect(error.message).to.not.include('without the receipt');
          expect(error.message.startsWith('Failed to wait for state transition result:'))
            .to.equal(method === 'broadcastAndWait');
          expect(counts).to.deep.equal({ broadcasts: Number(method === 'broadcastAndWait'), waits: 1 });
        } finally {
          error.free();
        }
      }, undefined, 'tampered-pair');
    });

    it(`should return a merged snapshot with a verified success receipt through ${method}`, async () => {
      await withFixture(async (client, transition) => {
        const wait = await client[method](transition);
        expect(wait).to.be.instanceOf(sdk.StateTransitionWaitResult);
        const { receipt, result, metadata } = wait;
        if (!(result instanceof sdk.VerifiedBatchFinalState)) {
          throw new Error('Expected a merged batch');
        }
        const { items } = result;
        try {
          expect(wait.guarantee).to.equal('AffectedState');
          expect(wait.ownerBalance).to.equal(456n);
          expect(wait.executionProved).to.equal(true);
          expect(items.map((item) => item.itemIndex)).to.deep.equal([0, 1]);
          expect(metadata.height).to.equal(43n);
          expect(receipt?.blockHeight).to.equal(42n);
          expect(receipt?.code).to.equal(0);
          expect(receipt?.gasUsed).to.equal(123n);
        } finally {
          items.forEach((item) => item.free());
          metadata.free();
          receipt?.free();
          result.free();
          wait.free();
        }
      }, deleteBatch(), 'success');
    });

    for (const paid of [true, false]) {
      const outcome = paid ? 'confirm a paid refusal' : 'leave a refusal without a receipt unresolved';
      it(`should ${outcome} through ${method}`, async () => {
        await withFixture(async (client, transition, counts) => {
          const error = await client[method](transition).catch((e: unknown) => e);
          if (!(error instanceof sdk.WasmSdkError)) {
            throw new Error('Expected a typed wait error');
          }
          try {
            expect(error.message.startsWith('Failed to wait for state transition result:'))
              .to.equal(method === 'broadcastAndWait');
            expect(error.isRetriable).to.equal(false);
            if (paid) {
              expect(error.kind).to.equal(sdk.WasmSdkErrorKind.StateTransitionBroadcastError);
              expect(error.code).to.equal(10431);
            } else {
              expect(error.kind).to.equal(sdk.WasmSdkErrorKind.ExecutionNotProved);
              expect(error.code).to.equal(-1);
              expect(error.message).to.include('10431');
              expect(error.message).to.include('unverified node hint');
            }
            expect(counts).to.deep.equal({ broadcasts: Number(method === 'broadcastAndWait'), waits: 1 });
          } finally {
            error.free();
          }
        }, deleteBatch(), paid ? 'paid' : 'unverified');
      });
    }
  }

  it('should expose retained bytes and the verified result from a signed single-item intent', async () => {
    await withFixture(async () => {
      const context = await sdk.WasmTrustedContext.prefetchLocalWithUrl(QUORUM_URL, false);
      const contract = sdk.DataContract.fromBytes(
        Uint8Array.from(vectors.contract_bytes),
        false,
        vectors.protocol_version,
      );
      const ownerId = new Uint8Array(32).fill(0x42);
      const privateKey = sdk.PrivateKey.fromHex('01'.repeat(32), 'testnet');
      const identityKey = new sdk.IdentityPublicKey({
        keyId: 1,
        purpose: 'authentication',
        securityLevel: 'critical',
        keyType: 'ecdsa_secp256k1',
        data: privateKey.getPublicKey().toBytes(),
      });
      const signer = new sdk.IdentitySigner();
      signer.addKey(privateKey);
      const document = new sdk.Document({
        ownerId,
        dataContractId: new Uint8Array(32).fill(0x41),
        documentTypeName: 'note',
        properties: { a: 'alpha' },
        entropy: new Uint8Array(32).fill(0x43),
      });
      // The recorded answer is a version 1 answer, as the intent's wait is.
      const response = Uint8Array.from(vectors.execution.response_bytes);
      const intent = await sdk.WasmSdk.mockDocumentIntent(context, contract, {
        ownerId, balance: 1000000000000n, identityKey, signer, items: [{ type: 'documentCreate', document }],
      }, response);
      try {
        const attempts = await intent.attempts();
        const { transition } = intent;
        try {
          expect(attempts).to.have.lengthOf(1);
          const [attempt] = attempts;
          expect(attempt).to.be.instanceOf(sdk.RawStateTransition);
          const { signature } = transition;
          if (!signature) {
            throw new Error('Expected a signed document transition');
          }
          expect(signature).to.have.lengthOf(65);
          expect(transition.signaturePublicKeyId).to.equal(1);
          const witness = Uint8Array.of(signature.length, ...signature);
          expect(attempt.witness).to.deep.equal(witness);
          const witnessHash = new Uint8Array(await crypto.subtle.digest('SHA-256', witness));
          // This document has one identity slot (kind 0) for signing key 1.
          const transaction = Uint8Array.from([
            0xff, 1, ...witnessHash, 0, ...transition.getSignableBytes(), 1, 0, 1,
          ]);
          expect(attempt.transaction).to.deep.equal(transaction);
          expect(attempt.id()).to.deep.equal(
            new Uint8Array(await crypto.subtle.digest('SHA-256', transaction)),
          );
          // Its signature travels beside it, so the transition alone does not give that id.
          let error: unknown;
          try {
            transition.hash(false);
          } catch (cause) {
            error = cause;
          }
          if (!(error instanceof sdk.WasmDppError)) {
            throw new Error('Expected hash(false) to refuse a transition signed beside');
          }
          expect(error.name).to.equal('InvalidArgument');
          expect(error.message).to.include('intent.attempts()');
          error.free();
        } finally {
          attempts.forEach((attempt) => attempt.free());
          transition.free();
        }
        await intent.submitWithBeforeFallbackSend(() => {
          throw new Error('An accepted split attempt must not trigger a legacy fallback');
        });
        const wait = await intent.wait();
        const { result, metadata } = wait;
        expect(wait).to.be.instanceOf(sdk.StateTransitionWaitResult);
        expect(result).to.be.instanceOf(sdk.VerifiedDocuments);
        expect(wait.executionProved).to.equal(true);
        expect(wait.ownerBalance).to.equal(1000000n);
        expect(metadata.height).to.equal(100n);
        expect(wait.receipt).to.equal(undefined);
        result.free();
        metadata.free();
        wait.free();
      } finally {
        intent.free();
        context.free();
        contract.free();
      }
    });
  });

  it('should reject the success receipt when the submitted batch differs', async () => {
    await withFixture(async (client, transition) => {
      const error = await client.broadcastAndWait(transition).catch((e: unknown) => e);
      if (!(error instanceof sdk.WasmSdkError)) {
        throw new Error('Expected a receipt verification error');
      }
      try {
        expect(error.kind).to.equal(sdk.WasmSdkErrorKind.Proof);
        expect(error.message).to.include('Failed to wait for state transition result:');
      } finally {
        error.free();
      }
    }, deleteBatch(8), 'success');
  });

  it('should reject an authenticated snapshot when waiting separately', async () => {
    await withFixture(async (client, transition, counts) => {
      const error = await client.waitForResponse(transition).catch((e: unknown) => e);
      if (!(error instanceof sdk.WasmSdkError)) {
        throw new Error('Expected a typed snapshot error');
      }
      try {
        expect(error.kind).to.equal(sdk.WasmSdkErrorKind.ExecutionNotProved);
        expect(counts).to.deep.equal({ broadcasts: 0, waits: 1 });
      } finally {
        error.free();
      }
    });
  });

  it('should report execution not proved after accepted broadcast without rebroadcasting', async () => {
    await withFixture(async (client, transition, counts) => {
      let caught: unknown;
      try {
        await client.broadcastAndWait(transition);
      } catch (error) {
        caught = error;
      }
      expect(caught).to.be.instanceOf(sdk.WasmSdkError);
      if (!(caught instanceof sdk.WasmSdkError)) {
        throw new Error('Expected an actual rejected WASM error');
      }
      try {
        expect(caught.kind).to.equal(sdk.WasmSdkErrorKind.ExecutionNotProved);
        expect(caught.code).to.equal(-1);
        expect(caught.isRetriable).to.equal(false);
        expect(caught.message).to.include('waitForAffectedState');
        expect(counts).to.deep.equal({ broadcasts: 1, waits: 1 });
        expect(caught.message).not.to.include('Failed to broadcast');
        const result = await client.waitForAffectedState(transition);
        result.free();
        expect(counts).to.deep.equal({ broadcasts: 1, waits: 2 });
      } finally {
        caught.free();
      }
    });
  });
});
