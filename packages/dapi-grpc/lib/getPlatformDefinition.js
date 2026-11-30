const path = require('path');

const { loadPackageDefinition } = require('@dashevo/grpc-common');

function getPlatformDefinition(version) {
  const protoPath = path.join(__dirname, `../protos/platform/v${version}/platform.proto`);
  const namespace = `org.dash.platform.dapi.v${version}.Platform`;
  const transformDefinition = version === 0 ? (definition) => {
    const method = definition[namespace]?.getAssetLockOutpointInfo;
    if (!method) {
      return definition;
    }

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
    const protoLoaderRequestDeserialize = method.requestDeserialize;
    const protoLoaderResponseDeserialize = method.responseDeserialize;

    // Validate with proto-loader first so its bounded reader rejects malformed
    // nested lengths. The checked-in static decoder then supplies protobuf merge
    // and oneof semantics for valid non-canonical repeated embedded messages.
    method.requestDeserialize = (bytes) => {
      protoLoaderRequestDeserialize(bytes);
      return Request.toObject(Request.decode(bytes), conversionOptions);
    };
    method.responseDeserialize = (bytes) => {
      protoLoaderResponseDeserialize(bytes);
      return Response.toObject(Response.decode(bytes), conversionOptions);
    };
    return definition;
  } : undefined;

  return loadPackageDefinition(protoPath, namespace, [], transformDefinition);
}

module.exports = getPlatformDefinition;
