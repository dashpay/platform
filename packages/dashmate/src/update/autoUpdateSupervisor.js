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

export function readHomePlan(stdout) {
  const plan = JSON.parse(stdout);
  const isProjectList = (list) => Array.isArray(list)
    && list.every((project) => typeof project === 'string' && /^dashmate_[A-Za-z0-9_.-]{1,90}$/.test(project));
  if (!AUTO_UPDATE_MODES.includes(plan?.mode) || typeof plan.veto !== 'boolean'
    || typeof plan.unknown !== 'boolean' || !isProjectList(plan.projects) || !isProjectList(plan.foreign)) {
    throw new Error('Invalid auto-update plan output.');
  }
  return plan;
}

export function enabledTimerUsers() {
  const users = new Set();
  for (const dir of ['/etc/systemd/system', '/run/systemd/system']) {
    const timers = `${dir}/timers.target.wants`;
    let entries;
    try {
      entries = fs.readdirSync(timers, { withFileTypes: true });
    } catch (error) {
      if (error.code !== 'ENOENT') {
        throw error;
      }
      continue;
    }
    for (const entry of entries) {
      const match = /^dashmate-auto-update@(.+)\.timer$/.exec(entry.name);
      if (entry.isSymbolicLink() && match && POSIX_USERNAME.test(match[1])) {
        users.add(match[1]);
      }
    }
  }
  return users;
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
  return readHomePlan(reply.stdout);
}

export function watchPhaseAbort(controller, { pipe = false, signals = true } = {}) {
  let pendingSignal;
  const stop = () => {
    clearInterval(pendingSignal);
    controller.abort(new Error('Automatic update cancelled.'));
  };
  const events = signals ? ['SIGINT', 'SIGTERM', 'SIGHUP'] : [];
  // Signalling runuser directly can kill its child before a restart completes.
  // The control pipe lets the actual phase receive SIGTERM instead.
  const onEnd = signals ? () => {
    if (!controller.signal.aborted) {
      // Signal handlers alone do not keep Node alive after stdin closes.
      pendingSignal = setInterval(() => {}, 1000);
      process.kill(process.pid, 'SIGTERM');
    }
  } : stop;
  events.forEach((event) => process.on(event, stop));
  if (pipe) {
    process.stdin.once('end', onEnd);
    process.stdin.resume();
  }
  return () => {
    clearInterval(pendingSignal);
    events.forEach((event) => process.removeListener(event, stop));
    if (pipe) {
      process.stdin.removeListener('end', onEnd);
      process.stdin.pause();
    }
  };
}

// Start the writer using the current package. A failed replacement may leave
// no executable for starting it afterwards.
export async function startFailureRecorder({ file, args }, { env } = {}) {
  const child = childProcess.spawn(file, args, {
    cwd: '/', env, stdio: ['pipe', 'pipe', 'inherit'],
  });
  const finished = new Promise((resolve) => {
    child.once('error', () => resolve(1));
    child.once('close', (code) => resolve(code ?? 1));
  });
  child.stdin.on('error', () => {});
  child.stdout.setEncoding('utf8');
  let timer;
  try {
    await Promise.race([
      new Promise((resolve, reject) => {
        let output = '';
        const onData = (chunk) => {
          output += chunk;
          if (output === 'ready\n') {
            child.stdout.removeListener('data', onData);
            resolve();
          } else if (!'ready\n'.startsWith(output)) {
            child.stdout.removeListener('data', onData);
            reject(new Error('Invalid package failure recorder response.'));
          }
        };
        child.stdout.on('data', onData);
        timer = setTimeout(() => reject(new Error('The package failure recorder did not start.')), 15000);
      }),
      finished.then(() => { throw new Error('The package failure recorder exited before it was ready.'); }),
    ]);
  } catch (error) {
    child.stdin.destroy();
    child.kill();
    throw error;
  } finally {
    clearTimeout(timer);
  }
  return async (failure) => {
    child.stdin.end(failure ? JSON.stringify(failure) : undefined);
    try {
      const code = await Promise.race([
        finished,
        new Promise((resolve) => {
          timer = setTimeout(() => {
            child.kill();
            resolve(1);
          }, 15000);
        }),
      ]);
      if (code !== 0) {
        throw new Error('Could not finish writing automatic update package status.');
      }
    } finally {
      clearTimeout(timer);
    }
  };
}

export function spawnPhase({ file, args }, { env, capture = false, signal }) {
  signal?.throwIfAborted();
  return new Promise((resolve, reject) => {
    const child = childProcess.spawn(file, args, {
      cwd: '/', env, stdio: [signal ? 'pipe' : 'ignore', capture ? 'pipe' : 'inherit', 'inherit'],
    });
    const stop = () => child.stdin.end();
    if (signal) {
      child.stdin.on('error', () => {});
      signal.addEventListener('abort', stop, { once: true });
    }

    let stdout = '';
    if (capture) {
      child.stdout.setEncoding('utf8');
      child.stdout.on('data', (chunk) => {
        stdout += chunk;
        if (stdout.length > 1024 * 1024) {
          if (signal) {
            stop();
          } else {
            child.kill();
          }
          child.stdout.destroy();
        }
      });
    }

    child.once('error', reject);
    child.once('close', (code) => {
      signal?.removeEventListener('abort', stop);
      resolve({ code: code ?? 1, stdout });
    });
  });
}
