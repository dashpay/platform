import yaml from 'js-yaml';
import fs from 'fs';
import path from 'path';
import lodash from 'lodash';
import {
  DASHMATE_HELPER_DOCKER_IMAGE,
  EMBEDDED_CONSENSUS_DOCKER_IMAGE,
  PACKAGE_ROOT_DIR,
} from '../constants.js';

/**
 * Expand simple `${ENV_VAR:-default}` compose profile placeholders using envs.
 *
 * @param {string} profile
 * @param {Object<string, string>} envs
 * @return {string}
 */
function resolveProfileEnv(profile, envs) {
  const match = profile.match(/^\$\{([A-Z0-9_]+)(?::-(.*))?\}$/);
  if (!match) {
    return profile;
  }

  const [, envName, defaultValue = ''] = match;
  return envs[envName] || defaultValue;
}

/**
 * @param {generateEnvs} generateEnvs
 * @param {getConfigProfiles} getConfigProfiles
 * @return {getServiceList}
 */
export default function getServiceListFactory(generateEnvs, getConfigProfiles) {
  /**
   * Returns list of services and corresponding docker images from the config
   *
   * @typedef {function} getServiceList
   * @param {Config} config
   * @param {Object} [options]
   * @param {boolean} [options.allProfiles=false] - Also list the services of
   *  profiles the config does not enable
   * @return {Object[]}
   */
  function getServiceList(config, { allProfiles = false, pins } = {}) {
    const envs = generateEnvs(config, pins);

    const composeFiles = envs.COMPOSE_FILE.split(':').map((filenameOrPath) => {
      if (filenameOrPath.startsWith('docker-compose')) {
        const file = fs.readFileSync(path.join(PACKAGE_ROOT_DIR, filenameOrPath));
        return yaml.load(file);
      }

      return null;
    })
      .filter((e) => !!e);

    const profiles = getConfigProfiles(config);

    const composeFile = composeFiles
      // reduce multiple docker compose file into single
      .reduce((composeFilesAcc, currentValue) => lodash.merge(composeFilesAcc, currentValue), {});

    const services = Object.entries(composeFile.services)
      // map to array of services and populate with data
      .map((composeFileServiceEntry) => {
        const [serviceName,
          {
            image: serviceImage, labels, profiles: serviceProfiles, build: serviceBuild, platform,
          }] = composeFileServiceEntry;

        const title = labels?.['org.dashmate.service.title'];

        if (!title) {
          throw new Error(`Label for dashmate service ${serviceName} is not defined`);
        }

        const serviceImageEnv = serviceImage.match(/([A-Z_]+)/);
        const composeImage = serviceImageEnv ? envs[serviceImageEnv[0]] : serviceImage;

        // A service with a build section is built from sources on this host,
        // so its image exists only locally and can't be pulled from a registry.
        // No registry has the embedded consensus engine either.
        const isBuiltLocally = Boolean(serviceBuild)
          || composeImage === EMBEDDED_CONSENSUS_DOCKER_IMAGE;

        const resolvedProfiles = (serviceProfiles ?? [])
          .map((profile) => resolveProfileEnv(profile, envs))
          .filter(Boolean);

        return ({
          name: serviceName,
          title,
          // Status reports the helper release even when Compose runs a local build.
          image: pins?.[serviceName]?.displayRef ?? (serviceName === 'dashmate_helper' ? DASHMATE_HELPER_DOCKER_IMAGE : composeImage),
          ...(platform && { platform }),
          isBuiltLocally,
          localBuildImage: isBuiltLocally ? composeImage : undefined,
          profiles: resolvedProfiles,
        });
      });

    if (allProfiles) {
      return services;
    }

    return services.filter((service) => service.profiles.length === 0
      || service.profiles.some((serviceProfile) => profiles.includes(serviceProfile)));
  }

  return getServiceList;
}
