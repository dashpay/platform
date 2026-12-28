import ReportCommand from '../../../../src/commands/doctor/report.js';
import MuteOneLineError from '../../../../src/oclif/errors/MuteOneLineError.js';
import declinePrompt from '../../../fixtures/declinePrompt.js';

describe('Doctor report command', () => {
  it('should say on the terminal that the archive was declined', async function it() {
    const config = { getName: () => 'local_1' };
    const collectSamplesTask = this.sinon.stub();
    const archiveSamples = this.sinon.stub();

    const { error, output } = await declinePrompt(this.sinon, () => (
      new ReportCommand().runWithDependencies(
        {},
        { verbose: false },
        config,
        collectSamplesTask,
        archiveSamples,
      )
    ));

    expect(output).to.include('Archive creation was declined');
    expect(error).to.be.instanceOf(MuteOneLineError);
    expect(collectSamplesTask).to.not.have.been.called();
    expect(archiveSamples).to.not.have.been.called();
  });
});
