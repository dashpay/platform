import fs from 'node:fs';
import childProcess from 'node:child_process';
import { promisify } from 'node:util';
import { glob, hasMagic } from 'glob';
import { validObservation } from './probeLockIn.js';
import { NETWORKS } from '../constants.js';
import { createDeadlineError } from './autoUpdateDeadline.js';
import { AUTO_UPDATE_MODES } from './autoUpdatePolicy.js';
import { POSIX_USERNAME } from './systemdTimers.js';
import withAbort from '../util/withAbort.js';
import { isUsableAbsolutePath } from './npmRegistry.js';
import { PACKAGE_LAUNCH_REFUSED } from './upgradePackage.js';

import { DEB_DASHMATE, DEB_STATE_DIR, SUPERVISOR_ENV } from './packageEnvironment.js';

export { DEB_DASHMATE, DEB_STATE_DIR, SUPERVISOR_ENV };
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

  const [account, , uid, gid, , home] = fields;
  if (fields.length !== 7 || account !== name || !/^[1-9]\d*$/.test(uid)
    || !/^\d+$/.test(gid) || Number(uid) >= 0xffffffff || Number(gid) >= 0xffffffff
    || !isUsableAbsolutePath(home)) {
    throw new Error(`Invalid non-root Dashmate account ${name}.`);
  }
  return { name, home, uid: Number(uid), gid: Number(gid) };
}

function parseServiceWords(input) {
  // systemctl prints string lists as shell-quoted words.
  const value = input.replace(/^[ \t\r\n]+|[ \t\r\n]+$/g, '');
  const words = /[ \t\r\n]*((?:[^ \t\r\n"'\\]|"(?:[^"\\]|\\.)*"|'[^']*'|\\.)+)(?=[ \t\r\n]|$)/gys;
  const escapes = {
    a: '\x07', b: '\b', f: '\f', n: '\n', r: '\r', t: '\t', v: '\v',
  };

  const result = [];
  let end = 0;
  for (const match of value.matchAll(words)) {
    result.push(match[1].replace(/"((?:[^"\\]|\\.)*)"|'([^']*)'|\\(.)/gs, (_part, quoted, literal, escaped) => (
      literal ?? escaped ?? quoted.replace(/\\([0-7]{3}|.)/gs, (_escape, char) => (
        char.length === 3 ? String.fromCharCode(Number.parseInt(char, 8)) : (escapes[char] ?? char)
      ))
    )));
    end = match.index + match[0].length;
  }
  if (end !== value.length) {
    throw new Error('Invalid systemd environment quoting.');
  }
  return result;
}

const HOME_VARIABLE = 'DASHMATE_HOME_DIR';

function readEnvironmentFileHome(content) {
  // Values can span lines inside quotes or after an escaped newline.
  const quotedValue = /'[^']*'|"(?:[^"\\]|\\.)*"/;
  const unquotedValue = /(?:[^\\\r\n]|\\.)*/;
  const rows = new RegExp(
    String.raw`[ \t\r\n]*(?:[#;]${unquotedValue.source}|`
      + String.raw`([^=\r\n]+)=((?:[ \t]*(?:${quotedValue.source}))*)[ \t]*(${unquotedValue.source})|[^=\r\n]+)(?:[\r\n]|$)`,
    'gys',
  );
  let end = 0;
  let home;
  for (const match of content.matchAll(rows)) {
    end = match.index + match[0].length;
    const [, key, quoted, unquoted] = match;
    if (/^['"]/.test(unquoted ?? '')) {
      throw new Error('Invalid systemd environment file quoting.');
    }
    if (key?.replace(/^[ \t]+|[ \t]+$/g, '') === HOME_VARIABLE) {
      const prefix = quoted.replace(/'([^']*)'|"((?:[^"\\]|\\.)*)"|[ \t\r]+/gs, (_part, literal, double) => (
        literal ?? double?.replace(/\\([\n"\\$`])/g, (_escape, char) => (char === '\n' ? '' : char)) ?? ''
      ));
      home = prefix + unquoted.replace(/\\(.)|[ \t]+$/gs, (_part, char) => (char && !/[\r\n]/.test(char) ? char : ''));
    }
  }
  if (!/^[ \t\r\n]*$/.test(content.slice(end))) {
    throw new Error('Invalid systemd environment file.');
  }
  return home;
}

async function readEnvironmentFilesHome(entries, signal) {
  let home;
  for (const entry of entries.filter(Boolean)) {
    const [pathname, ignoreErrors] = /^(.*) \(ignore_errors=(yes|no)\)$/.exec(entry)?.slice(1) ?? [entry, 'no'];
    const optional = pathname.startsWith('-') || ignoreErrors === 'yes';
    const file = pathname.replace(/^-/, '');
    if (!isUsableAbsolutePath(file)) {
      throw new Error('Invalid systemd environment file path.');
    }
    const globOptions = {
      nobrace: true, noext: true, noglobstar: true, signal,
    };
    const paths = file.includes('\\') || hasMagic(file, globOptions)
      ? (await glob(file, globOptions)).sort((a, b) => Buffer.compare(Buffer.from(a), Buffer.from(b))) : [file];
    if (!optional && paths.length === 0) {
      throw new Error('Mandatory systemd environment file pattern did not match any files.');
    }
    for (const filename of paths) {
      try {
        const bytes = await fs.promises.readFile(filename, { signal });
        const content = new TextDecoder('utf-8', { fatal: true, ignoreBOM: true }).decode(bytes);
        if (content.includes('\0') || content.includes('\uFEFF') || /\p{Noncharacter_Code_Point}/u.test(content)) {
          throw new Error('Invalid systemd environment file encoding.');
        }
        home = readEnvironmentFileHome(content) ?? home;
      } catch (error) {
        if (!optional || error.code !== 'ENOENT') {
          throw error;
        }
      }
    }
  }
  return home;
}

function readEnvironmentProperties(stdout) {
  const properties = { Environment: [], EnvironmentFiles: [], UnsetEnvironment: [] };
  for (const line of stdout.split('\n').filter(Boolean)) {
    const separator = line.indexOf('=');
    const key = line.slice(0, separator);
    if (separator < 0 || !Object.hasOwn(properties, key)) {
      throw new Error('Invalid systemd environment property.');
    }
    properties[key].push(line.slice(separator + 1));
  }
  return properties;
}

export async function readTimerHomeOverride(name, { execute = execFile, signal } = {}) {
  if (!POSIX_USERNAME.test(name)) {
    throw new Error('Invalid Dashmate timer account name.');
  }
  let home;
  try {
    const { stdout } = await execute('/usr/bin/systemctl', [
      'show', '-p', 'Environment', '-p', 'EnvironmentFiles', '-p', 'UnsetEnvironment', `dashmate-auto-update@${name}.service`,
    ], {
      cwd: '/', env: SUPERVISOR_ENV, timeout: 10000, maxBuffer: 65536, signal,
    });
    const properties = readEnvironmentProperties(stdout);
    const assignments = parseServiceWords(properties.Environment.join(' '));
    if (assignments.some((word) => !/^[A-Za-z_][A-Za-z0-9_]*=/.test(word))) {
      throw new Error('Invalid systemd environment assignment.');
    }
    const prefix = `${HOME_VARIABLE}=`;
    home = assignments.findLast((word) => word.startsWith(prefix))?.slice(prefix.length);
    home = await readEnvironmentFilesHome(properties.EnvironmentFiles, signal) ?? home;
    const unset = parseServiceWords(properties.UnsetEnvironment.join(' '));
    if (unset.includes(HOME_VARIABLE) || (home !== undefined && unset.includes(`${prefix}${home}`))) {
      home = undefined;
    }
  } catch (error) {
    signal?.throwIfAborted();
    throw new Error(`Could not read the Dashmate service environment for ${name}.`, { cause: error });
  }
  if (home !== undefined && !isUsableAbsolutePath(home)) {
    throw new Error(`Invalid DASHMATE_HOME_DIR in the Dashmate service environment for ${name}.`);
  }
  return home;
}

// An old supervisor launches the newly installed binary. Extend this phase
// interface additively so an upgrade can always finish its apply and record.
export function asUser({ name, home }, args, environment) {
  const homeOverride = environment.DASHMATE_HOME_DIR;
  return {
    file: '/usr/sbin/runuser',
    args: [
      '-u', name, '--', '/usr/bin/env', '-i',
      `PATH=${SUPERVISOR_ENV.PATH}`, `HOME=${home}`, `USER=${name}`, `LOGNAME=${name}`,
      ...(homeOverride === undefined ? [] : [`DASHMATE_HOME_DIR=${homeOverride}`]),
      ...(environment.DASHMATE_AUTO_UPDATE_DAEMON === undefined ? []
        : [`DASHMATE_AUTO_UPDATE_DAEMON=${environment.DASHMATE_AUTO_UPDATE_DAEMON}`]),
      ...(environment.DASHMATE_AUTO_UPDATE_LOCK_IN === undefined ? []
        : [`DASHMATE_AUTO_UPDATE_LOCK_IN=${environment.DASHMATE_AUTO_UPDATE_LOCK_IN}`]),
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
  if (plan?.deferred === true) {
    throw createDeadlineError();
  }
  const isProjectList = (list) => Array.isArray(list)
    && list.every((project) => typeof project === 'string' && /^dashmate_[A-Za-z0-9_.-]{1,90}$/.test(project));
  const fields = new Set([
    'config', 'project', 'network', 'chainId', 'driveImage', 'mode', 'lockInApplies', 'lockIn', 'reason', 'observedAt',
  ]);
  const validRow = (row) => row && Object.keys(row).every((key) => fields.has(key))
    && typeof row.config === 'string' && /^[A-Za-z0-9][A-Za-z0-9._-]{0,63}$/.test(row.config)
    && plan.projects.includes(row.project) && AUTO_UPDATE_MODES.slice(1).includes(row.mode)
    && Object.values(NETWORKS).includes(row.network) && typeof row.lockInApplies === 'boolean'
    && (row.chainId === null || (typeof row.chainId === 'string' && /^[ -~]{1,64}$/.test(row.chainId)))
    && (row.driveImage === null || (typeof row.driveImage === 'string' && /^sha256:[a-f0-9]{64}$/.test(row.driveImage)))
    && (row.lockIn === null || (row.lockInApplies && row.driveImage && validObservation(row.lockIn)
      && Object.keys(row.lockIn).length === 2))
    && (row.reason === undefined || ['silent', 'other-chain'].includes(row.reason))
    && (row.observedAt === undefined || Number.isSafeInteger(row.observedAt));
  if ((plan?.daemon !== undefined && (typeof plan.daemon !== 'string' || !plan.daemon || plan.daemon.length > 128))
    || !AUTO_UPDATE_MODES.includes(plan?.mode) || typeof plan.veto !== 'boolean'
    || typeof plan.unknown !== 'boolean' || !isProjectList(plan.projects) || !isProjectList(plan.foreign)
    || !Array.isArray(plan.rows) || plan.rows.length > 64 || !plan.rows.every(validRow)
    || (plan.blocker !== undefined && !plan.projects.includes(plan.blocker))
    || (plan.homeAbsent !== undefined && (plan.homeAbsent !== true || plan.mode !== 'off' || plan.projects.length))) {
    throw new Error('Invalid auto-update plan output.');
  }
  return plan;
}

export { enabledTimerUsers } from './systemdTimers.js';

// A helper stuck on a dead mount outlives any signal. Let go of it and its
// pipes, or this process could not exit before the helper does.
function abandon(child) {
  child.stdin.destroy();
  child.stdout.destroy();
  child.kill();
  child.unref();
}

export async function runPlan({ file, args }, { execute = execFile, signal } = {}) {
  let running;
  let reply;
  try {
    running = execute(file, args, {
      cwd: '/', env: SUPERVISOR_ENV, timeout: 150000, maxBuffer: 65536, signal,
    });
    reply = await running;
  } catch (error) {
    if (running?.child) { abandon(running.child); }
    signal?.throwIfAborted();
    if (error.killed) {
      throw createDeadlineError();
    }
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

async function startControlPhase({ file, args }, { env, signal, readReply }) {
  signal?.throwIfAborted();
  const child = childProcess.spawn(file, args, {
    cwd: '/', env, stdio: ['pipe', 'pipe', 'inherit'],
  });
  const finished = new Promise((resolve) => {
    child.once('error', () => resolve(1));
    child.once('close', (code) => resolve(code ?? 1));
  });
  child.stdin.on('error', () => {});
  child.stdout.setEncoding('utf8');
  const stop = () => child.stdin.end();
  signal?.addEventListener('abort', stop, { once: true });
  const finishedWithCleanup = finished.finally(() => signal?.removeEventListener('abort', stop));
  let timer;
  let reply;
  try {
    reply = await withAbort(signal, () => Promise.race([
      new Promise((resolve, reject) => {
        let output = '';
        const onData = (chunk) => {
          output += chunk;
          if (output.length > 65536) {
            child.stdout.removeListener('data', onData);
            reject(new Error('The automatic update helper response is too large.'));
          } else if (output.endsWith('\n')) {
            child.stdout.removeListener('data', onData);
            try {
              resolve(readReply(output.trimEnd()));
            } catch (error) {
              reject(error);
            }
          }
        };
        child.stdout.on('data', onData);
        timer = setTimeout(() => reject(createDeadlineError()), 60000);
      }),
      finishedWithCleanup.then(() => { throw new Error('The automatic update helper exited before it was ready.'); }),
    ]));
    signal?.throwIfAborted();
  } catch (error) {
    abandon(child);
    throw error;
  } finally {
    clearTimeout(timer);
  }
  const finish = async (payload) => {
    child.stdin.end(payload);
    try {
      const code = await Promise.race([
        finishedWithCleanup,
        new Promise((resolve) => {
          timer = setTimeout(() => {
            abandon(child);
            resolve(1);
          }, 15000);
        }),
      ]);
      if (code !== 0) {
        throw new Error('The automatic update helper did not finish cleanly.');
      }
    } finally {
      clearTimeout(timer);
    }
  };
  const assertHeld = () => {
    signal?.throwIfAborted();
    if (child.exitCode !== null || child.signalCode !== null || child.stdin.destroyed) {
      throw new Error('Lost a delegated automatic update config lease.');
    }
  };
  return { reply, finish, assertHeld };
}

// A failed replacement may leave no executable for starting the status writer afterwards.
export async function startStatusRecorder(invocation, { env } = {}) {
  const { finish } = await startControlPhase(invocation, {
    env,
    readReply: (line) => {
      if (line !== 'ready') {
        throw new Error('Invalid automatic update status recorder response.');
      }
    },
  });
  return (status) => finish(status ? JSON.stringify(status) : undefined);
}

export function assertHomeStillAbsent(homePath) {
  let home;
  try {
    home = fs.statSync(homePath, { throwIfNoEntry: false });
  } catch (error) {
    throw Object.assign(new Error('Could not verify the previously absent Dashmate home before package launch.', {
      cause: error,
    }), { code: PACKAGE_LAUNCH_REFUSED });
  }
  if (home) {
    throw Object.assign(new Error('A previously absent Dashmate home reappeared before package launch.'), {
      code: PACKAGE_LAUNCH_REFUSED,
    });
  }
}

export async function startLeaseHolder(invocation, { signal, homePath } = {}) {
  const { reply: plan, finish, assertHeld } = await startControlPhase(invocation, {
    env: SUPERVISOR_ENV, signal, readReply: readHomePlan,
  });
  return {
    plan,
    release: () => finish(),
    assertHeld: () => {
      assertHeld();
      if (plan.homeAbsent) {
        assertHomeStillAbsent(homePath);
      }
    },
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
