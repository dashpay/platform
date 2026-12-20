/* global jest */
// SafeAreaProvider renders nothing until native reports the insets; its own
// mock reports fixed ones.
jest.mock(
  'react-native-safe-area-context',
  () => require('react-native-safe-area-context/jest/mock').default,
);
