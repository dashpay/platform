import fs from 'node:fs';
import dotenv from 'dotenv';
import BaseCommand from '../../../src/oclif/command/BaseCommand.js';
import AutoUpdateCommand from '../../../src/commands/auto-update.js';
import HomeDir from '../../../src/config/HomeDir.js';
import createDIContainer from '../../../src/createDIContainer.js';
import { INSTALL_METHODS } from '../../../src/update/detectInstallMethod.js';

describe('auto-update command', () => {
  it('should reject --user from an unprivileged account before reading a home or dotenv', async function it() {
    const command = new AutoUpdateCommand();
    this.sinon.stub(process, 'platform').value('linux');
    this.sinon.stub(process, 'geteuid').returns(1000);
    this.sinon.stub(command, 'parse').resolves({ flags: { user: 'ubuntu' } });
    const init = this.sinon.stub(BaseCommand.prototype, 'init');
    const dotenvConfig = this.sinon.stub(dotenv, 'config');
    await expect(command.init()).to.be.rejectedWith('requires root');
    expect(init.called || dotenvConfig.called).to.equal(false);
  });

  it('should reject a user-owned home before config is loaded as root', async function it() {
    const command = new AutoUpdateCommand();
    this.sinon.stub(process, 'platform').value('linux');
    this.sinon.stub(process, 'geteuid').returns(0);
    this.sinon.stub(process, 'env').value({ ...process.env, DASHMATE_HOME_DIR: '/root/node' });
    this.sinon.stub(command, 'parse').resolves({ flags: { user: 'root', 'dry-run': true } });
    this.sinon.stub(command, 'detectInstall').resolves({ method: INSTALL_METHODS.DEB });
    const stat = this.sinon.stub(fs, 'lstatSync').returns({
      uid: 0, mode: 0o755, isDirectory: () => true,
    });
    stat.withArgs('/root/node').returns({ uid: 1000, mode: 0o755, isDirectory: () => true });
    const init = this.sinon.stub(BaseCommand.prototype, 'init');
    await expect(command.init()).to.be.rejectedWith('belongs to uid 1000');
    expect(init.called).to.equal(false);
  });

  it('should migrate pre-5.2 configs to off in the first prerelease format', async () => {
    const homeDir = HomeDir.createTemp();
    try {
      const container = await createDIContainer({ DASHMATE_HOME_DIR: homeDir.getPath() });
      const defaults = container.resolve('createConfigFile')().toObject();
      defaults.configFormatVersion = '5.1.0';
      for (const config of Object.values(defaults.configs)) {
        delete config.dashmate.autoUpdate;
      }
      const file = homeDir.joinPath('config.json');
      fs.writeFileSync(file, JSON.stringify(defaults));
      const { configFile } = container.resolve('configFileRepository').readAndMigrate();
      expect(configFile.getConfigFormatVersion()).to.equal('5.2.0-dev.1');
      expect(configFile.getAllConfigs().map((config) => config.get('dashmate.autoUpdate.mode')))
        .to.deep.equal(Object.keys(defaults.configs).map(() => 'off'));
    } finally {
      homeDir.remove();
    }
  });
});
