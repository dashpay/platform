/* global jest */
const fs = require('fs');
const path = require('path');

// SafeAreaProvider renders nothing until native reports the insets; its own
// mock reports fixed ones.
jest.mock(
  'react-native-safe-area-context',
  () => require('react-native-safe-area-context/jest/mock').default,
);

// Every native module of the package (`src/Native<Module>.ts`) is replaced by
// its mock from `nativeDashSdkMock.ts`, in every test file: a module an area
// adds is mocked without editing a test.
const SRC = path.join(__dirname, '..', '..', 'src');
for (const file of fs.readdirSync(SRC)) {
  const match = /^Native([A-Za-z]+)\.ts$/.exec(file);
  if (match !== null) {
    const moduleName = match[1];
    jest.doMock(path.join(SRC, file.replace(/\.ts$/, '')), () => ({
      __esModule: true,
      default: require('./nativeDashSdkMock').nativeModuleOf(moduleName),
    }));
  }
}
