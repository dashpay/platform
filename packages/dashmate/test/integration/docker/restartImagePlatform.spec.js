import http from 'node:http';
import { once } from 'node:events';
import Docker from 'dockerode';
import compose from '@dashevo/docker-compose';
import DockerCompose from '../../../src/docker/DockerCompose.js';
import dockerPullFactory from '../../../src/docker/dockerPullFactory.js';

describe('restart preflight against the Docker Engine HTTP API', () => {
  ['arm64', 'amd64'].forEach((architecture) => {
    it(`should verify the pulled ARM64 v9 manifest against its ${architecture} config`, async function it() {
      const image = 'example.test/team/drive:5';
      const platform = { os: 'linux', architecture: 'arm64', variant: 'v9' };
      this.sinon.stub(process, 'env').value({ ...process.env, DOCKER_DEFAULT_PLATFORM: 'linux/arm64/v9' });
      this.sinon.stub(compose, 'version').resolves({ out: '2.14.2' });
      const inspections = [];
      const pulls = [];
      const server = http.createServer((req, res) => {
        const url = new URL(req.url, 'http://localhost');
        res.setHeader('Content-Type', 'application/json');
        if (req.method === 'POST' && url.pathname === '/images/create') {
          pulls.push(url.searchParams.get('platform'));
          res.end('{"status":"downloaded"}\n');
        } else if (req.method === 'GET' && decodeURIComponent(url.pathname) === `/images/${image}/json`) {
          inspections.push(JSON.parse(url.searchParams.get('platform')));
          if (pulls.length === 0) {
            res.writeHead(404).end('{"message":"image not found"}');
          } else {
            res.end(JSON.stringify({
              Os: 'linux',
              Architecture: architecture,
              Descriptor: { mediaType: 'application/vnd.oci.image.manifest.v1+json', platform },
            }));
          }
        } else {
          res.writeHead(400).end('{"message":"unexpected request"}');
        }
      });
      server.listen(0, '127.0.0.1');
      await once(server, 'listening');
      try {
        const docker = new Docker({ host: '127.0.0.1', port: server.address().port, protocol: 'http' });
        const getServiceList = () => [{ image, profiles: [] }];
        const preflight = new DockerCompose(docker, null, null, null, getServiceList, dockerPullFactory(docker));
        this.sinon.stub(preflight, 'throwErrorIfDockerIsNotInstalled').resolves();

        if (architecture === 'arm64') {
          expect(await preflight.pullMissingImages({})).to.deep.equal([image]);
        } else {
          await expect(preflight.pullMissingImages({})).to.be.rejectedWith('no verifiable platform metadata');
        }
        expect(inspections).to.deep.equal([platform, platform]);
        expect(pulls).to.deep.equal(['linux/arm64/v9']);
      } finally {
        await new Promise((resolve) => { server.close(resolve); });
      }
    });
  });
});
