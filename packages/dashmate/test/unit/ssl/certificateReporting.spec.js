import { reportUnresolved } from '../../../src/ssl/certificateReporting.js';

describe('certificate reporting', () => {
  it('should preserve the certificate verdict when the gateway Docker probe expires', async function it() {
    const controller = new AbortController();
    const isNodeRunning = this.sinon.stub().returns(new Promise(() => {}));
    const read = this.sinon.stub().returns({ state: 'absent' });
    const write = this.sinon.stub(process.stderr, 'write');
    const report = reportUnresolved({
      config: { getName: () => 'testnet', get: () => false },
      verdict: { reasons: [], warnings: [], installed: null },
      dockerCompose: { isNodeRunning },
      renewalRecordRepository: { read },
      signal: controller.signal,
    });
    controller.abort();
    await new Promise((resolve) => { setImmediate(resolve); });
    expect(read.calledOnce && write.calledOnce).to.equal(true);
    expect(isNodeRunning.firstCall.args[1].signal).to.equal(controller.signal);
    await report;
  });
});
