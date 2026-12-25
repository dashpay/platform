#!/usr/bin/env node
/**
 * The iOS simulator of the smoke test, through `xcrun simctl`, with a time
 * limit on every command. A CoreSimulator that does not match the installed
 * Xcode makes simctl hang instead of failing, so each command is killed when
 * its limit passes and the step fails with a message that says so.
 *
 *   node e2e/ios-simulator.js preflight
 *   node e2e/ios-simulator.js create <name>        prints the new device's UDID
 *   node e2e/ios-simulator.js boot <udid>
 *   node e2e/ios-simulator.js install <udid> <app>
 *   node e2e/ios-simulator.js logs <udid> <file>   never fails
 *   node e2e/ios-simulator.js delete <device>      never fails
 *
 * `<udid>` may be `booted` for the one booted simulator. `delete` takes a
 * UDID or a name and removes every simulator that has it, so a `create`
 * killed before it printed its UDID leaves nothing behind either. Node
 * built-ins only.
 */
'use strict';

const { spawnSync } = require('child_process');
const fs = require('fs');

/** The package's minimum iOS (its README): the simulator runs it or later. */
const MINIMUM_IOS = [18, 0];

/** Device types tried first, in order; any other iPhone after them. */
const PREFERRED_DEVICES = ['iPhone 16', 'iPhone 16e', 'iPhone 17'];

/** Seconds each kind of command may take. */
const LIMITS = {
  firstLaunchStatus: 60,
  list: 60,
  create: 120,
  boot: 180,
  bootStatus: 600,
  install: 300,
  logs: 180,
  shutdown: 120,
  delete: 120,
};

class CommandTimeoutError extends Error {}

/**
 * Runs `command` and returns what it wrote to stdout. Throws when it exits
 * with a status other than 0, and when it runs longer than `seconds`, after
 * killing it.
 */
function run(command, args, seconds, { stdout = 'pipe' } = {}) {
  const shown = [command, ...args].join(' ');
  const result = spawnSync(command, args, {
    encoding: 'utf8',
    timeout: seconds * 1000,
    killSignal: 'SIGKILL',
    maxBuffer: 64 * 1024 * 1024,
    stdio: ['ignore', stdout, 'inherit'],
  });
  if (result.error && result.error.code === 'ETIMEDOUT') {
    throw new CommandTimeoutError(
      `${shown} did not end within ${seconds} s and was killed. A simctl ` +
        'that hangs is usually a CoreSimulator that does not match this ' +
        'Xcode: run `sudo xcodebuild -runFirstLaunch` on the machine.',
    );
  }
  if (result.error) {
    throw result.error;
  }
  if (result.status !== 0) {
    throw new Error(
      `${shown} exited with ${result.status ?? `signal ${result.signal}`}`,
    );
  }
  return result.stdout ?? '';
}

function simctl(args, seconds, options) {
  return run('xcrun', ['simctl', ...args], seconds, options);
}

function simctlList(kind) {
  return JSON.parse(simctl(['list', kind, '--json'], LIMITS.list))[kind];
}

function parseVersion(text) {
  return String(text)
    .split('.')
    .map(part => Number.parseInt(part, 10) || 0);
}

function compareVersions(a, b) {
  for (let i = 0; i < Math.max(a.length, b.length); i += 1) {
    const difference = (a[i] ?? 0) - (b[i] ?? 0);
    if (difference !== 0) {
      return difference;
    }
  }
  return 0;
}

/** The newest available iOS runtime at or above {@link MINIMUM_IOS}. */
function pickRuntime(runtimes) {
  const usable = runtimes
    .filter(runtime => {
      const platform = runtime.platform ?? String(runtime.name).split(' ')[0];
      return (
        platform === 'iOS' &&
        runtime.isAvailable === true &&
        compareVersions(parseVersion(runtime.version), MINIMUM_IOS) >= 0
      );
    })
    .sort((a, b) =>
      compareVersions(parseVersion(b.version), parseVersion(a.version)),
    );
  if (usable.length === 0) {
    throw new Error(
      `No available iOS ${MINIMUM_IOS.join('.')} or later simulator runtime ` +
        `(found: ${
          runtimes.map(runtime => runtime.name).join(', ') || 'none'
        })`,
    );
  }
  return usable[0];
}

/** An iPhone device type `runtime` supports, a preferred one when it has one. */
function pickDeviceType(runtime, deviceTypes) {
  const supported = new Set(
    (runtime.supportedDeviceTypes ?? []).map(type => type.identifier),
  );
  const candidates = deviceTypes.filter(
    type => supported.size === 0 || supported.has(type.identifier),
  );
  const isIPhone = type =>
    type.productFamily === 'iPhone' || String(type.name).startsWith('iPhone');
  const preferred = PREFERRED_DEVICES.map(name =>
    candidates.find(type => type.name === name),
  ).find(type => type !== undefined);
  const chosen =
    preferred ??
    candidates.find(type => isIPhone(type) && !type.name.includes('SE')) ??
    candidates.find(isIPhone);
  if (chosen === undefined) {
    throw new Error(`No iPhone device type for ${runtime.name}`);
  }
  return chosen;
}

function preflight() {
  // 0 once Xcode's first-launch setup, CoreSimulator among it, is installed
  // for this Xcode. Anything else (69 when it is missing) means simctl would
  // hang.
  const result = spawnSync('xcodebuild', ['-checkFirstLaunchStatus'], {
    timeout: LIMITS.firstLaunchStatus * 1000,
    killSignal: 'SIGKILL',
    stdio: 'inherit',
  });
  if (result.error && result.error.code === 'ETIMEDOUT') {
    throw new CommandTimeoutError(
      'xcodebuild -checkFirstLaunchStatus did not end within ' +
        `${LIMITS.firstLaunchStatus} s and was killed`,
    );
  }
  if (result.error) {
    throw result.error;
  }
  if (result.status !== 0) {
    throw new Error(
      `xcodebuild -checkFirstLaunchStatus exited with ${result.status}: ` +
        "this Xcode's first-launch setup is not installed, and simctl hangs " +
        'until it is. Run `sudo xcodebuild -runFirstLaunch` on the machine.',
    );
  }
  const runtime = pickRuntime(simctlList('runtimes'));
  console.error(`simctl answers; newest usable runtime: ${runtime.name}`);
}

function create(name) {
  const runtime = pickRuntime(simctlList('runtimes'));
  const deviceType = pickDeviceType(runtime, simctlList('devicetypes'));
  const udid = simctl(
    ['create', name, deviceType.identifier, runtime.identifier],
    LIMITS.create,
  ).trim();
  console.error(
    `Created ${name} (${udid}): ${deviceType.name} on ${runtime.name}`,
  );
  console.log(udid);
}

function boot(udid) {
  simctl(['boot', udid], LIMITS.boot, { stdout: 'inherit' });
  simctl(['bootstatus', udid, '-b'], LIMITS.bootStatus, { stdout: 'inherit' });
}

function install(udid, app) {
  simctl(['install', udid, app], LIMITS.install, { stdout: 'inherit' });
}

function logs(udid, file) {
  try {
    const text = simctl(
      [
        'spawn',
        udid,
        'log',
        'show',
        '--last',
        '30m',
        '--style',
        'compact',
        '--predicate',
        'process == "DashSdkExample"',
      ],
      LIMITS.logs,
    );
    fs.writeFileSync(file, text);
  } catch (error) {
    console.error(`Could not save the simulator log: ${error.message}`);
  }
}

/** The UDIDs of the simulators whose UDID or name is `device`. */
function matchingUdids(devicesByRuntime, device) {
  return Object.values(devicesByRuntime)
    .flat()
    .filter(entry => entry.udid === device || entry.name === device)
    .map(entry => entry.udid);
}

function remove(device) {
  let udids;
  try {
    udids = matchingUdids(simctlList('devices'), device);
  } catch (error) {
    console.error(`Ignored: ${error.message}`);
    return;
  }
  if (udids.length === 0) {
    console.error(`No simulator ${device} to delete`);
  }
  for (const udid of udids) {
    for (const [args, seconds] of [
      [['shutdown', udid], LIMITS.shutdown],
      [['delete', udid], LIMITS.delete],
    ]) {
      try {
        simctl(args, seconds, { stdout: 'inherit' });
      } catch (error) {
        console.error(`Ignored: ${error.message}`);
      }
    }
    console.error(`Deleted ${udid}`);
  }
}

const COMMANDS = {
  preflight: { args: [], run: preflight },
  create: { args: ['name'], run: create },
  boot: { args: ['udid'], run: boot },
  install: { args: ['udid', 'app'], run: install },
  logs: { args: ['udid', 'file'], run: logs },
  delete: { args: ['device'], run: remove },
};

function main(argv) {
  const [name, ...args] = argv;
  const command = COMMANDS[name];
  if (command === undefined || args.length !== command.args.length) {
    console.error(
      'Usage:\n' +
        Object.entries(COMMANDS)
          .map(
            ([key, value]) =>
              `  node e2e/ios-simulator.js ${[
                key,
                ...value.args.map(arg => `<${arg}>`),
              ].join(' ')}`,
          )
          .join('\n'),
    );
    return 2;
  }
  try {
    command.run(...args);
    return 0;
  } catch (error) {
    console.error(error.message);
    return 1;
  }
}

module.exports = {
  CommandTimeoutError,
  MINIMUM_IOS,
  matchingUdids,
  pickDeviceType,
  pickRuntime,
  run,
};

if (require.main === module) {
  process.exitCode = main(process.argv.slice(2));
}
