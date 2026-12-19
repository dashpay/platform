import { PassThrough } from 'node:stream';
import sinon from 'sinon';
import { createDeadlineError } from '../../../src/update/autoUpdateDeadline.js';
import pullMutableImagesFactory from '../../../src/update/images/pullMutableImagesFactory.js';

describe('pullMutableImagesFactory', () => {
  it('should destroy a stalled image pull stream and report the timeout', async () => {
    const stream = new PassThrough();
    const docker = {
      pull: sinon.stub().callsArgWith(2, null, stream),
      modem: { followProgress: sinon.stub() },
    };
    const updateNode = pullMutableImagesFactory(() => [{ name: 'core', image: 'dashpay/dashd:24' }], docker);
    const [result] = await updateNode({}, { timeoutMs: 10 });
    expect(stream.destroyed).to.equal(true);
    expect(docker.pull.firstCall.args[1].abortSignal.aborted).to.equal(true);
    expect(result).to.include({ updated: 'error', error: 'Docker image pull timed out' });
  }).timeout(200);

  it('should preserve budget expiry instead of returning a failed image row', async () => {
    const stream = new PassThrough();
    const controller = new AbortController();
    const docker = {
      pull: sinon.stub().callsArgWith(2, null, stream),
      modem: { followProgress: sinon.stub() },
    };
    const updateNode = pullMutableImagesFactory(() => [{ name: 'core', image: 'dashpay/dashd:24' }], docker);
    const result = updateNode({}, { signal: controller.signal });
    const error = createDeadlineError();
    controller.abort(error);
    await expect(result).to.be.rejectedWith(error);
    expect(stream.destroyed).to.equal(true);
  });
});
