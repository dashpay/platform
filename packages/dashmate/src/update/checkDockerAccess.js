import http from 'node:http';
import { execFile } from 'node:child_process';
import { promisify } from 'node:util';
import { SUPERVISOR_ENV } from './packageEnvironment.js';

export const SYSTEM_SOCKET = '/var/run/docker.sock';

export default async function checkDockerAccess({ name, uid, gid }, {
  execute = promisify(execFile), signal,
} = {}) {
  try {
    await execute(process.execPath, [import.meta.filename, name, String(uid), String(gid)], {
      cwd: '/', env: SUPERVISOR_ENV, timeout: 5000, killSignal: 'SIGKILL', signal,
    });
    return true;
  } catch {
    signal?.throwIfAborted();
    return false;
  }
}

if (import.meta.main) {
  const [, , name, uid, gid] = process.argv;
  // Only drop effective IDs. The owner must not be able to trace or signal this probe.
  process.initgroups(name, Number(gid));
  process.setegid(Number(gid));
  process.seteuid(Number(uid));
  process.exitCode = 1;
  http.get({ socketPath: SYSTEM_SOCKET, path: '/_ping', agent: false }, (response) => {
    if (response.statusCode === 200) { process.exitCode = 0; }
    response.destroy();
  }).on('error', () => { process.exitCode = 1; });
}
