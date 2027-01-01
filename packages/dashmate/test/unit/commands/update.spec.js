import fs from 'node:fs';
import childProcess from 'node:child_process';
import { EventEmitter } from 'node:events';
import { PassThrough } from 'node:stream';
import {
  asFunction, asValue, createContainer, InjectionMode,
} from 'awilix';
import chalk from 'chalk';
import Docker from 'dockerode';
import dotenv from 'dotenv';
import { Listr } from 'listr2';
import lockfile from 'proper-lockfile';
import graceful from 'node-graceful';
import semver from 'semver';
import { AUTO_UPDATE_STATE } from '../../../src/update/autoUpdateState.js';
import restartUpdatedNode from '../../../src/update/restartUpdatedNode.js';
import AutoUpdateCommand from '../../../src/commands/auto-update.js';
import UpdateCommand from '../../../src/commands/update.js';
import BaseCommand from '../../../src/oclif/command/BaseCommand.js';
import { DASHMATE_HELPER_DOCKER_IMAGE, DASHMATE_VERSION } from '../../../src/constants.js';
import HomeDir from '../../../src/config/HomeDir.js';
import DockerComposeError from '../../../src/docker/errors/DockerComposeError.js';
import RenewalRecordRepository from '../../../src/ssl/renewalRecord/RenewalRecordRepository.js';
import getBaseConfigFactory from '../../../configs/defaults/getBaseConfigFactory.js';
import pullMutableImagesFactory from '../../../src/update/images/pullMutableImagesFactory.js';
import CertificateUnresolvedError from '../../../src/ssl/errors/CertificateUnresolvedError.js';
import { CERTIFICATE_STATUS } from '../../../src/ssl/checkGatewayCertificateFactory.js';
import MuteOneLineError from '../../../src/oclif/errors/MuteOneLineError.js';
import getConfigProfilesFactory from '../../../src/config/getConfigProfilesFactory.js';
import renderGatewayRestartCommand from '../../../src/ssl/renderGatewayRestartCommand.js';

describe('Update command', () => {
  let config;
  let mockServicesList;
  let mockGetServicesList;
  let mockDocker;
  let mockDockerResponse;
  let dockerCompose;
  let homeDir;
  let stderr;
  let exitCode;
  let dockerImageCleanup;
  let imageCleanupSnapshot;

  /**
   * Docker answers a pull with a stream of newline separated JSON messages
   *
   * @param {Object[]|string[]} messages
   * @return {PassThrough}
   */
  function createPullStream(messages) {
    const stream = new PassThrough();

    messages.forEach((message) => {
      stream.write(typeof message === 'string' ? message : `${JSON.stringify(message)}\r\n`);
    });

    stream.end();

    return stream;
  }

  /**
   * @param {Object} verdict
   * @return {Object}
   */
  const passingVerdict = () => ({
    status: CERTIFICATE_STATUS.CHECKS_PASSED,
    reasons: [],
    warnings: [],
    skipped: [],
    provider: 'letsencrypt',
    installed: null,
    expiresInDays: 6,
  });

  /**
   * @param {Object} overrides
   * @return {Object}
   */
  const invalidVerdict = (overrides = {}) => ({
    ...passingVerdict(),
    status: CERTIFICATE_STATUS.INVALID,
    reasons: [{ code: 'EXPIRED', message: 'The installed certificate expired on 2026-05-01 - 111 days ago' }],
    ...overrides,
  });

  /**
   * @param {Object} options
   * @return {Promise}
   */
  function runUpdate(options = {}) {
    const {
      command = new UpdateCommand(),
      flags = {},
      updateNode,
      checkGatewayCertificate = () => passingVerdict(),
      gatewayCertificateTask = () => async () => {},
      findPendingSetup = () => null,
      assertPlatformCanStart = () => {},
    } = options;
    const parsedFlags = {
      format: 'json',
      verbose: false,
      'skip-certificate-check': false,
      'non-interactive': false,
      ...flags,
    };

    const { container } = command;
    command.container = {
      ...container,
      resolve: (name) => ({ gatewayCertificateTask, dockerImageCleanup }[name]
        ?? container.resolve(name)),
    };

    return command.runWithDependencies(
      {},
      parsedFlags,
      mockDocker,
      config,
      updateNode ?? pullMutableImagesFactory(mockGetServicesList, mockDocker),
      checkGatewayCertificate,
      dockerCompose,
      new RenewalRecordRepository(homeDir),
      Object.assign(assertPlatformCanStart, { findPendingSetup }),
      getConfigProfilesFactory(),
    );
  }

  /**
   * Answer DockerCompose#isNodeRunning from a set of running services: by
   * name, by the profiles a service belongs to, or any at all.
   *
   * @param {string[]} services
   * @return {Function}
   */
  function runningServices(services) {
    const profiles = {
      core: ['core'],
      drive_abci: ['platform'],
      drive_tenderdash: ['platform'],
      gateway: ['platform'],
    };

    return async (_, options = {}) => {
      if (options.serviceNames) {
        return options.serviceNames.some((name) => services.includes(name));
      }

      if (options.profiles?.length > 0) {
        return services.some((name) => (profiles[name] ?? [])
          .some((profile) => options.profiles.includes(profile)));
      }

      return services.length > 0;
    };
  }

  beforeEach(function it() {
    // The command reads the recorded renewal outcome from here, so it needs a
    // real directory rather than a stub - an absent record is a state the
    // guidance handles, and it is the one these tests are in.
    homeDir = HomeDir.createTemp();

    const getBaseConfig = getBaseConfigFactory(homeDir);

    config = getBaseConfig();
    config.set('network', 'mainnet');
    config.set('platform.enable', true);

    mockDockerResponse = { status: 'Status: Image is up to date for' };
    mockServicesList = [{ name: 'fake', image: 'fake', title: 'FAKE' }];

    mockGetServicesList = this.sinon.stub().callsFake(() => mockServicesList);
    mockDocker = {
      // The real modem is used on purpose: it owns the pull stream parsing
      modem: new Docker().modem,
      pull: this.sinon.stub()
        .callsFake((image, cb) => cb(false, createPullStream([mockDockerResponse]))),
    };
    dockerCompose = { isNodeRunning: this.sinon.stub().resolves(false) };
    imageCleanupSnapshot = {};
    dockerImageCleanup = {
      prepare: this.sinon.stub().resolves(imageCleanupSnapshot),
      cleanup: this.sinon.stub().resolves({ deleted: [], skipped: [] }),
    };

    stderr = '';
    this.sinon.stub(process.stderr, 'write').callsFake((chunk, callback) => {
      stderr += chunk;
      if (typeof callback === 'function') {
        callback();
      }
      return true;
    });

    exitCode = process.exitCode;
  });

  afterEach(() => {
    process.exitCode = exitCode;
    homeDir.remove();
  });

  it('should just update', async () => {
    await runUpdate();

    expect(mockGetServicesList).to.have.been.calledOnceWithExactly(config);
    expect(mockDocker.pull).to.have.been.calledOnceWith(mockServicesList[0].image);
    expect(dockerImageCleanup.prepare).to.have.been.calledOnce();
    expect(dockerImageCleanup.prepare).to.have.been.calledBefore(mockDocker.pull);
    expect(dockerImageCleanup.cleanup).to.have.been.calledOnceWith(imageCleanupSnapshot);
    expect(stderr).not.to.contain('Docker image cleanup');
  });

  it('should allow image cleanup to be disabled without inspecting Docker', async () => {
    await runUpdate({ flags: { 'skip-image-cleanup': true } });

    expect(dockerImageCleanup.prepare).not.to.have.been.called();
    expect(dockerImageCleanup.cleanup).not.to.have.been.called();
    expect(mockDocker.pull).to.have.been.calledOnce();
  });

  it('should still pull when preparing cleanup fails', async () => {
    dockerImageCleanup.prepare.rejects(new Error('cannot inspect images'));

    await runUpdate();

    expect(mockDocker.pull).to.have.been.calledOnce();
    expect(dockerImageCleanup.cleanup).not.to.have.been.called();
    expect(stderr).to.contain('Docker image cleanup skipped: cannot inspect images');
    expect(process.exitCode).to.equal(0);
  });

  it('should warn without failing the update when cleanup fails', async () => {
    dockerImageCleanup.cleanup.rejects(new Error('cannot delete image'));

    await runUpdate();

    expect(stderr).to.contain('Docker image cleanup warning: cannot delete image');
    expect(process.exitCode).to.equal(0);
  });

  it('should keep cleanup diagnostics out of JSON stdout', async function it() {
    let stdout = '';
    this.sinon.stub(process.stdout, 'write').callsFake((chunk) => {
      stdout += chunk;
      return true;
    });
    dockerImageCleanup.cleanup.resolves({ deleted: ['old-image'], skipped: [] });

    await runUpdate();

    expect(JSON.parse(stdout)).to.deep.equal([
      { name: 'fake', title: 'FAKE', image: 'fake', updated: 'up to date' },
    ]);
    expect(stderr).to.contain('removed 1 old image(s)');
  });

  describe('bare non-interactive compatibility', () => {
    const cases = [
      { trigger: 'no terminal', tty: false, flags: { format: 'plain' } },
      { trigger: 'CI', tty: true, ci: '1', flags: { format: 'plain' } },
      { trigger: 'JSON', tty: true, flags: { format: 'json' } },
      {
        trigger: '--non-interactive',
        tty: true,
        flags: { format: 'plain', 'non-interactive': true },
      },
    ];

    cases.forEach(({
      trigger, tty, ci = '0', flags,
    }) => {
      it(`should preserve stdout, stderr and exit status with ${trigger}`, async function it() {
        this.sinon.stub(chalk, 'level').value(0);
        this.sinon.useFakeTimers({ toFake: ['setInterval', 'clearInterval'] });
        this.sinon.stub(process, 'env').value({ ...process.env, CI: ci, DASHMATE_NON_INTERACTIVE: '0' });
        const stdout = this.sinon.stub(process.stdout, 'write').returns(true);
        const terminal = [
          [process.stdin, 'isTTY', tty],
          [process.stdout, 'isTTY', tty],
          [process.stderr, 'isTTY', false],
          [process.stdout, 'columns', 80],
          [process.stdout, 'rows', 24],
        ];
        const descriptors = terminal.map(([stream, property]) => Object.getOwnPropertyDescriptor(stream, property));
        terminal.forEach(([stream, property, value]) => {
          Object.defineProperty(stream, property, { value, configurable: true });
        });
        const probe = this.sinon.stub().resolves([]);
        const spawn = this.sinon.stub(childProcess, 'spawn');
        const resolve = this.sinon.stub();
        const command = new UpdateCommand();
        command.container = { resolve };
        dockerCompose.getContainersList = probe;
        let interactive;

        try {
          await runUpdate({
            command,
            flags,
            gatewayCertificateTask: (selectedConfig, options) => {
              interactive = options.interactive;

              return async () => {};
            },
          });
        } finally {
          stdout.restore();
          terminal.forEach(([stream, property], index) => {
            const descriptor = descriptors[index];
            if (descriptor) {
              Object.defineProperty(stream, property, descriptor);
            } else {
              Reflect.deleteProperty(stream, property);
            }
          });
        }

        const fixtureName = trigger === '--non-interactive' ? 'flag' : trigger.replace(' ', '-');
        const fixture = new URL(`../../fixtures/update/bare-${fixtureName}.json`, import.meta.url);
        let output = stdout.args.map(([chunk]) => chunk).join('');
        if (process.platform === 'win32') {
          output = output.replaceAll('√', '✔').replaceAll('■', '◼')
            .replaceAll('\u001b[93m-\u001b[39m', '\u001b[93m⠋\u001b[39m');
        }
        expect({
          stdout: output.replaceAll('\r\n', '\n'),
          stderr: stderr.replaceAll('\r\n', '\n'),
          exitCode: process.exitCode,
        }).to.deep.equal(JSON.parse(fs.readFileSync(fixture, 'utf8')));
        expect(interactive).to.equal(false);
        // No update offer is probed for. The one listing is the helper's own,
        // which reports a node still running an earlier dashmate's services.
        expect(probe.getCalls().map(({ args }) => args[1]))
          .to.deep.equal([{ filterServiceNames: 'dashmate_helper' }]);
        expect(resolve).not.to.have.been.called();
        expect(spawn).not.to.have.been.called();
      });
    });
  });

  it('should report the automatic DKG deadline as a structured deferral', async function it() {
    const command = new UpdateCommand();
    command.parsedFlags = { apply: true, 'auto-update': true, format: 'json' };
    const log = this.sinon.stub(command, 'log');
    await command.finally(Object.assign(new Error('The DKG wait expired.'), {
      code: 'DKG_WAIT_TIMEOUT',
    }));
    expect(JSON.parse(log.firstCall.firstArg).node).to.include({ state: 'deferred' });
  });

  describe('--apply', () => {
    const core = { Service: 'core', State: 'running' };
    const platform = ['drive_abci', 'drive_tenderdash', 'rs_dapi', 'gateway']
      .map((Service) => ({ Service, State: 'running' }));
    const helper = (Image) => ({ Service: 'dashmate_helper', State: 'running', Image });
    const current = [core, ...platform, helper(DASHMATE_HELPER_DOCKER_IMAGE)];
    const old = [core, ...platform, helper('dashpay/dashmate-helper:5.0.0')];
    const requirements = Object.fromEntries(current.map(({ Service }) => [Service, 1]));
    const fullnodeReply = new DockerComposeError({
      exitCode: 91,
      err: 'error code: -32603\nerror message:\nThis node does not run an active masternode.\n',
      out: '',
    });
    const images = [{ name: 'core', title: 'Core', updated: 'up to date', image: 'dashpay/dashd:23' }];
    let command;
    let deps;
    let sandbox;
    let assertPlatformCanStart;
    let updateNode;
    let checkCertificate;
    let readCertificate;
    let findPendingSetup;
    let masternodeStatus;
    let stop;
    let duringDkgWait;

    beforeEach(function it() {
      this.sinon.stub(process, 'env').value({
        ...process.env, DASHMATE_UPDATED_FROM: '', DASHMATE_PACKAGE_UPGRADED: '',
      });
      sandbox = this.sinon;
      command = new UpdateCommand();
      masternodeStatus = sandbox.stub().rejects(Object.assign(
        new Error('This node does not run an active masternode.'),
        { code: -32603 },
      ));
      stop = sandbox.stub();
      duringDkgWait = sandbox.stub();
      deps = {
        homeDir,
        configFile: { isChanged: () => false },
        configFileRepository: {
          configFilePath: homeDir.joinPath('config.json'),
          acquire: sandbox.stub(),
          isExclusive: sandbox.stub().returns(true),
          write: this.sinon.stub(),
          release: this.sinon.stub(),
        },
        writeConfigTemplates: this.sinon.stub(),
        getServiceList: () => current.map(({ Service: name }) => ({ name })),
        getConnectionHost: async () => '127.0.0.1',
        createRpcClient: () => ({ callWithParams: masternodeStatus }),
        restartNodeTask: this.sinon.stub().callsFake((_, { beforeStop } = {}) => new Listr([{
          task: async (ctx) => {
            duringDkgWait(ctx);
            await beforeStop?.();
            stop();
          },
        }])),
        stopAllContainers: this.sinon.stub().resolves(),
        startedContainers: { getContainers: () => [] },
      };
      command.container = {
        resolve: (name) => deps[name],
        has: (name) => Object.hasOwn(deps, name),
      };
      dockerCompose.getContainersList = this.sinon.stub().resolves(old);
      dockerCompose.getContainersList.onThirdCall().resolves(current);
      dockerCompose.getServiceReplicas = this.sinon.stub().resolves(requirements);
      dockerCompose.execCommand = this.sinon.stub().rejects(fullnodeReply);
      assertPlatformCanStart = this.sinon.stub().resolves();
      updateNode = this.sinon.stub().resolves(images);
      checkCertificate = this.sinon.stub().resolves();
      readCertificate = this.sinon.stub().returns(passingVerdict());
      findPendingSetup = this.sinon.stub().resolves(null);
      fs.writeFileSync(deps.configFileRepository.configFilePath, '{}');
    });

    async function apply(format = 'json', flags = {}) {
      command.parsedFlags = { apply: true, format, ...flags };
      const stdout = sandbox.stub(process.stdout, 'write').returns(true);
      let error;
      try {
        await runUpdate({
          command,
          flags: command.parsedFlags,
          assertPlatformCanStart,
          updateNode,
          gatewayCertificateTask: () => checkCertificate,
          checkGatewayCertificate: readCertificate,
          findPendingSetup,
        });
      } catch (e) {
        error = e;
        await command.catch(e);
      } finally {
        try {
          await command.finally(error);
        } finally {
          stdout.restore();
        }
      }

      const output = stdout.args.map(([chunk]) => chunk).join('');
      return format === 'json' ? JSON.parse(output) : output;
    }

    it('should pull, check the certificate and release the config lock before a DKG-safe restart', async () => {
      process.env.DASHMATE_UPDATED_FROM = '5.0.0';
      duringDkgWait.callsFake((context) => {
        expect(context.isSafe).to.equal(true);
        expect(context.isForce).to.equal(undefined);
        expect(command.holdsConfigLock).to.equal(false);
        expect(deps.configFileRepository.acquire).not.to.have.been.called();
      });
      stop.callsFake(() => {
        expect(deps.configFileRepository.acquire).to.have.been.calledOnceWithExactly({ wait: false });
        expect(deps.configFileRepository.release).to.have.been.calledOnce();
      });

      expect(await apply()).to.deep.equal({
        ok: true,
        dashmate: { version: DASHMATE_VERSION, previousVersion: '5.0.0', package: 'upgraded' },
        images,
        node: { config: config.getName(), state: 'restarted', message: null },
      });
      expect(process.exitCode).to.equal(0);
      expect(deps.restartNodeTask).to.have.been.calledOnceWith(config);
      expect(deps.configFileRepository.release).to.have.been.calledTwice();
      expect(deps.configFileRepository.write).to.have.been.calledOnceWithExactly(deps.configFile);
      expect(deps.writeConfigTemplates).to.have.been.calledOnceWithExactly(config);
      for (const step of [
        updateNode, checkCertificate, deps.writeConfigTemplates,
        deps.configFileRepository.write, deps.configFileRepository.release, assertPlatformCanStart,
      ]) {
        expect(step).to.have.been.calledBefore(deps.restartNodeTask);
      }
      expect(fs.existsSync(homeDir.joinPath('.update-restart.lock'))).to.equal(false);
    });

    it('should clean up images only after the restart, from what ran before it', async () => {
      await apply();

      expect(dockerImageCleanup.prepare).to.have.been.calledBefore(updateNode);
      expect(dockerImageCleanup.cleanup).to.have.been.calledOnceWith(imageCleanupSnapshot);
      expect(dockerImageCleanup.cleanup).to.have.been.calledAfter(stop);
    });

    it('should keep every image when the restart fails', async () => {
      deps.restartNodeTask.throws(new Error('Core did not start'));

      expect((await apply()).node.state).to.equal('failed');
      expect(dockerImageCleanup.cleanup).not.to.have.been.called();
    });

    it('should report the restart as done when the cleanup after it fails', async () => {
      dockerImageCleanup.cleanup.rejects(new Error('cannot delete image'));

      expect((await apply()).node.state).to.equal('restarted');
      expect(process.exitCode).to.equal(0);
    });

    it('should print the image table and a single restart result in plain output', async () => {
      const output = await apply('plain');

      expect(output).to.contain('dashpay/dashd:23');
      expect(output).to.contain(`Restarted ${config.getName()} with dashmate ${DASHMATE_VERSION}.\n`);
      expect(output.match(/Restarted /g)).to.have.lengthOf(1);
      expect(process.exitCode).to.equal(0);
    });

    // The restart that follows starts the gateway on the new certificate, so
    // telling the operator to start it as well would be a second restart.
    it('should not tell the operator to start a gateway the apply restarts anyway', async () => {
      dockerCompose.isNodeRunning = runningServices(['core', 'drive_abci']);
      checkCertificate.callsFake(async (ctx) => {
        ctx.certificateSuccess = 'Certificate obtained for 1.2.3.4.';
        ctx.isGatewayReloadSkipped = true;
      });

      await apply('plain');

      expect(stderr).to.not.contain('The new certificate was installed');
      expect(deps.restartNodeTask).to.have.been.calledOnce();
    });

    // The repair installed a certificate for a gateway that is stopped beside
    // a running Core, and the restart refuses a node with a stopped service -
    // so the operator is told the command that brings the gateway back. With
    // the helper still on an earlier dashmate that is a restart of the whole
    // node: starting Platform alone would update the helper but leave Core
    // on the earlier one, and the next apply would then find nothing to do.
    [
      ['an earlier dashmate', 'dashpay/dashmate-helper:5.0.0', () => 'dashmate restart --config base --safe'],
      ['this dashmate', DASHMATE_HELPER_DOCKER_IMAGE, () => renderGatewayRestartCommand(config)],
    ].forEach(([name, image, expected]) => {
      it(`should say how to start a stopped gateway the apply refused, with a helper on ${name}`, async () => {
        config.set('core.masternode.enable', true);
        dockerCompose.getContainersList.resolves([
          core,
          ...platform.map((service) => (service.Service === 'gateway'
            ? { ...service, State: 'exited' }
            : service)),
          helper(image),
        ]);
        dockerCompose.isNodeRunning = runningServices(['core', 'drive_abci']);
        checkCertificate.callsFake(async (ctx) => {
          ctx.certificateSuccess = 'Certificate obtained for 1.2.3.4.';
          ctx.isGatewayReloadSkipped = true;
        });

        const output = await apply();

        expect(output.node.state).to.equal('failed');
        expect(stderr).to.contain('The new certificate was installed, but the gateway is stopped'
          + ' while Core runs, so it is not serving the new certificate.');
        expect(stderr).to.contain(`\n    ${expected()}\n`);
        expect(deps.restartNodeTask).not.to.have.been.called();
      });
    });

    // The certificate is still unresolved, so the apply's guidance is all the
    // operator gets - and for a gateway stopped beside Core it must not start
    // Platform alone while the helper is on an earlier dashmate.
    [
      ['an earlier dashmate', 'dashpay/dashmate-helper:5.0.0', true],
      ['this dashmate', DASHMATE_HELPER_DOCKER_IMAGE, false],
    ].forEach(([name, image, isOutdated]) => {
      it(`should give an unresolved certificate's stopped gateway the right command on apply with a helper on ${name}`, async () => {
        const verdict = invalidVerdict();
        config.set('core.masternode.enable', true);
        dockerCompose.getContainersList.resolves([
          core,
          ...platform.map((service) => (service.Service === 'gateway'
            ? { ...service, State: 'exited' }
            : service)),
          helper(image),
        ]);
        dockerCompose.isNodeRunning = runningServices(['core', 'drive_abci']);
        readCertificate.returns(verdict);
        checkCertificate.callsFake(async (ctx) => {
          ctx.certificate = verdict;
          throw new CertificateUnresolvedError(verdict);
        });

        await apply();

        expect(stderr).to.contain('The gateway is stopped while Core runs');

        if (isOutdated) {
          expect(stderr).to.not.contain('--platform');
          expect(stderr).to.contain('dashmate restart --config base --safe');
        } else {
          expect(stderr).to.contain('dashmate restart --config base --platform');
        }
      });
    });

    it('should leave the node running if any pull fails', async () => {
      updateNode.resolves([{ ...images[0], updated: 'error', error: 'registry down' }]);

      const output = await apply();

      expect(output.ok).to.equal(false);
      expect(output.node.state).to.equal('failed');
      expect(output.images[0].error).to.equal('registry down');
      expect(process.exitCode).to.equal(1);
      expect(dockerCompose.getContainersList).not.to.have.been.called();
      expect(deps.restartNodeTask).not.to.have.been.called();
    });

    it('should exit without rendering or restarting if the config cannot be saved', async () => {
      deps.configFileRepository.write.throws(new Error('Could not save config'));

      expect((await apply()).node.state).to.equal('failed');
      expect(stderr).to.contain('Could not save config');
      expect(deps.writeConfigTemplates).not.to.have.been.called();
      expect(deps.restartNodeTask).not.to.have.been.called();
      expect(deps.configFileRepository.release).to.have.been.calledOnce();
    });

    it('should report a rejected pull even when it has no image rows', async () => {
      updateNode.rejects(new Error('Docker is unavailable'));
      const output = await apply();

      expect(output.images).to.deep.equal([]);
      expect(output.node.state).to.equal('failed');
      expect(stderr).to.contain('Docker is unavailable');
      expect(deps.restartNodeTask).not.to.have.been.called();
      expect(process.exitCode).to.equal(1);
    });

    it('should restart after an unresolved certificate and exit non-zero', async () => {
      const verdict = invalidVerdict();
      readCertificate.returns(verdict);
      checkCertificate.callsFake((ctx) => {
        ctx.certificate = verdict;
        throw new CertificateUnresolvedError(verdict);
      });

      const output = await apply();

      expect(output.ok).to.equal(false);
      expect(output.node.state).to.equal('restarted');
      expect(stderr).to.contain('is not valid');
      expect(deps.restartNodeTask).to.have.been.calledOnce();
      expect(process.exitCode).to.equal(1);
    });

    it('should leave the running gateway up when its certificate files cannot load', async () => {
      const verdict = invalidVerdict({ reasons: [{ code: 'KEY_MISMATCH', message: 'key mismatch' }] });
      readCertificate.returns(verdict);
      checkCertificate.callsFake((ctx) => {
        ctx.certificate = verdict;
        throw new CertificateUnresolvedError(verdict);
      });

      const output = await apply();

      expect(output.node.state).to.equal('failed');
      expect(output.node.message).to.include('certificate files');
      expect(stop).not.to.have.been.called();
    });

    it('should check certificate files changed during the wait even with enforcement skipped', async () => {
      duringDkgWait.callsFake(() => readCertificate.returns(
        invalidVerdict({ reasons: [{ code: 'KEY_UNUSABLE', message: 'unreadable private key' }] }),
      ));

      expect((await apply('json', { 'skip-certificate-check': true })).node.state).to.equal('failed');
      expect(stop).not.to.have.been.called();
    });

    it('should report a certificate that expired during the DKG wait and finish the restart with exit 1', async () => {
      checkCertificate.callsFake((ctx) => { ctx.certificate = passingVerdict(); });
      duringDkgWait.callsFake(() => readCertificate.returns(invalidVerdict()));

      const output = await apply();
      const finalDiagnostics = stderr.split('\n').filter((line) => line.startsWith('{')).at(-1);

      expect(output.node.state).to.equal('restarted');
      expect(output.ok).to.equal(false);
      expect(JSON.parse(finalDiagnostics).reasons).to.include('EXPIRED');
      expect(stderr).to.contain('is not valid');
      expect(stop).to.have.been.calledOnce();
      expect(process.exitCode).to.equal(1);
    });

    it('should keep certificate enforcement skipped when the certificate expires while waiting', async () => {
      duringDkgWait.callsFake(() => readCertificate.returns(invalidVerdict()));

      expect((await apply('json', { 'skip-certificate-check': true })).ok).to.equal(true);
      expect(stop).to.have.been.calledOnce();
      expect(process.exitCode).to.equal(0);
    });

    it('should print a superseding note in plain output when renewal clears an initial certificate failure', async () => {
      const verdict = invalidVerdict();
      readCertificate.returns(verdict);
      checkCertificate.callsFake((ctx) => {
        ctx.certificate = verdict;
        throw new CertificateUnresolvedError(verdict);
      });
      duringDkgWait.callsFake(() => readCertificate.returns(passingVerdict()));

      const output = await apply('plain');

      expect(output).to.contain(`Restarted ${config.getName()} with dashmate ${DASHMATE_VERSION}.`);
      expect(stderr).to.contain('is not valid');
      expect(stderr).to.contain('Gateway certificate re-checked before restart: the certificate is valid.');
      expect(process.exitCode).to.equal(0);
    });

    it('should keep the superseding plain note out of JSON stderr when renewal clears an initial failure', async () => {
      const verdict = invalidVerdict();
      readCertificate.returns(verdict);
      checkCertificate.callsFake((ctx) => {
        ctx.certificate = verdict;
        throw new CertificateUnresolvedError(verdict);
      });
      duringDkgWait.callsFake(() => readCertificate.returns(passingVerdict()));

      const output = await apply('json');
      const finalDiagnostics = stderr.split('\n').filter((line) => line.startsWith('{')).at(-1);

      expect(output.ok).to.equal(true);
      expect(output.node.state).to.equal('restarted');
      expect(JSON.parse(finalDiagnostics).phase).to.equal('before-restart');
      expect(JSON.parse(finalDiagnostics).status).to.equal(CERTIFICATE_STATUS.CHECKS_PASSED);
      expect(stderr).not.to.contain('Gateway certificate re-checked before restart:');
      expect(process.exitCode).to.equal(0);
    });

    it('should still check the certificate when apply will repair the rendered Tenderdash key', async () => {
      findPendingSetup.callsFake(async (_, options) => (options?.willRender
        ? null
        : new Error('The rendered Tenderdash key is stale')));

      expect((await apply()).node.state).to.equal('restarted');
      expect(checkCertificate).to.have.been.calledOnce();
    });

    it('should reject a running helper when Core is down', async () => {
      dockerCompose.getContainersList.resolves([helper(DASHMATE_HELPER_DOCKER_IMAGE)]);

      const output = await apply();

      expect(output.node.state).to.equal('failed');
      expect(output.node.message).to.include('core');
      expect(deps.restartNodeTask).not.to.have.been.called();
    });

    it('should refuse success if an enabled Platform service did not return after restart', async () => {
      dockerCompose.getContainersList.onThirdCall().resolves(current.filter(({ Service }) => Service !== 'gateway'));

      const output = await apply();

      expect(output.node.state).to.equal('failed');
      expect(output.node.message).to.include('gateway');
      expect(process.exitCode).to.equal(1);
    });

    it('should defer an automatic apply on another daemon before listing or changing containers', async () => {
      process.env.DASHMATE_AUTO_UPDATE_DAEMON = 'system';
      process.env.DASHMATE_AUTO_UPDATE_DEADLINE = String(Date.now() + 60000);
      mockDocker.info = async () => ({ ID: 'rootless' });
      mockDocker.listContainers = sandbox.stub().rejects(new Error('unexpected Docker call'));
      const output = await apply('json', { 'auto-update': true });
      expect(output.node.state).to.equal('deferred');
      expect(mockDocker.listContainers.called || stop.called).to.equal(false);
    });

    const recovering = ['drive_abci', 'drive_tenderdash'];
    [false, true].forEach((delegated) => {
      [false, true].forEach((manualOnly) => {
        const user = delegated ? 'owner' : 'root';
        const expected = manualOnly ? 'skipped' : 'restarted';
        it(`should pass the tick observation through ${user} apply and report ${expected}`, async () => {
          command.dashmateVersion = '5.2.0';
          const tick = new AutoUpdateCommand();
          const project = 'dashmate_base';
          const driveImage = `sha256:${'a'.repeat(64)}`;
          const row = {
            config: config.getName(),
            project,
            driveImage,
            network: 'mainnet',
            chainId: null,
            lockIn: { latest: 16, nextEpoch: 17 },
            chainNextEpoch: 17,
          };
          Object.assign(tick, {
            deb: true,
            dryRun: true,
            environment: {},
            parsedFlags: { format: 'json' },
            account: delegated ? { name: user, home: '/home/owner' } : null,
          });
          sandbox.stub(tick, 'timerEnabled').returns(true);
          sandbox.stub(tick, 'sharedPlan').callsFake(async () => {
            const plan = { mode: 'on-lock-in', rows: [row] };
            tick.daemon = 'system';
            tick.planned.set(user, {
              id: user, plan, requested: true, name: user, account: tick.account, path: homeDir.getPath(),
            });
            return plan;
          });
          sandbox.stub(tick, 'packagePhase').resolves({ outcome: 'up-to-date' });
          const launch = sandbox.stub(childProcess, 'spawn').callsFake(() => {
            const child = new EventEmitter();
            child.stdin = new PassThrough();
            queueMicrotask(() => child.emit('close', 0));
            return child;
          });
          await tick.tick();
          const [file, args, { env }] = launch.firstCall.args;
          expect(args).to.include('apply');
          const key = 'DASHMATE_AUTO_UPDATE_LOCK_IN';
          if (delegated) { expect(file).to.equal('/usr/sbin/runuser'); }
          const payload = delegated ? args.find((arg) => arg.startsWith(`${key}=`))?.slice(key.length + 1) : env[key];
          expect(JSON.parse(payload)).to.deep.equal({ [config.getName()]: row });
          process.env[key] = payload;
          const daemon = 'DASHMATE_AUTO_UPDATE_DAEMON';
          process.env[daemon] = delegated ? args.find((arg) => arg.startsWith(`${daemon}=`))?.slice(daemon.length + 1) : env[daemon];
          expect(process.env[daemon]).to.equal('system');
          mockDocker.info = async () => ({ ID: 'system' });

          const lock = new URL('../../../image-lock.json', import.meta.url);
          const contents = { ...JSON.parse(fs.readFileSync(lock)), protocolVersion: 17 };
          if (manualOnly) { contents.unattended = false; }
          sandbox.stub(fs, 'readFileSync').callThrough()
            .withArgs(sandbox.match((url) => url?.href === lock.href)).returns(JSON.stringify(contents));
          deps.generateEnvs = () => ({ COMPOSE_PROJECT_NAME: project });
          mockDocker.listContainers = async ({ all }) => (all ? [{ Id: 'drive' }] : old.map(({ Service, Image }) => ({
            Labels: { 'com.docker.compose.service': Service }, Image,
          })));
          mockDocker.getContainer = () => ({ inspect: async () => ({
            Image: driveImage, Config: { Env: ['NETWORK=mainnet', 'CHAIN_ID=devnet'] },
          }) });
          const looping = old.map((item) => (recovering.includes(item.Service)
            ? { ...item, State: 'restarting' } : item));
          dockerCompose.getContainersList.onFirstCall().resolves(looping);
          dockerCompose.getContainersList.onSecondCall().resolves(looping);
          process.env.DASHMATE_AUTO_UPDATE_DEADLINE = String(Date.now() + 60000);
          const output = await apply('json', { 'auto-update': true });
          expect(output.node.state, output.node.message).to.equal(expected);
          expect(stop.called).to.equal(!manualOnly);
        });
      });
    });

    [true, false].forEach((all) => {
      [
        'alice', 'missing', 'unavailable', 'changed', 'two helpers', 'one-off', 'stopped', 'deadline',
        'bob', 'home slash', 'mount slash', 'parent segment', 'no silence',
      ].forEach((owner) => {
        it(`should check the helper at stop for ${all ? 'the timer' : '--user bob'} (mount: ${owner})`, async () => {
          const silent = owner !== 'no silence';
          const tick = new AutoUpdateCommand();
          const bob = {
            name: 'bob', id: 'bob', path: homeDir.getPath(), requested: !all, account: { name: 'bob', home: '/home/bob' },
          };
          if (owner === 'home slash') {
            bob.path += '/';
            deps.homeDir = new HomeDir(bob.path);
          }
          const alice = { name: 'alice', silent: true, error: new Error('timeout'), path: '/home/alice/.dashmate' };
          const carol = { name: 'carol', id: 'carol', path: '/carol', account: { name: 'carol', home: '/home/carol' } };
          Object.assign(tick, {
            dryRun: true, environment: {}, parsedFlags: { 'all-homes': all, user: all ? undefined : 'bob', format: 'json' },
          });
          sandbox.stub(tick, 'timerEnabled').returns(true);
          sandbox.stub(tick, 'discover').resolves(silent ? [bob, alice, carol] : [bob, carol]);
          sandbox.stub(tick, 'hostDaemon').resolves('system');
          sandbox.stub(tick, 'inventory').resolves([]);
          sandbox.stub(tick, 'packagePhase').resolves({ outcome: 'up-to-date' });
          const driveImage = `sha256:${'a'.repeat(64)}`;
          sandbox.stub(tick, 'readHostHome').callsFake(async ({ name }) => ({
            plan: {
              daemon: 'system',
              mode: 'on-lock-in',
              projects: [name],
              rows: [{
                project: name,
                config: config.getName(),
                driveImage,
                network: 'mainnet',
                chainId: 'dash',
                lockIn: { latest: 16, nextEpoch: name === 'carol' ? 17 : 16 },
              }],
            },
          }));
          const launch = sandbox.stub(childProcess, 'spawn').callsFake(() => {
            const child = new EventEmitter();
            child.stdin = new PassThrough();
            queueMicrotask(() => child.emit('close', 0));
            return child;
          });
          await tick.tick();
          const args = launch.firstCall.args[1];
          expect(args).to.include('USER=bob');
          for (const arg of args.filter((item) => item.startsWith('DASHMATE_AUTO_UPDATE_'))) {
            process.env[arg.split('=')[0]] = arg.slice(arg.indexOf('=') + 1);
          }
          expect(process.env.DASHMATE_AUTO_UPDATE_SILENT_HOME).to.equal(silent ? '1' : undefined);
          expect(JSON.parse(process.env.DASHMATE_AUTO_UPDATE_LOCK_IN)[config.getName()].chainNextEpoch).to.equal(17);
          command.dashmateVersion = '5.2.0';
          config.set('platform.drive.tenderdash.genesis.chain_id', 'dash');
          const lock = new URL('../../../image-lock.json', import.meta.url);
          const contents = { ...JSON.parse(fs.readFileSync(lock)), protocolVersion: 17 };
          sandbox.stub(fs, 'readFileSync').callThrough()
            .withArgs(sandbox.match((url) => url?.href === lock.href)).returns(JSON.stringify(contents));
          deps.generateEnvs = () => ({ COMPOSE_PROJECT_NAME: 'bob' });
          mockDocker.info = async () => ({ ID: 'system' });
          mockDocker.listContainers = async ({ all: inspect }) => (inspect ? [{ Id: 'drive' }] : old.map(({ Service, Image }) => ({
            Labels: { 'com.docker.compose.service': Service }, Image,
          })));
          mockDocker.getContainer = () => ({ inspect: async () => ({
            Image: driveImage, Config: { Env: ['NETWORK=mainnet', 'CHAIN_ID=dash'] },
          }) });
          let source = owner === 'alice' ? alice.path : homeDir.getPath();
          if (owner === 'mount slash') { source += '/'; }
          if (owner === 'parent segment') { source += '/link/..'; }
          dockerCompose.getContainersList = sandbox.stub().callsFake(async () => (stop.called ? current : [
            ...old.slice(0, -1), { ...old.at(-1), Mounts: owner === 'missing' ? [] : [{ Source: source, Destination: source, Type: 'bind' }] },
          ]));
          const clock = owner === 'deadline' ? sandbox.useFakeTimers({ now: Date.now(), toFake: ['Date', 'setTimeout', 'clearTimeout'] }) : null;
          if (clock) { process.env.DASHMATE_AUTO_UPDATE_DEADLINE = String(Date.now() + 10000); }
          deps.restartNodeTask.callsFake((_, { beforeStop }) => new Listr([{
            task: async () => {
              if (owner === 'changed') { source = alice.path; }
              if (owner === 'unavailable') { dockerCompose.getContainersList.rejects(new Error('Docker unavailable')); }
              const own = { ...old.at(-1), Mounts: [{ Source: bob.path }] };
              if (owner === 'two helpers') { dockerCompose.getContainersList.resolves([own, { ...own, ID: 'second' }]); }
              if (owner === 'one-off') {
                dockerCompose.getContainersList.resolves([{ ...own, Labels: { 'com.docker.compose.oneoff': 'True' } }]);
              }
              if (owner === 'stopped') { dockerCompose.getContainersList.resolves([{ ...own, State: 'exited' }]); }
              if (clock) {
                dockerCompose.getContainersList.callsFake(async (node, { signal }) => {
                  clock.tick(10000);
                  signal.throwIfAborted();
                  return [own];
                });
              }
              await beforeStop({ stage: 'stop' });
              stop();
            },
          }]));
          const output = await apply('json', { 'auto-update': true });
          const restart = !silent || ['bob', 'home slash', 'mount slash'].includes(owner);
          expect(stop.called).to.equal(restart);
          if (clock) {
            expect(output.node.state).to.equal('deferred');
            expect(output.node.message).to.include('ran out of time before stopping');
          } else if (!restart) {
            expect(output.node.state).to.equal('skipped');
            expect(output.node.message).to.equal('The running node does not show that it was started from this home, and another home does not answer. The node was left running.');
          } else {
            expect(output.node.state, output.node.message).to.equal('restarted');
          }
          expect(fs.existsSync(homeDir.joinPath(AUTO_UPDATE_STATE))).to.equal(restart);
          if (!silent) { expect(dockerCompose.getContainersList.callCount).to.equal(3); }
        });
      });
    });

    const recover = () => restartUpdatedNode(config, {
      ...deps,
      dockerCompose,
      assertPlatformCanStart,
      assertGatewayCanStart() {},
      checkConfigBeforeStop() {},
      flags: { format: 'json', 'auto-update': true },
      recovering,
    });
    [[0], [1], [0, 1]].forEach((checks) => {
      it(`should recover looping consensus services at checks ${checks}`, async () => {
        for (const check of checks) {
          dockerCompose.getContainersList.onCall(check).resolves(old.map((item) => (recovering.includes(item.Service)
            ? { ...item, State: 'restarting' } : item)));
        }
        expect((await recover()).state).to.equal('restarted');
      });
    });
    [0, 1].forEach((check) => {
      ['exited', 'paused', 'created'].forEach((state) => {
        it(`should refuse a ${state} Drive during recovery at check ${check}`, async () => {
          dockerCompose.getContainersList.onCall(check).resolves(old.map((item) => (item.Service === 'drive_abci'
            ? { ...item, State: state } : item)));
          await expect(recover()).to.be.rejectedWith('partially running');
          expect(stop.called).to.equal(false);
        });
      });
      [...recovering, 'gateway'].forEach((service) => {
        it(`should refuse missing consensus replicas or a looping gateway at check ${check} (${service})`, async () => {
          dockerCompose.getContainersList.onCall(check).resolves(service === 'gateway'
            ? old.map((item) => (item.Service === service ? { ...item, State: 'restarting' } : item))
            : old.filter((item) => item.Service !== service));
          await expect(recover()).to.be.rejectedWith('partially running');
          expect(stop.called).to.equal(false);
        });
      });
    });

    it('should restart an old node to start a newly enabled service', async () => {
      const quorumList = { Service: 'quorum_list', State: 'running' };
      config.set('platform.quorumList.enabled', true);
      dockerCompose.getServiceReplicas.resolves({ ...requirements, quorum_list: 1 });
      dockerCompose.getContainersList.onThirdCall().resolves([...current, quorumList]);

      expect((await apply()).node.state).to.equal('restarted');
      expect(stop).to.have.been.calledOnce();
    });

    it('should refuse to restart when previously deployed Platform services are stopped', async () => {
      dockerCompose.getContainersList.resolves([
        core,
        ...platform.map((service) => ({ ...service, State: 'exited' })),
        helper('dashpay/dashmate-helper:5.0.0'),
      ]);

      const output = await apply();

      expect(output.node.state).to.equal('failed');
      expect(output.node.message).to.include('partially running');
      expect(output.node.message).to.include('gateway');
      expect(dockerCompose.getContainersList).to.have.been.calledOnceWithExactly(config, { all: true });
      expect(deps.restartNodeTask).not.to.have.been.called();
      expect(stop).not.to.have.been.called();
      expect(process.exitCode).to.equal(1);
    });

    it('should refuse to restart when a previously deployed service stops before the guard probe', async () => {
      dockerCompose.getContainersList.onSecondCall().resolves([
        core,
        ...platform.map((service) => (service.Service === 'gateway' ? { ...service, State: 'exited' } : service)),
        helper('dashpay/dashmate-helper:5.0.0'),
      ]);

      const output = await apply();

      expect(output.node.state).to.equal('failed');
      expect(output.node.message).to.include('partially running');
      expect(output.node.message).to.include('gateway');
      expect(deps.restartNodeTask).not.to.have.been.called();
      expect(stop).not.to.have.been.called();
      expect(process.exitCode).to.equal(1);
    });

    [
      ['string', 'com.docker.compose.service=gateway,com.docker.compose.oneoff=True'],
      ['object', { 'com.docker.compose.oneoff': 'True' }],
    ].forEach(([labelFormat, Labels]) => {
      it(`should not let a running one-off container (${labelFormat} labels) mask a stopped required service`, async () => {
        dockerCompose.getContainersList.resolves([
          core,
          ...platform.map((service) => (service.Service === 'gateway'
            ? { ...service, State: 'exited', Labels: 'com.docker.compose.oneoff=False' }
            : service)),
          { Service: 'gateway', State: 'running', Labels },
          helper(DASHMATE_HELPER_DOCKER_IMAGE),
        ]);

        const output = await apply();

        expect(output.node.state).to.equal('failed');
        expect(output.node.message).to.include('partially running');
        expect(output.node.message).to.include('gateway (0/1)');
        expect(deps.restartNodeTask).not.to.have.been.called();
        expect(process.exitCode).to.equal(1);
      });
    });

    it('should ignore an exited one-off container when checking stopped services', async () => {
      const quorumList = { Service: 'quorum_list', State: 'running' };
      config.set('platform.quorumList.enabled', true);
      dockerCompose.getServiceReplicas.resolves({ ...requirements, quorum_list: 1 });
      const withExitedOneOff = [
        ...old,
        { Service: 'quorum_list', State: 'exited', Labels: 'com.docker.compose.oneoff=True' },
      ];
      dockerCompose.getContainersList.onFirstCall().resolves(withExitedOneOff);
      dockerCompose.getContainersList.onSecondCall().resolves(withExitedOneOff);
      dockerCompose.getContainersList.onThirdCall().resolves([...current, quorumList]);

      expect((await apply()).node.state).to.equal('restarted');
      expect(stop).to.have.been.calledOnce();
    });

    it('should accept zero replicas in the target Compose model', async () => {
      dockerCompose.getServiceReplicas.resolves({ ...requirements, rs_dapi: 0 });
      dockerCompose.getContainersList.onThirdCall().resolves(current.filter(({ Service }) => Service !== 'rs_dapi'));

      expect((await apply()).node.state).to.equal('restarted');
    });

    it('should fail verification when only some of the requested replicas are running', async () => {
      dockerCompose.getServiceReplicas.resolves({ ...requirements, rs_dapi: 2 });

      const output = await apply();

      expect(output.node.state).to.equal('failed');
      expect(output.node.message).to.include('rs_dapi');
    });

    it('should disregard a previous-version hint equal to the running version', async () => {
      process.env.DASHMATE_UPDATED_FROM = DASHMATE_VERSION;
      dockerCompose.getContainersList.resolves(current);

      expect((await apply()).dashmate).to.deep.equal({
        version: DASHMATE_VERSION, previousVersion: null, package: 'not-requested',
      });
    });

    it('should report package upgraded for a same-version apt rebuild handed off from upgrade', async () => {
      process.env.DASHMATE_UPDATED_FROM = DASHMATE_VERSION;
      process.env.DASHMATE_PACKAGE_UPGRADED = '1';
      dockerCompose.getContainersList.resolves(current);

      expect((await apply()).dashmate).to.deep.equal({
        version: DASHMATE_VERSION, previousVersion: null, package: 'upgraded',
      });
    });

    it('should use the running Core service after the saved RPC port and masternode mode change', async () => {
      config.set('core.masternode.enable', false);
      config.set('core.rpc.port', 31998);
      dockerCompose.execCommand.resolves({ exitCode: 0, out: '{"state":"WAITING_FOR_PROTX"}', err: '' });

      expect((await apply()).node.state).to.equal('failed');
      expect(dockerCompose.execCommand).to.have.been.calledOnceWithExactly(config, 'core', [
        'dash-cli', '-datadir=/home/dash/.dashcore', '-rpcconnect=127.0.0.1', '-rpcclienttimeout=5',
        'masternode', 'status',
      ]);
      expect(masternodeStatus).not.to.have.been.called();
      expect(deps.restartNodeTask).not.to.have.been.called();
    });

    it('should leave Core running when the live masternode mode cannot be determined', async () => {
      config.set('core.masternode.enable', false);
      dockerCompose.execCommand.rejects(new DockerComposeError({
        exitCode: 91, err: 'error code: -32603\nerror message:\nUnrelated RPC error.\n',
      }));

      expect((await apply()).node.state).to.equal('failed');
      expect(deps.restartNodeTask).not.to.have.been.called();
    });

    it('should allow an explicitly confirmed Core fullnode to restart', async () => {
      config.set('core.masternode.enable', false);

      expect((await apply()).node.state).to.equal('restarted');
      expect(dockerCompose.execCommand).to.have.been.calledOnce();
      expect(masternodeStatus).not.to.have.been.called();
    });

    ['changed', 'removed'].forEach((action) => {
      it(`should refuse to stop if the saved config was ${action} during the DKG wait`, async () => {
        const repository = deps.configFileRepository;
        duringDkgWait.callsFake(() => {
          expect(repository.release).to.have.been.calledOnce();
          expect(repository.acquire).not.to.have.been.called();
          if (action === 'changed') {
            fs.writeFileSync(repository.configFilePath, '{"updated":true}');
          } else {
            fs.unlinkSync(repository.configFilePath);
          }
        });

        expect((await apply()).node.state).to.equal('failed');
        expect(stderr).to.include('configuration changed');
        expect(stop).not.to.have.been.called();
        expect(repository.acquire).to.have.been.calledOnceWithExactly({ wait: false });
        expect(repository.release).to.have.been.calledTwice();
      });
    });

    it('should refuse a restart that cannot start Platform again', async () => {
      assertPlatformCanStart.rejects(new Error('Platform setup required'));

      const output = await apply();

      expect(output.node.state).to.equal('failed');
      expect(stderr).to.contain('Platform setup required');
      expect(deps.restartNodeTask).not.to.have.been.called();
      expect(process.exitCode).to.equal(1);
    });

    const noRestart = [
      { label: 'a stopped node', containers: [{ ...core, State: 'exited' }], state: 'not-running' },
      { label: 'a current helper', containers: current, state: 'up-to-date' },
      { label: 'a local helper', containers: [core, ...platform, helper('dashmate-helper:local')], state: 'skipped' },
      { label: 'a local network', containers: old, state: 'skipped' },
    ];

    noRestart.forEach(({ label, containers, state }) => {
      it(`should skip the restart for ${label}`, async () => {
        process.env.DASHMATE_UPDATED_FROM = 'invalid';
        dockerCompose.getContainersList.resolves(containers);
        if (label === 'a local network') {
          config.set('network', 'local');
        }

        const output = await apply();

        expect(output.ok).to.equal(true);
        expect(output.node.state).to.equal(state);
        expect(output.dashmate).to.deep.equal({
          version: DASHMATE_VERSION, previousVersion: null, package: 'not-requested',
        });
        expect(deps.restartNodeTask).not.to.have.been.called();
        expect(process.exitCode).to.equal(0);
      });
    });

    it('should restart a running node with no helper', async () => {
      dockerCompose.getContainersList.onFirstCall().resolves([core, ...platform]);
      dockerCompose.getContainersList.onSecondCall().resolves([core, ...platform]);

      expect((await apply()).node.state).to.equal('restarted');
    });

    it('should skip a restart that would replace a registry helper with a local build', async () => {
      deps.getServiceList = () => [
        { name: 'core' },
        { name: 'dashmate_helper', isBuiltLocally: true },
      ];

      const output = await apply();

      expect(output.node.state).to.equal('skipped');
      expect(output.node.message).to.contain('locally');
      expect(deps.restartNodeTask).not.to.have.been.called();
    });

    it('should read the helper image from Docker when Compose omits it', async function it() {
      const inspect = this.sinon.stub().resolves({
        Config: { Image: DASHMATE_HELPER_DOCKER_IMAGE }, Image: 'sha256:current',
      });
      mockDocker.getContainer = this.sinon.stub().returns({ inspect });
      mockDocker.getImage = this.sinon.stub().returns({
        inspect: this.sinon.stub().resolves({ Id: 'sha256:current' }),
      });
      dockerCompose.getContainersList.onFirstCall().resolves([
        core, ...platform, { Service: 'dashmate_helper', State: 'running', ID: 'helper-id' },
      ]);

      expect((await apply()).node.state).to.equal('up-to-date');
      expect(mockDocker.getContainer).to.have.been.calledOnceWithExactly('helper-id');
      expect(deps.restartNodeTask).not.to.have.been.called();
    });

    it('should restart when the running helper has the current tag but an older image ID', async function it() {
      mockDocker.getContainer = this.sinon.stub().returns({
        inspect: this.sinon.stub().resolves({
          Config: { Image: DASHMATE_HELPER_DOCKER_IMAGE }, Image: `sha256:${'a'.repeat(64)}`,
        }),
      });
      mockDocker.getImage = this.sinon.stub().returns({
        inspect: this.sinon.stub().resolves({ Id: `sha256:${'b'.repeat(64)}` }),
      });
      const running = [core, ...platform, { ...helper(`sha256:${'a'.repeat(64)}`), ID: 'helper-id' }];
      dockerCompose.getContainersList.onFirstCall().resolves(running);
      dockerCompose.getContainersList.onSecondCall().resolves(running);

      expect((await apply()).node.state).to.equal('restarted');
      expect(mockDocker.getImage).to.have.been.calledWithExactly(DASHMATE_HELPER_DOCKER_IMAGE);
      expect(stop).to.have.been.calledOnce();
    });

    it('should skip a locally built helper reported by image ID', async function it() {
      const inspect = this.sinon.stub().resolves({ Config: { Image: 'dashmate-helper:local' } });
      mockDocker.getContainer = this.sinon.stub().returns({ inspect });
      dockerCompose.getContainersList.onFirstCall().resolves([
        core, ...platform, { ...helper(`sha256:${'a'.repeat(64)}`), ID: 'helper-id' },
      ]);

      expect((await apply()).node.state).to.equal('skipped');
      expect(mockDocker.getContainer).to.have.been.calledOnceWithExactly('helper-id');
      expect(deps.restartNodeTask).not.to.have.been.called();
    });

    it('should refuse an overlapping restart without waiting', async () => {
      const path = homeDir.joinPath('.update-restart.lock');
      const release = await lockfile.lock(path, { lockfilePath: path, realpath: false, stale: 60000 });
      try {
        const output = await apply();

        expect(output.node.state).to.equal('failed');
        expect(output.node.message).to.contain('another dashmate update is restarting a node');
        expect(process.exitCode).to.equal(1);
        expect(deps.restartNodeTask).not.to.have.been.called();
      } finally {
        await release();
      }
    });

    it('should avoid a second restart if the first finished before the guard was taken', async () => {
      dockerCompose.getContainersList.onSecondCall().resolves(current);

      expect((await apply()).node.state).to.equal('up-to-date');
      expect(deps.restartNodeTask).not.to.have.been.called();
    });

    it('should release the restart guard when safe restart fails', async () => {
      deps.restartNodeTask.returns(new Listr([{
        task: () => { throw new Error('DKG state unavailable'); },
      }]));

      expect((await apply()).node.state).to.equal('failed');
      expect(stderr).to.contain('DKG state unavailable');
      expect(fs.existsSync(homeDir.joinPath('.update-restart.lock'))).to.equal(false);
    });

    it('should report a compromised guard without releasing another process’s lock', async function it() {
      const release = this.sinon.stub().resolves();
      let compromise;
      this.sinon.stub(lockfile, 'lock').callsFake(async (guardPath, options) => {
        compromise = options.onCompromised;
        return release;
      });
      duringDkgWait.callsFake(() => compromise());

      expect((await apply()).node.state).to.equal('failed');
      expect(stderr).to.contain('Lost the dashmate update restart guard');
      expect(release).not.to.have.been.called();
      expect(stop).not.to.have.been.called();
      expect(process.exitCode).to.equal(1);
    });

    it('should fail if the helper is still outdated after restart', async () => {
      dockerCompose.getContainersList.onThirdCall().resolves(old);

      expect((await apply()).node.state).to.equal('failed');
      expect(process.exitCode).to.equal(1);
    });
  });

  describe('package upgrade', () => {
    const next = semver.inc(DASHMATE_VERSION, 'patch');
    const nextMajor = semver.inc(DASHMATE_VERSION, 'major');
    const candidate = (version = next) => ({
      state: 'update-available',
      installableVersion: version,
      packageVersion: version,
    });
    let command;
    let services;
    let updater;
    let repository;
    let input;
    let spawn;
    let exit;
    let child;
    let updateNode;
    let installed;
    let sandbox;
    let streamTTY;

    beforeEach(function it() {
      sandbox = this.sinon;
      input = new PassThrough();
      input.isTTY = true;
      this.sinon.stub(process, 'stdin').get(() => input);
      streamTTY = [process.stdout, process.stderr].map((stream) => {
        const descriptor = Object.getOwnPropertyDescriptor(stream, 'isTTY');
        Object.defineProperty(stream, 'isTTY', { value: true, configurable: true });
        return [stream, descriptor];
      });
      this.sinon.stub(process, 'env').value({
        ...process.env,
        CI: '0',
        DASHMATE_NON_INTERACTIVE: '0',
        DASHMATE_UPDATED_FROM: '',
        DASHMATE_PACKAGE_UPGRADED: '',
      });
      command = new UpdateCommand();
      command.handoffEnvironment = { ...process.env };
      const configFile = { isChanged: this.sinon.stub().returns(false), getConfig: () => config };
      const configFilePath = homeDir.joinPath('config.json');
      fs.writeFileSync(configFilePath, '{}');
      repository = {
        configFilePath,
        write: this.sinon.stub(),
        release: this.sinon.stub(),
        acquire: this.sinon.stub(),
        readAndMigrate: this.sinon.stub().returns({ configFile }),
      };
      installed = { method: 'npm', binPath: '/bin/dashmate', evidence: { npmGlobalPrefix: '/usr' } };
      updater = {
        detectInstallMethod: this.sinon.stub().resolves(installed),
        resolveUpdateCandidate: this.sinon.stub().resolves(candidate()),
        manualPackageUpgrade: this.sinon.stub().resolves({ outcome: 'upgraded', version: next }),
        upgradePackage: this.sinon.stub().resolves({ version: next }),
      };
      services = {
        homeDir,
        packageUpdater: updater,
        configFile,
        configFileRepository: repository,
        writeConfigTemplates: this.sinon.stub(),
        getServiceList: () => [{ name: 'core' }, { name: 'dashmate_helper' }],
        stopAllContainers: this.sinon.stub().resolves(),
        startedContainers: { getContainers: () => [] },
      };
      command.container = {
        resolve: (name) => services[name],
        has: (name) => Object.hasOwn(services, name),
        register: this.sinon.stub(),
      };
      dockerCompose.getContainersList = this.sinon.stub().resolves([]);
      dockerCompose.getServiceReplicas = this.sinon.stub().resolves({
        core: 1,
        dashmate_helper: 1,
      });
      updateNode = this.sinon.stub().resolves([{
        name: 'core', title: 'Core', image: 'dashpay/dashd:23', updated: 'up to date',
      }]);
      this.sinon.stub(graceful, 'clear');
      this.sinon.stub(process, 'on').callThrough();
      for (const signal of ['SIGINT', 'SIGTERM', 'SIGHUP']) {
        process.on.withArgs(signal).returns(process);
      }
      child = new EventEmitter();
      child.kill = this.sinon.stub().returns(true);
      spawn = this.sinon.stub(childProcess, 'spawn').callsFake(() => {
        queueMicrotask(() => child.emit('exit', 0, null));
        return child;
      });
      exit = this.sinon.stub(process, 'exit');
    });

    afterEach(() => {
      streamTTY.forEach(([stream, descriptor]) => {
        if (descriptor) {
          Object.defineProperty(stream, 'isTTY', descriptor);
        } else {
          Reflect.deleteProperty(stream, 'isTTY');
        }
      });
    });

    async function run(flags = {}, then = () => {}) {
      command.parsedFlags = { format: 'json', ...flags };
      const log = sandbox.stub(command, 'log');
      const running = runUpdate({ command, flags: command.parsedFlags, updateNode });
      try {
        await then();
        await running;
        if (!exit.called) {
          await command.finally();
        }
      } finally {
        input.destroy();
      }
      return log.called && command.parsedFlags.format === 'json'
        ? JSON.parse(log.firstCall.firstArg)
        : null;
    }

    const selectDeb = () => {
      installed.method = 'deb';
      installed.updateInstructions = 'Install with apt';
    };

    ['\n', null].forEach((answer) => {
      it(`should default to No on ${answer === null ? 'EOF' : 'Enter'} without sudo or refresh`, async () => {
        selectDeb();
        await run({ format: 'plain' }, () => input.end(answer ?? undefined));

        expect(stderr).to.contain(`the newest ${semver.major(next)}.x, currently ${next}`);
        expect(stderr).to.contain('DKG-safe');
        expect(updater.manualPackageUpgrade).not.to.have.been.called();
        expect(updater.upgradePackage).not.to.have.been.called();
        // The offer is probed for once. Declining it is followed by the
        // helper's own listing, which says when the node still needs the restart.
        expect(dockerCompose.getContainersList.getCalls().map(({ args }) => args[1]))
          .to.deep.equal([{ all: true }, { filterServiceNames: 'dashmate_helper' }]);
        expect(updateNode).to.have.been.calledOnce();
        expect(spawn).not.to.have.been.called();
      });
    });

    it('should refuse another user’s home before the root terminal offer', async function it() {
      if (!process.geteuid) {
        this.skip();
      }
      sandbox.stub(process, 'platform').value('linux');
      sandbox.stub(process, 'geteuid').returns(0);
      process.env.DASHMATE_HOME_DIR = '/root/.dashmate';
      const lstat = sandbox.stub(fs, 'lstatSync').returns({ uid: 0, mode: 0o755, isDirectory: () => true });
      lstat.withArgs('/root/.dashmate').returns({ uid: 123, mode: 0o755, isDirectory: () => true });
      sandbox.stub(command, 'parse').resolves({ flags: { format: 'plain' } });
      const loadDotenv = sandbox.stub(dotenv, 'config');
      const baseInit = sandbox.stub(BaseCommand.prototype, 'init').resolves();

      await expect(command.init()).to.be.rejectedWith(/uid 123/);

      expect(loadDotenv).not.to.have.been.called();
      expect(baseInit).not.to.have.been.called();
      expect(updater.detectInstallMethod).not.to.have.been.called();
    });

    it('should cancel the update on Ctrl-C during the offer', async () => {
      await expect(run({ format: 'plain' }, () => input.end('\x03'))).to.be.rejectedWith(/EEXIT: 130/);

      expect(updater.upgradePackage).not.to.have.been.called();
      expect(updateNode).not.to.have.been.called();
    });

    it('should show the offer on the terminal when stderr is redirected', async () => {
      Object.defineProperty(process.stderr, 'isTTY', { value: false, configurable: true });
      const stdout = sandbox.stub(process.stdout, 'write').returns(true);
      try {
        await run({ format: 'plain' }, () => input.end());
      } finally {
        stdout.restore();
      }

      const output = stdout.args.map(([chunk]) => chunk).join('');
      expect(output).to.contain(`dashmate ${DASHMATE_VERSION} → ${next} from npm.`);
      expect(updater.upgradePackage).not.to.have.been.called();
    });

    it('should install the refreshed version of the major approved at the terminal', async () => {
      selectDeb();
      const refreshed = semver.inc(nextMajor, 'patch');
      updater.resolveUpdateCandidate.onFirstCall().resolves(candidate(nextMajor));
      updater.manualPackageUpgrade.resolves({ outcome: 'upgraded', version: refreshed });
      await run({ format: 'plain' }, () => input.end('yes\n'));
      expect(updater.manualPackageUpgrade).to.have.been.calledOnceWithExactly(
        semver.major(nextMajor),
        undefined,
        { interactive: true },
      );
      sandbox.assert.callOrder(repository.release, updater.manualPackageUpgrade, spawn, exit);
      expect(command.holdsConfigLock).to.equal(false);
      expect(updateNode).not.to.have.been.called();
    });

    it('should offer restart only when the installed version is current and the running helper is behind', async () => {
      selectDeb();
      config.set('platform.enable', false);
      updater.resolveUpdateCandidate.resolves({ state: 'up-to-date' });
      dockerCompose.getContainersList.onFirstCall().resolves([{ Service: 'core', State: 'running' }]);
      await run({ format: 'plain' }, () => input.end('y\n'));

      expect(stderr).to.contain('dashmate update --upgrade');
      expect(stderr).to.contain('restart');
      expect(repository.write).to.have.been.calledOnce();
      expect(updater.manualPackageUpgrade).not.to.have.been.called();
      expect(updater.upgradePackage).not.to.have.been.called();
      expect(spawn).not.to.have.been.called();
    });

    it('should apply an up-to-date package in the same process', async () => {
      selectDeb();
      updater.manualPackageUpgrade.resolves({ outcome: 'up-to-date' });
      const result = await run({ upgrade: true });

      expect(result.dashmate.package).to.equal('up-to-date');
      expect(result.ok).to.equal(true);
      expect(repository.write).to.have.been.calledOnce();
      expect(spawn).not.to.have.been.called();
    });

    it('should refresh current apt lists on explicit upgrade and reload config before falling back to apply', async () => {
      selectDeb();
      updater.manualPackageUpgrade.resolves({ outcome: 'up-to-date' });
      const result = await run({ upgrade: true });

      expect(result.dashmate.package).to.equal('up-to-date');
      sandbox.assert.callOrder(
        repository.release,
        updater.manualPackageUpgrade,
        repository.acquire,
        repository.readAndMigrate,
        updateNode,
        repository.write,
      );
      expect(spawn).not.to.have.been.called();
    });

    it('should persist certificate changes against the config reloaded after apt refresh', async () => {
      selectDeb();
      updater.manualPackageUpgrade.resolves({ outcome: 'up-to-date' });
      const before = {
        ...services.configFile,
        getDefaultConfigName: () => config.getName(),
        isConfigExists: () => true,
      };
      const after = { ...before };
      repository.readAndMigrate.returns({ configFile: after });
      const certificateWrite = sandbox.stub();
      command.container = createContainer({ injectionMode: InjectionMode.CLASSIC }).register({
        ...Object.fromEntries(Object.entries(services).map(([name, value]) => [name, asValue(value)])),
        configFile: asValue(before),
        homeDir: asValue(homeDir),
        createRpcClient: asValue(sandbox.stub()),
        getConnectionHost: asValue(sandbox.stub()),
        restartNodeTask: asValue(sandbox.stub()),
        docker: asValue(mockDocker),
        dockerCompose: asValue(dockerCompose),
        dockerImageCleanup: asValue(dockerImageCleanup),
        updateNode: asValue(updateNode),
        checkGatewayCertificate: asValue(() => passingVerdict()),
        gatewayCertificateTask: asFunction((configFile) => () => async () => {
          certificateWrite(configFile);
        }).singleton(),
        renewalRecordRepository: asValue(new RenewalRecordRepository(homeDir)),
        assertPlatformCanStart: asValue({ findPendingSetup: () => null }),
        getConfigProfiles: asFunction(getConfigProfilesFactory).singleton(),
      });
      command.parsedArgs = {};
      command.parsedFlags = { upgrade: true, format: 'json' };

      await command.run();

      expect(certificateWrite).to.have.been.calledOnce();
      expect(certificateWrite.firstCall.firstArg).to.equal(after);
    });

    it('should refuse a non-interactive npm upgrade', async () => {
      await expect(run({ upgrade: true })).to.be.rejectedWith('interactive terminal');
      expect(updater.upgradePackage).not.to.have.been.called();
    });

    it('should preserve explicit apply after the helper confirms an unchanged configured package', async () => {
      selectDeb();
      updater.manualPackageUpgrade.resolves({
        outcome: 'unknown',
        packageState: 'unchanged',
        stage: 'pre-install',
        installedVersion: DASHMATE_VERSION,
        message: 'Dash apt source unavailable',
      });
      const report = await run({ upgrade: true });
      expect(report.dashmate).to.include({ package: 'unknown', packageState: 'unchanged', packageStage: 'pre-install' });
      expect(repository.acquire).to.have.been.called();
    });

    it('should hand off an approved concurrently installed version after an unchanged unknown result', async () => {
      selectDeb();
      updater.manualPackageUpgrade.resolves({
        outcome: 'unknown',
        packageState: 'unchanged',
        installedVersion: next,
        message: 'Dash apt source unavailable',
      });
      await run({ upgrade: true });
      expect(stderr).to.contain('Dash apt source unavailable');
      expect(spawn).to.have.been.calledOnce();
      expect(spawn.firstCall.args[2].env.DASHMATE_EXPECTED_VERSION).to.equal(next);
      expect(updateNode).not.to.have.been.called();
    });

    it('should report a failed explicit upgrade when release discovery fails while apt offers nothing', async () => {
      selectDeb();
      updater.manualPackageUpgrade.resolves({
        outcome: 'unknown',
        packageState: 'unchanged',
        stage: 'pre-install',
        installedVersion: DASHMATE_VERSION,
        message: 'Release source returned HTTP 503',
      });
      const report = await run({ upgrade: true });
      expect(stderr).to.contain('Release source returned HTTP 503');
      expect(report.ok).to.equal(false);
      expect(report.dashmate).to.include({ package: 'unknown', packageState: 'unchanged' });
      expect(process.exitCode).to.equal(1);
      expect(spawn).not.to.have.been.called();
    });

    it('should print the installer warning when the verified upgrade succeeds', async () => {
      selectDeb();
      const warning = 'The Dash apt pool package was unusable (Package SHA-256 differs from the signed manifest); '
        + 'used the identical signed package from GitHub.';
      updater.manualPackageUpgrade.resolves({ outcome: 'upgraded', version: next, message: warning });
      await run({ upgrade: true });
      expect(stderr).to.contain(warning);
      expect(spawn).to.have.been.calledOnce();
      expect(spawn.firstCall.args[2].env.DASHMATE_EXPECTED_VERSION).to.equal(next);
    });

    it('should stop before apply if the verified installer fails', async () => {
      selectDeb();
      updater.manualPackageUpgrade.rejects(new Error('Dash apt source unavailable'));
      await run({ upgrade: true });
      expect(stderr).to.contain('Dash apt source unavailable');
      expect(process.exitCode).to.equal(1);
      expect(repository.write).not.to.have.been.called();
      expect(spawn).not.to.have.been.called();
    });

    it('should exit without applying or handing off after a package failure', async () => {
      updater.upgradePackage.rejects(Object.assign(new Error('npm output\nsudo npm install -g dashmate'), {
        step: 'npm-install', packageState: 'uncertain',
      }));
      await run({ upgrade: true, format: 'plain' });

      expect(stderr).to.contain('npm-install');
      expect(stderr).to.contain('uncertain');
      expect(stderr).to.contain('npm output');
      expect(stderr).to.contain('sudo npm install -g dashmate');
      expect(stderr).to.contain(`dashmate update --apply --config ${config.getName()}`);
      expect(exit).to.have.been.calledOnceWithExactly(1);
      expect(updateNode).not.to.have.been.called();
      expect(spawn).not.to.have.been.called();
    });

    it('should refuse a handoff child whose version differs from DASHMATE_EXPECTED_VERSION', async () => {
      process.env.DASHMATE_EXPECTED_VERSION = next;
      command.argv = ['--apply'];
      sandbox.stub(command, 'parse').resolves({ flags: { apply: true, format: 'plain' } });
      const baseInit = sandbox.stub(BaseCommand.prototype, 'init').resolves();

      try {
        await expect(command.init()).to.be.rejectedWith(
          `Expected dashmate ${next} after package upgrade, but ${DASHMATE_VERSION} started instead.`,
        );
        expect(baseInit).not.to.have.been.called();
      } finally {
        delete process.env.DASHMATE_EXPECTED_VERSION;
      }
    });

    it('should pass DASHMATE_EXPECTED_VERSION to the handoff child', async () => {
      selectDeb();
      await run({ upgrade: true });
      expect(spawn.firstCall.args[2].env.DASHMATE_EXPECTED_VERSION).to.equal(next);
    });

    it('should install from the same npm registry that supplied the candidate', async () => {
      const registryUrl = 'https://registry.example/';
      updater.resolveUpdateCandidate.resolves({ ...candidate(), details: { registryUrl } });

      await run({ upgrade: true, format: 'plain' });

      expect(updater.upgradePackage.firstCall.firstArg).to.include({
        registryUrl,
        npmGlobalPrefix: installed.evidence.npmGlobalPrefix,
      });
    });

    it('should hand off the environment captured before dotenv could add settings', async () => {
      delete process.env.DASHMATE_HOME_DIR;
      process.env.DASHMATE_TRUSTED_SETTING = 'original';
      sandbox.stub(command, 'parse').resolves({ flags: { format: 'json' } });
      sandbox.stub(BaseCommand.prototype, 'init').callsFake(async () => {
        process.env.DASHMATE_DOTENV_ONLY = 'workspace';
        process.env.DASHMATE_HOME_DIR = '/changed/by/dotenv';
      });
      await command.init();

      await run({ upgrade: true, format: 'plain' });

      const { env } = spawn.firstCall.args[2];
      expect(env.DASHMATE_TRUSTED_SETTING).to.equal('original');
      expect(env.DASHMATE_HOME_DIR).to.equal(homeDir.getPath());
      expect(env).not.to.have.property('DASHMATE_DOTENV_ONLY');
    });

    it('should pass only the approved major and exact requested prerelease to the root command', async () => {
      selectDeb();
      await run({ upgrade: true, prerelease: '5.3.0-rc.2' });
      expect(updater.manualPackageUpgrade).to.have.been.calledOnceWithExactly(semver.major(DASHMATE_VERSION), '5.3.0-rc.2', { interactive: false });
      expect(updater.resolveUpdateCandidate).not.to.have.been.called();
    });

    it('should warn about down services in an interactive update when the helper is already current', async () => {
      updater.resolveUpdateCandidate.resolves({ state: 'up-to-date' });
      dockerCompose.getContainersList.resolves([
        { Service: 'core', State: 'running' },
        { Service: 'dashmate_helper', State: 'running', Image: DASHMATE_HELPER_DOCKER_IMAGE },
      ]);
      dockerCompose.getServiceReplicas.resolves({
        core: 1,
        dashmate_helper: 1,
        drive_abci: 1,
      });

      await run({ format: 'plain' }, () => input.end());

      expect(stderr).to.contain('drive_abci');
    });

    it('should signal a package upgrade on handoff when an apt rebuild keeps the same application version', async () => {
      selectDeb();
      updater.resolveUpdateCandidate.resolves({
        state: 'update-available',
        installableVersion: DASHMATE_VERSION,
        packageVersion: `${DASHMATE_VERSION}-2`,
      });
      updater.manualPackageUpgrade.resolves({ outcome: 'upgraded', version: DASHMATE_VERSION });

      await run({ upgrade: true });

      const { env } = spawn.firstCall.args[2];
      expect(env.DASHMATE_UPDATED_FROM).to.equal(DASHMATE_VERSION);
      expect(env.DASHMATE_PACKAGE_UPGRADED).to.equal('1');
    });

    it('should ignore cancellation during package replacement and forward it during apply', async () => {
      selectDeb();
      const signals = ['SIGINT', 'SIGTERM', 'SIGHUP'];
      const signalParent = () => signals.forEach((name) => process.on.withArgs(name).firstCall.args[1]());

      updater.manualPackageUpgrade.callsFake(async () => {
        signalParent();
        expect(child.kill).not.to.have.been.called();
        return { outcome: 'upgraded', version: next };
      });
      spawn.callsFake(() => {
        queueMicrotask(() => {
          signalParent();
          child.emit('exit', null, 'SIGTERM');
        });
        return child;
      });

      await run({ upgrade: true });

      expect(child.kill.args).to.deep.equal(signals.map((name) => [name]));
      expect(exit).to.have.been.calledOnceWithExactly(1);
    });

    it('should inherit stdio, carry the apply flags and previous version, and exit with the child status', async () => {
      selectDeb();
      spawn.callsFake(() => {
        queueMicrotask(() => child.emit('exit', 42, null));
        return child;
      });
      const stdout = sandbox.stub(process.stdout, 'write').returns(true);
      try {
        await run({
          upgrade: true,
          config: config.getName(),
          verbose: true,
          'non-interactive': true,
          'skip-certificate-check': true,
        });
      } finally {
        stdout.restore();
      }

      expect(spawn).to.have.been.calledOnceWithExactly(process.execPath, [
        process.argv[1], 'update', '--apply', '--config', config.getName(), '--format', 'json',
        '--verbose', '--non-interactive', '--skip-certificate-check',
      ], {
        stdio: 'inherit',
        env: {
          ...process.env,
          DASHMATE_HOME_DIR: homeDir.getPath(),
          DASHMATE_UPDATED_FROM: DASHMATE_VERSION,
          DASHMATE_EXPECTED_VERSION: next,
          DASHMATE_PACKAGE_UPGRADED: '1',
        },
      });
      expect(stdout).not.to.have.been.called();
      expect(exit).to.have.been.calledOnceWithExactly(42);
      sandbox.assert.callOrder(
        repository.release,
        graceful.clear,
        updater.manualPackageUpgrade,
        spawn,
        exit,
      );
      for (const signal of ['SIGINT', 'SIGTERM', 'SIGHUP']) {
        const handler = process.on.withArgs(signal);
        expect(handler).to.have.been.calledOnce();
        expect(handler.firstCall.args[1]()).to.equal(undefined);
      }
    });

    it('should pin the resolved default config and exit 1 when the child is signalled', async () => {
      selectDeb();
      spawn.callsFake(() => {
        queueMicrotask(() => child.emit('exit', null, 'SIGTERM'));
        return child;
      });
      await run({ upgrade: true });

      expect(spawn.firstCall.args[1]).to.deep.equal([
        process.argv[1], 'update', '--apply', '--config', config.getName(), '--format', 'json',
      ]);
      expect(exit).to.have.been.calledOnceWithExactly(1);
    });

    it('should report how to apply the new version when the child cannot spawn', async () => {
      selectDeb();
      spawn.callsFake(() => {
        queueMicrotask(() => child.emit('error', new Error('ENOENT')));
        return child;
      });
      await run({ upgrade: true });

      expect(stderr).to.contain(`dashmate is now ${next}; run dashmate update --apply`);
      expect(exit).to.have.been.calledOnceWithExactly(1);
    });
  });

  it('should refuse apply if the selected config disappeared even when another default exists', async function it() {
    const command = new UpdateCommand();
    command.parsedFlags = { apply: true, config: 'removed', format: 'json' };
    const getDefaultConfigName = this.sinon.stub().returns('another-node');
    command.container = {
      resolve: () => ({ isConfigExists: () => false, getDefaultConfigName }),
    };

    await expect(command.run()).to.be.rejectedWith(/removed/);
    expect(getDefaultConfigName).not.to.have.been.called();
  });

  describe('home ownership', () => {
    let platform;

    beforeEach(function skipWithoutEuid() {
      if (!process.geteuid) {
        this.skip();
      }
      platform = this.sinon.stub(process, 'platform').value('linux');
    });

    it('should refuse root apply on non-Linux platforms before initializing config', async function it() {
      platform.value('darwin');
      const command = new UpdateCommand(['--apply']);
      this.sinon.stub(command, 'parse').resolves({ flags: { apply: true, format: 'json' } });
      this.sinon.stub(process, 'env').value({ ...process.env, DASHMATE_HOME_DIR: homeDir.getPath() });
      this.sinon.stub(process, 'geteuid').returns(0);
      const lstat = this.sinon.stub(fs, 'lstatSync');
      const loadDotenv = this.sinon.stub(dotenv, 'config');
      const baseInit = this.sinon.stub(BaseCommand.prototype, 'init').resolves();

      const stdout = this.sinon.stub(process.stdout, 'write').returns(true);
      try {
        await command.init();
      } catch (e) {
        await command.catch(e);
        await command.finally(e);
      } finally {
        stdout.restore();
      }

      const output = JSON.parse(stdout.args.map(([chunk]) => chunk).join(''));
      expect(output.node.state).to.equal('failed');
      expect(output.node.message).to.contain('Linux');
      expect(process.exitCode).to.equal(1);
      expect(lstat).not.to.have.been.called();
      expect(loadDotenv).not.to.have.been.called();
      expect(baseInit).not.to.have.been.called();
    });

    it('should refuse another user’s home before loading config when applying as root', async function it() {
      const command = new UpdateCommand(['--apply']);
      this.sinon.stub(command, 'parse').resolves({ flags: { apply: true, format: 'json' } });
      this.sinon.stub(process, 'env').value({ ...process.env, DASHMATE_HOME_DIR: homeDir.getPath() });
      this.sinon.stub(process, 'geteuid').returns(0);
      this.sinon.stub(fs, 'statSync').withArgs(homeDir.getPath()).returns({ uid: 123 });
      const lstat = this.sinon.stub(fs, 'lstatSync').returns({ uid: 0, mode: 0o755, isDirectory: () => true });
      lstat.withArgs(homeDir.getPath()).returns({ uid: 123, mode: 0o755, isDirectory: () => true });
      const exec = this.sinon.stub(childProcess, 'execFileSync').returns('node-operator\n');
      const loadDotenv = this.sinon.stub(dotenv, 'config');
      const baseInit = this.sinon.stub(BaseCommand.prototype, 'init').resolves();

      const stdout = this.sinon.stub(process.stdout, 'write').returns(true);
      try {
        await command.init();
      } catch (e) {
        await command.catch(e);
        await command.finally(e);
      } finally {
        stdout.restore();
      }

      const output = JSON.parse(stdout.args.map(([chunk]) => chunk).join(''));
      expect(output.node.state).to.equal('failed');
      expect(output.node.message).to.contain('uid 123');
      expect(process.exitCode).to.equal(1);
      expect(exec).not.to.have.been.called();
      expect(loadDotenv).not.to.have.been.called();
      expect(baseInit).not.to.have.been.called();
    });

    const invalidAncestors = [
      { label: 'a symlink', stat: { uid: 0, mode: 0o777, isDirectory: () => false } },
      { label: 'a different owner', stat: { uid: 123, mode: 0o755, isDirectory: () => true } },
      { label: 'a group-writable directory without sticky bit', stat: { uid: 0, mode: 0o775, isDirectory: () => true } },
      { label: 'a world-writable directory without sticky bit', stat: { uid: 0, mode: 0o757, isDirectory: () => true } },
    ];

    invalidAncestors.forEach(({ label, stat }) => {
      it(`should refuse an ancestor with ${label} before loading config as root`, async function it() {
        const command = new UpdateCommand(['--apply']);
        this.sinon.stub(command, 'parse').resolves({ flags: { apply: true } });
        const dashmateHome = '/root/parent/.dashmate';
        this.sinon.stub(process, 'env').value({ ...process.env, DASHMATE_HOME_DIR: dashmateHome });
        this.sinon.stub(process, 'geteuid').returns(0);
        this.sinon.stub(fs, 'statSync').withArgs(dashmateHome).returns({ uid: 0 });
        const lstat = this.sinon.stub(fs, 'lstatSync').returns({ uid: 0, mode: 0o755, isDirectory: () => true });
        lstat.withArgs('/root/parent').returns(stat);
        const baseInit = this.sinon.stub(BaseCommand.prototype, 'init').resolves();

        await expect(command.init()).to.be.rejectedWith('/root/parent');
        expect(baseInit).not.to.have.been.called();
      });
    });

    const unsafeEntries = [
      ['config.json', { uid: 0, mode: 0o777, isDirectory: () => false }],
      ['.config.json.lock', { uid: 123, mode: 0o755 }],
      ['.update-restart.lock', { uid: 0, mode: 0o775 }],
      ['service-configs/gateway/envoy.yaml', { uid: 0, mode: 0o662 }],
      ['testnet/core/dash.conf', { uid: 123, mode: 0o600 }],
    ];

    unsafeEntries.forEach(([entry, stat]) => {
      it(`should refuse an untrusted ${entry} before privileged initialization`, async function it() {
        const command = new UpdateCommand(['--apply']);
        const dashmateHome = '/root/.dashmate';
        const unsafePath = `${dashmateHome}/${entry}`;
        this.sinon.stub(command, 'parse').resolves({ flags: { apply: true } });
        this.sinon.stub(process, 'env').value({ ...process.env, DASHMATE_HOME_DIR: dashmateHome });
        this.sinon.stub(process, 'geteuid').returns(0);
        const directory = { uid: 0, mode: 0o755, isDirectory: () => true };
        const lstat = this.sinon.stub(fs, 'lstatSync').returns(directory);
        lstat.withArgs(unsafePath).returns({
          ...directory, isFile: () => false, isSymbolicLink: () => false, ...stat,
        });
        const readdir = this.sinon.stub(fs, 'readdirSync');
        let parent = dashmateHome;
        for (const component of entry.split('/')) {
          readdir.withArgs(parent).returns([component]);
          parent = `${parent}/${component}`;
        }
        const baseInit = this.sinon.stub(BaseCommand.prototype, 'init').resolves();

        await expect(command.init()).to.be.rejectedWith(unsafePath);
        expect(baseInit).not.to.have.been.called();
      });
    });

    it('should allow a configured root-owned 0666 service log file under home', async function it() {
      const dashmateHome = '/root/.dashmate';
      const configPath = `${dashmateHome}/config.json`;
      const logsDir = `${dashmateHome}/logs`;
      const accessLog = `${logsDir}/access.log`;
      const configJson = JSON.stringify({
        configs: {
          testnet: {
            platform: {
              enable: true,
              dapi: { rsDapi: { logs: { accessLogPath: 'logs/access.log' } } },
            },
          },
        },
      });

      const lstat = this.sinon.stub(fs, 'lstatSync').returns({
        uid: 0, mode: 0o755, isDirectory: () => true, isFile: () => false,
      });
      lstat.withArgs(configPath).returns({
        uid: 0, mode: 0o600, isDirectory: () => false, isFile: () => true,
      });
      lstat.withArgs(accessLog).returns({
        uid: 0, mode: 0o666, nlink: 1, isDirectory: () => false, isFile: () => true,
      });
      const readdir = this.sinon.stub(fs, 'readdirSync').returns([]);
      readdir.withArgs(dashmateHome).returns(['config.json', 'logs']);
      readdir.withArgs(logsDir).returns(['access.log']);
      this.sinon.stub(fs, 'readFileSync').withArgs(configPath, 'utf8').returns(configJson);

      const command = new UpdateCommand(['--apply']);
      this.sinon.stub(command, 'parse').resolves({ flags: { apply: true } });
      this.sinon.stub(process, 'env').value({ ...process.env, DASHMATE_HOME_DIR: dashmateHome });
      this.sinon.stub(process, 'geteuid').returns(0);
      this.sinon.stub(command, 'createContainer').rejects(new Error('container reached'));

      await expect(command.init()).to.be.rejectedWith('container reached');
    });

    it('should allow a configured root-owned 0666 log under a named config logs directory while rejecting core or platform paths', async function it() {
      const dashmateHome = '/root/.dashmate';
      const configPath = `${dashmateHome}/config.json`;
      const configDir = `${dashmateHome}/testnet`;
      const logsDir = `${configDir}/logs`;
      const accessLog = `${logsDir}/access.log`;
      const configJson = JSON.stringify({
        configs: {
          testnet: {
            platform: {
              enable: true,
              dapi: { rsDapi: { logs: { accessLogPath: accessLog } } },
            },
          },
        },
      });

      const lstat = this.sinon.stub(fs, 'lstatSync').returns({
        uid: 0, mode: 0o755, isDirectory: () => true, isFile: () => false,
      });
      lstat.withArgs(configPath).returns({
        uid: 0, mode: 0o600, isDirectory: () => false, isFile: () => true,
      });
      lstat.withArgs(accessLog).returns({
        uid: 0, mode: 0o666, nlink: 1, isDirectory: () => false, isFile: () => true,
      });
      const readdir = this.sinon.stub(fs, 'readdirSync').returns([]);
      readdir.withArgs(dashmateHome).returns(['config.json', 'testnet']);
      readdir.withArgs(configDir).returns(['logs']);
      readdir.withArgs(logsDir).returns(['access.log']);
      this.sinon.stub(fs, 'readFileSync').withArgs(configPath, 'utf8').returns(configJson);

      const command = new UpdateCommand(['--apply']);
      this.sinon.stub(command, 'parse').resolves({ flags: { apply: true } });
      this.sinon.stub(process, 'env').value({ ...process.env, DASHMATE_HOME_DIR: dashmateHome });
      this.sinon.stub(process, 'geteuid').returns(0);
      this.sinon.stub(command, 'createContainer').rejects(new Error('container reached'));

      await expect(command.init()).to.be.rejectedWith('container reached');
    });

    it('should allow a configured root-owned 0666 log under a named config platform directory', async function it() {
      const dashmateHome = '/root/.dashmate';
      const configPath = `${dashmateHome}/config.json`;
      const configDir = `${dashmateHome}/testnet`;
      const platformDir = `${configDir}/platform`;
      const accessLog = `${platformDir}/access.log`;
      const configJson = JSON.stringify({
        configs: {
          testnet: {
            platform: {
              enable: true,
              dapi: { rsDapi: { logs: { accessLogPath: accessLog } } },
            },
          },
        },
      });

      const lstat = this.sinon.stub(fs, 'lstatSync').returns({
        uid: 0, mode: 0o755, isDirectory: () => true, isFile: () => false,
      });
      lstat.withArgs(configPath).returns({
        uid: 0, mode: 0o600, isDirectory: () => false, isFile: () => true,
      });
      lstat.withArgs(accessLog).returns({
        uid: 0, mode: 0o666, nlink: 1, isDirectory: () => false, isFile: () => true,
      });
      const readdir = this.sinon.stub(fs, 'readdirSync').returns([]);
      readdir.withArgs(dashmateHome).returns(['config.json', 'testnet']);
      readdir.withArgs(configDir).returns(['platform']);
      readdir.withArgs(platformDir).returns(['access.log']);
      this.sinon.stub(fs, 'readFileSync').withArgs(configPath, 'utf8').returns(configJson);

      const command = new UpdateCommand(['--apply']);
      this.sinon.stub(command, 'parse').resolves({ flags: { apply: true } });
      this.sinon.stub(process, 'env').value({ ...process.env, DASHMATE_HOME_DIR: dashmateHome });
      this.sinon.stub(process, 'geteuid').returns(0);
      this.sinon.stub(command, 'createContainer').rejects(new Error('container reached'));

      await expect(command.init()).to.be.rejectedWith('container reached');
    });

    it('should reject a configured 0666 log path that targets a config service directory', async function it() {
      const dashmateHome = '/root/.dashmate';
      const configPath = `${dashmateHome}/config.json`;
      const configDir = `${dashmateHome}/testnet`;
      const coreDir = `${configDir}/core`;
      const dashConf = `${coreDir}/dash.conf`;
      const configJson = JSON.stringify({
        configs: {
          testnet: {
            core: { log: { filePath: dashConf } },
          },
        },
      });

      const lstat = this.sinon.stub(fs, 'lstatSync').returns({
        uid: 0, mode: 0o755, isDirectory: () => true, isFile: () => false,
      });
      lstat.withArgs(configPath).returns({
        uid: 0, mode: 0o600, isDirectory: () => false, isFile: () => true,
      });
      lstat.withArgs(dashConf).returns({
        uid: 0, mode: 0o666, isDirectory: () => false, isFile: () => true,
      });
      const readdir = this.sinon.stub(fs, 'readdirSync').returns([]);
      readdir.withArgs(dashmateHome).returns(['config.json', 'testnet']);
      readdir.withArgs(configDir).returns(['core']);
      readdir.withArgs(coreDir).returns(['dash.conf']);
      this.sinon.stub(fs, 'readFileSync').withArgs(configPath, 'utf8').returns(configJson);

      const command = new UpdateCommand(['--apply']);
      this.sinon.stub(command, 'parse').resolves({ flags: { apply: true } });
      this.sinon.stub(process, 'env').value({ ...process.env, DASHMATE_HOME_DIR: dashmateHome });
      this.sinon.stub(process, 'geteuid').returns(0);
      const baseInit = this.sinon.stub(BaseCommand.prototype, 'init').resolves();

      await expect(command.init()).to.be.rejectedWith(dashConf);
      expect(baseInit).not.to.have.been.called();
    });

    for (const entry of ['.auto-update.json', '.auto-update.lock', '.auto-update.json.tmp']) {
      it(`should reject a writable auto-update entry configured as a log at ${entry}`, async function it() {
        const home = '/root/.dashmate';
        const configPath = `${home}/config.json`;
        const log = `${home}/${entry}`;
        const directory = { uid: 0, mode: 0o755, isDirectory: () => true, isFile: () => false };
        const file = { uid: 0, mode: 0o600, isDirectory: () => false, isFile: () => true };
        const stat = this.sinon.stub(fs, 'lstatSync').returns(directory);
        stat.withArgs(configPath).returns(file);
        stat.withArgs(log).returns({ ...file, mode: 0o666 });
        this.sinon.stub(fs, 'readdirSync').withArgs(home).returns(['config.json', entry]);
        this.sinon.stub(fs, 'readFileSync').withArgs(configPath, 'utf8').returns(JSON.stringify({
          configs: { testnet: { core: { log: { filePath: log } } } },
        }));
        this.sinon.stub(process, 'env').value({ ...process.env, DASHMATE_HOME_DIR: home });
        this.sinon.stub(process, 'geteuid').returns(0);
        const command = new UpdateCommand(['--apply']);
        this.sinon.stub(command, 'parse').resolves({ flags: { apply: true } });
        const baseInit = this.sinon.stub(BaseCommand.prototype, 'init').resolves();

        await expect(command.init()).to.be.rejectedWith(log);
        expect(baseInit).not.to.have.been.called();
      });
    }

    it('should reject an unconfigured 0666 file beside a configured service log under home', async function it() {
      const dashmateHome = '/root/.dashmate';
      const configPath = `${dashmateHome}/config.json`;
      const logsDir = `${dashmateHome}/logs`;
      const accessLog = `${logsDir}/access.log`;
      const extraFile = `${logsDir}/unexpected.txt`;
      const configJson = JSON.stringify({
        configs: {
          testnet: {
            platform: {
              enable: true,
              dapi: { rsDapi: { logs: { accessLogPath: 'logs/access.log' } } },
            },
          },
        },
      });

      const lstat = this.sinon.stub(fs, 'lstatSync').returns({
        uid: 0, mode: 0o755, isDirectory: () => true, isFile: () => false,
      });
      lstat.withArgs(configPath).returns({
        uid: 0, mode: 0o600, isDirectory: () => false, isFile: () => true,
      });
      lstat.withArgs(accessLog).returns({
        uid: 0, mode: 0o666, nlink: 1, isDirectory: () => false, isFile: () => true,
      });
      lstat.withArgs(extraFile).returns({
        uid: 0, mode: 0o666, isDirectory: () => false, isFile: () => true,
      });
      const readdir = this.sinon.stub(fs, 'readdirSync').returns([]);
      readdir.withArgs(dashmateHome).returns(['config.json', 'logs']);
      readdir.withArgs(logsDir).returns(['access.log', 'unexpected.txt']);
      this.sinon.stub(fs, 'readFileSync').withArgs(configPath, 'utf8').returns(configJson);

      const command = new UpdateCommand(['--apply']);
      this.sinon.stub(command, 'parse').resolves({ flags: { apply: true } });
      this.sinon.stub(process, 'env').value({ ...process.env, DASHMATE_HOME_DIR: dashmateHome });
      this.sinon.stub(process, 'geteuid').returns(0);
      const baseInit = this.sinon.stub(BaseCommand.prototype, 'init').resolves();

      await expect(command.init()).to.be.rejectedWith(extraFile);
      expect(baseInit).not.to.have.been.called();
    });

    it('should use a root-owned home below a sticky directory without loading cwd dotenv', async function it() {
      const command = new UpdateCommand(['--apply']);
      this.sinon.stub(command, 'parse').resolves({ flags: { apply: true } });
      this.sinon.stub(process, 'env').value({ ...process.env, DASHMATE_HOME_DIR: '/root/parent/.dashmate' });
      this.sinon.stub(process, 'geteuid').returns(0);
      this.sinon.stub(fs, 'statSync').withArgs('/root/parent/.dashmate').returns({ uid: 0 });
      const lstat = this.sinon.stub(fs, 'lstatSync').returns({ uid: 0, mode: 0o755, isDirectory: () => true });
      lstat.withArgs('/root/parent').returns({ uid: 0, mode: 0o1777, isDirectory: () => true });
      this.sinon.stub(fs, 'readdirSync').withArgs('/root/parent/.dashmate').returns([]);
      const loadDotenv = this.sinon.stub(dotenv, 'config');
      const createCommandContainer = this.sinon.stub(command, 'createContainer').rejects(new Error('container reached'));

      await expect(command.init()).to.be.rejectedWith('container reached');

      expect(createCommandContainer).to.have.been.calledOnce();
      expect(createCommandContainer.firstCall.firstArg.DASHMATE_HOME_DIR).to.equal('/root/parent/.dashmate');
      expect(loadDotenv).not.to.have.been.called();
    });

    it('should ignore cwd dotenv before resolving the home for a root upgrade', async function it() {
      const command = new UpdateCommand(['--upgrade']);
      this.sinon.stub(command, 'parse').resolves({ flags: { upgrade: true, format: 'json' } });
      this.sinon.stub(process, 'env').value({ ...process.env, DASHMATE_HOME_DIR: '/root/.dashmate' });
      this.sinon.stub(process, 'geteuid').returns(0);
      const lstat = this.sinon.stub(fs, 'lstatSync').returns({ uid: 0, mode: 0o755, isDirectory: () => true });
      this.sinon.stub(fs, 'readdirSync').withArgs('/root/.dashmate').returns([]);
      const loadDotenv = this.sinon.stub(dotenv, 'config').callsFake(() => {
        process.env.DASHMATE_HOME_DIR = '/unexpected/.dashmate';
      });
      const createCommandContainer = this.sinon.stub(command, 'createContainer').rejects(new Error('container reached'));

      await expect(command.init()).to.be.rejectedWith('container reached');

      expect(loadDotenv).not.to.have.been.called();
      expect(lstat).to.have.been.calledWith('/root/.dashmate');
      expect(createCommandContainer.firstCall.firstArg.DASHMATE_HOME_DIR).to.equal('/root/.dashmate');
    });

    it('should keep the bare path away from the ownership check', async function it() {
      const command = new UpdateCommand(['--format=json']);
      const euid = this.sinon.stub(process, 'geteuid').returns(0);
      const baseInit = this.sinon.stub(BaseCommand.prototype, 'init').resolves();

      await command.init();

      expect(euid).not.to.have.been.called();
      expect(baseInit).to.have.been.calledOnce();
    });
  });

  it('should update other services if one of them fails', async function it() {
    mockServicesList = [{ name: 'fake', image: 'fake', title: 'FAKE' },
      { name: 'fake_docker_pull_error', image: 'fake_err_image', title: 'FAKE_ERROR' }];

    mockDocker = {
      modem: mockDocker.modem,
      pull: this.sinon.stub()
        .callsFake((image, cb) => (image === mockServicesList[1].image
          ? cb(new Error('pull access denied'), null)
          : cb(false, createPullStream([mockDockerResponse])))),
    };

    await runUpdate({ updateNode: pullMutableImagesFactory(mockGetServicesList, mockDocker) });

    expect(mockGetServicesList).to.have.been.calledOnceWithExactly(config);
    expect(mockDocker.pull.firstCall.firstArg).to.equal(mockServicesList[0].image);
    expect(mockDocker.pull.secondCall.firstArg).to.equal(mockServicesList[1].image);
    expect(dockerImageCleanup.cleanup).not.to.have.been.called();
  });

  describe('the pull is never left unobserved', () => {
    // updateNode is async and calls getServiceList synchronously, and
    // docker.pull can throw synchronously inside its own executor, so this
    // promise really can reject - while the certificate task holds a prompt
    // open for minutes.
    it('should observe a pull that rejects immediately', async function it() {
      const rejection = new Error('service list is broken');
      let taskRan = false;

      await expect(runUpdate({
        updateNode: () => Promise.reject(rejection),
        gatewayCertificateTask: () => async () => {
          // An unobserved rejection would already have taken the process down.
          await new Promise((resolve) => { setImmediate(resolve); });
          taskRan = true;
        },
      })).to.be.rejectedWith(rejection);

      expect(taskRan).to.be.true();
    });

    // A pull that rejects fetched nothing at all. Reporting it and carrying on
    // hands a playbook running `update && start` a node whose images were never
    // fetched, with no exit code to catch - and set -e cannot see it.
    it('should fail the command when the pull rejects', async () => {
      const rejection = new Error('service list is broken');

      await expect(runUpdate({ updateNode: () => Promise.reject(rejection) }))
        .to.be.rejectedWith(rejection);
      expect(dockerImageCleanup.cleanup).not.to.have.been.called();
    });

    // The certificate guidance is still worth printing, but it is not what the
    // command failed on, and it must not replace the error that is.
    it('should still print the certificate guidance before failing on the pull', async () => {
      const rejection = new Error('service list is broken');
      const verdict = invalidVerdict();

      await expect(runUpdate({
        updateNode: () => Promise.reject(rejection),
        checkGatewayCertificate: () => verdict,
        gatewayCertificateTask: () => async (ctx) => {
          ctx.certificate = verdict;
          throw new CertificateUnresolvedError(verdict);
        },
      })).to.be.rejectedWith(rejection);

      expect(stderr).to.contain('is not valid');
    });

    // One Docker daemon being down fails the pull and the gateway reload at
    // once. Only one error can be thrown, and a total pull failure renders no
    // table of its own, so throwing the certificate error alone tells the
    // operator their certificate broke and never that no image arrived.
    it('should report the failed pull even when the certificate throws', async () => {
      const rejection = new Error('service list is broken');
      const unexpected = new Error('gateway reload failed');

      await expect(runUpdate({
        updateNode: () => Promise.reject(rejection),
        gatewayCertificateTask: () => async () => {
          throw unexpected;
        },
      })).to.be.rejectedWith(unexpected);

      expect(stderr).to.contain('service list is broken');
    });

    // The bypass flag and the verdict's list of checks that could not run are
    // two different things. Merging them under one name meant a machine reading
    // the line was told nothing was skipped on a node where the decisive
    // identity check never ran.
    it('should not let the bypass flag overwrite the skipped checks', async () => {
      const verdict = { ...invalidVerdict(), status: 'CHECKS_PASSED', reasons: [], skipped: ['IDENTITY'] };

      await runUpdate({
        flags: { format: 'json' },
        checkGatewayCertificate: () => verdict,
        gatewayCertificateTask: () => async (ctx) => {
          ctx.certificate = verdict;
          ctx.certificateSkipped = true;
        },
      });

      const line = stderr.split('\n').find((l) => l.trim().startsWith('{'));

      expect(JSON.parse(line).skipped).to.deep.equal(['IDENTITY']);
    });

    // The renderer can only tell the truth about a failed attempt if the
    // command actually tells it one happened, so the wiring is pinned here
    // rather than left to the renderer's own tests.
    it('should tell the guidance an obtain was attempted and failed', async () => {
      const verdict = invalidVerdict();

      // An unresolved certificate always exits non-zero, so the rejection is
      // the command working; the guidance it printed first is what is checked.
      await expect(runUpdate({
        checkGatewayCertificate: () => verdict,
        gatewayCertificateTask: () => async (ctx) => {
          ctx.certificate = verdict;
          ctx.certificateObtainError = new Error('lego exited 1');

          throw new CertificateUnresolvedError(verdict);
        },
      })).to.be.rejected();

      expect(stderr).to.contain('may have changed');
      expect(stderr).to.not.contain('Nothing broke just now');
    });

    // Defaulting an unknown state to stopped told an operator with a running
    // node the opposite of the truth, and offered them a command for it.
    it('should not report the node as stopped when Docker cannot be asked', async function it() {
      const verdict = invalidVerdict();

      dockerCompose.isNodeRunning = this.sinon.stub()
        .rejects(new Error('permission denied'));

      await expect(runUpdate({
        checkGatewayCertificate: () => verdict,
        gatewayCertificateTask: () => async (ctx) => {
          ctx.certificate = verdict;

          throw new CertificateUnresolvedError(verdict);
        },
      })).to.be.rejected();

      expect(dockerCompose.isNodeRunning).to.have.been.called();
      expect(stderr).to.not.contain('Your node is stopped');
      expect(stderr).to.not.contain('dashmate start --config base');
    });

    // The control for the test above: with Docker answering that nothing
    // runs, the same guidance does say so.
    it('should report the node as stopped when Docker says nothing runs', async () => {
      const verdict = invalidVerdict();

      await expect(runUpdate({
        checkGatewayCertificate: () => verdict,
        gatewayCertificateTask: () => async (ctx) => {
          ctx.certificate = verdict;

          throw new CertificateUnresolvedError(verdict);
        },
      })).to.be.rejected();

      expect(stderr).to.contain('Your node is stopped');
    });

    // Individual images failing is not a rejection - updateNode resolves those
    // as error rows - but the exit code is the only thing that tells a caller
    // apart an update that fetched everything from one that fetched none of it.
    it('should exit non-zero without rejecting when individual pulls fail', async function it() {
      mockDocker = {
        modem: mockDocker.modem,
        pull: this.sinon.stub().callsFake((image, cb) => cb(new Error('registry down'), null)),
      };
      this.sinon.stub(console, 'log');

      await expect(runUpdate({ updateNode: pullMutableImagesFactory(mockGetServicesList, mockDocker) }))
        .to.not.be.rejected();

      expect(process.exitCode).to.equal(1);
      expect(stderr).to.contain('registry down');
    });

    // exitOnError is false so the throw does not stop the list, and the
    // outer boundary covers the paths where task 2 cannot run at all.
    it('should report the pull exactly once', async function it() {
      const updateNode = this.sinon.stub().resolves([
        { name: 'fake', title: 'FAKE', updated: 'updated', image: 'fake' },
      ]);
      const log = this.sinon.stub(console, 'log');

      await runUpdate({ updateNode });

      expect(updateNode).to.have.been.calledOnce();
      expect(log).to.have.been.calledOnce();
    });

    // A lost config lock, a failed reload or a programming error is a real
    // failure. It must not be swallowed by exitOnError, and it must not be
    // reported as a certificate problem.
    it('should still report the pull when the certificate task throws unexpectedly', async () => {
      const unexpected = new Error('lost the configuration lock');

      await expect(runUpdate({
        gatewayCertificateTask: () => async () => {
          throw unexpected;
        },
      })).to.be.rejectedWith(unexpected);

      expect(mockDocker.pull).to.have.been.calledOnce();
    });
  });

  describe('an unresolved certificate', () => {
    /**
     * @param {Object} options
     * @return {Promise<Error>}
     */
    async function runUnresolved(options = {}) {
      const verdict = invalidVerdict();

      return runUpdate({
        checkGatewayCertificate: () => verdict,
        gatewayCertificateTask: () => async (ctx) => {
          ctx.certificate = verdict;
          throw new CertificateUnresolvedError(verdict);
        },
        ...options,
      }).catch((e) => e);
    }

    it('should pull images regardless of the verdict', async () => {
      await runUnresolved();

      expect(mockDocker.pull).to.have.been.calledOnce();
      expect(dockerImageCleanup.cleanup).not.to.have.been.called();
    });

    it('should exit non-zero through a muted error', async () => {
      const error = await runUnresolved();

      expect(error).to.be.an.instanceOf(MuteOneLineError);
      expect(error.getError()).to.be.an.instanceOf(CertificateUnresolvedError);
    });

    // The table has to be on screen before the failure is reported, so a failed
    // image row is never hidden behind an exit code.
    it('should render the table before the failure message', async function it() {
      const order = [];
      this.sinon.stub(console, 'log').callsFake(() => order.push('table'));
      process.stderr.write.callsFake((chunk) => {
        stderr += chunk;
        if (String(chunk).includes('is not valid')) {
          order.push('guidance');
        }
        return true;
      });

      await runUnresolved();

      expect(order).to.deep.equal(['table', 'guidance']);
    });

    // updateNode resolves a failed pull as an error row rather than rejecting,
    // so a registry outage plus a bad certificate would otherwise report that
    // patches were fetched when they were not.
    it('should not claim images were pulled when a pull failed', async function it() {
      mockServicesList = [{ name: 'a', image: 'a', title: 'A' }, { name: 'b', image: 'b', title: 'B' }];
      mockDocker = {
        modem: mockDocker.modem,
        pull: this.sinon.stub().callsFake((image, cb) => (image === 'b'
          ? cb(new Error('registry down'), null)
          : cb(false, createPullStream([mockDockerResponse])))),
      };
      this.sinon.stub(console, 'log');

      await runUnresolved({ updateNode: pullMutableImagesFactory(mockGetServicesList, mockDocker) });

      expect(stderr).to.contain('1 of 2 failed');
    });
  });

  // The helper runs the dashmate that started the node, and refuses to renew
  // once a newer dashmate has saved the configuration - which this one does on
  // its first read. Nothing else in a run that does not apply the update says
  // so: the renewal record only describes a failed attempt, and a certificate
  // repaired by hand stops it applying. On Let's Encrypt's six-day certificates
  // the node is dark within days.
  describe('a node whose helper runs an earlier dashmate', () => {
    const helperOn = (version) => [{
      Service: 'dashmate_helper',
      State: 'running',
      ID: 'helper-container',
      Image: DASHMATE_HELPER_DOCKER_IMAGE.replace(/:[^:/]+$/, `:${version}`),
    }];

    beforeEach(function beforeEach() {
      config.set('platform.gateway.ssl.enabled', true);
      config.set('platform.gateway.ssl.provider', 'letsencrypt');
      dockerCompose.getContainersList = this.sinon.stub().resolves(helperOn('5.0.0'));
    });

    const update = (options = {}) => runUpdate({
      flags: { 'non-interactive': true },
      ...options,
    });

    // The image tag says which dashmate started the node, not whether that
    // one refuses the configuration - releases before the refusal existed, and
    // patch releases sharing a config format, renew regardless - so the
    // consequence is stated as the risk it is.
    it('should say the helper may not renew until the node runs this dashmate', async () => {
      await update();

      expect(stderr).to.contain(`Node ${config.getName()} still runs services started by dashmate`
        + ` 5.0.0, so its helper may not be able to renew the gateway certificate until it runs`
        + ` dashmate ${DASHMATE_VERSION}.`);
      expect(stderr).to.contain('Apply the update with a DKG-safe restart:\n    dashmate update --apply --config base');
      expect(process.exitCode).to.equal(0);
    });

    // An unresolved certificate ends the run in a muted error, which must not
    // swallow the notice - and the restart has to wait for the repair, or it
    // reloads the gateway onto the broken files.
    it('should still say it, after the repair, when the certificate is unresolved', async () => {
      const verdict = invalidVerdict();

      const error = await update({
        checkGatewayCertificate: () => verdict,
        gatewayCertificateTask: () => async (ctx) => {
          ctx.certificate = verdict;
          throw new CertificateUnresolvedError(verdict);
        },
      }).catch((e) => e);

      expect(error).to.be.an.instanceOf(MuteOneLineError);
      expect(stderr).to.contain('still runs services started by dashmate 5.0.0');
      expect(stderr).to.contain('Once the certificate above is repaired, apply the update with a'
        + ' DKG-safe restart:');
    });

    // The certificate guidance and the notice below it must name the same
    // command for a gateway stopped beside Core: with the helper still on an
    // earlier dashmate that is the whole-node restart, never Platform alone,
    // which would recreate the helper ahead of Core.
    [
      ['an earlier dashmate', () => helperOn('5.0.0'), true],
      ['this dashmate', () => [{
        Service: 'dashmate_helper', State: 'running', ID: 'helper-container', Image: DASHMATE_HELPER_DOCKER_IMAGE,
      }], false],
    ].forEach(([name, containers, isOutdated]) => {
      it(`should give an unresolved certificate's stopped gateway the right command with a helper on ${name}`, async () => {
        const verdict = invalidVerdict();
        config.set('core.masternode.enable', false);
        dockerCompose.getContainersList.resolves(containers());
        dockerCompose.isNodeRunning = runningServices(['core', 'drive_abci']);

        await update({
          checkGatewayCertificate: () => verdict,
          gatewayCertificateTask: () => async (ctx) => {
            ctx.certificate = verdict;
            throw new CertificateUnresolvedError(verdict);
          },
        }).catch((e) => e);

        expect(stderr).to.contain('The gateway is stopped while Core runs');

        if (isOutdated) {
          expect(stderr).to.not.contain('--platform');
          expect(stderr).to.contain('dashmate restart --config base\n');
          expect(dockerCompose.getContainersList).to.have.been.calledOnce();
        } else {
          expect(stderr).to.contain('dashmate restart --config base --platform');
        }
      });
    });

    // With enforcement skipped the certificate is not reported as unresolved,
    // but files the gateway cannot load still stop it starting: a plain
    // restart does not check them, and the apply refuses them. Either advice
    // waits for the files to be repaired.
    [
      ['a stopped gateway beside Core', ['core', 'drive_abci'],
        'Once the certificate files are repaired, restart the whole node instead'],
      ['a running gateway', ['core', 'drive_abci', 'gateway'],
        'Once the certificate files are repaired, apply the update with a DKG-safe restart:'],
    ].forEach(([name, services, expected]) => {
      it(`should wait for loadable certificate files when the check was skipped, with ${name}`, async () => {
        const verdict = invalidVerdict({
          reasons: [{ code: 'KEY_MISMATCH', message: 'The certificate and private key do not match' }],
        });
        dockerCompose.isNodeRunning = runningServices(services);

        await update({
          flags: { 'non-interactive': true, 'skip-certificate-check': true },
          checkGatewayCertificate: () => verdict,
          gatewayCertificateTask: () => async (ctx) => {
            ctx.certificate = verdict;
            ctx.certificateSkipped = true;
          },
        });

        expect(stderr).to.contain('still runs services started by dashmate 5.0.0');
        expect(stderr).to.contain(expected);
      });
    });

    // Nothing new reaches the node until the images do, so the apply waits for
    // them - and, with the certificate unresolved too, for both.
    it('should apply only once the images pull when they did not', async () => {
      const error = await update({
        updateNode: () => Promise.reject(new Error('registry down')),
      }).catch((e) => e);

      expect(error).to.be.an('error').with.property('message', 'registry down');
      expect(stderr).to.contain('Once the images pull, apply the update with a DKG-safe restart:');
    });

    // An image that failed to download is reported as a row, not thrown, and
    // the restart needs it as much as one that was never fetched at all.
    it('should apply only once the images pull when one of them failed', async function it() {
      this.sinon.stub(console, 'log');

      await update({
        updateNode: () => Promise.resolve([
          { name: 'fake', title: 'FAKE', updated: 'error', image: 'fake', error: 'registry down' },
        ]),
      });

      expect(stderr).to.contain('Once the images pull, apply the update with a DKG-safe restart:');
      expect(stderr).to.not.contain('\nApply the update with a DKG-safe restart:');
      expect(process.exitCode).to.equal(1);
    });

    it('should wait for both the images and the certificate when both failed', async () => {
      const verdict = invalidVerdict();

      await update({
        updateNode: () => Promise.reject(new Error('registry down')),
        checkGatewayCertificate: () => verdict,
        gatewayCertificateTask: () => async (ctx) => {
          ctx.certificate = verdict;
          throw new CertificateUnresolvedError(verdict);
        },
      }).catch((e) => e);

      expect(stderr).to.contain('Once the images pull and the certificate above is repaired, apply'
        + ' the update with a DKG-safe restart:');
    });

    // A script reading the JSON report from stdout must still be able to
    // parse it; the notice is for the operator and goes to stderr.
    it('should keep JSON output on stdout parseable', async function it() {
      const stdout = this.sinon.stub(process.stdout, 'write').returns(true);

      try {
        await update({ flags: { 'non-interactive': true, format: 'json' } });
      } finally {
        stdout.restore();
      }

      const output = stdout.args.map(([chunk]) => String(chunk)).join('');

      expect(stderr).to.contain('still runs services started by dashmate 5.0.0');
      expect(output).to.not.contain('still runs services');
      output.split('\n').filter(Boolean).forEach((line) => {
        expect(() => JSON.parse(line), line).to.not.throw();
      });
    });

    // The update restart refuses a node with a stopped service, and starting
    // Platform alone would recreate the helper - which has no profile of its
    // own - on this dashmate while Core stays on the earlier one, after which
    // the apply would find the helper current and leave Core behind. A gateway
    // down beside a running Core is brought back by restarting the whole node,
    // which runs every service on this dashmate together.
    [
      ['masternode', true, ' --safe'],
      ['fullnode', false, ''],
    ].forEach(([name, isMasternode, safe]) => {
      it(`should restart the whole ${name} when its gateway is stopped beside Core`, async () => {
        config.set('core.masternode.enable', isMasternode);
        dockerCompose.isNodeRunning = runningServices(['core', 'drive_abci']);

        await update();

        expect(stderr).to.contain('Restart the whole node instead: `dashmate update --apply`'
          + ' refuses a node whose gateway is stopped, and a full restart brings the gateway back'
          + ` and runs Core and Platform on dashmate ${DASHMATE_VERSION} together:`
          + `\n    dashmate restart --config base${safe}\n`);
        expect(stderr).to.not.contain('--platform');
        expect(stderr).to.not.contain('dashmate update --apply --config');
      });
    });

    // A certificate installed for a gateway stopped beside Core is brought to
    // the wire by the same whole-node restart, so the run says that once -
    // never "start Platform", which would leave Core on the earlier dashmate.
    it('should give one whole-node restart after installing a certificate for a stopped gateway', async () => {
      dockerCompose.isNodeRunning = runningServices(['core', 'drive_abci']);

      await update({
        gatewayCertificateTask: () => async (ctx) => {
          ctx.certificateSuccess = 'Certificate obtained for 1.2.3.4.';
          ctx.isGatewayReloadSkipped = true;
        },
      });

      expect(stderr).to.contain('Restart the whole node instead');
      expect(stderr).to.not.contain('Start it:');
      expect(stderr).to.not.contain('--platform');
      expect(stderr.match(/dashmate restart --config base/g)).to.have.lengthOf(1);
      expect(dockerCompose.getContainersList).to.have.been.calledOnce();
    });

    // A node with nothing to renew is still behind, but the certificate is no
    // reason to hurry it.
    it('should not mention the certificate for a node whose gateway it does not manage', async () => {
      config.set('platform.enable', false);

      await update();

      expect(stderr).to.contain(`still runs services started by dashmate 5.0.0, not dashmate`
        + ` ${DASHMATE_VERSION}. Apply the update with a DKG-safe restart:`);
      expect(stderr).to.not.contain('renew');
    });

    // A newer helper is not one to apply this dashmate over: the restart would
    // take the node back to older services.
    [
      ['a newer dashmate', () => helperOn('99.0.0')],
      ['no running helper', () => []],
      ['a locally built helper', () => [{
        Service: 'dashmate_helper', State: 'running', ID: 'helper-container', Image: 'dashmate-helper:local',
      }]],
      ['this dashmate', () => [{
        Service: 'dashmate_helper', State: 'running', ID: 'helper-container', Image: DASHMATE_HELPER_DOCKER_IMAGE,
      }]],
    ].forEach(([name, containers]) => {
      it(`should say nothing for ${name}`, async function it() {
        dockerCompose.getContainersList.resolves(containers());
        dockerCompose.isNodeRunning = this.sinon.stub().resolves(true);

        await update();

        expect(stderr).to.not.contain('still runs services started by');
        // Nothing to advise, so the node's state is not read either.
        expect(dockerCompose.isNodeRunning).to.not.have.been.called();
      });
    });

    it('should not ask on a local network, which update --apply does not restart', async () => {
      config.set('network', 'local');

      await update();

      expect(dockerCompose.getContainersList).to.not.have.been.called();
      expect(stderr).to.not.contain('still runs services started by');
    });

    it('should never fail the update over a helper it could not read', async () => {
      dockerCompose.getContainersList.rejects(new Error('permission denied'));

      await update();

      expect(stderr).to.not.contain('still runs services started by');
      expect(process.exitCode).to.equal(0);
    });
  });

  // Obtaining or installing a certificate signals the gateway to load it, and a
  // gateway that is not running ignores the signal. Beside a running Core,
  // `dashmate start` refuses, so the operator is told the command that does
  // bring the gateway back - once, after the certificate is in place.
  describe('a certificate installed while the gateway is stopped', () => {
    const installedWithoutReload = () => async (ctx) => {
      ctx.certificateSuccess = 'Certificate obtained for 1.2.3.4.';
      ctx.isGatewayReloadSkipped = true;
    };

    it('should say how to start the gateway beside running Platform services', async () => {
      dockerCompose.isNodeRunning = runningServices(['core', 'drive_abci']);

      await runUpdate({ gatewayCertificateTask: installedWithoutReload });

      expect(stderr).to.contain('The new certificate was installed, but the gateway is stopped'
        + ' while Core runs, so it is not serving the new certificate. Start it:');
      expect(stderr).to.contain(renderGatewayRestartCommand(config));
    });

    // `restart --platform` refuses with nothing of Platform running to stop.
    it('should start Platform alone when none of it runs', async () => {
      dockerCompose.isNodeRunning = runningServices(['core']);

      await runUpdate({ gatewayCertificateTask: installedWithoutReload });

      expect(stderr).to.contain('The new certificate was installed');
      expect(stderr).to.contain('dashmate start --config base --platform');
    });

    // The documented upgrade stops the whole node and starts it afterwards.
    it('should say nothing more about a node that is stopped', async () => {
      dockerCompose.isNodeRunning = runningServices([]);

      await runUpdate({ gatewayCertificateTask: installedWithoutReload });

      expect(stderr).to.not.contain('The new certificate was installed');
    });

    // A certificate that still fails its checks is reported as unresolved, so
    // a line telling the operator to start the gateway on it would contradict
    // the guidance printed right below it.
    it('should say nothing about starting the gateway when the certificate is unresolved', async () => {
      const verdict = invalidVerdict();
      dockerCompose.isNodeRunning = runningServices(['core', 'drive_abci']);

      const error = await runUpdate({
        checkGatewayCertificate: () => verdict,
        gatewayCertificateTask: () => async (ctx) => {
          ctx.certificate = verdict;
          ctx.isGatewayReloadSkipped = true;

          throw new CertificateUnresolvedError(verdict);
        },
      }).catch((e) => e);

      expect(error).to.be.an.instanceOf(MuteOneLineError);
      expect(stderr).to.not.contain('The new certificate was installed');
    });

    // The images are what this command exists to fetch, and their failure is
    // the report that comes first; a gateway started now would run what the
    // failed pull left behind.
    [
      ['no image was pulled', () => Promise.reject(new Error('registry down'))],
      ['an image failed to pull', () => Promise.resolve([
        { name: 'fake', title: 'FAKE', updated: 'error', image: 'fake', error: 'registry down' },
      ])],
    ].forEach(([name, updateNode]) => {
      it(`should say nothing about starting the gateway when ${name}`, async function it() {
        this.sinon.stub(console, 'log');
        dockerCompose.isNodeRunning = runningServices(['core', 'drive_abci']);

        await runUpdate({ updateNode, gatewayCertificateTask: installedWithoutReload }).catch((e) => e);

        expect(stderr).to.contain('Certificate obtained for 1.2.3.4.');
        expect(stderr).to.not.contain('The new certificate was installed');
      });
    });

    it('should say nothing more when the gateway was reloaded', async () => {
      dockerCompose.isNodeRunning = runningServices(['core', 'drive_abci']);

      await runUpdate({
        gatewayCertificateTask: () => async (ctx) => {
          ctx.certificateSuccess = 'Certificate obtained for 1.2.3.4.';
        },
      });

      expect(stderr).to.not.contain('The new certificate was installed');
    });
  });

  describe('scope', () => {
    ['local', 'devnet'].forEach((network) => {
      it(`should not check the certificate on ${network}`, async function it() {
        const innerTask = this.sinon.stub().resolves();
        const checkGatewayCertificate = this.sinon.stub().returns(passingVerdict());
        config.set('network', network);

        await runUpdate({
          checkGatewayCertificate,
          gatewayCertificateTask: () => innerTask,
        });

        // Nothing about the certificate is looked at, and the images are still
        // pulled - which is the whole of the rule for a network whose
        // certificate is self-signed by design.
        expect(innerTask).to.not.have.been.called();
        expect(checkGatewayCertificate).to.not.have.been.called();
        expect(mockDocker.pull).to.have.been.calledOnce();
      });
    });

    it('should not check the certificate when platform is disabled', async function it() {
      config.set('platform.enable', false);
      const task = this.sinon.stub().resolves();

      await runUpdate({ gatewayCertificateTask: () => task });

      expect(task).to.not.have.been.called();
      expect(mockDocker.pull).to.have.been.calledOnce();
    });
  });

  describe('flags', () => {
    it('should offer exactly the documented flags', () => {
      const visible = Object.entries(UpdateCommand.flags)
        .filter(([, flag]) => !flag.hidden)
        .map(([name]) => name).sort();
      expect(visible).to.deep.equal([
        'apply',
        'config',
        'format',
        'json',
        'non-interactive',
        'prerelease',
        'skip-certificate-check',
        'skip-image-cleanup',
        'upgrade',
        'verbose',
      ]);
    });

    it('should select the JSON report for --upgrade --json', async () => {
      const cmd = new UpdateCommand(['--upgrade', '--json'], { runHook: async () => ({ successes: [] }) });
      const { flags } = await cmd.parse(UpdateCommand);
      expect(flags.format).to.equal('json');
    });

    it('should reject combining --apply and --upgrade', async () => {
      const command = new UpdateCommand(['--apply', '--upgrade'], {
        runHook: async () => ({ successes: [] }),
      });
      await expect(command.init()).to.be.rejectedWith(/cannot also be provided/);
    });

    // The bypass suppresses enforcement, never the check, so a playbook that
    // carries it keeps surfacing the problem instead of muting it.
    it('should still run the check under --skip-certificate-check', async function it() {
      let observed;

      await runUpdate({
        flags: { 'skip-certificate-check': true },
        gatewayCertificateTask: (taskConfig, options) => {
          observed = options;
          return async (ctx) => {
            ctx.certificate = invalidVerdict();
            ctx.certificateSkipped = true;
          };
        },
      });

      expect(observed.skipCertificateCheck).to.be.true();
      expect(stderr).to.contain('certificate is not valid');
      expect(stderr).to.not.contain('status is INVALID');
    });

    it('should honour DASHMATE_SKIP_CERTIFICATE_CHECK', async function it() {
      this.sinon.stub(process, 'env').value({ ...process.env, DASHMATE_SKIP_CERTIFICATE_CHECK: '1' });
      let observed;

      await runUpdate({
        gatewayCertificateTask: (taskConfig, options) => {
          observed = options;
          return async () => {};
        },
      });

      expect(observed.skipCertificateCheck).to.be.true();
    });

    it('should never prompt under --non-interactive', async function it() {
      let observed;

      await runUpdate({
        flags: { 'non-interactive': true },
        gatewayCertificateTask: (taskConfig, options) => {
          observed = options;
          return async () => {};
        },
      });

      expect(observed.interactive).to.be.false();
    });
  });

  describe('a masternode whose Platform part is not set up', () => {
    // Obtaining a certificate now, or following the check's own remedy
    // (`ssl obtain`), would record a provider and enable TLS behind setup's
    // back, and Platform setup would then refuse to run.
    it('should say what to run first and skip the certificate check', async function it() {
      const runCheck = this.sinon.stub();
      const refusal = new Error('Cannot start Platform of mainnet: no key.\n  dashmate setup --platform --config mainnet');
      refusal.problem = 'this masternode has no Platform node key';
      refusal.remedy = 'Set it up with:\n  dashmate setup --platform --config mainnet';

      await runUpdate({
        findPendingSetup: () => refusal,
        checkGatewayCertificate: () => invalidVerdict(),
        gatewayCertificateTask: () => runCheck,
      });

      expect(stderr).to.contain('this masternode has no Platform node key')
        .and.contain('dashmate setup --platform --config mainnet')
        .and.contain('certificate check is skipped');
      expect(stderr).to.not.contain('ssl obtain');
      expect(runCheck).to.not.have.been.called();
      expect(mockDocker.pull).to.have.been.called();
    });

    // An interrupted ZeroSSL setup that installed its certificate can start:
    // only renewal waits for the setup to finish.
    it('should not say Platform cannot run when only its setup is unfinished', async function it() {
      const runCheck = this.sinon.stub();
      const pending = new Error('Platform setup did not finish');
      pending.problem = 'the gateway serves the installed certificate, but nothing renews it until the setup is finished';
      pending.remedy = 'To finish the setup:\n  dashmate ssl obtain --config testnet';
      pending.canStart = true;

      await runUpdate({
        findPendingSetup: () => pending,
        gatewayCertificateTask: () => runCheck,
      });

      expect(stderr).to.contain('Platform setup of')
        .and.contain('did not finish: the gateway serves the installed certificate')
        .and.contain('dashmate ssl obtain --config testnet');
      expect(stderr).to.not.contain('cannot run yet');
      expect(runCheck).to.not.have.been.called();
    });

    it('should check the certificate as usual once Platform is set up', async function it() {
      const runCheck = this.sinon.stub();

      await runUpdate({ gatewayCertificateTask: () => runCheck });

      expect(stderr).to.not.contain('setup --platform');
      expect(runCheck).to.have.been.calledOnce();
    });
  });

  describe('machine output', () => {
    // Under JSON output stdout carries exactly one parseable array, so nothing
    // about the certificate may be written there.
    it('should keep the certificate diagnostics off stdout', async function it() {
      const log = this.sinon.stub(console, 'log');

      await runUpdate({
        checkGatewayCertificate: () => invalidVerdict(),
        gatewayCertificateTask: () => async (ctx) => {
          ctx.certificate = invalidVerdict();
        },
      });

      expect(log).to.have.been.calledOnce();
      expect(() => JSON.parse(log.firstCall.firstArg)).to.not.throw();
      expect(stderr).to.contain('"status":"INVALID"');
    });

    // reasons and warnings are ordered arrays because several can be true at
    // once, and collapsing them to one value reintroduces a precedence nobody
    // defined.
    it('should emit reasons and warnings as arrays alongside the pull result', async () => {
      await runUpdate({
        gatewayCertificateTask: () => async (ctx) => {
          ctx.certificate = {
            ...invalidVerdict(),
            warnings: [{ code: 'PROVIDER_MISMATCH', message: 'x' }],
          };
        },
      }).catch(() => {});

      const line = stderr.split('\n').find((entry) => entry.startsWith('{'));
      const diagnostics = JSON.parse(line);

      expect(diagnostics.reasons).to.deep.equal(['EXPIRED']);
      expect(diagnostics.warnings).to.deep.equal(['PROVIDER_MISMATCH']);
      expect(diagnostics.pull).to.deep.equal({ ok: true, failed: 0, total: 1 });
      expect(diagnostics.status).to.not.equal('VALID');
    });
  });

  describe('failed image pulls', () => {
    const rateLimitMessage = 'toomanyrequests: You have reached your pull rate limit';

    // Docker answers a pull request with 200 and reports registry and disk
    // failures as a message inside the progress stream, so a stream that
    // completes does not mean the image arrived.
    it('should exit non-zero and print the reason when the registry rate limits the pull', async function it() {
      mockDockerResponse = {
        errorDetail: { message: rateLimitMessage },
        error: rateLimitMessage,
      };

      this.sinon.stub(console, 'log');

      await runUpdate();

      expect(process.exitCode).to.equal(1);
      expect(stderr).to.contain(rateLimitMessage);
    });

    // The previous parser split every chunk on CRLF and parsed each fragment,
    // so an ordinary TCP boundary threw inside the stream handler.
    it('should report the reason when Docker splits a message across chunks', async function it() {
      const line = JSON.stringify({
        errorDetail: { message: rateLimitMessage },
        error: rateLimitMessage,
      });

      mockDocker.pull = this.sinon.stub().callsFake((image, cb) => cb(
        false,
        createPullStream([line.slice(0, 20), `${line.slice(20)}\n`]),
      ));

      const [updateInfo] = await pullMutableImagesFactory(mockGetServicesList, mockDocker)(config);

      expect(updateInfo.updated).to.equal('error');
      expect(updateInfo.error).to.equal(rateLimitMessage);
    });

    // Docker separates messages with a line feed and can deliver several of
    // them in a single chunk.
    it('should report the reason when Docker separates messages with a line feed', async function it() {
      const chunk = [
        JSON.stringify({ status: 'Pulling from dashpay/drive' }),
        JSON.stringify({ errorDetail: { message: rateLimitMessage }, error: rateLimitMessage }),
        '',
      ].join('\n');

      mockDocker.pull = this.sinon.stub()
        .callsFake((image, cb) => cb(false, createPullStream([chunk])));

      const [updateInfo] = await pullMutableImagesFactory(mockGetServicesList, mockDocker)(config);

      expect(updateInfo.updated).to.equal('error');
      expect(updateInfo.error).to.equal(rateLimitMessage);
    });

    // A pull can fail after the layers arrive - a full disk is the usual
    // reason - and the last status line would otherwise report a success.
    it('should exit non-zero when the pull fails after the image was downloaded', async function it() {
      const diskFullMessage = 'write /var/lib/docker/tmp: no space left on device';

      mockDocker.pull = this.sinon.stub().callsFake((image, cb) => cb(
        false,
        createPullStream([
          { status: 'Status: Downloaded newer image for fake' },
          { errorDetail: { message: diskFullMessage }, error: diskFullMessage },
        ]),
      ));

      this.sinon.stub(console, 'log');

      await runUpdate();

      expect(process.exitCode).to.equal(1);
      expect(stderr).to.contain(diskFullMessage);
    });

    it('should keep the JSON output parseable and carry the reason', async function it() {
      mockDocker.pull = this.sinon.stub()
        .callsFake((image, cb) => cb(new Error('no space left on device'), null));

      const consoleLog = this.sinon.stub(console, 'log');

      await runUpdate();

      expect(consoleLog).to.have.been.calledOnce();

      const output = JSON.parse(consoleLog.firstCall.firstArg);

      expect(output).to.have.lengthOf(1);
      expect(output[0].updated).to.equal('error');
      expect(output[0].error).to.include('no space left on device');
    });

    it('should print the same columns for a Core notice and a service without a notice', async function it() {
      const printed = this.sinon.stub(console, 'log');
      await runUpdate({
        flags: { format: 'plain' },
        updateNode: async () => [
          { name: 'core', title: 'Core', image: 'core:24', updated: 'updated', note: 'Core signature above the packaged seed' },
          { name: 'gateway', title: 'Gateway', image: 'gateway:1', updated: 'up to date' },
        ],
      });
      expect(printed.args.flat().join(' ')).to.contain('Core signature above the packaged seed');
    });

    it('should print the reason to stderr and keep the table intact in plain output', async function it() {
      const diskFullMessage = 'write /var/lib/docker/tmp: no space left on device';

      mockServicesList = [
        { name: 'core', image: 'dashpay/dashd:23', title: 'Core' },
        { name: 'drive_abci', image: 'dashpay/drive:4', title: 'Drive ABCI' },
      ];

      mockDocker.pull = this.sinon.stub().callsFake((image, cb) => (image === 'dashpay/drive:4'
        ? cb(new Error(diskFullMessage), null)
        : cb(false, createPullStream([mockDockerResponse]))));

      const consoleLog = this.sinon.stub(console, 'log');

      await runUpdate({ flags: { format: 'plain' } });

      // Plain output renders the task list through console.log as well,
      // so the table is one of several calls
      const stdout = consoleLog.args.flat().join('\n');

      expect(stdout).to.include('Drive ABCI');
      expect(stdout).to.include('error');
      // The table has no column for it, so the reason is only reported on stderr
      expect(stdout).to.not.include(diskFullMessage);

      expect(stderr).to.contain('Failed to update 1 of 2 images');
      expect(stderr).to.contain(`Drive ABCI (dashpay/drive:4): ${diskFullMessage}`);
      expect(process.exitCode).to.equal(1);
    });

    // The registry chooses this text. Printed as it arrives, an escape sequence
    // in it can rewrite lines already on screen, hide what follows or address
    // the terminal itself, and an unbounded message pushes the rest of the
    // output out of the operator's scrollback.
    it('should not let the registry write escape sequences to the terminal', async function it() {
      const hostile = `\u001b[2J\u001b[1;1HImage is up to date\u0007${'A'.repeat(5000)}`;

      mockDockerResponse = { errorDetail: { message: hostile }, error: hostile };

      this.sinon.stub(console, 'log');

      await runUpdate();

      expect(stderr).to.not.contain('\u001b');
      expect(stderr).to.not.contain('\u0007');
      expect(stderr).to.contain('Image is up to date');
      expect(stderr.length).to.be.below(2000);
    });

    it('should show images built from local sources as built locally', async function it() {
      mockServicesList = [
        { name: 'fake', image: 'fake', title: 'FAKE' },
        {
          name: 'drive_abci', image: 'drive:local', title: 'Drive ABCI', isBuiltLocally: true,
        },
      ];

      const consoleLog = this.sinon.stub(console, 'log');

      await runUpdate();

      expect(mockDocker.pull).to.have.been.calledOnceWith('fake');

      const output = JSON.parse(consoleLog.firstCall.firstArg);

      expect(output).to.have.lengthOf(2);
      expect(output[1]).to.deep.equal({
        name: 'drive_abci',
        title: 'Drive ABCI',
        image: 'drive:local',
        updated: 'built locally',
      });

      expect(process.exitCode).to.equal(0);
    });
  });

  // A prompt that leaks past the interactivity guard neither throws nor
  // settles - the event loop drains and the process exits 0 with nothing done.
  // The entry-time exit code is the only thing that turns that into a failure.
  it('should fail closed until the run resolves', async () => {
    let duringRun;

    await runUpdate({
      gatewayCertificateTask: () => async () => {
        duringRun = process.exitCode;
      },
    });

    expect(duringRun).to.equal(1);
    expect(process.exitCode).to.equal(0);
  });

  it('should not clear the exit code when the certificate is unresolved', async () => {
    const verdict = invalidVerdict();

    await runUpdate({
      gatewayCertificateTask: () => async () => {
        throw new CertificateUnresolvedError(verdict);
      },
    }).catch(() => {});

    expect(process.exitCode).to.equal(1);
  });
});
