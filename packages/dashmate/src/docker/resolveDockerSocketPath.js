/* eslint-disable camelcase */
import { promisify } from 'util';
import path from 'path';
import child_process from 'child_process';

const execFile = promisify(child_process.execFile);

/**
 * Returns docker socket path
 * @returns {Promise<string>}
 */
export default async function resolveDockerSocketPath({ signal } = {}) {
  const { stdout } = await execFile('docker', ['context', 'inspect'], { signal });

  const output = JSON.parse(stdout);

  return path.normalize(output[0].Endpoints.docker.Host.split(':').pop());
}
