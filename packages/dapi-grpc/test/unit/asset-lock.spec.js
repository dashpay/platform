const assert = require('node:assert/strict');
const { execFileSync } = require('node:child_process');
const path = require('node:path');
const nodeMessages = require('../../clients/platform/v0/nodejs/platform_protoc');
const webMessages = require('../../clients/platform/v0/web/platform_pb');
const platformMessages = require('../../clients/platform/v0/nodejs/platform_pbjs')
  .org.dash.platform.dapi.v0;
const driveMessages = require('../../clients/drive/v0/nodejs/drive_pbjs')
  .org.dash.platform.dapi.v0;
const getPlatformDefinition = require('../../lib/getPlatformDefinition');

it('should decode each PBJS copy in an isolated module context', () => {
  [
    path.resolve(__dirname, '../../clients/platform/v0/nodejs/platform_pbjs.js'),
    path.resolve(__dirname, '../../clients/drive/v0/nodejs/drive_pbjs.js'),
  ].forEach((modulePath) => {
    execFileSync(process.execPath, ['-e', `
      const messages = require(${JSON.stringify(modulePath)}).org.dash.platform.dapi.v0;
      const wire = Buffer.from([0x0a, 0x02, 0x0a, 0x00, 0x0a, 0x02, 0x10, 0x01]);
      const decoded = messages.GetAssetLockOutpointInfoRequest.decode(wire);
      if (!decoded.v0.prove) process.exit(1);
    `]);
  });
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
