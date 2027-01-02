import fs from 'node:fs';
import path from 'node:path';
import lockfile from 'proper-lockfile';
import { execFile } from 'node:child_process';
import { Observable } from 'rxjs';

import dockerCompose from '@dashevo/docker-compose';
import isWsl from 'is-wsl';

import hasbin from 'hasbin';
import { load as parseYaml } from 'js-yaml';
import util from 'node:util';
import semver from 'semver';
import { readImageState, readRecordedImages, commitImageState } from '../update/images/state.js';
import { loadImageLock } from '../update/images/lock.js';
import { resolveServiceImages, splitReference } from '../update/images/resolve.js';
import pullMutableImagesFactory from '../update/images/pullMutableImagesFactory.js';

import detectSingleNodeQuorumSupport from '../core/quorum/detectSingleNodeQuorumSupport.js';
import assertLocalCoreCompatible from '../core/assertLocalCoreCompatible.js';
import { PACKAGE_ROOT_DIR } from '../constants.js';
import isEmbeddedConsensus from '../config/isEmbeddedConsensus.js';
import withAbort from '../util/withAbort.js';
import inspectDockerImage, { imageUnavailableReason } from './inspectDockerImage.js';
import { formatImagePlatform, getInspectedImagePlatform, parseImagePlatform } from './imagePlatform.js';
import { platformImageId, runningImageId } from '../update/pinnedImage.js';
import ContainerIsNotPresentError from './errors/ContainerIsNotPresentError.js';
import DockerComposeError from './errors/DockerComposeError.js';
import ServiceAlreadyRunningError from './errors/ServiceAlreadyRunningError.js';
import ServiceIsNotRunningError from './errors/ServiceIsNotRunningError.js';

const execFileAsync = util.promisify(execFile);

const COMPOSE_MIN_VERSION_FOR_DEFAULT_PLATFORM = '2.14.2';

export default class DockerCompose {
  /**
   * Minimal
   *
   * @type {string}
   */
  static DOCKER_COMPOSE_MIN_VERSION = '2.0.0';

  /**
   * @type {string}
   */
  static DOCKER_MIN_VERSION = '20.10.0';

  /**
   * @type {Docker}
   */
  #docker;

  /**
   * @type {StartedContainers}
   */
  #startedContainers;

  /**
   * @type {boolean}
   */
  #isDockerSetupVerified = false;

  #composeVersion;

  /**
   * @type {Error}
   */
  #dockerVerifiicationError;

  /**
   * @type {HomeDir}
   */
  #homeDir;

  /**
   * @type {function}
   */
  #generateEnvs;

  /**
   * @type {function}
   */
  #getServiceList;

  /**
   * @type {dockerPull}
   */
  #dockerPull;

  #configFileRepository;

  /**
   * @param {Docker} docker
   * @param {StartedContainers} startedContainers
   * @param {HomeDir} homeDir
   * @param {generateEnvs} generateEnvs
   * @param {getServiceList} getServiceList
   * @param {dockerPull} dockerPull
   * @param {ConfigFileJsonRepository} configFileRepository
   */
  constructor(docker, startedContainers, homeDir, generateEnvs, getServiceList, dockerPull, configFileRepository) {
    this.#configFileRepository = configFileRepository;
    this.#docker = docker;
    this.#startedContainers = startedContainers;
    this.#homeDir = homeDir;
    this.#generateEnvs = generateEnvs;
    this.#getServiceList = getServiceList;
    this.#dockerPull = dockerPull;
  }

  async probeLocalCore(pin) {
    return detectSingleNodeQuorumSupport(pin);
  }

  async guardLocalCore(config, pins, { reset = false } = {}) {
    if (!pins.core) { return; }
    const chain = config.options?.core?.local?.chain;
    if (!chain?.profile || (!reset && chain.imageId === pins.core.imageId)) { return; }
    const image = { ...await this.probeLocalCore(pins.core), imageId: pins.core.imageId };
    // A soft reset replaces the data but retains the quorum profile. Check
    // support before removing anything, then record the image at setup.
    assertLocalCoreCompatible(chain, image, { reset });
    if (reset) { return; }

    // Start and mint do not hold a command-wide config lock. Only update the
    // chain we checked, leaving concurrent edits to other options intact.
    const record = { ...image, profile: chain.profile };
    this.#configFileRepository.update((file) => {
      const node = file.getConfig(config.getName());
      const current = node.get('core.local.chain');
      // A reset clears the record in memory and saves it when it ends, so the
      // stored copy can still name the previous image here.
      if (current.profile !== chain.profile || (chain.imageId && current.imageId !== chain.imageId)) {
        throw new Error('Local chain changed while checking the Core image. Retry the command.');
      }
      node.set('core.local.chain', record);
    });
    config.set('core.local.chain', record);
  }

  /**
   * Run service
   *
   * @param {Config} config
   * @param {string} serviceName
   * @param {array} [command]
   * @param {array} [options]
   * @param {string} [expectedImageId] - the image probed before local setup
   * @return {Promise<Container>}
   */
  async runService(config, serviceName, command = [], options = [], expectedImageId = undefined) {
    await this.throwErrorIfNotInstalled();

    if (await this.isServiceRunning(config, serviceName)) {
      throw new ServiceAlreadyRunningError(serviceName);
    }

    const { pins } = await this.prepareImages(config, { serviceNames: [serviceName] });
    if (expectedImageId && expectedImageId !== pins[serviceName].imageId) {
      throw new Error('The prepared image changed during local chain setup');
    }
    await this.guardLocalCore(config, pins);
    let containerName;

    try {
      const { out } = await dockerCompose.run(
        serviceName,
        command,
        {
          ...this.#createOptions(config, { pins }),
          commandOptions: options,
        },
      );

      containerName = out.trim();
    } catch (e) {
      throw new DockerComposeError(e);
    }

    this.#startedContainers.addContainer(containerName);

    const container = this.#docker.getContainer(containerName);
    const target = pins[serviceName].imageId;
    if (runningImageId(await container.inspect(), target) !== target) {
      throw new Error(`One-off ${serviceName} started with a different image from its prepared target`);
    }
    return container;
  }

  /**
   * Checks if node is running by checking whether first container
   * from the targeted node is in `running` state
   *
   * @param {Config} config
   * @param {Object} [options]
   * @param {string[]} [options.profiles] - Filter by profiles, or with
   *  serviceNames the profiles to enable
   * @param {string[]} [options.serviceNames] - Check these services only
   * @return {Promise<boolean>}
   */
  async isNodeRunning(config, options = { profiles: [] }) {
    await this.throwErrorIfNotInstalled(options.signal);

    if (options.serviceNames) {
      return this.#isAnyServiceRunning(config, options.serviceNames, options.signal, options.profiles);
    }

    let serviceList = this.#getServiceList(config);

    if (options.profiles?.length > 0) {
      serviceList = serviceList.filter((service) => (
        service.profiles.some((profile) => options.profiles.includes(profile))
      ));
    }

    // The config's own profiles make up the model, so every service it
    // enables is in the listing. The filter's profiles are not enabled: a
    // selection without Core makes the project invalid when a selected
    // service depends on Core.
    return this.#isAnyServiceRunning(config, serviceList.map((service) => service.name), options.signal);
  }

  /**
   * List the project's running containers and pick the named services here
   *
   * `docker compose ps <names>` fails before Compose 2.15 when a named service
   * has no container, and that read as "not running". Without names, older
   * Compose versions leave out the containers of services whose profile is not
   * enabled, so the profiles to enable come with the names.
   *
   * @param {Config} config
   * @param {string[]} serviceNames
   * @param {string[]} [profiles]
   * @return {Promise<boolean>}
   */
  async #isAnyServiceRunning(config, serviceNames, signal, profiles = []) {
    if (serviceNames.length === 0) {
      return false;
    }

    const containers = await this.getContainersList(config, { profiles, ...(signal ? { signal } : {}) });

    return containers.some(({ Service: service, State: state }) => state === 'running'
      && serviceNames.includes(service));
  }

  /**
   * Checks if service is running
   *
   * @param {Config} config
   * @param {string} serviceName filter by service name
   * @return {Promise<boolean>}
   */
  async isServiceRunning(config, serviceName, { signal } = {}) {
    await this.throwErrorIfNotInstalled(signal);

    const [container] = await this.getContainersList(config, {
      filterServiceNames: serviceName,
      ...(signal ? { signal } : {}),
    });

    return container?.State === 'running';
  }

  /**
   * Up docker compose
   *
   * @param {Config} config
   * @param {Object} [options]
   * @param {string[]} [options.profiles] - Filter by profiles
   * @return {Promise<void>}
   */
  async up(config, options) {
    await this.throwErrorIfNotInstalled();

    const { pins } = options?.pins ? options : await this.prepareImages(config, options);
    await this.guardLocalCore(config, pins);
    try {
      await this.#removeDisabledTor(config, options);
      await this.#removeDisabledTenderdash(config, options);
      await dockerCompose.upAll({
        ...this.#createOptions(config, { ...options, pins }),
        commandOptions: ['--no-build'],
      });
    } catch (e) {
      throw new DockerComposeError(e);
    }
  }

  /**
   * Build docker compose images
   *
   * @param {Config} config
   * @param {Object} [options]
   * @param {string} [options.serviceName]
   * @return {Observable<{string}>}
   */

  async build(config, options = {}) {
    const envs = this.#generateEnvs(config);

    return this.buildWithEnvs(envs, options);
  }

  /**
   * Build docker compose images
   *
   * @param {Object} envs
   * @param {Object} [options]
   * @param {string} [options.serviceName]
   * @return {Observable<{string}>}
   */

  async buildWithEnvs(envs, options = {}) {
    try {
      return new Observable(async (observer) => {
        await this.throwErrorIfNotInstalled();

        const callback = (e) => {
          observer.next(e.toString());
        };

        if (options.serviceName) {
          await dockerCompose.buildOne(options.serviceName, {
            ...this.#createOptionsWithEnvs(envs),
            callback,
          });
        } else {
          await dockerCompose.buildAll({
            ...this.#createOptionsWithEnvs(envs),
            callback,
          });
        }

        observer.complete();
      });
    } catch (e) {
      throw new DockerComposeError(e);
    }
  }

  /**
   * Stop all or selected docker compose containers
   *
   * @param {Config} config
   * @param {Object} [options]
   * @param {string[]} [options.profiles] - Filter by profiles
   * @return {Promise<void>}
   */
  async stop(config, options = {}) {
    const {
      beforeStop, signal, serviceNames, ...composeOptions
    } = options;
    if (serviceNames?.length === 0) {
      return;
    }
    await this.throwErrorIfNotInstalled(signal);

    await beforeStop?.({ stage: 'pre-cleanup' });

    try {
      if (!serviceNames) {
        await this.#removeDisabledTor(config, { ...composeOptions, signal });
        await this.#removeDisabledTenderdash(config, { ...composeOptions, signal });
      }
    } catch (e) {
      signal?.throwIfAborted();
      throw new DockerComposeError(e);
    }

    await beforeStop?.({ stage: 'stop' });

    try {
      const commandOptions = this.#createOptions(config, composeOptions);
      if (serviceNames) {
        await dockerCompose.stopMany(commandOptions, ...serviceNames);
      } else {
        await dockerCompose.stop(commandOptions);
      }
    } catch (e) {
      throw new DockerComposeError(e);
    }
  }

  /**
   * A disabled sidecar is absent from Compose's model, so stop/up cannot remove
   * it. Use project and service labels to find it without touching other nodes
   * or deleting its persistent Tor state. Platform-only operations leave it alone.
   *
   * @param {Config} config
   * @param {Object} [options]
   * @param {string[]} [options.profiles]
   * @return {Promise<void>}
   */
  async #removeDisabledTor(config, { profiles = [], signal } = {}) {
    if (config.get('core.tor.enabled') || (profiles.length > 0 && !profiles.includes('core'))) {
      return;
    }

    await this.#removeDisabledService(config, 'core_tor', 30, signal);
  }

  /**
   * With the embedded consensus engine, drive_tenderdash is disabled in Compose,
   * so stop/up cannot stop or remove a leftover container from an earlier run.
   *
   * @param {Config} config
   * @param {Object} [options]
   * @param {string[]} [options.profiles]
   * @return {Promise<void>}
   */
  async #removeDisabledTenderdash(config, { profiles = [], signal } = {}) {
    if (
      !isEmbeddedConsensus(config)
      || (profiles.length > 0 && !profiles.some((profile) => profile.startsWith('platform')))
    ) {
      return;
    }

    await this.#removeDisabledService(config, 'drive_tenderdash', 40, signal);
  }

  /**
   * Stop and remove any containers for a service disabled in Compose while keeping its volumes.
   *
   * @param {Config} config
   * @param {string} serviceName
   * @param {number} stopTimeoutSeconds
   * @param {AbortSignal} [signal]
   * @return {Promise<void>}
   */
  async #removeDisabledService(config, serviceName, stopTimeoutSeconds, signal) {
    const { COMPOSE_PROJECT_NAME: projectName } = this.#generateEnvs(config);
    const containers = await withAbort(signal, () => this.#docker.listContainers({
      all: true,
      ...(signal ? { abortSignal: signal } : {}),
      filters: {
        label: [
          `com.docker.compose.project=${projectName}`,
          `com.docker.compose.service=${serviceName}`,
        ],
      },
    }));

    for (const { Id } of containers) {
      const container = this.#docker.getContainer(Id);
      try {
        try {
          await withAbort(signal, () => container.stop({ t: stopTimeoutSeconds, ...(signal ? { abortSignal: signal } : {}) }));
        } catch (e) {
          if (e.statusCode !== 304) { // Already stopped containers still need removal.
            throw e;
          }
        }
        await withAbort(signal, () => (signal ? container.remove({ abortSignal: signal }) : container.remove()));
      } catch (e) {
        if (e.statusCode !== 404) { // Another lifecycle operation may have removed it.
          throw e;
        }
      }
    }
  }

  /**
   * Inspect service
   *
   * @param {Config} config
   * @param {string} serviceName
   * @return {Promise<Object>}
   */
  async inspectService(config, serviceName) {
    await this.throwErrorIfNotInstalled();

    const containerIds = await this.getContainerIds(config, {
      filterServiceNames: serviceName,
    });

    if (containerIds.length === 0) {
      throw new ContainerIsNotPresentError(serviceName);
    }

    const container = this.#docker.getContainer(containerIds[0]);

    return container.inspect();
  }

  async inspectServiceReplicas(config, name) {
    await this.throwErrorIfNotInstalled();
    const ids = await this.getContainerIds(config, { filterServiceNames: name });
    if (!ids.length) { throw new ContainerIsNotPresentError(name); }
    return Promise.all(ids.map((id) => this.#docker.getContainer(id).inspect()));
  }

  /**
   * Execute command
   *
   * @param {Config} config
   * @param {string} serviceName
   * @param {string|string[]} command
   * @param {string[]} [commandOptions]
   * @return {Promise<object>}
   */
  async execCommand(config, serviceName, command, commandOptions, signal) {
    if (signal) {
      const options = this.#createOptions(config);
      try {
        const { stdout, stderr } = await execFileAsync(
          'docker',
          ['compose', ...options.composeOptions, 'exec', '-T', ...(commandOptions ?? []), serviceName, ...command],
          { cwd: options.cwd, env: options.env, signal },
        );
        return { out: stdout, err: stderr, exitCode: 0 };
      } catch (error) {
        signal.throwIfAborted();
        throw new DockerComposeError({ out: error.stdout, err: error.stderr ?? error.message, exitCode: error.code });
      }
    }

    await this.throwErrorIfNotInstalled();

    if (!(await this.isServiceRunning(config, serviceName))) {
      throw new ServiceIsNotRunningError(config.getName(), serviceName);
    }

    let commandOutput;

    const options = {
      ...this.#createOptions(config),
      commandOptions: commandOptions ?? [],
    };

    try {
      commandOutput = await dockerCompose.exec(
        serviceName,
        command,
        options,
      );
    } catch (e) {
      throw new DockerComposeError(e);
    }

    return commandOutput;
  }

  /**
   * Read the replica counts from the same active Compose model used by up.
   *
   * @param {Config} config
   * @return {Promise<Object<string, number>>}
   */
  async getServiceReplicas(config, { signal } = {}) {
    await this.throwErrorIfNotInstalled(signal);

    let services;
    try {
      const options = this.#createOptions(config);
      if (signal) {
        const { stdout } = await execFileAsync('docker', ['compose', ...options.composeOptions, 'config'], {
          cwd: options.cwd, env: options.env, signal, maxBuffer: 4 * 1024 * 1024,
        });
        ({ services } = parseYaml(stdout));
      } else {
        const { data } = await dockerCompose.config(options);
        ({ services } = data.config);
      }
    } catch (e) {
      signal?.throwIfAborted();
      throw new DockerComposeError(e);
    }

    return Object.fromEntries(Object.entries(services).map(([name, service]) => [
      name, service.scale ?? service.deploy?.replicas ?? 1,
    ]));
  }

  /**
   * Get compose container ids
   *
   * @param {Config} config
   * @param {Object} [options={}] optional
   * @param {string|string[]} [options.filterServiceNames] - Filter by service name
   * @param {boolean} [options.all=false] - Return stopped containers as well
   * @return {Promise<string[]>}
   */
  async getContainerIds(
    config,
    {
      filterServiceNames = undefined,
      all = false,
    } = {},
  ) {
    const commandOptions = ['--quiet'];

    if (all) {
      commandOptions.push('--all');
    }

    if (filterServiceNames) {
      commandOptions.push(filterServiceNames);
    }

    try {
      const { data: { services } } = await dockerCompose.ps({
        ...this.#createOptions(config),
        commandOptions,
      });

      return services.map((service) => service.name);
    } catch (e) {
      if (e.err && e.err.startsWith('no such service:')) {
        return [];
      }

      throw new DockerComposeError(e);
    }
  }

  /**
   * Get list of compose containers
   *
   * @param {Config} config
   * @param {Object} [options={}] optional
   * @param {string|string[]} [options.filterServiceNames] - Filter by service name
   * @param {boolean} [options.all=false] - Return stopped containers as well
   * @param {string[]} [options.profiles] - Profiles to enable
   * @return {Promise<object[]>}
   */
  async getContainersList(
    config,
    {
      filterServiceNames = undefined,
      all = false,
      profiles = [],
      signal,
    } = {},
  ) {
    if (signal) {
      const { COMPOSE_PROJECT_NAME: project } = this.#generateEnvs(config);
      const containers = await withAbort(signal, () => this.#docker.listContainers({
        all,
        filters: { label: [`com.docker.compose.project=${project}`] },
        abortSignal: signal,
      }));
      return containers.map((container) => ({
        ...container,
        ID: container.Id,
        Service: container.Labels?.['com.docker.compose.service'],
      })).filter(({ Service }) => !filterServiceNames || [filterServiceNames].flat().includes(Service));
    }
    const commandOptions = ['--format', 'json'];

    if (all) {
      commandOptions.push('--all');
    }

    if (filterServiceNames) {
      commandOptions.push(filterServiceNames);
    }

    try {
      const { data: { json } } = await dockerCompose.ps({
        ...this.#createOptions(config, { profiles }),
        commandOptions,
      });

      return json;
    } catch (e) {
      if (e.err && e.err.startsWith('no such service:')) {
        return [];
      }

      throw new DockerComposeError(e);
    }
  }

  /**
   * A named volume of the given services, and the labels Docker gives such a
   * volume when Compose creates it
   *
   * @typedef {Object} VolumeCandidate
   * @property {string} name - the volume's Docker name
   * @property {string} project - the Compose project that creates it
   * @property {string[]} keys - the Compose keys the given services mount it
   *  under: Docker labels a volume with the key Compose created it for, and
   *  one created for another key was made for something else
   */

  /**
   * Get the named volumes that only the given services use
   *
   * Docker knows a volume by its name, and several keys of the Compose files
   * can give the same one, so each check is on that name. The project's whole
   * model is read, every profile enabled by Compose's wildcard: given service
   * names, Compose describes only them and what they depend on, and it leaves
   * out a service whose profile is not enabled, with the keys only that
   * service mounts. Either way the services that mount the same volume would
   * go unseen. dashmate's own list of profiles misses one that only an
   * override declares, and Compose cannot list them while a service the
   * config enables depends on one it does not.
   *
   * A volume is left out when any key that names it is external, since the
   * operator manages it, and when a service that is not removed with the
   * given ones mounts it under any key, Core included, since removing it
   * would take that service's data.
   *
   * Whether Docker has a candidate and whose it is are left to
   * isVolumeOwned, asked just before the volume is removed.
   *
   * @param {Config} config
   * @param {Object} options
   * @param {string[]} options.serviceNames - the services whose volumes are
   *  looked up
   * @param {string[]} [options.removedServiceNames] - every service removed
   *  with them, the given ones included
   * @return {Promise<VolumeCandidate[]>}
   */
  async getVolumeCandidates(config, {
    serviceNames,
    removedServiceNames = serviceNames,
  }) {
    if (serviceNames.length === 0) {
      return [];
    }

    await this.throwErrorIfNotInstalled();

    let project;
    try {
      const { out } = await dockerCompose.execCompose('config', [], {
        ...this.#createOptions(config, { profiles: ['*'] }),
        commandOptions: ['--format', 'json'],
      });

      project = JSON.parse(out);
    } catch (e) {
      throw new DockerComposeError(e);
    }

    const { services = {}, volumes = {} } = project;
    const projectName = project.name ?? this.#generateEnvs(config).COMPOSE_PROJECT_NAME;

    // Without the service its volumes are unknown, and skipping it would
    // leave them in place unnoticed.
    serviceNames.forEach((serviceName) => {
      if (!services[serviceName]) {
        throw new Error(`Docker Compose did not describe service '${serviceName}' in 'docker compose config'`);
      }
    });

    const getDockerName = (key) => volumes[key]?.name ?? `${projectName}_${key}`;

    const getMountedKeys = (service) => (service.volumes ?? [])
      .filter((mount) => mount.type === 'volume' && mount.source)
      .map((mount) => mount.source);

    // Docker name to every key of the model that names it
    const keysByName = new Map();
    new Set([...Object.keys(volumes), ...Object.values(services).flatMap(getMountedKeys)])
      .forEach((key) => {
        const name = getDockerName(key);

        keysByName.set(name, (keysByName.get(name) ?? new Set()).add(key));
      });

    const namesMountedElsewhere = new Set(Object.entries(services)
      .filter(([serviceName]) => !removedServiceNames.includes(serviceName))
      .flatMap(([, service]) => getMountedKeys(service))
      .map(getDockerName));

    const mountedKeys = Array.from(new Set(serviceNames
      .flatMap((serviceName) => getMountedKeys(services[serviceName]))));

    const names = new Set(mountedKeys.map(getDockerName));

    return Array.from(names)
      .filter((name) => !namesMountedElsewhere.has(name))
      .filter((name) => !Array.from(keysByName.get(name)).some((key) => volumes[key]?.external))
      .map((name) => ({
        name,
        project: projectName,
        keys: mountedKeys.filter((key) => getDockerName(key) === name),
      }));
  }

  /**
   * Whether Docker has the volume and labels it as created by its project for
   * one of its keys
   *
   * A mounted volume is not necessarily the project's own: an override can
   * mount one that another project created under the same explicit name.
   *
   * @param {VolumeCandidate} candidate
   * @return {Promise<boolean>}
   */
  async isVolumeOwned({ name, project, keys }) {
    let labels;
    try {
      ({ Labels: labels } = await this.#docker.getVolume(name).inspect());
    } catch (e) {
      // Never created, so nothing to remove
      if (e.statusCode === 404) {
        return false;
      }

      throw e;
    }

    return labels?.['com.docker.compose.project'] === project
      && keys.includes(labels?.['com.docker.compose.volume']);
  }

  /**
   * Down docker compose
   *
   * @param {Config} config
   * @param {Object} [options]
   * @param {Object} [options.removeVolumes=false]
   * @return {Promise<void>}
   */
  async down(config, options = {}) {
    await this.throwErrorIfNotInstalled();

    const commandOptions = ['--remove-orphans'];

    if (options.removeVolumes) {
      commandOptions.push('-v');
    }

    try {
      await dockerCompose.down({
        ...this.#createOptions(config),
        commandOptions,
      });
    } catch (e) {
      throw new DockerComposeError(e);
    }
  }

  /**
   * Remove docker compose
   *
   * @param {Config} config
   * @param {Object} [options]
   * @param {string[]} [options.serviceNames]
   * @param {string[]} [options.profiles]
   * @return {Promise<void>}
   */
  async rm(config, {
    serviceNames = [],
    profiles = [],
    removeVolumes = false,
    force = false,
  } = {}) {
    await this.throwErrorIfNotInstalled();

    const commandOptions = ['--stop'];

    if (removeVolumes) {
      commandOptions.push('-v');
    }

    if (force) {
      commandOptions.push('--force');
    }

    try {
      await dockerCompose.rm({
        ...this.#createOptions(config, { profiles }),
        commandOptions,
      }, ...serviceNames);
    } catch (e) {
      throw new DockerComposeError(e);
    }
  }

  /**
   * Pull docker compose
   *
   * @param {Config} config
   * @return {Promise<void>}
   */
  async pull(config) {
    await this.throwErrorIfNotInstalled();

    try {
      await dockerCompose.pullAll({
        ...this.#createOptions(config),
        commandOptions: ['-q'],
      });
    } catch (e) {
      throw new DockerComposeError(e);
    }
  }

  /**
   * Pull images required by the config that are not present on the host
   *
   * Docker Compose pulls a missing image only when it creates the container,
   * which during a restart happens after the node has already been stopped.
   * A failed pull would then leave the node down, so images are fetched
   * upfront and the caller can abort while the node is still running.
   *
   * @param {Config|Config[]} configOrGroup
   * @param {Object} [options]
   * @param {string[]} [options.profiles] - Filter by profiles
   * @param {function} [options.onProgress] - Called with pull progress messages
   * @return {Promise<string[]>} images that have been pulled
   */
  imageState(config, { lock } = loadImageLock()) {
    const file = this.#homeDir.joinPath(config.getName(), 'image-pins.json');
    return lock.flavor === 'helper' ? readRecordedImages(file) : readImageState(file);
  }

  async lockImageState(config) {
    const file = this.#homeDir.joinPath(config.getName(), 'image-pins.json');
    fs.mkdirSync(path.dirname(file), { recursive: true, mode: 0o700 });
    return lockfile.lock(file, { realpath: false, retries: 0 });
  }

  async prepareImages(config, options = {}) {
    const { profiles = [], serviceNames, discover = 'start', signal, localOnly } = options;
    const services = this.#getServiceList(config, { allProfiles: Boolean(serviceNames) }).filter((service) => (
      (!serviceNames || serviceNames.includes(service.name)) && (!profiles.length
      || !service.profiles.length || service.profiles.some((profile) => profiles.includes(profile)))
    ));
    if (serviceNames?.some((name) => !services.some((service) => service.name === name))) {
      throw new Error('Cannot prepare an unknown Compose service');
    }
    const file = this.#homeDir.joinPath(config.getName(), 'image-pins.json');
    const release = options.lockHeld ? null : await this.lockImageState(config);
    try {
      const state = readImageState(file);
      const pins = await resolveServiceImages(config, { services, state, discover: localOnly ? 'prepared' : discover });
      const prepared = {};
      const rows = [];
      let daemon;
      for (const service of [...services].sort((a, b) => Number(b.isBuiltLocally) - Number(a.isBuiltLocally))) {
        const pin = pins[service.name];
        let target = service.platform ?? process.env.DOCKER_DEFAULT_PLATFORM;
        if (!target) {
          daemon ??= await withAbort(signal, () => this.#docker.info());
          target = `${daemon.OSType}/${daemon.Architecture}`;
        }
        const platform = parseImagePlatform(target);
        if (!localOnly && discover === 'update' && pin.authority === 'unverified') {
          const pull = pullMutableImagesFactory(() => [{ ...service, image: pin.pullRef }], this.#docker);
          const [result] = await pull(config, { signal, platform: formatImagePlatform(platform) });
          if (result.updated === 'error') { throw new Error(result.error); }
        }
        if (!localOnly) {
          await this.pullMissingImages(config, {
            ...options,
            profiles: [],
            platform,
            services: [{ ...service, image: pin.pullRef }],
          });
        }
        const metadata = await inspectDockerImage(this.#docker, pin.pullRef, { signal, platform });
        const actual = getInspectedImagePlatform(metadata);
        if (!metadata.Id || !actual || formatImagePlatform(actual) !== formatImagePlatform(platform)) {
          throw new Error(`Missing prepared image ${pin.pullRef} for ${target}`);
        }
        const imageId = platformImageId(metadata, pin.digest);
        if (!imageId) { throw new Error(`Cannot establish a platform-specific image ID for ${pin.pullRef}`); }
        const held = state.pins[service.name];
        if (localOnly && (held?.imageId !== imageId || held.displayRef !== pin.displayRef
          || held.configured !== pin.configured || held.authority !== pin.authority || held.pullRef !== pin.pullRef
          || held.platform !== formatImagePlatform(platform))) {
          throw new Error(`The prepared image for ${service.name} changed before stop`);
        }
        // A helper renewing a certificate can reuse the registry digest observed on
        // the host even when the operator deliberately runs a mutable gateway tag.
        const observedRef = !pin.digest && service.name === 'gateway' && metadata.RepoDigests?.find((ref) => (
          splitReference(ref).repository === pin.repository
        ));
        prepared[service.name] = Object.freeze({
          ...pin,
          ...(observedRef && { observedRef }),
          ...(imageId === pin.digest && { platformManifestDigest: imageId }),
          platform: formatImagePlatform(platform),
          imageId,
        });
        const changed = held?.imageId !== imageId;
        const updated = changed ? 'updated' : 'up to date';
        rows.push({
          name: service.name, title: service.title, image: pin.displayRef, updated, note: pin.note,
        });
      }
      signal?.throwIfAborted();
      if (!localOnly) { commitImageState(file, state, prepared); }
      return { pins: Object.freeze(prepared), rows };
    } finally {
      await release?.();
    }
  }

  async pullMissingImages(configOrGroup, {
    profiles = [], onProgress = undefined, signal, services, platform: effectivePlatform, prepared,
  } = {}) {
    await this.throwErrorIfNotInstalled(signal);

    const defaultPlatform = process.env.DOCKER_DEFAULT_PLATFORM;
    if (defaultPlatform && (!this.#composeVersion
      || semver.lt(this.#composeVersion, COMPOSE_MIN_VERSION_FOR_DEFAULT_PLATFORM))) {
      throw new Error('To restart, unset DOCKER_DEFAULT_PLATFORM or upgrade Docker Compose '
        + `to ${COMPOSE_MIN_VERSION_FOR_DEFAULT_PLATFORM} or higher so container creation honors the requested platform.`);
    }

    const platform = effectivePlatform ?? parseImagePlatform(defaultPlatform);
    const configs = Array.isArray(configOrGroup) ? configOrGroup : [configOrGroup];
    let serviceList = services ?? configs.flatMap((config) => this.#getServiceList(config));

    if (profiles.length > 0) {
      // Compose creates a service when one of its profiles is enabled, and
      // always creates a service that declares no profiles at all
      serviceList = serviceList.filter((service) => service.profiles.length === 0
        || service.profiles.some((profile) => profiles.includes(profile)));
    }

    if (prepared) {
      // Protect every build in the group before a remote service may pull the same tag.
      const builds = serviceList.filter((service) => service.isBuiltLocally);
      for (const build of builds) {
        let target = build.platform || defaultPlatform;
        if (!target) {
          const daemon = await this.#docker.info();
          target = `${daemon.OSType}/${daemon.Architecture}`;
        }
        const platformWanted = parseImagePlatform(target);
        const reason = await imageUnavailableReason(this.#docker, build.localBuildImage, platformWanted, signal);
        if (reason) { throw new Error(`Locally built image ${build.localBuildImage} ${reason}`); }
      }
      for (const config of configs) {
        const { pins } = await this.prepareImages(config, { profiles, onProgress, signal });
        prepared.set(config.getName(), pins);
      }
      return prepared;
    }

    const localImages = new Set();
    const remoteImages = new Set();
    for (const service of serviceList) {
      if (service.isBuiltLocally) {
        localImages.add(service.localBuildImage);
      } else {
        remoteImages.add(service.image);
      }
    }

    // All members share one Docker host. A registry pull must never supply
    // a tag that another active service expects from a local source build.
    for (const image of localImages) {
      const reason = await imageUnavailableReason(this.#docker, image, platform, signal);
      if (reason) {
        throw new Error(`Locally built image ${image} ${reason}`);
      }
      remoteImages.delete(image);
    }

    const pulledImages = [];

    for (const image of remoteImages) {
      if (!await imageUnavailableReason(this.#docker, image, platform, signal)) {
        continue;
      }

      try {
        const reportProgress = (message) => {
          if (onProgress && message?.status) {
            const progress = message.progress ? ` ${message.progress}` : '';

            onProgress(`${image}: ${message.status}${progress}`);
          }
        };
        const platformName = platform && formatImagePlatform(platform);
        const options = signal ? [signal] : [];
        await withAbort(signal, () => this.#dockerPull(image, reportProgress, platformName, ...options));
      } catch (e) {
        signal?.throwIfAborted();
        throw new Error(`Failed to pull image ${image}: ${e.message}`);
      }

      // Docker can report a successful pull without producing the image,
      // and the whole point of pulling here is to know the image is on the host
      const reason = await imageUnavailableReason(this.#docker, image, platform, signal);
      if (reason) {
        throw new Error(`Failed to pull image ${image}: it ${platform ? reason : 'is still not present on the host'}`);
      }

      pulledImages.push(image);
    }

    return pulledImages;
  }

  /**
   * Logs
   *
   * @param {Config} config
   * @param {string[]} services
   * @param {Object} options
   * @param {number} options.tail
   * @return {Promise<{exitCode: number | null, out: string, err: string}>}
   */
  async logs(config, services = [], options = {}) {
    await this.throwErrorIfNotInstalled();

    const args = [...services];
    if (options.tail) {
      args.unshift('--tail', options.tail.toString());
    }

    const commandOptions = this.#createOptions(config);

    try {
      return await dockerCompose.logs(args, commandOptions);
    } catch (e) {
      throw new DockerComposeError(e);
    }
  }

  /**
   * @return {Promise<void>}
   */
  async throwErrorIfNotInstalled(signal) {
    signal?.throwIfAborted();
    if (this.#isDockerSetupVerified) {
      if (this.#dockerVerifiicationError) {
        throw this.#dockerVerifiicationError;
      } else {
        return;
      }
    }

    try {
      await this.throwErrorIfDockerIsNotInstalled(signal);

      await this.throwErrorIfDockerComposeIsNotInstalled(signal);
    } catch (e) {
      signal?.throwIfAborted();
      this.#dockerVerifiicationError = e;

      throw e;
    } finally {
      this.#isDockerSetupVerified = !signal?.aborted;
    }
  }

  /**
   * @private
   */
  async throwErrorIfDockerIsNotInstalled(signal) {
    const dockerInstallLink = 'https://docs.docker.com/engine/install/';
    const dockerPostInstallLinuxLink = 'https://docs.docker.com/engine/install/linux-postinstall/';
    const dockerContextLink = 'https://docs.docker.com/engine/context/working-with-contexts/';

    // Check docker
    if (!hasbin.sync('docker')) {
      throw new Error(`Docker is not installed. Please follow instructions ${dockerInstallLink}`);
    }

    let dockerVersionInfo;
    try {
      const options = signal ? [{ abortSignal: signal }] : [];
      dockerVersionInfo = await withAbort(signal, () => this.#docker.version(...options));
    } catch (e) {
      signal?.throwIfAborted();
      throw new Error(`Can't connect to Docker Engine: ${e.message}.\n\nPossible reasons:\n1. Docker is not started\n2. Permission issues ${dockerPostInstallLinuxLink}\n3. Wrong context ${dockerContextLink}`);
    }

    if (typeof dockerVersionInfo === 'string') {
      // Old versions
      const parsedVersion = semver.coerce(dockerVersionInfo);

      if (parsedVersion === null) {
        if (process.env.DEBUG) {
          // eslint-disable-next-line no-console
          console.warn(`Can't parse version from dockerVersionInfo: ${util.inspect(dockerVersionInfo)}`);
        }

        return;
      }

      if (semver.lt(parsedVersion, DockerCompose.DOCKER_MIN_VERSION)) {
        throw new Error(`Update Docker to version ${DockerCompose.DOCKER_MIN_VERSION} or higher. Please follow instructions ${dockerInstallLink}`);
      }
    } else {
      // Since 1.39
      if (typeof dockerVersionInfo?.Components[0]?.Details?.ApiVersion !== 'string') {
        if (process.env.DEBUG) {
          // eslint-disable-next-line no-console
          console.warn(`Docker API version must be a string: ${util.inspect(dockerVersionInfo)}`);
        }

        return;
      }

      const parsedVersion = semver.coerce(dockerVersionInfo.Components[0].Details.ApiVersion);

      if (parsedVersion === null) {
        if (process.env.DEBUG) {
          // eslint-disable-next-line no-console
          console.warn(`Can't parse docker API version: ${util.inspect(dockerVersionInfo)}`);
        }

        return;
      }

      const minVersion = '1.25.0';

      if (semver.lt(parsedVersion, minVersion)) {
        throw new Error(`Update Docker Engine to version ${minVersion} or higher. Please follow instructions ${dockerInstallLink}`);
      }
    }
  }

  /**
   * @private
   */
  async throwErrorIfDockerComposeIsNotInstalled(signal) {
    const dockerComposeInstallLink = 'https://docs.docker.com/compose/install/';

    // Check docker compose
    let version;
    try {
      if (signal) {
        ({ stdout: version } = await execFileAsync('docker', ['compose', 'version', '--short'], { signal }));
      } else {
        ({ out: version } = await dockerCompose.version());
      }
    } catch {
      signal?.throwIfAborted();
      throw new Error(`Docker Compose V2 is not available in your system. Please follow instructions ${dockerComposeInstallLink}`);
    }

    this.#composeVersion = typeof version === 'string' ? semver.parse(version.trim()) : null;
    if (typeof version !== 'string') {
      if (process.env.DEBUG) {
        // eslint-disable-next-line no-console
        console.warn(`docker compose version is not a string: ${util.inspect(version)}`);
      }

      return;
    }

    // Keep the permissive minimum-version check for ordinary Compose operations.
    // Only a complete version from "compose version --short" can confirm feature support.
    const parsedVersion = this.#composeVersion ?? semver.coerce(version);

    if (parsedVersion === null) {
      if (process.env.DEBUG) {
        // eslint-disable-next-line no-console
        console.warn(`Can't parse docker compose version: ${util.inspect(version)}`);
      }

      return;
    }

    if (parsedVersion.compareMain(DockerCompose.DOCKER_COMPOSE_MIN_VERSION) < 0) {
      throw new Error(`Update Docker Compose to version ${DockerCompose.DOCKER_COMPOSE_MIN_VERSION} or higher. Please follow instructions ${dockerComposeInstallLink}`);
    }
  }

  /**
   * @private
   * @param {Config} config
   * @param {Object} [options]
   * @return {{cwd: string, env: Object}}
   */
  #createOptions(config, options = {}) {
    const envs = this.#generateEnvs(config, options.pins);

    return this.#createOptionsWithEnvs(envs, options);
  }

  /**
   * @private
   * @param {Object} envs
   * @param {Object} [options]
   * @return {{cwd: string, env: Object}}
   */
  #createOptionsWithEnvs(envs, options = {}) {
    const env = {
      ...process.env,
      ...envs,
    };

    if (isWsl) {
      // Solving issue under WSL when after restart container volume is not being mounted properly
      // https://github.com/docker/for-win/issues/4812
      // Following fix forces container recreation
      env.WSL2_FIX = Date.now();
    }

    const composeOptions = [];

    if (options.profiles?.length > 0) {
      options.profiles.forEach((profile) => {
        composeOptions.push('--profile', profile);
      });
    }

    return {
      cwd: PACKAGE_ROOT_DIR,
      env,
      composeOptions,
    };
  }
}
