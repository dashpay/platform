const assert = require('node:assert/strict');
const nodeMessages = require('../../clients/platform/v0/nodejs/platform_protoc');
const webMessages = require('../../clients/platform/v0/web/platform_pb');
const protobufMessages = require('../../clients/platform/v0/nodejs/platform_pbjs');
const driveMessages = require('../../clients/drive/v0/nodejs/drive_pbjs');

describe('BroadcastStateTransitionRequest', () => {
  const NodeRequest = nodeMessages.BroadcastStateTransitionRequest;
  const WebRequest = webMessages.BroadcastStateTransitionRequest;
  const PlatformRequest = protobufMessages.org.dash.platform.dapi.v0.BroadcastStateTransitionRequest;
  const DriveRequest = driveMessages.org.dash.platform.dapi.v0.BroadcastStateTransitionRequest;

  [Buffer.alloc(0), Buffer.from([3, 4])].forEach((witness) => {
    it(`should preserve a ${witness.length ? 'split' : 'legacy'} broadcast across clients`, () => {
      const request = new NodeRequest();
      request.setStateTransition(Buffer.from([1, 2]));
      request.setWitness(witness);
      const wire = Buffer.from(request.serializeBinary());
      assert.deepEqual(wire, Buffer.from(witness.length ? [10, 2, 1, 2, 18, 2, 3, 4] : [10, 2, 1, 2]));
      const web = WebRequest.deserializeBinary(wire);
      assert.deepEqual(Buffer.from(web.getWitness_asU8()), witness);
      const platform = PlatformRequest.decode(web.serializeBinary());
      const drive = DriveRequest.decode(PlatformRequest.encode(platform).finish());
      assert.deepEqual(Buffer.from(DriveRequest.encode(drive).finish()), wire);
    });
  });
});
