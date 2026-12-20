const path = require('path');
const { getDefaultConfig, mergeConfig } = require('@react-native/metro-config');

// The package this app exercises is the folder above, installed as `file:..`
// (a symlink in node_modules). Metro bundles its TypeScript sources (the
// `react-native` field of its package.json), so it has to watch that folder.
const sdkRoot = path.resolve(__dirname, '..');

const escapeForRegExp = value => value.replace(/[/\\^$*+?.()|[\]{}]/g, '\\$&');
const underSdkRoot = folder =>
  new RegExp(`^${escapeForRegExp(path.join(sdkRoot, folder))}([/\\\\].*)?$`);

/**
 * Metro configuration
 * https://reactnative.dev/docs/metro
 *
 * @type {import('@react-native/metro-config').MetroConfig}
 */
const config = {
  watchFolders: [sdkRoot],
  resolver: {
    // Of the package, only `src/` and `package.json` are bundled. Its own
    // node_modules (its devDependencies, among them a second React and React
    // Native) must never be: with them out of Metro's view, the package's
    // `import ... from 'react-native'` resolves to this app's copy below.
    blockList: [
      underSdkRoot('node_modules'),
      underSdkRoot('ios'),
      underSdkRoot('android'),
      underSdkRoot('lib'),
      underSdkRoot('.codegen'),
      underSdkRoot('tests'),
      underSdkRoot('scripts'),
    ],
    nodeModulesPaths: [path.resolve(__dirname, 'node_modules')],
  },
};

module.exports = mergeConfig(getDefaultConfig(__dirname), config);
