import { PassThrough } from 'node:stream';
import sinon from 'sinon';
import updateNodeFactory from '../../../src/update/updateNodeFactory.js';

describe('updateNodeFactory', () => {
  it('should destroy a stalled image pull stream and report the timeout', async () => {
    const stream = new PassThrough();
    const docker = {
      pull: sinon.stub().callsArgWith(2, null, stream),
      modem: { followProgress: sinon.stub() },
    };
    const updateNode = updateNodeFactory(() => [{ name: 'core', image: 'dashpay/dashd:24' }], docker);
    const [result] = await updateNode({}, { timeoutMs: 10 });
    expect(stream.destroyed).to.equal(true);
    expect(docker.pull.firstCall.args[1].abortSignal.aborted).to.equal(true);
    expect(result).to.include({ updated: 'error', error: 'Docker image pull timed out' });
  }).timeout(200);
});
