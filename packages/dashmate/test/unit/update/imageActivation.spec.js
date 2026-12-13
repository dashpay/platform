import assert from 'node:assert/strict';
import { probeUpdatedNode } from '../../../src/update/restartUpdatedNode.js';

describe('activation of a prepared multi-platform image', () => {
  const index = 'sha256:89d7f16dc4f8b17ddf6b25b695d28adc15d51a8c95f30c670f1e0ffefd412e65';
  const manifest = 'sha256:fed7a44b76f1dbfe2802e9f52955ce7a469f0e8c285669c0c85a888b0f7c4dd5';
  const helper = 'dashpay/dashmate-helper:5.2.0';
  async function probe(actual, core = { imageId: manifest }) {
    const pins = { core, dashmate_helper: { imageId: 'helper-id', displayRef: helper } };
    const docker = { getContainer: (id) => ({ inspect: async () => (id === 'core' ? actual : { Image: 'helper-id' }) }) };
    const compose = {
      imageState: () => ({ pins }),
      getServiceReplicas: async () => ({ core: 1, dashmate_helper: 1 }),
      getContainersList: async () => Object.keys(pins).map((id) => ({
        Service: id, ID: id, State: 'running', Image: id === 'core' ? index : helper,
      })),
    };
    return probeUpdatedNode({ get: () => 'mainnet' }, docker, compose, [], helper);
  }
  it('should recognize the running platform manifest when Docker reports the index as the container image', async () => {
    assert.equal((await probe({ Image: index, ImageManifestDescriptor: { digest: manifest } }))?.state, 'up-to-date');
  });
  it('should require restart when Core runs another platform of the index and the helper is current', async () => {
    assert.equal(await probe({ Image: index, ImageManifestDescriptor: { digest: index } }), null);
  });
  it('should refuse a legacy recorded index ID even when the running container reports the same index', async () => {
    const actual = { Image: index, ImageManifestDescriptor: { digest: manifest } };
    assert.equal(await probe(actual, { digest: index, imageId: index }), null);
  });
  it('should recognize the image ID on the classic image store', async () => {
    assert.equal((await probe({ Image: manifest }))?.state, 'up-to-date');
  });
});
