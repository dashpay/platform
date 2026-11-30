const path = require('path');

const { loadPackageDefinition } = require('@dashevo/grpc-common');

function getPlatformDefinition(version) {
  const protoPath = path.join(__dirname, `../protos/platform/v${version}/platform.proto`);
  const definition = loadPackageDefinition(
    protoPath,
    `org.dash.platform.dapi.v${version}.Platform`,
  );

  // @grpc/proto-loader's reflection decoder replaces repeated occurrences of a
  // singular embedded message before PromiseClient interceptors can see them.
  // Use the checked-in static decoder for this query so non-canonical but valid
  // wire encodings retain protobuf merge and oneof semantics at the RPC boundary.
  if (version === 0 && definition.service.getAssetLockOutpointInfo) {
    const messages = require('../clients/platform/v0/nodejs/platform_pbjs')
      .org.dash.platform.dapi.v0;
    const Request = messages.GetAssetLockOutpointInfoRequest;
    const Response = messages.GetAssetLockOutpointInfoResponse;
    const conversionOptions = {
      bytes: Uint8Array,
      defaults: true,
      enums: String,
      longs: String,
    };
    definition.service.getAssetLockOutpointInfo.requestDeserialize = (bytes) => (
      Request.toObject(Request.decode(bytes), conversionOptions)
    );
    definition.service.getAssetLockOutpointInfo.responseDeserialize = (bytes) => (
      Response.toObject(Response.decode(bytes), conversionOptions)
    );
  }

  return definition;
}

module.exports = getPlatformDefinition;
