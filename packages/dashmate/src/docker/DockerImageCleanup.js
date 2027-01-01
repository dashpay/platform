import withAbort from '../util/withAbort.js';
import inspectDockerImage from './inspectDockerImage.js';

// Docker Hub repositories dashmate ships or has shipped, by the service they
// run. A retired repository stays here under the service that replaced it, so
// its images count as older versions of that service.
const SERVICES = new Map([
  ['dashpay/dashd', 'core'],
  ['dashpay/drive', 'drive'],
  ['dashpay/dapi', 'dapi'],
  ['dashpay/rs-dapi', 'dapi'],
  ['dashpay/tenderdash', 'tenderdash'],
  ['dashpay/dashmate-helper', 'helper'],
  ['dashpay/envoy', 'gateway'],
  ['dashpay/quorum-list-server', 'quorum-list'],
  ['dashpay/insight', 'insight'],
  ['dashpay/insight-api', 'insight-api'],
]);

// Labels of the Platform Dockerfile. They identify an image that has lost both
// its tag and its repository digest. The maintainer alone is not enough: the
// test images carry it too.
const SERVICES_BY_DESCRIPTION = new Map([
  ['Drive ABCI Rust', 'drive'],
  ['DAPI Node.JS', 'dapi'],
  ['Dash Platform API (DAPI) - Rust Implementation', 'dapi'],
  ['Dashmate Helper Node.JS', 'helper'],
]);

/**
 * The service an image belongs to, or null when it is not only dashmate's.
 *
 * @param {Object} image
 * @param {string[]} [image.RepoTags]
 * @param {string[]} [image.RepoDigests]
 * @param {Object} [labels]
 * @return {string|null}
 */
function getImageService({ RepoTags, RepoDigests }, labels) {
  const references = [...(RepoTags ?? []), ...(RepoDigests ?? [])]
    .filter((reference) => !reference.startsWith('<none>'));

  if (references.length === 0) {
    return labels?.maintainer === 'Dash Developers <dev@dash.org>'
      ? SERVICES_BY_DESCRIPTION.get(labels.description) ?? null
      : null;
  }

  // One unrelated alias on the same image protects all of it. The dashpay
  // namespace of another registry is not Docker Hub's.
  const services = new Set(references.map((reference) => SERVICES.get(
    reference.replace(/^(?:docker\.io|index\.docker\.io)\//, '')
      .split('@')[0].replace(/:[^/]+$/, ''),
  ) ?? null));

  return services.size === 1 ? [...services][0] : null;
}

/**
 * Pick the images of one service that neither the current version nor a quick
 * return to the previous one needs.
 *
 * The previous version is the one that ran, not the last one pulled: an image
 * that was replaced before the node ever started it is of no use. Versions are
 * ordered by build date, since images are pulled by digest and most have no tag
 * to compare. An image newer than every current one is left alone: it is what a
 * rolled back node goes forward to.
 *
 * @param {{id: string, created: number}[]} images
 * @param {Object} ids
 * @param {Set<string>} ids.configuredIds
 * @param {Set<string>} ids.usedIds - images containers use now
 * @param {Set<string>} ids.usedBeforeIds - images containers used before the update
 * @return {{id: string, created: number}[]}
 */
function findSupersededImages(images, { configuredIds, usedIds, usedBeforeIds }) {
  const sorted = [...images].sort((a, b) => a.created - b.created);
  const used = sorted.filter(({ id }) => usedIds.has(id));
  const current = sorted.filter(({ id }) => usedIds.has(id) || configuredIds.has(id));

  // Nothing of this service is configured or used here, so the newest image is
  // the one a return would need.
  if (current.length === 0) {
    return sorted.slice(0, -1)
      .filter(({ id }) => !usedBeforeIds.has(id));
  }

  // What this update's restart replaced is known, and is kept below. For the
  // rest it is the image before the running one: a completed cleanup removes
  // the images that were pulled and never started, so none is in between.
  // One that is current itself is skipped: it stays anyway, and can belong to
  // another node or configuration.
  const isReplaced = sorted.some(({ id }) => usedBeforeIds.has(id) && !usedIds.has(id));
  const previousIds = new Set((used.length > 0 ? used : current)
    .filter(({ id }) => !isReplaced || usedBeforeIds.has(id))
    .map(({ created }) => sorted.findLast((image) => (
      image.created < created && !current.includes(image)))?.id));

  const keptIds = new Set([...current.map(({ id }) => id), ...usedBeforeIds, ...previousIds]);
  const newest = current.at(-1).created;

  return sorted
    .filter(({ id, created }) => created < newest && !keptIds.has(id));
}

/**
 * Removes the Dash images an update leaves behind, keeping the previous version
 * of each service so the node can go back to it without a download.
 *
 * Images are found in Docker itself, so the first run also reclaims the ones
 * that piled up before this existed.
 */
export default class DockerImageCleanup {
  /**
   * @param {Docker} docker
   * @param {getConfiguredDockerImages} getConfiguredDockerImages
   */
  constructor(docker, getConfiguredDockerImages) {
    this.docker = docker;
    this.getConfiguredDockerImages = getConfiguredDockerImages;
  }

  /**
   * @param {Set<string>} references
   * @param {AbortSignal} [signal]
   * @return {Promise<Set<string>>} IDs of the references Docker has
   */
  async #getImageIds(references, signal) {
    const ids = new Set();

    for (const reference of references) {
      const image = await this.#inspect(reference, signal);
      if (image) {
        ids.add(image.Id);
      }
    }

    return ids;
  }

  /**
   * @param {string} reference
   * @param {AbortSignal} [signal]
   * @return {Promise<Object|null>}
   */
  async #inspect(reference, signal) {
    try {
      return await inspectDockerImage(this.docker, reference, { signal });
    } catch (e) {
      if (e.statusCode === 404) {
        return null;
      }

      throw e;
    }
  }

  /**
   * @param {AbortSignal} [signal]
   * @return {Promise<string>}
   */
  async #getDaemonId(signal) {
    const { ID: id } = await withAbort(signal, () => this.docker.info({ abortSignal: signal }));
    if (!id) {
      throw new Error('Cannot identify the Docker daemon');
    }

    return id;
  }

  /**
   * @param {AbortSignal} [signal]
   * @return {Promise<Set<string>>} IDs of the images any container uses,
   *  stopped and unrelated ones included
   */
  async #getUsedImageIds(signal) {
    const containers = await withAbort(signal, () => (
      this.docker.listContainers({ all: true, abortSignal: signal })
    ));

    // The containerd image store reports the platform's own image separately
    return new Set(containers
      .flatMap(({ ImageID: id, ImageManifestDescriptor: manifest }) => [id, manifest?.digest])
      .filter(Boolean));
  }

  /**
   * Note what runs before the update. A restart replaces these containers, and
   * their images are what the node would go back to.
   *
   * @param {Object} [options]
   * @param {AbortSignal} [options.signal]
   * @return {Promise<{daemonId: string, usedIds: Set<string>}>}
   */
  async prepare({ signal } = {}) {
    return {
      daemonId: await this.#getDaemonId(signal),
      usedIds: await this.#getUsedImageIds(signal),
    };
  }

  /**
   * Call only after the update succeeded.
   *
   * @param {{daemonId: string, usedIds: Set<string>}} snapshot - from prepare
   * @param {Object} [options]
   * @param {AbortSignal} [options.signal]
   * @return {Promise<{deleted: string[], skipped: string[]}>}
   */
  async cleanup({ daemonId, usedIds: usedBeforeIds }, { signal } = {}) {
    if (await this.#getDaemonId(signal) !== daemonId) {
      throw new Error('Docker daemon changed during the update');
    }

    // Everything to keep is known before anything is removed. A reference that
    // Docker does not have needs no protection; any other error ends the run.
    const configuredIds = await this.#getImageIds(this.getConfiguredDockerImages(), signal);
    const usedIds = await this.#getUsedImageIds(signal);

    const imagesByService = new Map();
    const images = await withAbort(signal, () => this.docker.listImages({ abortSignal: signal }));
    for (const image of images) {
      const service = getImageService(image, image.Labels);
      if (service && Number.isFinite(image.Created)) {
        const serviceImages = imagesByService.get(service) ?? [];
        serviceImages.push({ id: image.Id, created: image.Created });
        imagesByService.set(service, serviceImages);
      }
    }

    // Newest first, whatever the service. A cleanup can be cut short, and an
    // image that was pulled and never started must not outlive it: the next one
    // would take it for the previous version.
    const superseded = [...imagesByService]
      .flatMap(([service, serviceImages]) => (
        findSupersededImages(serviceImages, { configuredIds, usedIds, usedBeforeIds })
          .map((image) => ({ ...image, service }))))
      .sort((a, b) => b.created - a.created);

    const deleted = [];
    const skipped = [];

    for (const { id, service } of superseded) {
      // Another Docker client can move a tag and another command can save a
      // different image while this runs, so look again at the image and at
      // what is configured just before removing it.
      const image = await this.#inspect(id, signal);
      if (!image || getImageService(image, image.Config?.Labels) !== service
        || (await this.#getImageIds(this.getConfiguredDockerImages(), signal)).has(id)) {
        continue;
      }

      try {
        // Without force Docker refuses an image that a container uses, one
        // created since the listing included.
        await withAbort(signal, () => this.docker.getImage(id)
          .remove({ force: false, noprune: true, abortSignal: signal }));
        deleted.push(id);
      } catch (e) {
        if (e.statusCode === 409) {
          skipped.push(id);
        } else if (e.statusCode !== 404) {
          throw e;
        }
      }
    }

    return { deleted, skipped };
  }
}
