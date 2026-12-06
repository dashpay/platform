const grpc = require('@grpc/grpc-js');
const protoLoader = require('@grpc/proto-loader');

const lodashGet = require('lodash/get');

/**
 * Load GRPC package definition
 *
 * @param {string} protoPath
 * @param {string} [namespace]
 * @param {string[]} [includeDirs=[]]
 * @param {function(Object): Object} [transformDefinition=definition => definition]
 * @return {*}
 */
function loadPackageDefinition(
  protoPath,
  namespace = undefined,
  includeDirs = [],
  transformDefinition = (definition) => definition,
) {
  const definition = protoLoader.loadSync(protoPath, {
    keepCase: false,
    longs: String,
    enums: String,
    bytes: Uint8Array,
    defaults: true,
    includeDirs,
  });

  // grpc-js captures method codecs when constructing clients, so transform them first.
  const packageDefinition = grpc.loadPackageDefinition(transformDefinition(definition));

  if (namespace) {
    return lodashGet(packageDefinition, namespace);
  }

  return packageDefinition;
}

module.exports = loadPackageDefinition;
