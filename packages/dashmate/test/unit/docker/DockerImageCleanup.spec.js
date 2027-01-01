import DockerImageCleanup from '../../../src/docker/DockerImageCleanup.js';

describe('DockerImageCleanup', () => {
  const maintainer = 'Dash Developers <dev@dash.org>';
  let docker;
  let images;
  let containers;
  let removed;
  let configured;
  let cleanup;

  /**
   * @param {string} id
   * @param {number} created - build time; a later image is a newer version
   * @param {Object} [overrides]
   * @param {string[]} [overrides.tags]
   * @param {string[]} [overrides.digests]
   * @param {Object} [overrides.labels]
   */
  function addImage(id, created, { tags = [`dashpay/drive:${id}`], digests = [], labels = {} } = {}) {
    images.push({
      Id: id, Created: created, RepoTags: tags, RepoDigests: digests, Labels: labels,
    });
  }

  function findImage(reference) {
    return images.find(({ Id, RepoTags, RepoDigests }) => (
      [Id, ...RepoTags, ...RepoDigests].includes(reference)));
  }

  async function run(duringUpdate = () => {}) {
    const snapshot = await cleanup.prepare();
    duringUpdate();
    return cleanup.cleanup(snapshot);
  }

  beforeEach(function beforeEach() {
    images = [];
    containers = [];
    removed = [];
    configured = new Set(['dashpay/drive:current']);
    docker = {
      info: this.sinon.stub().resolves({ ID: 'daemon' }),
      listContainers: this.sinon.stub().callsFake(async () => containers),
      listImages: this.sinon.stub().callsFake(async () => [...images]),
      getImage: this.sinon.stub().callsFake((reference) => ({
        inspect: async () => {
          const image = findImage(reference);
          if (!image) {
            throw Object.assign(new Error('not found'), { statusCode: 404 });
          }
          return { ...image, Config: { Labels: image.Labels } };
        },
        remove: async ({ force, noprune }) => {
          expect({ force, noprune }).to.deep.equal({ force: false, noprune: true });
          removed.push(reference);
          images = images.filter(({ Id }) => Id !== reference);
        },
      })),
    };
    cleanup = new DockerImageCleanup(docker, () => configured);
  });

  it('should keep the current and the previous version and remove older ones', async () => {
    addImage('oldest', 10);
    addImage('old', 20);
    addImage('previous', 30);
    addImage('current', 40);

    expect(await run()).to.deep.equal({ deleted: ['old', 'oldest'], skipped: [] });
    expect(removed).to.deep.equal(['old', 'oldest']);
  });

  it('should still keep the previous version when the same update runs again', async () => {
    addImage('old', 20);
    addImage('previous', 30);
    addImage('current', 40);

    await run();
    await run();

    expect(images.map(({ Id }) => Id)).to.deep.equal(['previous', 'current']);
  });

  it('should keep one previous version of every service', async () => {
    configured.add('dashpay/dashd:current');
    addImage('current', 40);
    addImage('previous', 30);
    addImage('old', 20);
    addImage('core', 9, { tags: ['dashpay/dashd:current'] });
    addImage('core-previous', 8, { tags: ['dashpay/dashd:23'] });
    addImage('core-old', 7, { tags: ['dashpay/dashd:22'] });

    expect((await run()).deleted).to.have.members(['old', 'core-old']);
  });

  it('should keep the version before the running one until the node restarts', async () => {
    addImage('oldest', 10);
    addImage('before-running', 20);
    addImage('running', 30);
    addImage('current', 40);
    containers = [{ ImageID: 'running' }];

    expect((await run()).deleted).to.deep.equal(['oldest']);
    expect((await run(() => { containers = [{ ImageID: 'current' }]; })).deleted)
      .to.deep.equal(['before-running']);
  });

  it('should keep the version that ran, not one that was pulled and never started', async () => {
    addImage('before-running', 10);
    addImage('running', 20);
    addImage('never-started', 30);
    addImage('current', 40);
    containers = [{ ImageID: 'running' }];

    // Updated without a restart, then restarted by hand
    expect((await run()).deleted).to.deep.equal(['never-started']);
    containers = [{ ImageID: 'current' }];
    expect((await run()).deleted).to.deep.equal(['before-running']);
    expect(images.map(({ Id }) => Id)).to.deep.equal(['running', 'current']);
  });

  it('should keep the version its own restart replaced, in this and later updates', async () => {
    addImage('before-running', 10);
    addImage('running', 20);
    addImage('never-started', 30);
    addImage('current', 40);
    containers = [{ ImageID: 'running' }];

    const { deleted } = await run(() => { containers = [{ ImageID: 'current' }]; });
    expect(deleted).to.deep.equal(['never-started', 'before-running']);

    expect((await run()).deleted).to.deep.equal([]);
    expect(images.map(({ Id }) => Id)).to.deep.equal(['running', 'current']);
  });

  it('should keep the previous version of another node on the same host', async () => {
    addImage('oldest', 5);
    addImage('other-previous', 10);
    addImage('other-running', 20);
    addImage('running', 30);
    addImage('current', 40);
    containers = [{ ImageID: 'other-running' }, { ImageID: 'running' }];

    const { deleted } = await run(() => {
      containers = [{ ImageID: 'other-running' }, { ImageID: 'current' }];
    });

    expect(deleted).to.deep.equal(['oldest']);
  });

  ['used by another node', 'configured but not used'].forEach((state) => {
    it(`should keep the version that ran when the one after it is ${state}`, async () => {
      addImage('ran', 10);
      addImage('other', 20);
      addImage('current', 30);
      const others = state === 'used by another node' ? [{ ImageID: 'other' }] : [];
      if (others.length === 0) { configured.add('dashpay/drive:other'); }
      containers = [{ ImageID: 'ran' }, ...others];

      await run(() => { containers = [{ ImageID: 'current' }, ...others]; });
      await run();

      expect(removed).to.deep.equal([]);
    });
  });

  it('should keep images of stopped and unrelated containers on either image store', async () => {
    addImage('classic', 10);
    addImage('containerd', 11);
    addImage('previous', 30);
    addImage('current', 40);
    containers = [
      { ImageID: 'current' },
      { ImageID: 'classic', State: 'exited' },
      { ImageID: 'index', ImageManifestDescriptor: { digest: 'containerd' } },
    ];

    expect((await run()).deleted).to.deep.equal([]);
    expect(docker.listContainers).to.have.been.calledWithMatch({ all: true });
  });

  it('should keep a newer image after the node went back to an older version', async () => {
    addImage('old', 10);
    addImage('previous', 20);
    addImage('current', 30);
    addImage('newer', 40);

    expect((await run()).deleted).to.deep.equal(['old']);
  });

  it('should count a retired repository as older versions of its replacement', async () => {
    configured = new Set(['dashpay/rs-dapi:5']);
    addImage('dapi-1', 10, { tags: ['dashpay/dapi:1'] });
    addImage('dapi-2', 20, { tags: ['dashpay/dapi:2'] });
    addImage('rs-dapi', 30, { tags: ['dashpay/rs-dapi:5'] });

    expect((await run()).deleted).to.deep.equal(['dapi-1']);
  });

  it('should keep only the newest image of a service that is neither configured nor used', async () => {
    addImage('insight-1', 10, { tags: ['dashpay/insight:1'] });
    addImage('insight-2', 20, { tags: ['dashpay/insight:2'] });

    expect((await run()).deleted).to.deep.equal(['insight-1']);
  });

  it('should recognize images by tag, digest, Docker Hub name and build label', async () => {
    addImage('tag', 1);
    addImage('digest', 2, { tags: [], digests: ['dashpay/drive@sha256:old'] });
    addImage('hub', 3, { tags: ['docker.io/dashpay/drive:old'] });
    addImage('index', 4, { tags: ['index.docker.io/dashpay/drive:older'] });
    addImage('label', 5, {
      tags: ['<none>:<none>'],
      digests: ['<none>@<none>'],
      labels: { maintainer, description: 'Drive ABCI Rust' },
    });
    addImage('previous', 30);
    addImage('current', 40);

    expect((await run()).deleted).to.deep.equal(['label', 'index', 'hub', 'digest', 'tag']);
  });

  it('should leave images that are not only dashmate\'s alone', async () => {
    ['redis:old', 'dashpay/drive-extra:old', 'example.com/dashpay/drive:old',
      'example.com:5000/dashpay/drive:old', 'drive:local'].forEach((tag, index) => (
      addImage(tag, index, { tags: [tag] })));
    addImage('aliased', 10, { tags: ['dashpay/drive:old', 'operator/backup:old'] });
    addImage('foreign-digest', 11, { digests: ['example.com/dashpay/drive@sha256:old'] });
    addImage('unknown', 12, { tags: [] });
    addImage('test-suite', 13, {
      tags: [], labels: { maintainer, description: 'Dash Platform end-to-end test runner' },
    });
    addImage('wrong-maintainer', 14, {
      tags: [], labels: { maintainer: 'someone else', description: 'Drive ABCI Rust' },
    });
    addImage('previous', 30);
    addImage('current', 40);

    expect((await run()).deleted).to.deep.equal([]);
  });

  it('should keep an image that gets configured or renamed while the cleanup runs', async () => {
    addImage('configured', 10);
    addImage('renamed', 20);
    addImage('previous', 30);
    addImage('current', 40);
    docker.listImages.callsFake(async () => {
      const listed = images.map((image) => ({ ...image }));
      findImage('current').RepoTags = [];
      findImage('configured').RepoTags = ['dashpay/drive:current'];
      findImage('renamed').RepoTags = ['operator/backup:1'];
      return listed;
    });

    expect((await run()).deleted).to.deep.equal([]);
  });

  it('should keep an image another command configures while the cleanup runs', async () => {
    addImage('chosen', 10);
    addImage('old', 20);
    addImage('previous', 30);
    addImage('current', 40);
    const { getImage } = docker;
    docker.getImage = (reference) => ({
      ...getImage(reference),
      remove: async (options) => {
        await getImage(reference).remove(options);
        configured = new Set([...configured, 'dashpay/drive:chosen']);
      },
    });

    expect((await run()).deleted).to.deep.equal(['old']);
  });

  it('should report images Docker refuses to remove and go on', async () => {
    addImage('conflict', 10);
    addImage('gone', 15);
    addImage('old', 20);
    addImage('previous', 30);
    addImage('current', 40);
    const { getImage } = docker;
    const failures = { conflict: 409, gone: 404 };
    docker.getImage = (reference) => (failures[reference] ? {
      ...getImage(reference),
      remove: async () => {
        throw Object.assign(new Error('refused'), { statusCode: failures[reference] });
      },
    } : getImage(reference));

    expect(await run()).to.deep.equal({ deleted: ['old'], skipped: ['conflict'] });
  });

  it('should remove nothing when what to keep cannot be read', async () => {
    addImage('old', 20);
    addImage('previous', 30);
    addImage('current', 40);

    const snapshot = await cleanup.prepare();
    cleanup.getConfiguredDockerImages = () => { throw new Error('bad config'); };
    await expect(cleanup.cleanup(snapshot)).to.be.rejectedWith('bad config');

    cleanup.getConfiguredDockerImages = () => configured;
    docker.getImage = () => ({
      inspect: async () => { throw Object.assign(new Error('daemon error'), { statusCode: 500 }); },
    });
    await expect(cleanup.cleanup(snapshot)).to.be.rejectedWith('daemon error');

    expect(removed).to.deep.equal([]);
  });

  it('should remove nothing on a different or unidentified Docker daemon', async () => {
    addImage('old', 20);
    addImage('previous', 30);
    addImage('current', 40);

    const snapshot = await cleanup.prepare();
    docker.info.resolves({ ID: 'other' });
    await expect(cleanup.cleanup(snapshot)).to.be.rejectedWith('Docker daemon changed');
    docker.info.resolves({});
    await expect(cleanup.prepare()).to.be.rejectedWith('Cannot identify the Docker daemon');

    expect(removed).to.deep.equal([]);
  });

  it('should keep the version that ran when the cleanup before this one was cut short', async () => {
    configured.add('dashpay/dashd:current');
    addImage('core-old', 1, { tags: ['dashpay/dashd:21'] });
    addImage('core-older', 2, { tags: ['dashpay/dashd:22'] });
    addImage('core-previous', 3, { tags: ['dashpay/dashd:23'] });
    addImage('core', 4, { tags: ['dashpay/dashd:current'] });
    addImage('before-running', 10);
    addImage('running', 20);
    addImage('never-started', 30);
    addImage('current', 40);
    containers = [{ ImageID: 'running' }];

    const snapshot = await cleanup.prepare();
    containers = [{ ImageID: 'current' }];
    const abort = new AbortController();
    const { getImage } = docker;
    docker.getImage = (reference) => ({
      ...getImage(reference),
      remove: async (options) => {
        await getImage(reference).remove(options);
        abort.abort(new Error('timed out'));
      },
    });
    docker.modem = {
      dial: ({ path }, callback) => {
        getImage(decodeURIComponent(path.split('/')[2])).inspect()
          .then((image) => callback(null, image), callback);
      },
    };
    await expect(cleanup.cleanup(snapshot, { signal: abort.signal })).to.be.rejectedWith('timed out');
    expect(removed).to.deep.equal(['never-started']);

    docker.getImage = getImage;
    await run();

    expect(images.map(({ Id }) => Id))
      .to.deep.equal(['core-previous', 'core', 'running', 'current']);
  });

  it('should stop when it is aborted', async () => {
    addImage('old', 20);
    addImage('previous', 30);
    addImage('current', 40);

    const snapshot = await cleanup.prepare();
    await expect(cleanup.cleanup(snapshot, { signal: AbortSignal.abort(new Error('cancelled')) }))
      .to.be.rejectedWith('cancelled');

    expect(removed).to.deep.equal([]);
  });
});
