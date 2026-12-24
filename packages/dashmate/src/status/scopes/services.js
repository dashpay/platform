import { replicaImageState } from '../../update/pinnedImage.js';
import ContainerIsNotPresentError from '../../docker/errors/ContainerIsNotPresentError.js';
import { DockerStatusEnum } from '../enums/dockerStatus.js';
/**
 * @param {DockerCompose} dockerCompose
 * @param getServiceList
 * @returns {getServicesScopeFactory}
 */
export default function getServicesScopeFactory(dockerCompose, getServiceList) {
  /**
   * Get platform status scope
   *
   * @typedef {Promise} getPlatformScope
   * @param {Config} config
   * @returns {Promise<Object>}
   */
  async function getServicesScope(config) {
    const state = dockerCompose.imageState?.(config);
    const services = getServiceList(config, { pins: state?.pins });

    const counts = state && Object.keys(state.pins).length
      ? await dockerCompose.getServiceReplicas(config).catch(() => ({})) : {};
    const scope = {};

    for (const { name, title, image } of services) {
      let containerId;
      let status;
      let replicas = [];

      try {
        replicas = await dockerCompose.inspectServiceReplicas(config, name);
        const [info] = replicas;
        ({
          Id: containerId,
          State: {
            Status: status,
          },
        } = info);

        scope[name] = {
          title,
          containerId: containerId ? containerId.slice(0, 12) : null,
          image,
          status,
        };
      } catch (e) {
        status = null;

        if (e instanceof ContainerIsNotPresentError) {
          status = DockerStatusEnum.not_started;
        } else if (process.env.DEBUG) {
          // eslint-disable-next-line no-console
          console.error(e);
        }

        scope[name] = {
          title,
          containerId: null,
          image,
          status,
        };
      }
      if (state) {
        const pin = state.pins[name];
        const floor = pin?.version ? state.floors[`${pin.repository}:${pin.version.split('-')[1]?.split('.')[0] ?? 'final'}`] : null;
        const observed = replicaImageState(replicas, pin, counts[name]);
        Object.assign(scope[name], {
          authority: pin?.authority ?? 'unknown',
          digest: pin?.digest ?? null,
          floor: floor ?? null,
          preparedImageId: pin?.imageId ?? null,
          runningImageId: observed.runningImageIds[0] ?? null,
          ...observed,
          note: pin?.note ?? null,
          allowUnverifiedUnneeded: pin?.allowUnverifiedUnneeded ?? false,
        });
      }
    }

    return scope;
  }

  return getServicesScope;
}
