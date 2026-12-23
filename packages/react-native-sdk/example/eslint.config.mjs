// The template's React Native rules, as a flat config. This file is found
// before the package's own eslint.config.mjs one folder up, which ignores
// this folder.
import reactNativeConfig from '@react-native/eslint-config/flat';

export default [
  {
    ignores: ['node_modules/**', 'android/**', 'ios/**', 'coverage/**'],
  },
  ...reactNativeConfig,
];
