const assert = require('node:assert/strict');
const nodeMessages = require('../../clients/platform/v0/nodejs/platform_protoc');
const webMessages = require('../../clients/platform/v0/web/platform_pb');
const protobufMessages = require('../../clients/platform/v0/nodejs/platform_pbjs');
const driveMessages = require('../../clients/drive/v0/nodejs/drive_pbjs');

describe('finalized epoch archive fees', () => {
  const legacy = Buffer.from([0x08, 1]);
  const zeroFees = Buffer.from([...legacy, 0x70, 0, 0x78, 0]);
  const withFees = Buffer.from([
    ...legacy,
    0x70, 0x81, 0x80, 0x80, 0x80, 0x80, 0x80, 0x80, 0x10, // field 14, 2^53 + 1
    0x78, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0x01, // field 15, 2^64 - 1
  ]);

  function epochType(messages) {
    return messages.GetFinalizedEpochInfosResponse.GetFinalizedEpochInfosResponseV0.FinalizedEpochInfo;
  }

  [
    [legacy, false, '0', '0'],
    [zeroFees, true, '0', '0'],
    [withFees, true, '9007199254740993', '18446744073709551615'],
  ].forEach(([wire, present, distributed, created]) => {
    it(`should preserve ${present ? 'V1' : 'V0'} with ${distributed} distributed and ${created} created`, () => {
      [nodeMessages, webMessages].forEach((messages) => {
        const epoch = epochType(messages).deserializeBinary(wire);
        assert.equal(epoch.getTotalDistributedArchiveFees(), distributed);
        assert.equal(epoch.getTotalCreatedArchiveFees(), created);
        assert.deepEqual(Buffer.from(epoch.serializeBinary()), wire);
        assert.equal(epoch.hasTotalDistributedArchiveFees(), present);
        assert.equal(epoch.hasTotalCreatedArchiveFees(), present);
      });
      [protobufMessages, driveMessages].forEach((messages) => {
        const Epoch = epochType(messages.org.dash.platform.dapi.v0);
        const epoch = Epoch.decode(wire);
        assert.equal(Object.hasOwn(epoch, 'totalDistributedArchiveFees'), present);
        assert.equal(Object.hasOwn(epoch, 'totalCreatedArchiveFees'), present);
        assert.equal(epoch.totalDistributedArchiveFees.toString(), distributed);
        assert.equal(epoch.totalCreatedArchiveFees.toString(), created);
        assert.deepEqual(Buffer.from(Epoch.encode(epoch).finish()), wire);
      });
    });
  });
});
