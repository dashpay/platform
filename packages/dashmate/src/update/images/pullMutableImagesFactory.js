import lodash from 'lodash';
import findPullStreamError from '../../docker/findPullStreamError.js';
import sanitizeRemoteText from '../../util/sanitizeRemoteText.js';

/**
 * @param {getServiceList} getServiceList
 * @param {docker} docker
 * @return {pullMutableImages}
 */
export default function pullMutableImagesFactory(getServiceList, docker) {
  /**
   * Pulls all recent images by given config
   * @typedef {pullMutableImages}
   *
   * @param {Config} config
   * @param {Object} [options]
   * @param {number} [options.timeoutMs]
   * @param {AbortSignal} [options.signal]
   *
   * @return {object[]}
   */
  async function pullMutableImages(config, { timeoutMs, signal, platform } = {}) {
    const services = getServiceList(config);

    return Promise.all(
      lodash.uniqBy(services, 'image')
        .map(async ({
          name, title, image, isBuiltLocally,
        }) => {
          // An image built from sources on this host has nothing to pull
          if (isBuiltLocally) {
            return {
              name, title, image, updated: 'built locally',
            };
          }

          return new Promise((resolve, reject) => {
            let stream;
            let timer;
            let settled = false;
            let abort;
            const request = timeoutMs !== undefined || signal ? new AbortController() : null;
            const finish = (result) => {
              if (settled) {
                return;
              }
              settled = true;
              clearTimeout(timer);
              signal?.removeEventListener('abort', abort);
              resolve({ name, title, image, ...result });
            };
            const cancel = (error) => {
              finish({ updated: 'error', error });
              request?.abort();
              stream?.destroy();
            };
            abort = () => {
              settled = true;
              clearTimeout(timer);
              reject(signal.reason);
              request?.abort();
              stream?.destroy();
            };
            if (signal?.aborted) {
              abort();
              return;
            }
            signal?.addEventListener('abort', abort, { once: true });
            if (timeoutMs !== undefined) {
              timer = setTimeout(() => cancel('Docker image pull timed out'), timeoutMs);
            }

            const onPull = (err, pullStream) => {
              if (settled) {
                pullStream?.destroy();
                return;
              }
              stream = pullStream;
              if (err) {
                // A registry response body can reach the operator's terminal
                // through this message, so it is made safe to print
                finish({ updated: 'error', error: sanitizeRemoteText(err.message) });

                return;
              }

              // followProgress owns the stream: it joins messages split across
              // chunks, splits them the way Docker writes them and reports
              // transport failures. A failed pull arrives as a regular message
              docker.modem.followProgress(stream, (streamError, output) => {
                const error = sanitizeRemoteText(streamError?.message)
                  ?? findPullStreamError(output);

                if (error) {
                  finish({ updated: 'error', error });

                  return;
                }

                const status = output
                  .find((message) => message?.status?.startsWith('Status: '))
                  ?.status;

                if (status?.includes('Image is up to date for')) {
                  finish({ updated: 'up to date' });

                  return;
                }

                if (status?.includes('Downloaded newer image for')) {
                  finish({ updated: 'updated' });

                  return;
                }

                finish({ updated: 'error', error: 'Docker did not report the pull result' });
              });
            };
            try {
              if (request || platform) {
                docker.pull(image, { abortSignal: request?.signal, platform }, onPull);
              } else {
                docker.pull(image, onPull);
              }
            } catch (error) {
              settled = true;
              clearTimeout(timer);
              signal?.removeEventListener('abort', abort);
              reject(error);
            }
          });
        }),
    );
  }

  return pullMutableImages;
}
