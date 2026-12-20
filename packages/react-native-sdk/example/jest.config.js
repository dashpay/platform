module.exports = {
  preset: '@react-native/jest-preset',
  setupFiles: ['<rootDir>/jest/setup.js'],
  // The package's sources, as Metro bundles them; `lib/` is built only for
  // packing. Its native module is mocked in each test.
  moduleNameMapper: {
    '^@dashevo/react-native-sdk$': '<rootDir>/../src/index.ts',
  },
  testPathIgnorePatterns: [
    '/node_modules/',
    '<rootDir>/android/',
    '<rootDir>/ios/',
  ],
};
