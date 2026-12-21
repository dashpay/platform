// Unit tests run in Node against a mock of `react-native` (tests/react-native-mock.ts).
// ts-jest type-checks them against the real react-native types.
module.exports = {
  preset: 'ts-jest',
  testEnvironment: 'node',
  roots: ['<rootDir>/tests'],
  moduleNameMapper: {
    '^react-native$': '<rootDir>/tests/react-native-mock.ts',
  },
};
