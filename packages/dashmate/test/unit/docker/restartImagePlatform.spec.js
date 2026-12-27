import { Readable } from 'node:stream';
import Docker from 'dockerode';
import compose from '@dashevo/docker-compose';
import HomeDir from '../../../src/config/HomeDir.js';
import DockerCompose from '../../../src/docker/DockerCompose.js';
import dockerPullFactory from '../../../src/docker/dockerPullFactory.js';
import GroupRestartCommand from '../../../src/commands/group/restart.js';
import getConfigMock from '../../../src/test/mock/getConfigMock.js';

describe('restart image platform', () => {
  const image = 'registry.example:5000/team/image:5';
  const manifestType = 'application/vnd.oci.image.manifest.v1+json';
  const indexType = 'application/vnd.oci.image.index.v1+json';
  const amd64 = { Os: 'linux', Architecture: 'amd64' };
  const arm64 = { Os: 'linux', Architecture: 'arm64' };
  const selector = { os: 'linux', architecture: 'amd64' };
  let dockerCompose;
  let homeDir;
  afterEach(() => homeDir?.remove());
  let composeVersion;
  let inspectResults;
  let inspections;
  let pulls;
  let services;
  let first;
  let last;
  let stop;
  let start;

  beforeEach(function beforeEach() {
    this.sinon.stub(process, 'env').value({ ...process.env, DOCKER_DEFAULT_PLATFORM: 'linux/amd64' });
    inspectResults = [];
    inspections = [];
    pulls = [];
    first = getConfigMock(this.sinon);
    last = getConfigMock(this.sinon);
    first.get.withArgs('group').returns('local');
    first.getName.returns('first');
    last.getName.returns('last');
    stop = this.sinon.stub().resolves();
    start = this.sinon.stub().resolves();
    services = new Map([[first, [{ image, profiles: [] }]], [last, []]]);
    const docker = new Docker({ socketPath: '/unused' });
    // Capture the serialized request after docker-modem applies query options.
    this.sinon.stub(docker.modem, 'buildRequest').callsFake((request, options, body, callback) => {
      const url = new URL(request.path, 'http://docker');
      if (request.method === 'POST') {
        expect(url.pathname).to.equal('/images/create');
        pulls.push(url.searchParams.get('platform'));
        callback(null, Readable.from(['{"status":"downloaded"}\n']));
        return;
      }

      expect(decodeURIComponent(url.pathname)).to.equal(`/images/${image}/json`);
      inspections.push(JSON.parse(url.searchParams.get('platform')));
      const result = inspectResults.shift();
      if (result instanceof Error) {
        callback(result);
      } else if (result) {
        callback(null, result);
      } else {
        callback(Object.assign(new Error('missing image'), { statusCode: 404 }));
      }
    });
    homeDir = HomeDir.createTemp();
    first.get.withArgs('network').returns('local');
    last.get.withArgs('network').returns('local');
    dockerCompose = new DockerCompose(
      docker,
      null,
      homeDir,
      null,
      (config) => services.get(config),
      dockerPullFactory(docker),
    );
    this.sinon.stub(dockerCompose, 'throwErrorIfDockerIsNotInstalled').resolves();
    composeVersion = this.sinon.stub(compose, 'version').resolves({ out: '2.14.2' });
  });

  function restart() {
    return new GroupRestartCommand().runWithDependencies(
      {},
      {},
      dockerCompose,
      stop,
      start,
      () => {},
      [first, last],
      () => {},
    );
  }

  ['2.0.0', '2.14.1', '2.14.2-rc.1', 'unknown', 'build 2026 (unknown)', undefined].forEach((version) => {
    it(`should keep the group running with an override when Compose reports ${version}`, async () => {
      composeVersion.resolves({ out: version });
      inspectResults.push(arm64, amd64);
      const error = await restart().then(() => null, (e) => e);

      expect(error, 'restart must fail before preparing a replacement image').to.not.equal(null);
      expect(error.getError().message).to.include('unset DOCKER_DEFAULT_PLATFORM').and.include('2.14.2');
      expect(inspections).to.deep.equal([]);
      expect(pulls).to.deep.equal([]);
      expect(stop).to.not.have.been.called();
      expect(start).to.not.have.been.called();
    });
  });

  ['2.14.2', 'v2.32.4-desktop.1\n'].forEach((version) => {
    it(`should reuse the verified Compose version across preflights (${version.trim()})`, async () => {
      composeVersion.resolves({ out: version });
      inspectResults.push(amd64, amd64);
      await dockerCompose.pullMissingImages(first);
      await dockerCompose.pullMissingImages(first);
      expect(inspections).to.deep.equal([selector, selector]);
      expect(composeVersion).to.have.been.calledOnce();
    });
  });

  ['', undefined].forEach((override) => {
    it(`should allow Compose 2.0.0 without a platform override (${String(override)})`, async () => {
      if (override === undefined) {
        delete process.env.DOCKER_DEFAULT_PLATFORM;
      } else {
        process.env.DOCKER_DEFAULT_PLATFORM = override;
      }
      composeVersion.resolves({ out: '2.0.0' });
      inspectResults.push(arm64);
      expect(await dockerCompose.pullMissingImages(first)).to.deep.equal([]);
      expect(inspections).to.deep.equal([null]);
    });
  });

  [
    ['OCI image manifest', manifestType,
      { os: 'linux', architecture: 'arm64', variant: 'v9' }, arm64],
    ['Docker image manifest', 'application/vnd.docker.distribution.manifest.v2+json', { os: 'linux', architecture: 'arm64', variant: 'v9' }, arm64],
    ['dot-zero manifest variant', manifestType, { os: 'linux', architecture: 'arm64', variant: 'v9.0' }, arm64],
    ['numeric config variant', indexType, undefined, { ...arm64, Variant: '9.0' }],
    ['config variant', manifestType, { os: 'linux', architecture: 'arm64' }, { ...arm64, Variant: 'v9' }],
    ['index without a platform', indexType, undefined, { ...arm64, Variant: 'v9' }],
    ['incomplete descriptor', manifestType, { architecture: 'arm64' }, { ...arm64, Variant: 'v9' }],
  ].forEach(([source, mediaType, platform, config]) => {
    it(`should reuse an ARM64 v9 image confirmed by the ${source}`, async () => {
      process.env.DOCKER_DEFAULT_PLATFORM = 'linux/arm64/v9';
      inspectResults.push({ ...config, Descriptor: { mediaType, platform } });
      expect(await dockerCompose.pullMissingImages(first)).to.deep.equal([]);
      expect(pulls).to.deep.equal([]);
    });
  });

  [
    { ...arm64, Variant: 'v8' },
    { ...arm64, Os: 'windows' },
    amd64,
  ].forEach((config) => {
    it(`should keep the group running when the manifest conflicts with ${JSON.stringify(config)}`, async () => {
      process.env.DOCKER_DEFAULT_PLATFORM = 'linux/arm64/v9';
      const platform = { os: 'linux', architecture: 'arm64', variant: 'v9' };
      const cached = { ...config, Descriptor: { mediaType: manifestType, platform } };
      inspectResults.push(cached, cached);
      const error = await restart().then(() => null, (e) => e);
      expect(error).not.to.equal(null);
      expect(error.getError().message).to.include('no verifiable platform metadata');
      expect(pulls).to.deep.equal(['linux/arm64/v9']);
      expect(stop).not.to.have.been.called();
      expect(start).not.to.have.been.called();
    });
  });

  [
    [{ os: 'linux', architecture: 'arm64', variant: 'v9.1' }, arm64],
    [{ architecture: 'amd64' }, arm64],
    [{ os: 'linux', architecture: 'arm64' }, { Architecture: 'amd64' }],
    [{ os: 'windows' }, arm64],
  ].forEach(([platform, config]) => {
    it(`should keep the group running with unverified manifest ${JSON.stringify(platform)} and config ${JSON.stringify(config)}`, async () => {
      process.env.DOCKER_DEFAULT_PLATFORM = 'linux/arm64';
      const cached = { ...config, Descriptor: { mediaType: manifestType, platform } };
      inspectResults.push(cached, cached);
      const error = await restart().then(() => null, (e) => e);
      expect(error).not.to.equal(null);
      expect(error.getError().message).to.include('no verifiable platform metadata');
      expect(stop).not.to.have.been.called();
      expect(start).not.to.have.been.called();
    });
  });

  it('should keep the group running when ARM architecture aliases encode conflicting variants', async () => {
    process.env.DOCKER_DEFAULT_PLATFORM = 'linux/arm/v7';
    const cached = {
      Os: 'linux',
      Architecture: 'armel',
      Descriptor: { mediaType: manifestType, platform: { os: 'linux', architecture: 'armhf' } },
    };
    inspectResults.push(cached, cached);
    const error = await restart().then(() => null, (e) => e);
    expect(error).not.to.equal(null);
    expect(error.getError().message).to.include('no verifiable platform metadata');
    expect(stop).not.to.have.been.called();
  });

  [indexType, 'application/vnd.docker.distribution.manifest.list.v2+json', undefined].forEach((mediaType) => {
    it(`should keep the group running when a non-manifest descriptor (${mediaType}) masks a wrong image`, async () => {
      const cached = { ...arm64, Descriptor: { mediaType, platform: selector } };
      inspectResults.push(cached, cached);
      const error = await restart().then(() => null, (e) => e);
      expect(error, 'restart must verify the image config').to.not.equal(null);
      expect(error.getError().message).to.include('linux/arm64').and.include('linux/amd64');
      expect(pulls).to.deep.equal(['linux/amd64']);
      expect(stop).to.not.have.been.called();
      expect(start).to.not.have.been.called();
    });
  });

  [undefined, arm64].forEach((cached) => {
    it(`should pull and verify amd64 when the tag is ${cached ? 'cached for arm64' : 'absent'}`, async () => {
      inspectResults.push(cached, amd64);
      expect(await dockerCompose.pullMissingImages(first)).to.deep.equal([image]);
      expect(pulls).to.deep.equal(['linux/amd64']);
      expect(inspections).to.deep.equal([selector, selector]);
    });
  });

  [
    ['linux/arm64', { ...arm64, Variant: 'v8.0' }, { os: 'linux', architecture: 'arm64' }],
    ['linux/x86_64/v1', amd64, selector],
    ['linux/aarch64/v8', arm64, { os: 'linux', architecture: 'arm64' }],
    ['linux/arm/v7', { Os: 'linux', Architecture: 'arm', Variant: '7' },
      { os: 'linux', architecture: 'arm', variant: 'v7' }],
  ].forEach(([target, cached, query]) => {
    it(`should reuse the selected variant of a cached image for ${target}`, async () => {
      process.env.DOCKER_DEFAULT_PLATFORM = target;
      inspectResults.push(cached);
      expect(await dockerCompose.pullMissingImages(first)).to.deep.equal([]);
      expect(inspections).to.deep.equal([query]);
      expect(pulls).to.deep.equal([]);
    });
  });

  it('should keep the group running when an old daemon keeps returning the host image after pulling', async () => {
    inspectResults.push(arm64, arm64);
    const error = await restart().then(() => null, (e) => e);
    expect(error, 'restart must fail before shutdown').to.not.equal(null);
    expect(error.getError().message).to.include(image).and.include('linux/amd64').and.include('linux/arm64');
    expect(pulls).to.deep.equal(['linux/amd64']);
    expect(inspections).to.deep.equal([selector, selector]);
    expect(stop).to.not.have.been.called();
    expect(start).to.not.have.been.called();
  });

  it('should never pull a tag that another member builds for a different variant', async () => {
    process.env.DOCKER_DEFAULT_PLATFORM = 'linux/arm/v7';
    services.set(last, [{
      image, isBuiltLocally: true, localBuildImage: image, profiles: [],
    }]);
    inspectResults.push({ Os: 'linux', Architecture: 'arm', Variant: 'v6' });
    const error = await restart().then(() => null, (e) => e);
    expect(error, 'restart must fail before shutdown').to.not.equal(null);
    expect(error.getError().message).to.include(image).and.include('linux/arm/v6').and.include('linux/arm/v7');
    expect(pulls).to.deep.equal([]);
    expect(stop).to.not.have.been.called();
    expect(start).to.not.have.been.called();
  });

  it('should refuse an unverified config variant when the matching descriptor omits it', async () => {
    process.env.DOCKER_DEFAULT_PLATFORM = 'linux/arm64';
    const cached = {
      ...arm64,
      Variant: 'invalid!',
      Descriptor: { mediaType: manifestType, platform: { os: 'linux', architecture: 'arm64' } },
    };
    inspectResults.push(cached, cached);
    await expect(dockerCompose.pullMissingImages(first)).to.be.rejectedWith('no verifiable platform metadata');
  });

  it('should refuse an image without metadata confirming a requested non-default variant', async () => {
    process.env.DOCKER_DEFAULT_PLATFORM = 'linux/arm64/v9';
    inspectResults.push(arm64, arm64);
    await expect(dockerCompose.pullMissingImages(first)).to.be.rejectedWith('linux/arm64/v9');
  });

  it('should report a platform inspection error with its image context', async () => {
    inspectResults.push(Object.assign(new Error('daemon\nnot ready'), { statusCode: 500 }));
    await expect(dockerCompose.pullMissingImages(first)).to.be.rejectedWith(`Failed to check image ${image}: daemon not ready`);
    expect(pulls).to.deep.equal([]);
  });

  [
    ['linux/arm64/v8.0', arm64],
    ['linux/arm64/9', { ...arm64, Variant: 'v9' }],
    ['linux/x86.64', { Os: 'linux', Architecture: 'x86.64' }],
  ].forEach(([target, cached]) => {
    it(`should keep the group running when Compose versions disagree on ${target}`, async () => {
      process.env.DOCKER_DEFAULT_PLATFORM = target;
      inspectResults.push(cached);
      const error = await restart().then(() => null, (e) => e);
      expect(error, 'restart must reject the original Compose target').to.not.equal(null);
      expect(error.getError().message).to.include('DOCKER_DEFAULT_PLATFORM');
      expect(inspections).to.deep.equal([]);
      expect(pulls).to.deep.equal([]);
      expect(stop).to.not.have.been.called();
      expect(start).to.not.have.been.called();
    });
  });

  ['amd64', 'windows(10.0)/amd64', 'linux/amd64/'].forEach((target) => {
    it(`should refuse ambiguous or invalid platform ${target} before image preparation`, async () => {
      process.env.DOCKER_DEFAULT_PLATFORM = target;
      await expect(dockerCompose.pullMissingImages(first)).to.be.rejectedWith('os/arch[/variant]');
      expect(inspections).to.deep.equal([]);
      expect(pulls).to.deep.equal([]);
    });
  });
});
