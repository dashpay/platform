module.exports = {
  preset: '@react-native/jest-preset',
  setupFiles: ['<rootDir>/jest/setup.js'],
  // The package's sources, as Metro bundles them; `lib/` is built only for
  // packing. Its native module is mocked in each test.
  moduleNameMapper: {
    '^@dashevo/react-native-sdk$': '<rootDir>/../src/index.ts',
  },
  // A test here renders the whole app and drives it through many screens:
  // seconds on a developer's machine, and more than Jest's default of 5 s on
  // a CI runner that runs a test file per core.
  testTimeout: 60_000,
  testPathIgnorePatterns: [
    '/node_modules/',
    '<rootDir>/android/',
    '<rootDir>/ios/',
  ],
};
