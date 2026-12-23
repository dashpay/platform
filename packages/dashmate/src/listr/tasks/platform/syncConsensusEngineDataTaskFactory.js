import fs from 'fs';
import path from 'path';
import { Listr } from 'listr2';
import isEmbeddedConsensus, { getEmbeddedConsensusImage } from '../../../config/isEmbeddedConsensus.js';

const HOST_MARKER_FILENAME = '.embedded-consensus-used';
const VOLUME_MARKER_PATH = '/tenderdash/data/.dashmate-consensus-engine';

/**
 * Host marker recorded once a config starts with the embedded consensus engine,
 * so switching back to Tenderdash runs `export` once while ordinary Tenderdash
 * nodes pay zero container startup overhead.
 *
 * @param {HomeDir} homeDir
 * @param {Config} config
 * @return {string}
 */
export function getHostEmbeddedMarkerPath(homeDir, config) {
  return homeDir.joinPath(
    config.getName(),
    'platform',
    'drive',
    'tenderdash',
    HOST_MARKER_FILENAME,
  );
}

/**
 * Shell script run inside the embedded-engine image to import Tenderdash data
 * once when switching to the embedded consensus engine.
 *
 * @return {string}
 */
export function buildImportScript() {
  return [
    `marker=${VOLUME_MARKER_PATH}`,
    'if [ -f "$marker" ] && [ "$(cat "$marker")" = "embedded" ]; then',
    '  exit 0',
    'fi',
    'chgrp 1000 /tenderdash',
    'chmod g+rwx /tenderdash',
    'if [ -e /tenderdash/data/blockstore.db ] || [ -e /tenderdash/data/state.db ]; then',
    '  chgrp -R 1000 /tenderdash/data',
    '  chmod -R g+rwX /tenderdash/data',
    '  su -s /bin/sh dash -c \'/usr/bin/platform-consensus-drive import --home /tenderdash\'',
    'else',
    '  mkdir -p /tenderdash/data',
    '  chgrp 1000 /tenderdash/data',
    '  chmod 0775 /tenderdash/data',
    'fi',
    'printf \'embedded\\n\' > "$marker"',
    'chown 1000:1000 "$marker"',
    'chmod 0664 "$marker"',
  ].join('\n');
}

/**
 * Shell script run inside the embedded-engine image to export engine data back
 * to Tenderdash once when switching back from embedded to Tenderdash.
 *
 * @return {string}
 */
export function buildExportScript() {
  return [
    `marker=${VOLUME_MARKER_PATH}`,
    'if [ -f "$marker" ] && [ "$(cat "$marker")" = "tenderdash" ]; then',
    '  exit 0',
    'fi',
    'chgrp 1000 /tenderdash',
    'chmod g+rwx /tenderdash',
    'if [ -d /tenderdash/data/engine ]; then',
    '  chgrp -R 1000 /tenderdash/data',
    '  chmod -R g+rwX /tenderdash/data',
    '  su -s /bin/sh dash -c \'/usr/bin/platform-consensus-drive export --home /tenderdash\'',
    '  chgrp -R 1000 /tenderdash/data',
    '  chmod -R g+rwX /tenderdash/data',
    'fi',
    'mkdir -p /tenderdash/data',
    'printf \'tenderdash\\n\' > "$marker"',
    'chgrp 1000 "$marker"',
    'chmod 0664 "$marker"',
  ].join('\n');
}

/**
 * @param {Docker} docker
 * @param {generateEnvs} generateEnvs
 * @param {HomeDir} homeDir
 * @return {syncConsensusEngineDataTask}
 */
export default function syncConsensusEngineDataTaskFactory(docker, generateEnvs, homeDir) {
  /**
   * Whether this config needs consensus store import/export checked before start.
   *
   * @param {Config} config
   * @return {boolean}
   */
  function isSyncNeeded(config) {
    if (!config.get('platform.enable')) {
      return false;
    }

    if (isEmbeddedConsensus(config)) {
      return true;
    }

    return fs.existsSync(getHostEmbeddedMarkerPath(homeDir, config));
  }

  /**
   * @param {string} image
   * @param {string} script
   * @param {string[]} binds
   * @param {string} actionLabel
   * @return {Promise<void>}
   */
  async function runOneShotMigration(image, script, binds, actionLabel) {
    const container = await docker.createContainer({
      Image: image,
      User: '0:0',
      Tty: true,
      Entrypoint: ['/bin/sh', '-ec'],
      Cmd: [script],
      HostConfig: {
        Binds: binds,
      },
    });

    try {
      await container.start();
      const { StatusCode: statusCode } = await container.wait();

      if (statusCode !== 0) {
        const rawLogs = await container.logs({ stdout: true, stderr: true }).catch(() => '');
        const output = Buffer.isBuffer(rawLogs) ? rawLogs.toString('utf8').trim() : String(rawLogs).trim();
        const details = output ? `\n${output}` : '';

        throw new Error(`Consensus data ${actionLabel} failed with exit code ${statusCode}${details}`);
      }
    } finally {
      await container.remove({ force: true }).catch(() => {});
    }
  }

  /**
   * @typedef {function} syncConsensusEngineDataTask
   * @param {Config} config
   * @return {Listr}
   */
  function syncConsensusEngineDataTask(config) {
    const embedded = isEmbeddedConsensus(config);
    const direction = embedded ? 'import' : 'export';

    return new Listr([
      {
        title: embedded
          ? 'Sync Tenderdash data for embedded consensus engine'
          : 'Export embedded consensus data back to Tenderdash',
        enabled: () => isSyncNeeded(config),
        task: async () => {
          const hostMarkerPath = getHostEmbeddedMarkerPath(homeDir, config);
          const envs = generateEnvs(config);
          const volumeName = `${envs.COMPOSE_PROJECT_NAME}_drive_tenderdash`;

          let volumeExists = true;
          try {
            await docker.getVolume(volumeName).inspect();
          } catch (e) {
            if (e.statusCode === 404) {
              volumeExists = false;
            } else {
              throw e;
            }
          }

          if (!volumeExists) {
            if (embedded) {
              const image = getEmbeddedConsensusImage(config);
              fs.mkdirSync(path.dirname(hostMarkerPath), { recursive: true });
              fs.writeFileSync(hostMarkerPath, `${image}\n`, 'utf8');
            } else {
              fs.rmSync(hostMarkerPath, { force: true });
            }

            return;
          }

          const tenderdashConfigDir = homeDir.joinPath(
            config.getName(),
            'platform',
            'drive',
            'tenderdash',
          );
          const recordedImage = !embedded && fs.existsSync(hostMarkerPath)
            ? fs.readFileSync(hostMarkerPath, 'utf8').trim()
            : '';
          const image = embedded
            ? getEmbeddedConsensusImage(config)
            : (recordedImage || getEmbeddedConsensusImage(config));
          const script = embedded ? buildImportScript() : buildExportScript();

          await runOneShotMigration(
            image,
            script,
            [
              `${volumeName}:/tenderdash`,
              `${tenderdashConfigDir}:/tenderdash/config:ro`,
            ],
            direction,
          );

          if (embedded) {
            fs.mkdirSync(path.dirname(hostMarkerPath), { recursive: true });
            fs.writeFileSync(hostMarkerPath, `${image}\n`, 'utf8');
          } else {
            fs.rmSync(hostMarkerPath, { force: true });
          }
        },
      },
    ]);
  }

  syncConsensusEngineDataTask.isSyncNeeded = isSyncNeeded;

  return syncConsensusEngineDataTask;
}
