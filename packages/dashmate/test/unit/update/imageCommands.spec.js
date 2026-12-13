import assert from 'node:assert/strict';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import compose from '@dashevo/docker-compose';
import DockerCompose from '../../../src/docker/DockerCompose.js';
import Config from '../../../src/config/Config.js';
import HomeDir from '../../../src/config/HomeDir.js';
import getBaseConfigFactory from '../../../configs/defaults/getBaseConfigFactory.js';
import getConfigFileMigrationsFactory from '../../../configs/getConfigFileMigrationsFactory.js';
import generateEnvsFactory from '../../../src/config/generateEnvsFactory.js';
import getConfigProfilesFactory from '../../../src/config/getConfigProfilesFactory.js';
import { loadImageLock } from '../../../src/update/images/lock.js';
import { verificationServerImage } from '../../../src/update/images/direct.js';
import getServicesScopeFactory from '../../../src/status/scopes/services.js';

const digest = (digit) => `sha256:${digit.repeat(64)}`;
const display = (d) => `dashpay/dashd:24.0.6@${digest(d)}`;

describe('verified image command boundaries', () => {
  let directory;
  let home;
  beforeEach(() => {
    directory = fs.mkdtempSync(path.join(os.tmpdir(), 'image-commands-'));
    home = new HomeDir(directory);
  });
  afterEach(() => fs.rmSync(directory, { recursive: true, force: true }));

  it('should migrate previous defaults, preserve null and report the custom images it enables', function it() {
    const base = getBaseConfigFactory()();
    const options = base.getStoredOptions();
    options.core.insight.docker.image = 'dashpay/insight-api:latest';
    options.core.docker.image = 'example/custom-core:old';
    options.platform.dapi.rsDapi.docker.image = base.get('platform.dapi.rsDapi.docker.image');
    const write = this.sinon.stub(process.stderr, 'write');
    const migrate = getConfigFileMigrationsFactory(null, new Map([['base', base]]))()['5.2.0-dev.4'];
    migrate({ configs: { node: options } });
    assert.equal(options.core.insight.docker.image, base.get('core.insight.docker.image'));
    assert.equal(options.platform.drive.abci.docker.image, null);
    assert.equal(options.platform.dapi.rsDapi.docker.allowUnverified, true);
    assert.deepEqual([options.core.docker.image, options.core.docker.allowUnverified], ['example/custom-core:old', true]);
    assert.match(write.firstCall.firstArg, /node: core/);
  });

  it('should use the host target for helper status and for gateway renewal without looking up signatures', async () => {
    const imagePackage = loadImageLock();
    imagePackage.lock.flavor = 'helper';
    const image = 'operator/gateway:custom';
    const observedRef = `operator/gateway@${digest('a')}`;
    const config = { get: () => image, getName: () => 'node' };
    await assert.rejects(verificationServerImage(config, home, imagePackage), /requires a host-recorded digest/);
    fs.mkdirSync(home.joinPath('node'));
    const pins = { gateway: { configured: image, observedRef, imageId: digest('c'), authority: 'unverified' } };
    fs.writeFileSync(home.joinPath('node/image-pins.json'), JSON.stringify({ pins, floors: {} }));
    assert.equal(await verificationServerImage(config, home, imagePackage), observedRef);
    const dc = new DockerCompose(null, null, home);
    const list = () => [{ name: 'gateway', title: 'Gateway', image }];
    dc.inspectService = async () => ({ Id: 'running', Image: digest('c'), State: { Status: 'running' } });
    const status = { imageState: () => dc.imageState(config, imagePackage), inspectService: dc.inspectService };
    const { gateway } = await getServicesScopeFactory(status, list)(config);
    assert.equal(gateway.authority, 'unverified');
    assert.equal(gateway.restartNeeded, false);
  });

  it('should pass each group member its own image in both Compose up and a one-off Core run', async function it() {
    const generate = generateEnvsFactory({ getProjectId: () => 'group' }, home, getConfigProfilesFactory());
    const oneOff = { inspect: async () => ({ Image: digest('2') }) };
    const dc = new DockerCompose({ getContainer: () => oneOff }, { addContainer() {} }, home, generate);
    this.sinon.stub(dc, 'throwErrorIfNotInstalled').resolves();
    this.sinon.stub(dc, 'isServiceRunning').resolves(false);
    const config = getBaseConfigFactory()();
    config.set('core.tor.enabled', true);
    const map = (d) => ({ core: { configured: 'dashpay/dashd:24', displayRef: display(d), imageId: digest(d) } });
    const up = this.sinon.stub(compose, 'upAll').resolves();
    const first = new Config('first', config.getStoredOptions());
    const second = new Config('second', config.getStoredOptions());
    await dc.up(first, { pins: map('1') });
    await dc.up(second, { pins: map('2') });
    assert.deepEqual(up.getCalls().map((c) => c.firstArg.env.CORE_DOCKER_IMAGE), [display('1'), display('2')]);
    const prepare = this.sinon.stub(dc, 'prepareImages').resolves({ pins: map('2') });
    const run = this.sinon.stub(compose, 'run').resolves({ out: 'running' });
    assert.equal(await dc.runService(second, 'core', ['dashd']), oneOff);
    assert.deepEqual(prepare.firstCall.args[1].serviceNames, ['core']);
    assert.equal(run.firstCall.args[2].env.CORE_DOCKER_IMAGE, display('2'));
  });

  it('should defer a missing or foreign-platform image before stop and preserve the committed file', async function it() {
    const image = loadImageLock().lock.images.gateway_rate_limiter_redis.ref;
    const config = { get: () => 'mainnet', getName: () => 'node' };
    const service = { name: 'gateway_rate_limiter_redis', profiles: [], image };
    const platform = process.env.DOCKER_DEFAULT_PLATFORM;
    delete process.env.DOCKER_DEFAULT_PLATFORM;
    let arch = 'arm64';
    const docker = {
      info: async () => ({ OSType: 'linux', Architecture: 'arm64' }),
      modem: { dial: ({ options }, callback) => {
        assert.equal(options.platform.architecture, 'arm64');
        callback(null, { Id: digest('3'), Os: 'linux', Architecture: arch });
      } },
    };
    const pull = this.sinon.stub().throws(Error('Network offline'));
    const dc = new DockerCompose(docker, null, home, null, () => [service], pull);
    this.sinon.stub(dc, 'throwErrorIfNotInstalled').resolves();
    try {
      await dc.prepareImages(config, { discover: 'apply' });
      await dc.prepareImages(config, { discover: 'apply', localOnly: true });
      const file = home.joinPath('node/image-pins.json');
      const held = fs.readFileSync(file);
      assert.equal(pull.callCount, 0);
      arch = 'amd64';
      await assert.rejects(dc.prepareImages(config, { discover: 'apply', localOnly: true }), /Missing prepared image/);
      assert.equal(pull.callCount, 0);
      await assert.rejects(dc.prepareImages(config, { discover: 'apply' }), /Network offline/);
      assert.deepEqual(fs.readFileSync(file), held);
    } finally {
      if (platform !== undefined) { process.env.DOCKER_DEFAULT_PLATFORM = platform; }
    }
  });
});
