const path = require('path');
const { getDefaultConfig, mergeConfig } = require('@react-native/metro-config');

// The package this app exercises is the folder above, installed as `file:..`
// (a symlink in node_modules). Metro bundles its TypeScript sources (the
// `react-native` field of its package.json), so it has to watch that folder:
// watching only its `src/` leaves `package.json` out of Metro's file map and
// the package does not resolve.
const sdkRoot = path.resolve(__dirname, '..');
const defaultConfig = getDefaultConfig(__dirname);

const escapeForRegExp = value => value.replace(/[/\\^$*+?.()|[\]{}]/g, '\\$&');
const under = (root, folder) =>
  new RegExp(`^${escapeForRegExp(path.join(root, folder))}([/\\\\].*)?$`);

/**
 * Metro configuration
 * https://reactnative.dev/docs/metro
 *
 * @type {import('@react-native/metro-config').MetroConfig}
 */
const config = {
  watchFolders: [sdkRoot],
  resolver: {
    blockList: [
      // React Native's own (test folders).
      ...[].concat(defaultConfig.resolver.blockList ?? []),
      // Of the package, only `src/` and `package.json` are bundled. Its own
      // node_modules (its devDependencies, among them a second React and
      // React Native) must never be: with them out of Metro's view, the
      // package's `import ... from 'react-native'` resolves to this app's
      // copy below.
      under(sdkRoot, 'node_modules'),
      under(sdkRoot, 'ios'),
      under(sdkRoot, 'android'),
      under(sdkRoot, 'lib'),
      under(sdkRoot, '.codegen'),
      under(sdkRoot, 'tests'),
      under(sdkRoot, 'scripts'),
      // This app's native installs and build output hold no JavaScript.
      // Its own node_modules stays: everything resolves from it.
      under(__dirname, 'ios/Pods'),
      under(__dirname, 'ios/build'),
      under(__dirname, 'android/build'),
      under(__dirname, 'android/app/build'),
      under(__dirname, 'android/app/.cxx'),
      under(__dirname, 'android/.gradle'),
      under(__dirname, 'android/.kotlin'),
    ],
    nodeModulesPaths: [path.resolve(__dirname, 'node_modules')],
  },
};

module.exports = mergeConfig(defaultConfig, config);
