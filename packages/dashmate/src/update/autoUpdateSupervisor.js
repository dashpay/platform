import fs from 'node:fs';
import childProcess from 'node:child_process';
import { promisify } from 'node:util';
import { AUTO_UPDATE_MODES } from './autoUpdatePolicy.js';
import { POSIX_USERNAME } from './autoUpdateScheduler.js';
import { isUsableAbsolutePath } from './npmRegistry.js';

export const DEB_STATE_DIR = '/var/lib/dashmate-auto-update';
export const DEB_DASHMATE = '/usr/bin/dashmate';
export const SUPERVISOR_ENV = { PATH: '/usr/sbin:/usr/bin:/sbin:/bin', LC_ALL: 'C' };
const execFile = promisify(childProcess.execFile);

export function prepareDebStateDirectory() {
  try {
    fs.mkdirSync(DEB_STATE_DIR, { mode: 0o700 });
  } catch (error) {
    if (error.code !== 'EEXIST') {
      throw error;
    }
  }

  const stats = fs.lstatSync(DEB_STATE_DIR);
  // eslint-disable-next-line no-bitwise
  if (!stats.isDirectory() || stats.uid !== 0 || (stats.mode & 0o777) !== 0o700) {
    throw new Error(`Automatic updates need a private root-owned directory at ${DEB_STATE_DIR}.`);
  }
}

export async function lookupUser(name, execute = execFile) {
  if (!POSIX_USERNAME.test(name)) {
    throw new Error('Pass a POSIX username to --user.');
  }

  let fields;
  try {
    const { stdout } = await execute('/usr/bin/getent', ['passwd', name], {
      cwd: '/', env: SUPERVISOR_ENV, timeout: 10000, maxBuffer: 4096,
    });
    fields = stdout.trimEnd().split(':');
  } catch {
    throw new Error(`Could not resolve the Dashmate account ${name}.`);
  }

  const [account, , uid, , , home] = fields;
  if (fields.length !== 7 || account !== name || !/^[1-9]\d*$/.test(uid)
    || !isUsableAbsolutePath(home)) {
    throw new Error(`Invalid non-root Dashmate account ${name}.`);
  }
  return { name, home };
}

export function asUser({ name, home }, args, environment) {
  const homeOverride = environment.DASHMATE_HOME_DIR;
  return {
    file: '/usr/sbin/runuser',
    args: [
      '-u', name, '--', '/usr/bin/env', '-i',
      `PATH=${SUPERVISOR_ENV.PATH}`, `HOME=${home}`, `USER=${name}`, `LOGNAME=${name}`,
      ...(homeOverride === undefined ? [] : [`DASHMATE_HOME_DIR=${homeOverride}`]),
      ...(environment.DASHMATE_AUTO_UPDATE_PACKAGE === undefined ? []
        : [`DASHMATE_AUTO_UPDATE_PACKAGE=${environment.DASHMATE_AUTO_UPDATE_PACKAGE}`]),
      ...(environment.DASHMATE_AUTO_UPDATE_DEADLINE === undefined ? []
        : [`DASHMATE_AUTO_UPDATE_DEADLINE=${environment.DASHMATE_AUTO_UPDATE_DEADLINE}`]),
      DEB_DASHMATE, ...args,
    ],
  };
}

export function readPlanMode(stdout) {
  const mode = stdout.replace(/\n$/, '');
  if (!AUTO_UPDATE_MODES.includes(mode)) {
    throw new Error('Invalid auto-update plan output.');
  }
  return mode;
}

export async function runPlan({ file, args }, execute = execFile) {
  let reply;
  try {
    reply = await execute(file, args, {
      cwd: '/', env: SUPERVISOR_ENV, timeout: 60000, maxBuffer: 4096,
    });
  } catch {
    throw new Error('Could not read the auto-update plan from the Dashmate account.');
  }
  return readPlanMode(reply.stdout);
}

export function spawnPhase({ file, args }, { env, capture = false }) {
  return new Promise((resolve, reject) => {
    const child = childProcess.spawn(file, args, {
      cwd: '/', env, stdio: ['ignore', capture ? 'pipe' : 'inherit', 'inherit'],
    });
    const signals = ['SIGINT', 'SIGTERM', 'SIGHUP'];
    const handlers = signals.map((signal) => () => child.kill(signal));
    signals.forEach((signal, index) => process.on(signal, handlers[index]));

    let stdout = '';
    if (capture) {
      child.stdout.setEncoding('utf8');
      child.stdout.on('data', (chunk) => {
        stdout += chunk;
        if (stdout.length > 1024 * 1024) {
          child.kill();
          child.stdout.destroy();
        }
      });
    }

    child.once('error', reject);
    child.once('close', (code) => {
      signals.forEach((signal, index) => process.removeListener(signal, handlers[index]));
      resolve({ code: code ?? 1, stdout });
    });
  });
}
