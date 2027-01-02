import fs from 'fs';
import path from 'path';
import { Listr } from 'listr2';
import isEmbeddedConsensus, { getEmbeddedConsensusImage } from '../../../config/isEmbeddedConsensus.js';

const HOST_MARKER_FILENAME = '.embedded-consensus-used';

/**
 * File on the host that says that a config may have consensus data of the embedded engine, and the
 * image to export it with. It is there from before the engine first starts until an export has
 * given everything back to Tenderdash.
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

const SHARE_DATA = [
  // Tenderdash and the engine run as different users of one group.
  'mkdir -p /tenderdash/data',
  'chgrp -R 1000 /tenderdash/data',
  'chmod -R g+rwX /tenderdash/data',
  'chgrp 1000 /tenderdash',
  'chmod g+rwx /tenderdash',
];

/**
 * Shell script that lets the embedded engine use Tenderdash's data. The engine takes it over when
 * it starts, as it needs Core for that.
 *
 * @return {string}
 */
export function buildShareScript() {
  return [
    '[ -x /usr/bin/platform-consensus-drive ] || { echo "this image does not have the embedded consensus engine"; exit 1; }',
    ...SHARE_DATA,
  ].join('\n');
}

/**
 * Shell script that gives the embedded engine's data back to Tenderdash. It can run again after it
 * was interrupted, and does nothing when Tenderdash has everything. Unlike the import, it does not
 * ask Core for anything.
 *
 * @return {string}
 */
export function buildExportScript() {
  return [
    ...SHARE_DATA,
    'su -s /bin/sh dash -c \'/usr/bin/platform-consensus-drive export --home /tenderdash\'',
    ...SHARE_DATA,
  ].join('\n');
}

/**
 * Shell script that adds the embedded engine's blocks to Tenderdash's index of transactions. The
 * export notes which they are, and the note stays until they are all in.
 *
 * @return {string}
 */
export function buildReindexScript() {
  return [
    'note=/tenderdash/data/missing-index',
    '[ -f "$note" ] || exit 0',
    'read -r first last < "$note"',
    // Without an end it says that it is finished and has done nothing
    'tenderdash reindex-event --home /tenderdash --start-height "$first" --end-height "$last"',
    'rm "$note"',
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
   * Whether the consensus data has to be shared or given back before start.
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
   * @param {string} [user] - the image's own when empty
   * @return {Promise<void>}
   */
  async function runOneShotMigration(image, script, binds, user = '0:0') {
    const container = await docker.createContainer({
      Image: image,
      User: user,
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

        throw new Error(`Moving the consensus data failed with exit code ${statusCode}${details}`);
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

    return new Listr([
      {
        title: embedded
          ? 'Share Tenderdash data with the embedded consensus engine'
          : 'Export embedded consensus data back to Tenderdash',
        enabled: () => isSyncNeeded(config),
        task: async (ctx, task) => {
          const hostMarkerPath = getHostEmbeddedMarkerPath(homeDir, config);
          const image = embedded || !fs.existsSync(hostMarkerPath)
            ? getEmbeddedConsensusImage(config)
            : fs.readFileSync(hostMarkerPath, 'utf8').trim() || getEmbeddedConsensusImage(config);

          const envs = generateEnvs(config);
          const volumeName = `${envs.COMPOSE_PROJECT_NAME}_drive_tenderdash`;

          let volumeExists = true;
          try {
            await docker.getVolume(volumeName).inspect();
          } catch (e) {
            if (e.statusCode !== 404) {
              throw e;
            }

            volumeExists = false;
          }

          const binds = [
            `${volumeName}:/tenderdash`,
            `${homeDir.joinPath(config.getName(), 'platform', 'drive', 'tenderdash')}:/tenderdash/config:ro`,
          ];

          if (volumeExists) {
            await runOneShotMigration(
              image,
              embedded ? buildShareScript() : buildExportScript(),
              binds,
            );
          }

          if (embedded) {
            // It names the image that can export the data, so another one does not get there.
            fs.mkdirSync(path.dirname(hostMarkerPath), { recursive: true });
            fs.writeFileSync(hostMarkerPath, `${image}\n`, 'utf8');
          }

          if (volumeExists && !embedded) {
            try {
              await runOneShotMigration(envs.PLATFORM_DRIVE_TENDERDASH_DOCKER_IMAGE, buildReindexScript(), binds, '');
            } catch (e) {
              // Tenderdash can run without it. The marker stays, so that the next start tries again.
              // eslint-disable-next-line no-param-reassign
              task.title = `${task.title}, without older transactions in its index`;
              process.stderr.write(`Tenderdash's index lacks transactions of the embedded engine. The next start tries again to add them: ${e.message}\n`);

              return;
            }
          }

          if (!embedded) {
            fs.rmSync(hostMarkerPath, { force: true });
          }
        },
      },
    ]);
  }

  syncConsensusEngineDataTask.isSyncNeeded = isSyncNeeded;

  return syncConsensusEngineDataTask;
}
