const assert = require('node:assert/strict');
const { readFileSync } = require('node:fs');
const path = require('node:path');
const { Script } = require('node:vm');
const grpc = require('@grpc/grpc-js');
const protobuf = require('@dashevo/protobufjs/minimal');
const nodeMessages = require('../../clients/platform/v0/nodejs/platform_protoc');
const webMessages = require('../../clients/platform/v0/web/platform_pb');
const getPlatformDefinition = require('../../lib/getPlatformDefinition');

function loadIsolatedMessages(relativePath) {
  const filename = path.resolve(__dirname, relativePath);
  const isolatedProtobuf = { ...protobuf, roots: {} };
  const isolatedModule = { exports: {} };
  const load = new Script(
    `(function(require, module) { ${readFileSync(filename, 'utf8')}\n})`,
    { filename },
  ).runInThisContext();
  load((name) => {
    assert.equal(name, '@dashevo/protobufjs/minimal');
    return isolatedProtobuf;
  }, isolatedModule);
  return isolatedModule.exports.org.dash.platform.dapi.v0;
}

// Each module closes over its own root throughout ALL vectors, not just a smoke test.
const platformMessages = loadIsolatedMessages('../../clients/platform/v0/nodejs/platform_pbjs.js');
const driveMessages = loadIsolatedMessages('../../clients/drive/v0/nodejs/drive_pbjs.js');

it('should keep the generated PBJS nested types isolated', () => {
  assert.notEqual(
    platformMessages.GetAssetLockOutpointInfoRequest.GetAssetLockOutpointInfoRequestV0,
    driveMessages.GetAssetLockOutpointInfoRequest.GetAssetLockOutpointInfoRequestV0,
  );
});

// Exercise each published copy, including the Platform messages embedded in Drive.
[['platform', platformMessages], ['drive', driveMessages]].forEach(([name, messages]) => {
  const Request = messages.GetAssetLockOutpointInfoRequest;
  const Response = messages.GetAssetLockOutpointInfoResponse;
  const Info = Response.AssetLockOutpointInfo;
  const V0 = Response.GetAssetLockOutpointInfoResponseV0;
  const requestWire = (...versions) => Buffer.concat(versions.map((v0) => (
    Buffer.from(Request.encode({ v0 }).finish())
  )));
  const responseWire = (...versions) => Buffer.concat(versions.map((v0) => (
    Buffer.from(Response.encode({ v0 }).finish())
  )));

  describe(`asset-lock PBJS (${name})`, () => {
    it('should verify and project null-prototype dictionaries without accepting invalid fields', () => {
      const v0 = Object.assign(Object.create(null), { outpoint: Buffer.alloc(36), prove: true });
      const request = Object.assign(Object.create(null), { v0 });
      assert.equal(Request.verify(request), null);
      assert.equal(Request.toObject(request).v0.prove, true);
      v0.prove = 'not a boolean';
      assert.equal(Request.verify(request), 'v0.prove: boolean expected');

      const info = Object.assign(Object.create(null), { status: 2, remainingCredits: 25 });
      assert.equal(Info.verify(info), null);
      assert.equal(Info.toObject(info).remainingCredits, 25);
      info.remainingCredits = 'not an integer';
      assert.equal(Info.verify(info), 'remainingCredits: integer|Long expected');

      const proof = Object.assign(Object.create(null), { grovedbProof: Buffer.from([1, 2]) });
      const metadata = Object.assign(Object.create(null), { height: 11 });
      const response = Object.assign(Object.create(null), {
        v0: Object.assign(Object.create(null), {
          proof,
          metadata,
        }),
      });
      assert.equal(Response.verify(response), null);
      assert.equal(Response.toObject(response).v0.metadata.height.toString(), '11');
    });

    it('should retain known labels and unknown numeric status values during conversion', () => {
      ['STATUS_UNSPECIFIED', 'NOT_PRESENT', 'PARTIALLY_CONSUMED', 'FULLY_CONSUMED']
        .forEach((label, status) => {
          assert.equal(Info.fromObject({ status: label }).status, status);
          assert.equal(Info.toObject(Info.fromObject({ status }), { enums: String }).status, label);
        });
      [4, -1].forEach((status) => {
        const info = Info.fromObject({ status });
        const decoded = Info.decode(Info.encode(info).finish());
        assert.equal(decoded.status, status);
        assert.equal(Info.toObject(decoded, { enums: String }).status, status);
      });
      assert.equal(Info.fromObject({}).status, 0);
      assert.equal(
Info.toObject(Info.create(), { defaults: true, enums: String }).status,
        'STATUS_UNSPECIFIED'
);
    });

    it('should construct unsigned credits before converting numeric inputs to Long', () => {
      [[25, '25'], [2 ** 63, '9223372036854775808'], ['18446744073709551615', '18446744073709551615']]
        .forEach(([remainingCredits, expected]) => {
          const info = Info.fromObject({ status: 2, remainingCredits });
          assert.equal(info.remainingCredits.toString(), expected);
          const decoded = Info.decode(Info.encode(info).finish());
          assert.equal(Info.toObject(decoded, { longs: String }).remainingCredits, expected);
        });
    });

    it('should not manufacture optional credit presence when defaults are requested', () => {
      const absent = Info.fromObject({ status: 1 });
      const object = Info.toObject(absent, { defaults: true, longs: String });
      assert.equal(object.status, 1);
      assert.equal(Object.hasOwn(object, 'remainingCredits'), false);
      const rebuilt = Info.decode(Info.encode(Info.fromObject(object)).finish());
      assert.equal(Object.hasOwn(rebuilt, 'remainingCredits'), false);

      const zero = Info.fromObject({ status: 3, remainingCredits: '0' });
      const decoded = Info.decode(Info.encode(zero).finish());
      assert.equal(Object.hasOwn(decoded, 'remainingCredits'), true);
      assert.equal(Info.toObject(decoded, { defaults: true, longs: String }).remainingCredits, '0');
    });

    it('should verify only uint64 numbers and 32-bit word pairs', () => {
      [0, 25, 2 ** 63, 2 ** 64 - 2048,
        { low: -1, high: -1, unsigned: true },
        { low: 0xffffffff, high: 0xffffffff },
        protobuf.util.Long.fromString('18446744073709551615', true)]
        .forEach((remainingCredits) => {
          assert.equal(Info.verify({ remainingCredits }), null);
        });
      [-1, 0.5, NaN, Infinity, 2 ** 64,
        { low: 0, high: 2 ** 32 }, { low: 2 ** 32, high: 0 },
        { low: -(2 ** 31) - 1, high: 0 }, { low: 0, high: -(2 ** 31) - 1 },
        { low: 0.5, high: 0 }]
        .forEach((remainingCredits) => {
          assert.equal(Info.verify({ remainingCredits }), 'remainingCredits: integer|Long expected');
        });
    });

    it('should verify unknown int32 enum values but not non-int32 values', () => {
      [4, -1, -(2 ** 31), 2 ** 31 - 1].forEach((status) => {
        assert.equal(Info.verify({ status }), null);
      });
      [2 ** 31, -(2 ** 31) - 1, 0.5, 'NOT_PRESENT'].forEach((status) => {
        assert.equal(Info.verify({ status }), 'status: enum value expected');
      });
    });

    it('should project exact unsigned strings directly from created numeric and word values', () => {
      [[25, '25'], [2 ** 63, '9223372036854775808'],
        [{ low: 1, high: 0 }, '1'],
        [{ low: -1, high: -1, unsigned: true }, '18446744073709551615']]
        .forEach(([remainingCredits, expected]) => {
          const info = Info.create({ status: 2, remainingCredits });
          assert.equal(Info.verify(info), null);
          assert.equal(Info.toObject(info, { longs: String }).remainingCredits, expected);
        });
    });

    it('should normalize metadata word pairs without mutating caller-created responses', () => {
      const metadata = { height: { low: 1, high: 0 }, timeMs: { low: -1, high: -1 } };
      const response = Response.create({ v0: { proof: {}, metadata } });
      assert.equal(Response.verify(response), null);
      const object = Response.toObject(response, { longs: String });
      assert.equal(object.v0.metadata.height, '1');
      assert.equal(object.v0.metadata.timeMs, '18446744073709551615');
      assert.deepEqual(metadata, { height: { low: 1, high: 0 }, timeMs: { low: -1, high: -1 } });
    });

    it('should project caller-created metadata consistently across enclosing RPCs', () => {
      const metadata = { height: { low: 1, high: 0 }, timeMs: { low: -1, high: -1 } };
      const Metadata = messages.ResponseMetadata;
      const IdentityV0 = messages.GetIdentityResponse.GetIdentityResponseV0;
      assert.equal(Metadata.verify(metadata), null);
      const direct = Metadata.toObject(metadata, { longs: String });
      const identity = IdentityV0.toObject(IdentityV0.create({ metadata }), { longs: String });
      const assetLock = V0.toObject(V0.create({ metadata }), { longs: String });
      assert.equal(direct.height, '1');
      assert.equal(direct.timeMs, '18446744073709551615');
      assert.deepEqual(identity.metadata, direct);
      assert.deepEqual(assetLock.metadata, direct);
      assert.deepEqual(metadata, { height: { low: 1, high: 0 }, timeMs: { low: -1, high: -1 } });
      // Normal wire decoding already produces Long instances; it must agree.
      const decoded = Metadata.decode(Metadata.encode(metadata).finish());
      assert.equal(protobuf.util.Long.isLong(decoded.height), true);
      assert.deepEqual(Metadata.toObject(decoded, { longs: String }), direct);
      const numeric = Metadata.create({ height: 2 ** 63, timeMs: 25 });
      const numericObject = Metadata.toObject(numeric, { longs: String });
      assert.equal(numericObject.height, '9223372036854775808');
      assert.equal(numericObject.timeMs, '25');
      assert.deepEqual(Metadata.toObject(Metadata.create(), { defaults: true, longs: String }), {
        height: '0', coreChainLockedHeight: 0, epoch: 0, timeMs: '0', protocolVersion: 0, chainId: '',
      });
    });

    it('should not promote inherited credits or result arms to own fields', () => {
      const info = Object.assign(Object.create({ remainingCredits: 0 }), { status: 1 });
      assert.equal(Object.hasOwn(Info.fromObject(info), 'remainingCredits'), false);
      [['assetLockOutpointInfo', { status: 1 }, 'proof', {}],
        ['proof', {}, 'assetLockOutpointInfo', { status: 3 }]]
        .forEach(([own, value, inherited, defaultValue]) => {
          const v0 = Object.assign(Object.create({ [inherited]: defaultValue }), { [own]: value });
          assert.equal(V0.verify(v0), null);
          const converted = V0.fromObject(v0);
          assert.equal(V0.verify(converted), null);
          assert.equal(Object.hasOwn(converted, inherited), false);
          assert.deepEqual(V0.encode(converted).finish(), V0.encode(v0).finish());
        });
    });

    it('should reject mismatched known-field wire types and retain valid bool encodings', () => {
      const RequestV0 = Request.GetAssetLockOutpointInfoRequestV0;
      // Every other legal wire type for prove (field 2) and outpoint (field 1).
      [[0x11, ...Buffer.alloc(8)], [0x12, 0], [0x13, 0x14],
        [0x15, ...Buffer.alloc(4)], [0x08, 0], [0x09, ...Buffer.alloc(8)],
        [0x0b, 0x0c], [0x0d, ...Buffer.alloc(4)]]
        .forEach((bytes) => assert.throws(() => RequestV0.decode(Buffer.from(bytes)), /wire type/));
      [[Request, [0x08, 0]], [Response, [0x08, 0]],
        [V0, [0x08, 0]], [Info, [0x0a, 0]], [messages.Proof, [0x0d, 0, 0, 0, 0]],
        [messages.ResponseMetadata, [0x0a, 0]]]
        .forEach(([Type, bytes]) => assert.throws(() => Type.decode(Buffer.from(bytes)), /wire type/));
      assert.equal(RequestV0.decode(Buffer.from([0x10, 0])).prove, false);
      assert.equal(RequestV0.decode(Buffer.from([0x10, 2])).prove, true);
      // Unknown fields retain normal skip semantics.
      assert.equal(RequestV0.decode(Buffer.from([0x1a, 1, 7, 0x10, 1])).prove, true);
      const rpc = getPlatformDefinition(0).service.getAssetLockOutpointInfo;
      assert.throws(() => rpc.requestDeserialize(Buffer.from([0x0a, 2, 0x12, 0])), /wire type/);
    });

    it('should preserve reader limits across bounded and sequential messages', () => {
      [[Request, { v0: { outpoint: Buffer.alloc(36), prove: true } }],
        [Request.GetAssetLockOutpointInfoRequestV0, { outpoint: Buffer.alloc(36), prove: true }],
        [Response, { v0: { assetLockOutpointInfo: { status: 3 }, metadata: { chainId: 'test' } } }],
        [V0, { proof: { signature: [1, 2] }, metadata: { height: 11 } }],
        [Info, { status: 2, remainingCredits: 25 }],
        [messages.Proof, { signature: [1, 2] }],
        [messages.ResponseMetadata, { height: 11, chainId: 'test' }]]
        .forEach(([Type, value]) => {
          const bytes = Buffer.from(Type.encode(value).finish());
          const reader = protobuf.Reader.create(Buffer.concat([bytes, bytes]));
          const limit = reader.len;
          for (let index = 1; index <= 2; index += 1) {
            const decoded = Type.decode(reader, bytes.length);
            assert.deepEqual(Buffer.from(Type.encode(decoded).finish()), bytes);
            assert.equal(reader.pos, index * bytes.length);
            assert.equal(reader.len, limit);
          }
          assert.throws(() => Type.decode(reader, bytes.length), RangeError);
          assert.equal(reader.len, limit);

          const failingReader = protobuf.Reader.create(Buffer.concat([bytes, bytes]));
          const failure = new Error('reader failure');
          failingReader.uint32 = () => { throw failure; };
          assert.throws(() => Type.decode(failingReader, bytes.length), failure);
          assert.equal(failingReader.len, limit);
        });
    });

    it('should decode and merge valid responses through the static service', async () => {
      const wire = responseWire(
        { proof: { grovedbProof: [1, 2] }, metadata: { height: '11' } },
        { proof: { signature: [3, 4] }, metadata: { timeMs: '22' } },
      );
      const service = messages.Platform.create((method, request, callback) => {
        if (!method) {
          return; // Service.end() closes the local transport.
        }
        assert.equal(method.name, 'getAssetLockOutpointInfo');
        assert.equal(Request.decode(request).v0.prove, true);
        callback(null, wire);
      });
      try {
        const response = await service.getAssetLockOutpointInfo({
          v0: { outpoint: Buffer.alloc(36), prove: true },
        });
        assert.deepEqual(Buffer.from(response.v0.proof.signature), Buffer.from([3, 4]));
        assert.equal(response.v0.metadata.height.toString(), '11');
        assert.equal(response.v0.metadata.timeMs.toString(), '22');
      } finally {
        service.end();
      }
    });

    it('should merge repeated request versions and respect explicitly encoded false', () => {
      const outpoint = Buffer.alloc(36, 7);
      [[{ outpoint }, { prove: true }], [{ prove: true }, { outpoint }]]
        .forEach((versions) => {
          const decoded = Request.decode(requestWire(...versions));
          assert.deepEqual(Buffer.from(decoded.v0.outpoint), outpoint);
          assert.equal(decoded.v0.prove, true);
        });
      const decoded = Request.decode(requestWire({ outpoint, prove: true }, { prove: false }));
      assert.deepEqual(Buffer.from(decoded.v0.outpoint), outpoint);
      assert.equal(decoded.v0.prove, false);
      const single = Request.decode(requestWire({ outpoint, prove: true }));
      assert.equal(single.v0.prove, true);
      assert.deepEqual(Buffer.from(single.v0.outpoint), outpoint);
    });

    it('should merge response versions without losing results or signed metadata fields', () => {
      const decoded = Response.decode(responseWire(
        { proof: { grovedbProof: [1, 2] }, metadata: { height: '11' } },
        { proof: { signature: [3, 4] }, metadata: { timeMs: '22' } },
      ));
      assert.deepEqual(Buffer.from(decoded.v0.proof.grovedbProof), Buffer.from([1, 2]));
      assert.deepEqual(Buffer.from(decoded.v0.proof.signature), Buffer.from([3, 4]));
      assert.equal(decoded.v0.metadata.height.toString(), '11');
      assert.equal(decoded.v0.metadata.timeMs.toString(), '22');
      assert.equal(Response.verify(decoded), null);
    });

    it('should merge repeated occurrences of the same result without losing explicit zero', () => {
      const decoded = Response.decode(responseWire(
        { assetLockOutpointInfo: { status: 2, remainingCredits: '25' } },
        { assetLockOutpointInfo: { remainingCredits: '0' } },
        { metadata: { height: '11' } },
      ));
      assert.equal(decoded.v0.assetLockOutpointInfo.status, 2);
      assert.equal(decoded.v0.assetLockOutpointInfo.remainingCredits.toString(), '0');
      assert.equal(decoded.v0.metadata.height.toString(), '11');
    });

    it('should select only the last result member on the wire and retain metadata', () => {
      const info = { assetLockOutpointInfo: { status: 3, remainingCredits: '0' } };
      const proof = { proof: { grovedbProof: [1, 2] } };
      const metadata = { metadata: { height: '11' } };
      [[info, proof], [proof, info]].forEach((results) => {
        const bytes = Buffer.concat([...results, metadata].map((part) => (
          Buffer.from(V0.encode(part).finish())
        )));
        const decoded = V0.decode(bytes);
        const selected = results[1] === proof ? 'proof' : 'assetLockOutpointInfo';
        assert.equal(decoded.result, selected);
        assert.equal(Object.hasOwn(decoded, selected), true);
        assert.equal(
Object.hasOwn(decoded, selected === 'proof' ? 'assetLockOutpointInfo' : 'proof'),
          false
);
        assert.equal(decoded.metadata.height.toString(), '11');
        assert.equal(V0.verify(decoded), null);
      });
      const switchedBack = Response.decode(responseWire(
info,
proof,
{ assetLockOutpointInfo: { status: 1 } }
));
      assert.equal(switchedBack.v0.result, 'assetLockOutpointInfo');
      assert.equal(Object.hasOwn(switchedBack.v0.assetLockOutpointInfo, 'remainingCredits'), false);
    });
  });
});

[['node', nodeMessages], ['web', webMessages]].forEach(([name, messages]) => {
  const Response = messages.GetAssetLockOutpointInfoResponse;
  const Info = Response.AssetLockOutpointInfo;
  const V0 = Response.GetAssetLockOutpointInfoResponseV0;

  describe(`asset-lock JSPB (${name})`, () => {
    it('should merge repeated v0 messages at the JSPB wire boundary', () => {
      const requestWire = Buffer.from([
        0x0a, 0x26, 0x0a, 0x24, ...Buffer.alloc(36, 7),
        0x0a, 0x02, 0x10, 0x01,
      ]);
      const request = messages.GetAssetLockOutpointInfoRequest.deserializeBinary(requestWire);
      assert.equal(request.getV0().getProve(), true);
      assert.equal(request.getV0().getOutpoint_asU8().length, 36);

      const responseWire = Buffer.from([
        0x0a, 0x06, 0x0a, 0x04, 0x08, 0x02, 0x10, 0x19,
        0x0a, 0x04, 0x1a, 0x02, 0x08, 0x01,
      ]);
      const response = messages.GetAssetLockOutpointInfoResponse.deserializeBinary(responseWire);
      assert.equal(response.getV0().getAssetLockOutpointInfo().getStatus(), 2);
      assert.equal(response.getV0().getAssetLockOutpointInfo().getRemainingCredits(), '25');
      assert.equal(response.getV0().getMetadata().getHeight(), '1');

      const rpc = getPlatformDefinition(0).service.getAssetLockOutpointInfo;
      const rpcRequest = rpc.requestDeserialize(requestWire);
      assert.equal(rpcRequest.v0.prove, true);
      assert.equal(rpcRequest.v0.outpoint.length, 36);
      const rpcResponse = rpc.responseDeserialize(responseWire);
      assert.equal(rpcResponse.v0.assetLockOutpointInfo.status, 'PARTIALLY_CONSUMED');
      assert.equal(rpcResponse.v0.assetLockOutpointInfo.remainingCredits, '25');
      assert.equal(rpcResponse.v0.metadata.height, '1');
    });

    it('should distinguish absent optional credits from explicit zero in object projections', () => {
      const info = new Info();
      info.setStatus(Response.Status.NOT_PRESENT);
      assert.equal(info.hasRemainingCredits(), false);
      assert.equal(info.toObject().remainingCredits, undefined);
      assert.equal(Info.deserializeBinary(info.serializeBinary()).hasRemainingCredits(), false);
      info.setRemainingCredits('0');
      assert.equal(info.hasRemainingCredits(), true);
      assert.equal(info.toObject().remainingCredits, '0');
      assert.equal(Info.deserializeBinary(info.serializeBinary()).hasRemainingCredits(), true);
    });

    it('should not clear the selected result when null clears its sibling', () => {
      const v0 = new V0();
      v0.setAssetLockOutpointInfo(new Info());
      v0.setProof(null);
      assert.equal(v0.hasAssetLockOutpointInfo(), true);
      assert.equal(v0.hasProof(), false);
      v0.setProof(new messages.Proof());
      assert.equal(v0.hasAssetLockOutpointInfo(), false);
      assert.equal(v0.hasProof(), true);
      v0.setAssetLockOutpointInfo(null);
      assert.equal(v0.hasProof(), true);
      assert.equal(V0.deserializeBinary(v0.serializeBinary()).hasProof(), true);
      v0.setProof(null);
      assert.equal(v0.getResultCase(), V0.ResultCase.RESULT_NOT_SET);
    });
  });
});

describe('asset-lock Node RPC construction', () => {
  it('should capture the merge-aware response decoder in the constructed unary method', () => {
    const Platform = getPlatformDefinition(0);
    let deserializeResponse;
    const stopBeforeTransport = new Error('stop before transport');
    const client = new Platform('unused', grpc.credentials.createInsecure(), {
      // grpc-js captures the base request function too; use its pre-transport hook.
      channelOverride: { close() {} },
      callInvocationTransformer({ methodDefinition }) {
        assert.equal(methodDefinition.path, '/org.dash.platform.dapi.v0.Platform/getAssetLockOutpointInfo');
        deserializeResponse = methodDefinition.responseDeserialize;
        throw stopBeforeTransport;
      },
    });
    try {
      assert.throws(() => client.getAssetLockOutpointInfo({}, () => {}), stopBeforeTransport);
      const Response = platformMessages.GetAssetLockOutpointInfoResponse;
      const wire = Buffer.concat([
        Buffer.from(Response.encode({
          v0: { assetLockOutpointInfo: { status: 2, remainingCredits: 25 } },
        }).finish()),
        Buffer.from(Response.encode({ v0: { metadata: { height: 11 } } }).finish()),
      ]);
      const response = deserializeResponse(wire);
      assert.equal(response.v0.assetLockOutpointInfo.status, 'PARTIALLY_CONSUMED');
      assert.equal(response.v0.assetLockOutpointInfo.remainingCredits, '25');
      assert.equal(response.v0.metadata.height, '11');
    } finally {
      client.close();
    }
  });

  it('should validate truncated messages before calling either static decoder', function it() {
    const messages = require('../../clients/platform/v0/nodejs/platform_pbjs')
      .org.dash.platform.dapi.v0;
    const requestDecode = this.sinon.spy(messages.GetAssetLockOutpointInfoRequest, 'decode');
    const responseDecode = this.sinon.spy(messages.GetAssetLockOutpointInfoResponse, 'decode');
    const rpc = getPlatformDefinition(0).service.getAssetLockOutpointInfo;
    const request = platformMessages.GetAssetLockOutpointInfoRequest.encode({
      v0: { outpoint: Buffer.alloc(36), prove: true },
    }).finish();
    const response = platformMessages.GetAssetLockOutpointInfoResponse.encode({
      v0: { proof: { grovedbProof: Buffer.from([1, 2]) }, metadata: { height: 11 } },
    }).finish();
    assert.throws(() => rpc.requestDeserialize(request.subarray(0, -1)), RangeError);
    assert.throws(() => rpc.responseDeserialize(response.subarray(0, -1)), RangeError);

    // The nested payload length must not cross the enclosing v0 boundary,
    // even when the enclosing top-level message has more bytes available.
    const requestCrossingV0 = Buffer.from([
      0x0a, 0x04, 0x0a, 0x04, 0x01, 0x02, 0x10, 0x01,
    ]);
    const responseCrossingV0 = Buffer.from([
      0x0a, 0x04, 0x0a, 0x04, 0x08, 0x02, 0x18, 0x01,
    ]);
    assert.throws(() => rpc.requestDeserialize(requestCrossingV0), RangeError);
    assert.throws(() => rpc.responseDeserialize(responseCrossingV0), RangeError);

    const unterminatedCredits = Buffer.from([
      0x0a, 0x07, 0x0a, 0x05, 0x10, 0x80, 0x80, 0x80, 0x80, 0x80,
    ]);
    const unterminatedMetadata = Buffer.from([
      0x0a, 0x0c, 0x0a, 0x03, 0x10, 0x80, 0x00,
      0x1a, 0x05, 0x08, 0x80, 0x80, 0x80, 0x80,
    ]);
    const unterminatedTimeMs = Buffer.from([
      0x0a, 0x0c, 0x0a, 0x03, 0x10, 0x80, 0x00,
      0x1a, 0x05, 0x20, 0x80, 0x80, 0x80, 0x80,
    ]);
    const terminatedMetadata = Buffer.from([
      0x0a, 0x11, 0x0a, 0x03, 0x10, 0x80, 0x00,
      0x1a, 0x0a, 0x08, 0x80, 0x80, 0x80, 0x00,
      0x20, 0x80, 0x80, 0x80, 0x00,
    ]);
    assert.throws(() => platformMessages.GetAssetLockOutpointInfoResponse.decode(unterminatedCredits), /unterminated uint64/);
    assert.throws(() => platformMessages.GetAssetLockOutpointInfoResponse.decode(unterminatedMetadata), /unterminated uint64/);
    assert.throws(() => platformMessages.GetAssetLockOutpointInfoResponse.decode(unterminatedTimeMs), /unterminated uint64/);
    assert.throws(() => rpc.responseDeserialize(unterminatedCredits), RangeError);
    const validResponse = rpc.responseDeserialize(terminatedMetadata);
    assert.equal(validResponse.v0.assetLockOutpointInfo.remainingCredits, '0');
    assert.equal(validResponse.v0.metadata.height, '0');
    assert.equal(requestDecode.callCount, 0);
    assert.equal(responseDecode.callCount, 1);
  });
});
