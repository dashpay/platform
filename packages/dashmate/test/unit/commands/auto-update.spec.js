import fs from 'node:fs';
import dotenv from 'dotenv';
import lockfile from 'proper-lockfile';
import BaseCommand from '../../../src/oclif/command/BaseCommand.js';
import AutoUpdateCommand from '../../../src/commands/auto-update.js';
import HomeDir from '../../../src/config/HomeDir.js';
import createDIContainer from '../../../src/createDIContainer.js';
import { describeAutoUpdate } from '../../../src/commands/status/index.js';
import { getAutoUpdateStatus } from '../../../src/status/scopes/overview.js';
import { readState, writeState } from '../../../src/update/autoUpdateState.js';
import { createDeadlineError } from '../../../src/update/autoUpdateDeadline.js';
import { combineHomePlans } from '../../../src/update/autoUpdatePhases.js';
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

  it('should report an absent root home without using the path again', async function it() {
    const command = new AutoUpdateCommand();
    this.sinon.stub(process, 'platform').value('linux');
    this.sinon.stub(process, 'geteuid').returns(0);
    this.sinon.stub(process, 'env').value({ ...process.env, DASHMATE_HOME_DIR: '/tmp/missing-home' });
    this.sinon.stub(command, 'parse').resolves({ flags: { user: 'root', 'dry-run': true, format: 'plain' } });
    this.sinon.stub(command, 'detectInstall').resolves({ method: INSTALL_METHODS.DEB });
    const directory = { uid: 0, mode: 0o755, isDirectory: () => true };
    const stat = this.sinon.stub(fs, 'lstatSync').returns(directory);
    stat.withArgs('/tmp').returns({ ...directory, mode: 0o1777 });
    stat.withArgs('/tmp/missing-home').returns(undefined);
    const plan = this.sinon.stub(command, 'plan').rejects(new Error('Must not use the path once absent'));
    const log = this.sinon.stub(command, 'log');
    await command.init();
    await command.run();
    expect(plan.called).to.equal(false);
    expect(log.calledOnceWithExactly('auto-update is off')).to.equal(true);
  });

  it('should leave legacy TLS and config bytes untouched during plan and dry-run apply', async function it() {
    const homeDir = HomeDir.createTemp();
    try {
      const config = JSON.stringify({
        configFormatVersion: '0.25.6',
defaultConfigName: 'testnet',
defaultGroupName: null,
        configs: { testnet: { network: 'testnet', dashmate: { autoUpdate: { mode: 'patch' } } } },
      });
      const configPath = homeDir.joinPath('config.json');
      const keyPath = homeDir.joinPath('ssl', 'testnet', 'private.key');
      fs.mkdirSync(homeDir.joinPath('ssl', 'testnet'), { recursive: true });
      fs.writeFileSync(keyPath, 'original key');
      fs.writeFileSync(configPath, config);
      const command = new AutoUpdateCommand();
      Object.assign(command, {
        dryRun: true,
homeDir,
environment: { DASHMATE_HOME_DIR: homeDir.getPath() },
        stateFile: homeDir.joinPath('.auto-update.json'),
parsedFlags: { format: 'json' },
      });
      const log = this.sinon.stub(command, 'log');
      expect(await command.plan()).to.equal('off');
      await command.apply();
      expect(JSON.parse(log.firstCall.firstArg).outcome).to.equal('off');
      expect(fs.readFileSync(configPath, 'utf8')).to.equal(config);
      expect(fs.readFileSync(keyPath, 'utf8')).to.equal('original key');
      expect(fs.existsSync(command.stateFile)).to.equal(false);
    } finally {
      homeDir.remove();
    }
  });

  it('should persist an unapproved replacement without launching apply', async function it() {
    const homeDir = HomeDir.createTemp();
    const stateFile = homeDir.joinPath('.auto-update.json');
    const command = new AutoUpdateCommand();
    Object.assign(command, {
      deb: false, homeDir, stateFile, environment: {}, parsedFlags: { format: 'json' },
    });
    writeState(stateFile, {
      outcome: 'up-to-date',
      package: { outcome: 'up-to-date' },
      configs: { testnet: { outcome: 'up-to-date' } },
    });
    this.sinon.stub(command, 'plan').resolves('patch');
    this.sinon.stub(command, 'packagePhase').resolves({
      outcome: 'failed', packageState: 'unapproved', message: 'Replacement was not approved',
    });
    const invoke = this.sinon.stub(command, 'invocation').throws(new Error('Must not launch replacement'));
    const log = this.sinon.stub(command, 'log');
    const exit = process.exitCode;
    try {
      await command.tick();
      expect(invoke.called).to.equal(false);
      expect(JSON.parse(log.firstCall.firstArg).package.packageState).to.equal('unapproved');
      const config = { get: () => 'patch', getName: () => 'testnet' };
      const status = getAutoUpdateStatus(config, homeDir);
      expect(status).to.include({ outcome: 'up-to-date', packageOutcome: 'failed', packageState: 'unapproved' });
      expect(describeAutoUpdate(status)).to.include('package failed (unapproved)');
      expect(process.exitCode).to.equal(1);
    } finally {
      process.exitCode = exit;
      homeDir.remove();
    }
  });

  it('should refuse an unprivileged deb tick before any home access', async function it() {
    const command = new AutoUpdateCommand();
    this.sinon.stub(process, 'platform').value('linux');
    this.sinon.stub(process, 'geteuid').returns(1000);
    this.sinon.stub(command, 'parse').resolves({ flags: {} });
    this.sinon.stub(command, 'detectInstall').resolves({ method: INSTALL_METHODS.DEB });
    await expect(command.init()).to.be.rejectedWith('Activate the systemd timer');
    expect(command.homeDir).to.equal(undefined);
  });

  for (const [outcome, code] of [['off', 0], ['deferred', 0], ['failed', 1], ['unknown', 1]]) {
    for (const format of ['plain', 'json']) {
      it(`should exit ${code} for a ${format} ${outcome} result`, function it() {
        const command = new AutoUpdateCommand();
        command.parsedFlags = { format };
        const status = {
          outcome, mode: outcome === 'off' ? 'off' : 'patch', package: { outcome }, configs: {},
        };
        const log = this.sinon.stub(command, 'log');
        const previousExit = process.exitCode;
        try {
          command.report(status);
          expect(process.exitCode).to.equal(code);
          if (format === 'json') {
            expect(JSON.parse(log.firstCall.firstArg)).to.deep.equal(status);
          } else {
            expect(log.firstCall.firstArg).to.equal(outcome === 'off' ? 'auto-update is off' : `Auto-update patch · ${outcome}`);
          }
        } finally {
          process.exitCode = previousExit;
        }
      });
    }
  }

  it('should report a friendly error if another automatic update owns the lock', async function it() {
    const homeDir = HomeDir.createTemp();
    try {
      const command = new AutoUpdateCommand();
      Object.assign(command, { homeDir, parsedFlags: {} });
      this.sinon.stub(lockfile, 'lock').rejects(Object.assign(new Error('locked'), { code: 'ELOCKED' }));
      const tick = this.sinon.stub(command, 'tick').resolves();
      await expect(command.run()).to.be.rejectedWith('Another Dashmate automatic update is running');
      expect(tick.called).to.equal(false);
    } finally {
      homeDir.remove();
    }
  });

  it('should abandon work after losing the lock without releasing another tick’s lock', async function it() {
    const homeDir = HomeDir.createTemp();
    try {
      const command = new AutoUpdateCommand();
      Object.assign(command, { homeDir, parsedFlags: {} });
      const release = this.sinon.stub().resolves();
      const lock = this.sinon.stub(lockfile, 'lock').resolves(release);
      this.sinon.stub(command, 'plan').callsFake(async () => {
        lock.firstCall.args[1].onCompromised();
        return 'patch';
      });
      const update = this.sinon.stub(command, 'packagePhase').resolves();
      await expect(command.run()).to.be.rejectedWith('Lost the automatic update lock');
      expect(update.called).to.equal(false);
      expect(release.called).to.equal(false);
    } finally {
      homeDir.remove();
    }
  });

  it('should defer the entire tick when Docker stalls while checking opted-out nodes', async function it() {
    const clock = this.sinon.useFakeTimers();
    const command = new AutoUpdateCommand();
    command.dryRun = true;
    const listContainers = this.sinon.stub().returns(new Promise(() => {}));
    const config = (mode) => ({ get: (key) => (key === 'network' ? 'testnet' : mode) });
    this.sinon.stub(command, 'readConfigs').resolves({
      configs: [config('patch'), config('off')], listContainers,
    });
    const update = this.sinon.stub(command, 'packagePhase').resolves();
    const apply = this.sinon.stub(command, 'apply').resolves();
    const recorder = this.sinon.stub(command, 'invocation');
    const report = this.sinon.stub(command, 'report');
    const tick = command.tick();
    await clock.tickAsync(60000);
    expect(report.firstCall?.firstArg.outcome).to.equal('deferred');
    expect(update.called || apply.called || recorder.called).to.equal(false);
    await tick;
  });

  it('should allow a retired timer to remain enabled while checking for uncovered projects', async function it() {
    const home = HomeDir.createTemp();
    try {
      const command = new AutoUpdateCommand();
      command.homeDir = new HomeDir(home.joinPath('retired'), true);
      const listContainers = this.sinon.stub().resolves([]);
      const container = { resolve: this.sinon.stub().withArgs('docker').returns({ listContainers }) };
      this.sinon.stub(command, 'createContainer').resolves(container);
      const owner = { mode: 'patch', veto: false, unknown: false, projects: ['dashmate_live'], foreign: [] };
      const retired = await command.holdHomePlan({ hostWide: true });
      expect(combineHomePlans([owner, retired.plan]).mode).to.equal('patch');
      expect(retired.plan.homeAbsent).to.equal(true);
      expect(retired.assertHeld).not.to.throw();
      fs.mkdirSync(command.homeDir.getPath());
      expect(retired.assertHeld).to.throw('previously absent Dashmate home');
      fs.rmdirSync(command.homeDir.getPath());
      await retired.release();

      listContainers.resolves([{ Labels: { 'com.docker.compose.project': 'dashmate_retired' } }]);
      const stale = await command.holdHomePlan({ hostWide: true });
      expect(combineHomePlans([owner, stale.plan]).mode).to.equal('off');
      await stale.release();
    } finally {
      home.remove();
    }
  });

  it('should make a deferred tick visible in status without losing the restart journal', async function it() {
    const homeDir = HomeDir.createTemp();
    const command = new AutoUpdateCommand();
    const stateFile = homeDir.joinPath('.auto-update.json');
    try {
      Object.assign(command, { homeDir, stateFile });
      const state = {
        lastTickAt: '2025-01-01T00:00:00.000Z',
        mode: 'patch',
        seen: { seenKey: { firstSeenAt: 10, lastSeenAt: 20 } },
        nextConfig: 'other',
        package: { outcome: 'failed', packageState: 'unapproved' },
        configs: { node: { outcome: 'up-to-date' }, other: { outcome: 'interrupted-restart' } },
      };
      writeState(stateFile, state);
      this.sinon.stub(command, 'plan').rejects(createDeadlineError());
      this.sinon.stub(command, 'report');
      await command.tick();
      const saved = readState(stateFile);
      expect(saved.outcome).to.equal('deferred');
      expect(saved.lastTickAt).not.to.equal(state.lastTickAt);
      expect(saved.configs).to.deep.equal(state.configs);
      expect(saved.seen).to.deep.equal(state.seen);
      expect(saved.nextConfig).to.equal(state.nextConfig);
      expect(saved.package).to.deep.equal(state.package);
      expect(saved.message).to.contain('planning deadline');
      const config = (name) => ({ get: () => 'patch', getName: () => name });
      const status = getAutoUpdateStatus(config('node'), homeDir);
      expect(status).to.include({ outcome: 'deferred', packageOutcome: 'failed' });
      expect(describeAutoUpdate(status)).to.include('package failed (unapproved)');
      expect(getAutoUpdateStatus(config('other'), homeDir).outcome).to.equal('interrupted-restart');

      this.sinon.stub(command, 'readConfigs').rejects(createDeadlineError());
      await command.apply({ deadline: Date.now() + 60000, packageResult: { outcome: 'off' } });
      expect(readState(stateFile).package).to.deep.equal(state.package);
      await command.apply({ deadline: Date.now() + 60000, packageResult: { outcome: 'upgraded' } });
      const applyStatus = getAutoUpdateStatus(config('node'), homeDir);
      expect(applyStatus).to.include({ outcome: 'deferred', packageOutcome: 'upgraded' });
    } finally {
      homeDir.remove();
    }
  });

  it('should re-read a changed package policy under the config lock', async () => {
    const homeDir = HomeDir.createTemp();
    try {
      const command = new AutoUpdateCommand();
      Object.assign(command, { homeDir, environment: { DASHMATE_HOME_DIR: homeDir.getPath() } });
      const file = homeDir.joinPath('config.json');
      const writePolicy = (mode) => fs.writeFileSync(file, JSON.stringify({
        configFormatVersion: '5.2.0-dev.1',
        configs: { testnet: { network: 'testnet', dashmate: { autoUpdate: { mode } } } },
      }));
      writePolicy('major');
      expect((await command.homePlan()).mode).to.equal('major');
      const deadline = Date.now() + 60000;
      const candidate = { installableVersion: '1000.0.0' };
      const { assertHeld, release } = await command.authorizePackage(candidate, deadline);
      expect(assertHeld).not.to.throw();
      const lock = homeDir.joinPath('.config.json.lock');
      expect(fs.existsSync(lock)).to.equal(true);
      const container = await createDIContainer(command.environment);
      const writer = container.resolve('configFileRepository');
      expect(() => writer.acquire({ wait: false })).to.throw();
      await release();
      expect(fs.existsSync(lock)).to.equal(false);
      writer.acquire({ wait: false });
      try {
        writePolicy('off');
      } finally {
        writer.release();
      }
      expect(await command.authorizePackage(candidate, deadline)).to.equal(null);
      expect(fs.existsSync(lock)).to.equal(false);

      writer.acquire({ wait: false });
      try {
        fs.unlinkSync(file);
        await expect(command.holdHomePlan({})).to.be.rejected();
        expect(fs.existsSync(lock)).to.equal(true);
      } finally {
        writer.release();
      }
    } finally {
      homeDir.remove();
    }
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
