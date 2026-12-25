/**
 * e2e/ios-simulator.js: the simulator it picks for the smoke test, and its
 * time limit, which keeps a hung simctl from holding a CI job until the
 * job's own timeout. Runs without Xcode: only `sleep`, `sh` and `echo`.
 *
 * @format
 */

const {
  CommandTimeoutError,
  matchingUdids,
  pickDeviceType,
  pickRuntime,
  run,
} = require('../e2e/ios-simulator');

const runtime = (version, extra = {}) => ({
  name: `iOS ${version}`,
  platform: 'iOS',
  version,
  identifier: `com.apple.CoreSimulator.SimRuntime.iOS-${version.replace(
    '.',
    '-',
  )}`,
  isAvailable: true,
  supportedDeviceTypes: [],
  ...extra,
});

const deviceType = (name, productFamily = 'iPhone') => ({
  name,
  productFamily,
  identifier: `com.apple.CoreSimulator.SimDeviceType.${name.replace(
    / /g,
    '-',
  )}`,
});

test('should pick the newest available iOS runtime at or above iOS 18', () => {
  const picked = pickRuntime([
    runtime('17.5'),
    runtime('18.2'),
    runtime('26.1', { isAvailable: false }),
    runtime('18.10'),
    { ...runtime('26.0'), platform: 'watchOS', name: 'watchOS 26.0' },
  ]);
  expect(picked.version).toBe('18.10');
});

test('should read the platform from the name of a runtime without one', () => {
  const { platform, ...withoutPlatform } = runtime('18.4');
  expect(platform).toBe('iOS');
  expect(pickRuntime([withoutPlatform]).version).toBe('18.4');
});

test('should refuse when no iOS 18 or later runtime is available', () => {
  expect(() => pickRuntime([runtime('17.5')])).toThrow(
    /No available iOS 18\.0 or later simulator runtime \(found: iOS 17\.5\)/,
  );
});

test('should prefer the listed iPhones, then any iPhone the runtime supports', () => {
  const types = [
    deviceType('iPad Pro', 'iPad'),
    deviceType('iPhone SE (3rd generation)'),
    deviceType('iPhone 15'),
    deviceType('iPhone 16e'),
  ];
  expect(pickDeviceType(runtime('18.2'), types).name).toBe('iPhone 16e');

  const supportsOnly = (...names) =>
    runtime('18.2', {
      supportedDeviceTypes: types.filter(type => names.includes(type.name)),
    });
  expect(
    pickDeviceType(supportsOnly('iPad Pro', 'iPhone 15'), types).name,
  ).toBe('iPhone 15');
  expect(
    pickDeviceType(
      supportsOnly('iPad Pro', 'iPhone SE (3rd generation)'),
      types,
    ).name,
  ).toBe('iPhone SE (3rd generation)');
  expect(() => pickDeviceType(supportsOnly('iPad Pro'), types)).toThrow(
    /No iPhone device type/,
  );
});

test('should find a simulator to delete by its UDID or by its name', () => {
  const devices = {
    'com.apple.CoreSimulator.SimRuntime.iOS-18-2': [
      { udid: 'A', name: 'RNExampleSmoke-1-1' },
      { udid: 'B', name: 'iPhone 16' },
    ],
    'com.apple.CoreSimulator.SimRuntime.iOS-26-1': [
      { udid: 'C', name: 'RNExampleSmoke-1-1' },
    ],
  };
  expect(matchingUdids(devices, 'RNExampleSmoke-1-1')).toStrictEqual([
    'A',
    'C',
  ]);
  expect(matchingUdids(devices, 'B')).toStrictEqual(['B']);
  expect(matchingUdids(devices, 'RNExampleSmoke-2-1')).toStrictEqual([]);
});

test('should return what a command writes', () => {
  expect(run('echo', ['ready'], 10)).toBe('ready\n');
});

test('should fail on a non-zero exit', () => {
  expect(() => run('sh', ['-c', 'exit 3'], 10)).toThrow(
    'sh -c exit 3 exited with 3',
  );
});

test('should kill a command that runs past its limit and say so', () => {
  const started = Date.now();
  expect(() => run('sleep', ['30'], 1)).toThrow(CommandTimeoutError);
  expect(() => run('sleep', ['30'], 1)).toThrow(
    /sleep 30 did not end within 1 s and was killed/,
  );
  expect(Date.now() - started).toBeLessThan(10000);
});
