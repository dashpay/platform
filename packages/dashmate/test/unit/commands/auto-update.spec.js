import fs from 'node:fs';
import childProcess from 'node:child_process';
import { EventEmitter } from 'node:events';
import { PassThrough } from 'node:stream';
import dotenv from 'dotenv';
import lockfile from 'proper-lockfile';
import { DASHMATE_VERSION } from '../../../src/constants.js';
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
  it('should preflight a dry run before consulting any package source', async function it() {
    const command = new AutoUpdateCommand();
    command.dryRun = true;
    const resolve = this.sinon.stub().rejects(new Error('unexpected resolver call'));
    command.signers = [{ id: 'first' }, { id: 'second' }];
    command.planRows = [{ mode: 'on-lock-in', lockInApplies: true, project: 'dashmate_testnet', lockIn: null }];
    expect((await command.packagePhase(undefined, resolve)).outcome).to.equal('lock-in-unknown');
    command.planRows = [{ mode: 'all' }];
    command.signers.pop();
    expect((await command.packagePhase(undefined, resolve)).outcome).to.equal('awaiting-signers');
    expect(resolve.called).to.equal(false);
    command.signers.push({ id: 'second' });
    await expect(command.packagePhase(undefined, resolve)).to.be.rejectedWith('unexpected resolver call');
  });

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
        configs: { testnet: { network: 'testnet', dashmate: { autoUpdate: { mode: 'patches' } } } },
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
    this.sinon.stub(command, 'plan').resolves('patches');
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
      const config = { get: () => 'patches', getName: () => 'testnet' };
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
          outcome, mode: outcome === 'off' ? 'off' : 'patches', package: { outcome }, configs: {},
        };
        const log = this.sinon.stub(command, 'log');
        const previousExit = process.exitCode;
        try {
          command.report(status);
          expect(process.exitCode).to.equal(code);
          if (format === 'json') {
            expect(JSON.parse(log.firstCall.firstArg)).to.deep.equal(status);
          } else {
            expect(log.firstCall.firstArg).to.equal(outcome === 'off' ? 'auto-update is off' : `Auto-update patches · ${outcome}`);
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
        return 'patches';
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
      configs: [config('patches'), config('off')], listContainers,
    });
    const update = this.sinon.stub(command, 'packagePhase').resolves();
    const apply = this.sinon.stub(command, 'apply').resolves();
    const recorder = this.sinon.stub(command, 'invocation');
    const report = this.sinon.stub(command, 'report');
    const tick = command.tick();
    await clock.tickAsync(150000);
    expect(report.firstCall?.firstArg.outcome).to.equal('deferred');
    expect(update.called || apply.called || recorder.called).to.equal(false);
    await tick;
  });

  it('should allow an idle peer timer whose Dashmate home symlink points at an archived directory', async function it() {
    const home = HomeDir.createTemp();
    try {
      const command = new AutoUpdateCommand();
      command.homeDir = new HomeDir(home.joinPath('.dashmate'), true);
      fs.symlinkSync(home.joinPath('archived'), command.homeDir.getPath());
      const listContainers = this.sinon.stub().resolves([]);
      const resolve = this.sinon.stub();
      resolve.withArgs('docker').returns({ listContainers });
      resolve.withArgs('configFileRepository').returns({ acquire: () => { throw new Error('Home is archived'); } });
      this.sinon.stub(command, 'createContainer').resolves({ resolve, register() {} });
      const owner = { mode: 'all', veto: false, unknown: false, projects: ['dashmate_live'], foreign: [] };
      const peer = await command.holdHomePlan({ hostWide: true });
      expect(peer.plan.homeAbsent).to.equal(true);
      expect(peer.assertHeld).not.to.throw();
      expect(combineHomePlans([owner, peer.plan]).mode).to.equal('all');
      await peer.release();
    } finally {
      home.remove();
    }
  });

  it('should require the effective systemd peer home to authorize a major package upgrade', async function it() {
    const parent = HomeDir.createTemp();
    try {
      const custom = parent.joinPath('custom home');
      fs.mkdirSync(custom);
      fs.writeFileSync(`${custom}/config.json`, '{"dashmate":{"autoUpdate":{"mode":"patches"}}}');
      const command = new AutoUpdateCommand();
      Object.assign(command, {
        deb: true, environment: { DASHMATE_AUTO_UPDATE_ALLOW_SHARED_PACKAGE: '1' },
      });
      const basePlan = {
        mode: 'all',
        veto: false,
        unknown: false,
        projects: ['dashmate_owner'],
        foreign: [],
        rows: [{ mode: 'all',
          project: 'dashmate_owner',
          config: 'owner',
          network: 'testnet',
          chainId: null,
          driveImage: null,
          lockIn: null,
          lockInApplies: false }],
      };
      this.sinon.stub(command, 'holdHomePlan').resolves({ plan: basePlan, release() {}, assertHeld() {} });

      const readdir = this.sinon.stub(fs, 'readdirSync').callThrough();
      readdir.withArgs('/etc/systemd/system/timers.target.wants').returns([
        { name: 'dashmate-auto-update@root.timer', isSymbolicLink: () => true },
        { name: 'dashmate-auto-update@peer.timer', isSymbolicLink: () => true },
      ]);
      readdir.withArgs('/run/systemd/system/timers.target.wants').returns([]);
      const exec = this.sinon.stub();
      const systemctl = exec.withArgs('/usr/bin/systemctl').resolves({ stdout: `Environment="DASHMATE_HOME_DIR=${custom}"\n` });
      exec.withArgs('/usr/bin/getent').resolves({ stdout: `peer:x:1000:1000::${parent.getPath()}:/bin/sh\n` });
      const sharedPlan = command.sharedPlan.bind(command);
      this.sinon.stub(command, 'sharedPlan').callsFake((options) => sharedPlan({ ...options, execute: exec }));

      const spawn = childProcess.spawn.bind(childProcess);
      const runuser = this.sinon.stub(childProcess, 'spawn').withArgs('/usr/sbin/runuser').callsFake((_file, args, opts) => {
        const homeArg = args.find((arg) => arg.startsWith('DASHMATE_HOME_DIR='));
        const home = homeArg?.slice('DASHMATE_HOME_DIR='.length);
        const exists = home && fs.existsSync(home);
        const plan = JSON.stringify(exists
          ? { ...basePlan, rows: [{ ...basePlan.rows[0], mode: 'patches' }], mode: JSON.parse(fs.readFileSync(`${home}/config.json`, 'utf8')).dashmate.autoUpdate.mode }
          : { ...basePlan, mode: 'off', projects: [], rows: [], homeAbsent: true });
        return spawn(process.execPath, ['--eval', `console.log(${JSON.stringify(plan)}); process.stdin.resume();`], opts);
      });

      const metadata = { version: '1000.0.0', protocolVersion: 17 };
      const candidate = { installableVersion: metadata.version, metadata };
      const deadline = Date.now() + 60000;
      expect(await command.authorizePackage(candidate, deadline)).to.equal(null);
      expect(runuser.firstCall.args[1]).to.include(`DASHMATE_HOME_DIR=${custom}`);
      fs.renameSync(custom, parent.joinPath('archived'));
      const guard = await command.authorizePackage(candidate, deadline);
      try {
        expect(guard.assertHeld).not.to.throw();
        fs.renameSync(parent.joinPath('archived'), custom);
        expect(guard.assertHeld).to.throw().with.property('code', 'PACKAGE_LAUNCH_REFUSED');
      } finally {
        await guard.release();
      }

      systemctl.rejects(new Error('systemd unavailable'));
      await expect(command.authorizePackage(candidate, deadline)).to.be.rejectedWith('service environment');
      expect(runuser.callCount).to.equal(2);
    } finally {
      parent.remove();
    }
  });

  it('should skip shared package replacement and apply for the owner when a peer lookup fails during planning', async function it() {
    const homeDir = HomeDir.createTemp();
    const { exitCode } = process;
    try {
      const command = new AutoUpdateCommand();
      const stateFile = homeDir.joinPath('.auto-update.json');
      Object.assign(command, {
        deb: true,
        homeDir,
        stateFile,
        environment: { DASHMATE_AUTO_UPDATE_ALLOW_SHARED_PACKAGE: '1' },
        parsedFlags: { format: 'json' },
      });
      this.sinon.stub(command, 'homePlan').resolves({
        mode: 'patches', veto: false, unknown: false, projects: [], foreign: [],
      });
      const readdir = this.sinon.stub(fs, 'readdirSync').callThrough();
      readdir.withArgs('/etc/systemd/system/timers.target.wants').returns([
        { name: 'dashmate-auto-update@peer.timer', isSymbolicLink: () => true },
      ]);
      readdir.withArgs('/run/systemd/system/timers.target.wants').returns([]);
      const execute = this.sinon.stub().rejects(new Error('systemd unavailable'));
      const sharedPlan = command.sharedPlan.bind(command);
      this.sinon.stub(command, 'sharedPlan').callsFake((options) => sharedPlan({ ...options, execute }));
      this.sinon.stub(command, 'installedVersion').resolves(DASHMATE_VERSION);
      const replace = this.sinon.stub(command, 'packagePhase');
      const config = { getName: () => 'owner', get: (key) => (key === 'network' ? 'testnet' : 'patches') };
      this.sinon.stub(command, 'readConfigs').resolves({ configs: [config], listContainers: async () => [] });
      this.sinon.stub(command, 'log');
      const launch = this.sinon.stub(childProcess, 'spawn').callsFake((_file, _args, { env }) => {
        const child = new EventEmitter();
        child.stdin = new PassThrough();
        command.apply({
          packageResult: JSON.parse(env.DASHMATE_AUTO_UPDATE_PACKAGE),
          deadline: Number(env.DASHMATE_AUTO_UPDATE_DEADLINE),
        }).then(() => child.emit('close', 0), (error) => child.emit('error', error));
        return child;
      });
      writeState(stateFile, { lastTickAt: '2020-01-01T00:00:00.000Z' });

      await command.tick();

      expect(replace.called).to.equal(false);
      expect(launch.firstCall.args[1]).to.include('apply');
      const saved = readState(stateFile);
      expect(saved.lastTickAt).not.to.equal('2020-01-01T00:00:00.000Z');
      expect(saved.outcome).to.equal('package-skipped');
      expect(saved.configs.owner.outcome).to.equal('not-running');
    } finally {
      process.exitCode = exitCode;
      homeDir.remove();
    }
  });

  it('should allow a retired timer to remain enabled while checking for uncovered projects', async function it() {
    const home = HomeDir.createTemp();
    try {
      const command = new AutoUpdateCommand();
      command.homeDir = new HomeDir(home.joinPath('retired'), true);
      const listContainers = this.sinon.stub().resolves([]);
      const container = { resolve: this.sinon.stub().withArgs('docker').returns({ listContainers }) };
      this.sinon.stub(command, 'createContainer').resolves(container);
      const owner = { mode: 'patches', veto: false, unknown: false, projects: ['dashmate_live'], foreign: [] };
      const retired = await command.holdHomePlan({ hostWide: true });
      expect(combineHomePlans([owner, retired.plan]).mode).to.equal('patches');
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
        mode: 'patches',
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
      const config = (name) => ({ get: () => 'patches', getName: () => name });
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

  it('should report both the upgraded package and the apply deferral reason in plain text and JSON', async function it() {
    const homeDir = HomeDir.createTemp();
    const command = new AutoUpdateCommand();
    const reason = createDeadlineError();
    const { exitCode } = process;
    try {
      Object.assign(command, { homeDir, stateFile: homeDir.joinPath('.auto-update.json') });
      this.sinon.stub(command, 'readConfigs').rejects(reason);
      const log = this.sinon.stub(command, 'log');
      const apply = () => command.apply({
        deadline: Date.now() + 60000, packageResult: { outcome: 'upgraded' },
      });

      command.parsedFlags = { format: 'json' };
      await apply();
      expect(JSON.parse(log.firstCall.firstArg)).to.include({ outcome: 'deferred', message: reason.message });
      expect(JSON.parse(log.firstCall.firstArg).package).to.deep.equal({ outcome: 'upgraded' });

      log.resetHistory();
      command.parsedFlags = { format: 'plain' };
      await apply();
      const plain = log.getCalls().map(({ firstArg }) => firstArg).join(' ');
      expect(plain).to.include(reason.message);
      expect(plain).to.match(/package.*upgraded/i);

      const config = { get: () => 'patches', getName: () => 'node' };
      const status = getAutoUpdateStatus(config, homeDir);
      expect(JSON.parse(JSON.stringify(status))).to.include({ packageOutcome: 'upgraded', message: reason.message });
      expect(describeAutoUpdate(status)).to.include(reason.message).and.to.include('package upgraded');
    } finally {
      process.exitCode = exitCode;
      homeDir.remove();
    }
  });

  it('should re-read a changed package policy under the config lock', async function it() {
    const homeDir = HomeDir.createTemp();
    try {
      const command = new AutoUpdateCommand();
      Object.assign(command, { homeDir, environment: { DASHMATE_HOME_DIR: homeDir.getPath() } });
      const file = homeDir.joinPath('config.json');
      const writePolicy = (mode) => fs.writeFileSync(file, JSON.stringify({
        configFormatVersion: '5.2.0-dev.9',
        configs: { testnet: { network: 'testnet', dashmate: { autoUpdate: { mode } } } },
      }));
      const create = command.createContainer.bind(command);
      this.sinon.stub(command, 'createContainer').callsFake(async (...args) => {
        const container = await create(...args);
        this.sinon.stub(container.resolve('docker'), 'listContainers').resolves([{}]);
        return container;
      });
      writePolicy('all');
      expect((await command.homePlan()).mode).to.equal('all');
      const deadline = Date.now() + 60000;
      const metadata = { version: '1000.0.0', protocolVersion: 17 };
      const candidate = { installableVersion: metadata.version, metadata };
      expect(await command.authorizePackage({ ...candidate, metadata: undefined }, deadline)).to.equal(null);
      const manual = { ...candidate, metadata: { ...metadata, unattended: false } };
      expect(await command.authorizePackage(manual, deadline)).to.equal(null);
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

  it('should migrate pre-5.2 configs to network defaults in the first prerelease format', async () => {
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
      expect(configFile.getConfigFormatVersion()).to.equal('5.2.0-dev.11');
      const presets = container.resolve('defaultConfigs');
      for (const name of ['mainnet', 'testnet']) {
        expect(configFile.getConfig(name).isEqual(presets.get(name))).to.equal(true);
        expect(configFile.getConfig(name).get('dashmate.autoUpdate.mode')).to.equal('on-lock-in');
      }
      expect(configFile.getAllConfigs().map((config) => config.getStored('dashmate.autoUpdate.mode')))
        .to.deep.equal(Object.keys(defaults.configs).map(() => null));
    } finally {
      homeDir.remove();
    }
  });

  it('should seed configs a 5.2.0-dev.5 build wrote and keep a mode already chosen', async () => {
    const homeDir = HomeDir.createTemp();
    try {
      const container = await createDIContainer({ DASHMATE_HOME_DIR: homeDir.getPath() });
      const defaults = container.resolve('createConfigFile')().toObject();
      // A development build stamps the newest migration key it carries, so a
      // config written before enrollment existed never runs an earlier entry.
      defaults.configFormatVersion = '5.2.0-dev.5';
      const [chosen, ...unenrolled] = Object.keys(defaults.configs);
      defaults.configs[chosen].dashmate.autoUpdate = { mode: 'patch' };
      for (const name of unenrolled) {
        delete defaults.configs[name].dashmate.autoUpdate;
      }
      fs.writeFileSync(homeDir.joinPath('config.json'), JSON.stringify(defaults));
      const { configFile } = container.resolve('configFileRepository').readAndMigrate();
      expect(configFile.getConfigFormatVersion()).to.equal('5.2.0-dev.11');
      expect(configFile.getConfig(chosen).get('dashmate.autoUpdate.mode')).to.equal('patches');
      expect(unenrolled.map((name) => configFile.getConfig(name).getStored('dashmate.autoUpdate.mode')))
        .to.deep.equal(unenrolled.map(() => null));
    } finally {
      homeDir.remove();
    }
  });
});
