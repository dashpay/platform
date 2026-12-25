import getBaseConfigFactory from '../../../../configs/defaults/getBaseConfigFactory.js';
import ConfigCommand from '../../../../src/commands/config/index.js';
import { OUTPUT_FORMATS } from '../../../../src/constants.js';

describe('Config command', () => {
  let config;
  let consoleLog;

  beforeEach(function beforeEach() {
    config = getBaseConfigFactory()();
    consoleLog = this.sinon.stub(console, 'log');
  });

  it('should print nothing but JSON with --format=json', async () => {
    await new ConfigCommand().runWithDependencies({}, { format: OUTPUT_FORMATS.JSON, raw: false }, config);

    expect(consoleLog).to.have.been.calledOnce();
    expect(JSON.parse(consoleLog.firstCall.args[0]))
      .to.deep.equal(JSON.parse(JSON.stringify(config.getOptions())));
  });

  it('should head plain output with the config name', async () => {
    await new ConfigCommand().runWithDependencies({}, { format: OUTPUT_FORMATS.PLAIN, raw: false }, config);

    expect(consoleLog.firstCall.args[0]).to.match(/^base config:\n\n\{/);
  });
});
