import childProcess from 'node:child_process';
import { EventEmitter } from 'node:events';
import fs from 'node:fs';
import { PassThrough } from 'node:stream';
import HomeDir from '../../../src/config/HomeDir.js';
import AutoUpdateCommand from '../../../src/commands/auto-update.js';
import { DASHMATE_VERSION } from '../../../src/constants.js';
import { AUTO_UPDATE_STATE, readState, writeState } from '../../../src/update/autoUpdateState.js';
import { packageFailure } from '../../../src/update/installVerifiedPackage.js';

describe('host auto-update', () => {
  const home = (name, extra) => ({ name, id: name, path: `/home/${name}/.dashmate`, ...extra });
  const plan = (name, extra) => ({
    daemon: 'system',
    mode: 'all',
    projects: [`dashmate_${name}`],
    foreign: [],
    rows: [{ mode: 'all', project: `dashmate_${name}`, config: 'node' }],
    ...extra,
  });
  let command;
  let dir;
  let exit;
  let installed;
  let released;
  let applied;
  let homes;
  let failures;
  let leases;
  let results;
  let denied;

  beforeEach(function before() {
    exit = process.exitCode;
    dir = HomeDir.createTemp();
    homes = [home('healthy'), home('other')];
    installed = false;
    released = [];
    applied = [];
    failures = {};
    leases = {};
    results = [];
    denied = { outcome: 'outside-policy', packageState: 'unchanged' };
    command = new AutoUpdateCommand();
    Object.assign(command, {
      deb: true,
      parsedFlags: { 'all-homes': true, format: 'json' },
      environment: {},
      rotationFile: dir.joinPath('homes.json'),
    });
    this.sinon.stub(command, 'log');
    this.sinon.stub(command, 'timerEnabled').returns(true);
    this.sinon.stub(command, 'discover').callsFake(async () => homes);
    this.sinon.stub(command, 'hostDaemon').resolves('system');
    this.sinon.stub(command, 'inventory').resolves(['dashmate_healthy']);
    this.sinon.stub(command, 'readHostHome').callsFake(async ({ name }, { authorize, signal }) => {
      const answer = (authorize && leases[name]) || failures[name] || plan(name);
      if (answer instanceof Error) { throw answer; }
      return {
        plan: await answer,
        release: () => released.push(name),
        assertHeld: () => {
          signal.throwIfAborted();
          if (command.lost === name) { throw new Error('lost'); }
        },
      };
    });
    this.sinon.stub(command, 'installedVersion').resolves(DASHMATE_VERSION);
    this.sinon.stub(command, 'recorder').resolves(async () => {});
    this.sinon.stub(command, 'applyHome').callsFake(async ({ name }, result) => {
      applied.push(name);
      results.push(result);
      return 0;
    });
    this.sinon.stub(command, 'packagePhase').callsFake(async (deadline) => {
      let guard;
      try {
        guard = await command.authorizePackage({ metadata: { version: '1000.0.0', protocolVersion: 17 } }, deadline);
        if (!guard) { return denied; }
        guard.assertHeld();
        installed = true;
        return { outcome: 'upgraded', version: DASHMATE_VERSION };
      } catch (error) {
        return packageFailure(error);
      } finally {
        await guard?.release();
      }
    });
  });

  afterEach(() => {
    dir.remove();
    process.exitCode = exit;
  });

  const silent = {
    name: 'alice',
    path: '/home/alice/.dashmate',
    silent: true,
    error: new Error('no answer within 5 s, its disk or network mount may be hung'),
  };
  const message = `Could not check Dashmate home for alice (${silent.path}): ${silent.error.message}`;

  ['stopped', 'running', 'override', 'empty', 'alone', 'veto'].forEach((scenario) => {
    it(`should defer the package and name silent alice (${scenario})`, async function it() {
      const notes = this.sinon.stub(process.stderr, 'write');
      homes = scenario === 'alone' ? [silent] : [silent, home('bob')];
      command.inventory.resolves(['running', 'override'].includes(scenario) ? ['dashmate_alice'] : []);
      if (scenario === 'override') { command.environment.DASHMATE_AUTO_UPDATE_ALLOW_SHARED_PACKAGE = '1'; }
      if (scenario === 'empty') { failures.bob = plan('bob', { mode: 'off', rows: [], projects: [] }); }
      if (scenario === 'veto') { failures.bob = plan('bob', { veto: true }); }
      await command.tick();
      expect(notes.calledWithExactly(`${message}\n`)).to.equal(true);
      expect(command.packagePhase.called || installed).to.equal(false);
      expect(applied).to.deep.equal(scenario === 'alone' ? [] : ['bob']);
      const result = results[0] ?? JSON.parse(command.log.firstCall.firstArg).package;
      expect(result).to.include({ outcome: 'deferred', message, blocker: 'The home of alice' });
      expect(process.exitCode).to.equal(1);
    });
  });

  it('should log every failed home and name the first silent one ahead of a failed registration', async function it() {
    const notes = this.sinon.stub(process.stderr, 'write');
    homes = [
      { name: 'other', explicit: true, error: new Error('unreadable') },
      silent, { ...silent, name: 'carol', path: '/carol' }, home('healthy'),
    ];
    await command.tick();
    expect(notes.callCount).to.equal(3);
    expect(notes.thirdCall.firstArg).to.include('carol (/carol)');
    expect(results[0]).to.include({ outcome: 'deferred', message, blocker: 'The home of alice' });
    expect(applied).to.deep.equal(['healthy']);
  });

  it('should preserve a higher exit code beside a silent home', async () => {
    homes.push(silent);
    command.applyHome.onFirstCall().resolves(2);
    await command.tick();
    expect(process.exitCode).to.equal(2);
  });

  it('should keep the requested home’s own exit code beside a silent home', async () => {
    homes = [home('bob', { requested: true }), silent, home('carol')];
    command.parsedFlags = { user: 'bob', format: 'json' };
    await command.tick();
    expect(applied).to.deep.equal(['bob']);
    expect(results[0]).to.include({ message, outcome: 'deferred' });
    expect(process.exitCode).to.equal(0);
  });

  it('should leave the silent flag unset when only a registered home failed planning', async function it() {
    homes = [home('root'), home('alice', { explicit: true })];
    failures.alice = new Error('unreadable');
    command.applyHome.restore();
    const launch = this.sinon.stub(childProcess, 'spawn').callsFake(() => {
      const child = new EventEmitter();
      child.stdin = new PassThrough();
      queueMicrotask(() => child.emit('close', 0));
      return child;
    });
    await command.tick();
    expect(launch.calledOnce).to.equal(true);
    const { env } = launch.firstCall.args[2];
    expect(JSON.parse(env.DASHMATE_AUTO_UPDATE_PACKAGE)).to.include({ outcome: 'deferred', blocker: 'The home of alice' });
    expect(env).not.to.have.property('DASHMATE_AUTO_UPDATE_SILENT_HOME');
    expect(process.exitCode).to.equal(1);
  });

  it('should fail the host tick for a registered home even if no other home exists', async () => {
    homes = [{ name: 'alice', explicit: true, error: new Error('unreadable') }];
    command.parsedFlags.format = 'plain';
    await command.tick();
    expect(command.log.firstCall.firstArg).to.equal('Auto-update · deferred');
    expect(command.log.secondCall.firstArg).to.include('alice').and.include('unreadable');
    expect(process.exitCode).to.equal(1);
  });

  ['outside-policy', 'unknown'].forEach((outcome) => {
    it(`should defer ${outcome} without leases or applies if alice becomes silent in authorization`, async () => {
      denied.outcome = outcome;
      command.discover.onSecondCall().resolves([homes[0], silent]);
      await command.tick();
      expect(installed).to.equal(false);
      expect(command.discover.secondCall.args[1]).to.equal(true);
      expect(command.readHostHome.callCount).to.equal(2);
      expect(applied).to.deep.equal([]);
      const report = JSON.parse(command.log.firstCall.firstArg);
      expect(report.package).to.include({ outcome: 'deferred', message, blocker: 'The home of alice' });
      expect(process.exitCode).to.equal(1);
    });

    it(`should keep ${outcome} for a veto without a failed home`, async () => {
      denied.outcome = outcome;
      leases.other = plan('other', { veto: true });
      await command.tick();
      expect(results[0].outcome).to.equal(outcome);
      expect(process.exitCode).to.equal(0);
    });
  });

  it('should tell --user bob which home went silent in authorization', async () => {
    homes = [home('bob', { requested: true })];
    command.inventory.resolves([]);
    command.parsedFlags = { user: 'bob', format: 'json' };
    command.discover.onSecondCall().resolves([...homes, silent]);
    await expect(command.tick()).to.be.rejectedWith(message);
    expect(command.readHostHome.calledOnce).to.equal(true);
    expect(applied).to.deep.equal([]);
  });

  ['no homes', 'disabled timer', 'veto'].forEach((scenario) => {
    it(`should still report off and exit successfully with ${scenario}`, async () => {
      if (scenario === 'no homes') { homes = []; }
      if (scenario === 'disabled timer') { command.timerEnabled.returns(false); }
      if (scenario === 'veto') { failures.other = plan('other', { veto: true }); }
      await command.tick();
      expect(command.packagePhase.called).to.equal(false);
      expect((results[0] ?? JSON.parse(command.log.firstCall.firstArg).package).outcome).to.equal('off');
      expect(process.exitCode).to.equal(0);
    });
  });

  it('should dispatch all homes without resolving root and reject an override', async function it() {
    this.sinon.stub(process, 'platform').value('linux');
    this.sinon.stub(process, 'geteuid').returns(0);
    this.sinon.stub(process, 'env').value({});
    this.sinon.stub(command, 'parse').resolves({ flags: command.parsedFlags });
    this.sinon.stub(command, 'detectInstall').resolves({ method: 'deb' });
    const stat = this.sinon.stub(fs, 'lstatSync').throws(new Error('unexpected home lookup'));
    await command.init();
    expect(stat.called).to.equal(false);
    process.env.DASHMATE_HOME_DIR = '/tmp/node';
    await expect(command.init()).to.be.rejectedWith('DASHMATE_HOME_DIR');
  });

  it('should refuse a root home with an untrusted ancestor before planning', async function it() {
    this.sinon.stub(process, 'platform').value('linux');
    this.sinon.stub(fs, 'lstatSync').callsFake((file) => ({
      isDirectory: () => true, uid: file === '/untrusted' ? 1000 : 0, mode: 0o700,
    }));
    this.sinon.stub(process, 'geteuid').returns(0);
    this.sinon.stub(process, 'env').value({ DASHMATE_HOME_DIR: '/untrusted/root/.dashmate' });
    this.sinon.stub(command, 'parse').resolves({ flags: { phase: 'plan' } });
    this.sinon.stub(command, 'detectInstall').resolves({ method: 'deb' });
    await expect(command.init()).to.be.rejectedWith('/untrusted belongs to uid 1000');
    expect(command.homeDir).to.equal(undefined);
  });

  it('should read the home of root in another process, where a stuck mount cannot block the supervisor', async function it() {
    command.readHostHome.restore();
    const entry = home('root', { path: '/root/.dashmate', account: { name: 'root', home: '/root' } });
    const reply = plan('root', { rows: [], veto: false, unknown: false });
    const spawn = childProcess.spawn.bind(childProcess);
    const helper = this.sinon.stub(childProcess, 'spawn').callsFake((_file, _args, options) => (
      spawn(process.execPath, ['--eval', `console.log(${JSON.stringify(JSON.stringify(reply))}); process.stdin.resume();`], options)
    ));
    const read = [
      this.sinon.spy(fs, 'lstatSync'), this.sinon.spy(fs, 'readdirSync'), this.sinon.spy(command, 'homePlan'),
    ];
    const lease = await command.readHostHome(entry, { authorize: true, deadline: Date.now() + 60000 });
    try {
      expect(lease.plan).to.deep.equal(reply);
      expect(helper.firstCall.args[0]).to.equal('/usr/sbin/runuser');
      expect(helper.firstCall.args[1]).to.include.members(['root', 'DASHMATE_HOME_DIR=/root/.dashmate', 'authorize']);
    } finally {
      await lease.release();
    }
    // No runuser or no installed package here, so the planning process itself cannot answer.
    await expect(command.readHostHome(entry, { deadline: Date.now() + 60000 }))
      .to.be.rejectedWith('Could not read the auto-update plan from the Dashmate account.');
    const touched = read.flatMap(({ args }) => args).filter(([target]) => String(target).startsWith('/root'));
    expect(touched).to.deep.equal([]);
    expect(command.homePlan.called).to.equal(false);
  });

  it('should refuse a changed system daemon before taking leases and report the package outcome', async () => {
    command.hostDaemon.onSecondCall().resolves('replacement');
    await command.tick();
    expect(command.readHostHome.callCount).to.equal(2);
    expect(installed).to.equal(false);
    expect(applied).to.deep.equal([]);
    const report = JSON.parse(command.log.firstCall.firstArg);
    expect(report.package.outcome).to.equal('unknown');
    expect(report.outcome).to.equal('unknown');
    expect(process.exitCode).to.equal(1);
  });

  it('should end the authorization pipe and release the lease on config lock loss', async function it() {
    const clock = this.sinon.useFakeTimers();
    const pipe = new PassThrough();
    this.sinon.stub(process, 'stdin').value(pipe);
    command.parsedFlags = { phase: 'authorize' };
    const release = this.sinon.spy();
    this.sinon.stub(command, 'holdHomePlan').resolves({
      plan: plan('healthy'), release, assertHeld: () => { throw new Error('lost config lock'); },
    });
    const result = expect(command.run()).to.be.rejectedWith('lost config lock');
    await clock.tickAsync(100);
    expect(pipe.destroyed).to.equal(true);
    await result;
    expect(release.calledOnce).to.equal(true);
  });

  [new SyntaxError('bad JSON'), plan('other', { daemon: 'rootless' })].forEach((reason) => {
    it(`should ignore an idle failed plan (${reason.message ?? reason.daemon}) in both passes`, async () => {
      failures.other = reason;
      await command.tick();
      expect(installed).to.equal(true);
      expect(applied).to.deep.equal(['healthy']);
      expect(command.readHostHome.callCount).to.equal(3);
    });
  });

  it('should refuse a newly registered home that already failed planning without retrying it', async () => {
    failures.other = new Error('bad config');
    command.discover.onSecondCall().resolves([homes[0], home('other', { explicit: true })]);
    command.environment.DASHMATE_AUTO_UPDATE_ALLOW_SHARED_PACKAGE = '1';
    await command.tick();
    expect(installed).to.equal(false);
    expect(command.readHostHome.callCount).to.equal(3);
  });

  it('should count a newly discovered home under lease but wait a tick to apply it', async () => {
    command.discover.onSecondCall().resolves([...homes, home('late')]);
    leases.late = plan('late', { veto: true });
    await command.tick();
    expect(installed).to.equal(false);
    expect(released).to.deep.equal(['healthy', 'other', 'late']);
    expect(applied).to.deep.equal(['healthy', 'other']);
  });

  it('should use the highest apply exit code when later homes succeed', async () => {
    command.applyHome.onFirstCall().resolves(1);
    await command.tick();
    expect(process.exitCode).to.equal(1);
  });

  it('should report a failed apply launch and continue with the remaining homes', async () => {
    command.applyHome.onFirstCall().rejects(new Error('spawn failed'));
    await command.tick();
    expect(applied).to.deep.equal(['other']);
    const report = JSON.parse(command.log.firstCall.firstArg);
    expect(report.outcome).to.equal('failed');
    expect(report.message).to.include('healthy').and.include('spawn failed');
    expect(report.package.outcome).to.equal('upgraded');
    expect(process.exitCode).to.equal(1);
  });

  it('should propagate an apply launch failure for --user', async () => {
    command.parsedFlags = { user: 'healthy', format: 'json' };
    homes[0].requested = true;
    const error = new Error('spawn failed');
    command.applyHome.rejects(error);
    await expect(command.tick()).to.be.rejectedWith(error);
    expect(command.applyHome.calledOnce).to.equal(true);
    expect(command.log.called).to.equal(false);
  });

  it('should retain a later exit code of 2 across another launch failure', async () => {
    homes.push(home('last'));
    command.applyHome.onFirstCall().rejects(new Error('first launch failed'));
    command.applyHome.onSecondCall().resolves(2);
    command.applyHome.onThirdCall().rejects(new Error('last launch failed'));
    await command.tick();
    expect(command.applyHome.callCount).to.equal(3);
    expect(process.exitCode).to.equal(2);
  });

  it('should stop the apply queue on host cancellation during launch', async () => {
    command.applyHome.onFirstCall().callsFake(async () => {
      command.cancellation.abort(new Error('host cancelled'));
      throw new Error('spawn failed');
    });
    await expect(command.tick()).to.be.rejectedWith('host cancelled');
    expect(command.applyHome.calledOnce).to.equal(true);
    expect(command.log.called).to.equal(false);
  });

  it('should release held leases at expiry even while the installer is preparing to launch', async function it() {
    const clock = this.sinon.useFakeTimers();
    command.packagePhase.callsFake(async (deadline) => {
      const guard = await command.authorizePackage({ metadata: { version: '1000.0.0', protocolVersion: 17 } }, deadline);
      await clock.tickAsync(60000);
      expect(released).to.deep.equal(['healthy', 'other']);
      expect(guard.assertHeld).to.throw();
      await guard.release();
      return { outcome: 'deferred' };
    });
    await command.tick();
    expect(released).to.deep.equal(['healthy', 'other']);
  });

  it('should account for a new project in the final inventory and exclude a failed lease from apply', async () => {
    leases.other = new SyntaxError('malformed config');
    command.inventory.onSecondCall().resolves(['dashmate_healthy', 'dashmate_other']);
    await command.tick();
    expect(installed).to.equal(false);
    expect(applied).to.deep.equal(['healthy']);
  });

  it('should skip a failed recorder startup while the remaining home updates', async function it() {
    const notes = this.sinon.stub(process.stderr, 'write');
    command.recorder.onSecondCall().rejects(new Error('cannot start'));
    await command.tick();
    expect(installed).to.equal(true);
    expect(released).to.deep.equal(['healthy', 'other']);
    expect(applied).to.deep.equal(['healthy']);
    expect(notes.firstCall.firstArg).to.include('other').and.include('cannot start');
  });

  it('should finish all recorders and apply even if one recorder exits unsuccessfully', async function it() {
    const notes = this.sinon.stub(process.stderr, 'write');
    const finish = this.sinon.stub().resolves();
    command.recorder.onFirstCall().resolves(async () => { throw new Error('recorder failed'); });
    command.recorder.onSecondCall().resolves(finish);
    await command.tick();
    expect(finish.calledOnce).to.equal(true);
    expect(applied).to.deep.equal(['healthy', 'other']);
    expect(notes.firstCall.firstArg).to.include('healthy').and.include('recorder failed');
  });

  it('should report a failed package in each eligible counted home only', async () => {
    const saved = [];
    command.recorder.callsFake(async (entry) => (payload) => {
      if (payload) { saved.push([entry.name, payload.packageResult.outcome]); }
    });
    leases.other = new Error('config unavailable');
    command.packagePhase.callsFake(async (deadline) => {
      const guard = await command.authorizePackage({ metadata: { version: '1000.0.0', protocolVersion: 17 } }, deadline);
      await guard.release();
      return { outcome: 'failed' };
    });
    await command.tick();
    expect(applied).to.deep.equal([]);
    expect(saved).to.deep.equal([['healthy', 'failed']]);
    expect(process.exitCode).to.equal(1);
  });

  it('should allow only unknown projects under the override', async () => {
    command.inventory.resolves(['dashmate_hidden']);
    await command.tick();
    expect(command.packagePhase.called).to.equal(false);
    expect(results[0].message).to.include('dashmate_hidden');
    command.environment.DASHMATE_AUTO_UPDATE_ALLOW_SHARED_PACKAGE = '1';
    await command.tick();
    expect(installed).to.equal(true);
    failures.other = plan('other', { veto: true });
    await command.tick();
    homes[1].explicit = true;
    failures.other = new Error('malformed');
    await command.tick();
    expect(command.packagePhase.callCount).to.equal(1);
    expect(results.at(-1).message).to.include('other');
    expect(results.at(-1).outcome).to.equal('deferred');
    expect(process.exitCode).to.equal(1);
  });

  it('should refuse an unreadable registration even when only the second pass fails', async () => {
    command.environment.DASHMATE_AUTO_UPDATE_ALLOW_SHARED_PACKAGE = '1';
    homes[1].explicit = true;
    leases.other = new Error('locked');
    await command.tick();
    expect(results[0].outcome).to.equal('deferred');
    expect(process.exitCode).to.equal(1);
    expect(installed).to.equal(false);
    expect(applied).to.deep.equal(['healthy']);
  });

  it('should rotate eligible homes even without a package and keep the original stop deadline', async function it() {
    const clock = this.sinon.useFakeTimers();
    command.discover.callsFake(async () => { clock.tick(5000); return homes; });
    failures.other = plan('other', { veto: true });
    await command.tick();
    expect(command.applyHome.firstCall.args[2]).to.equal(5 * 3600000);
    await command.tick();
    expect(applied).to.deep.equal(['healthy', 'other', 'other', 'healthy']);
    expect(fs.statSync(command.rotationFile).mode % 512).to.equal(0o600);
    expect(command.packagePhase.called).to.equal(false);
  });

  it('should check the switch at authorization and before each apply', async () => {
    command.packagePhase.callsFake(async (deadline) => {
      const candidate = { metadata: { version: '1000.0.0', protocolVersion: 17 } };
      const guard = await command.authorizePackage(candidate, deadline);
      guard.assertHeld();
      command.timerEnabled.returns(false);
      try {
        expect(guard.assertHeld).to.throw('dashmate-auto-update.timer is disabled');
      } finally {
        await guard.release();
      }
      command.discover.resetHistory();
      expect(await command.authorizePackage(candidate, deadline)).to.equal(null);
      expect(command.discover.called).to.equal(false);
      return { outcome: 'outside-policy' };
    });
    await command.tick();
    expect(applied).to.deep.equal([]);
    command.timerEnabled.returns(true);
    failures.other = plan('other', { veto: true });
    command.applyHome.callsFake(async () => { command.timerEnabled.returns(false); return 0; });
    await command.tick();
    expect(command.applyHome.callCount).to.equal(1);
  });

  it('should allow manual apply only for the requested same-daemon home when opted out', async () => {
    command.parsedFlags = { user: 'healthy', format: 'json' };
    homes[0].requested = true;
    command.timerEnabled.returns(false);
    await command.tick();
    expect(applied).to.deep.equal(['healthy']);
    expect(command.packagePhase.called).to.equal(false);
    failures.healthy = plan('healthy', { daemon: 'other' });
    await expect(command.tick()).to.be.rejectedWith('daemon');
    expect(applied).to.deep.equal(['healthy']);
  });

  it('should install after at most ten seconds with one silent idle home', async function it() {
    const clock = this.sinon.useFakeTimers();
    leases.other = new Promise(() => {});
    const tick = command.tick();
    await clock.tickAsync(10000);
    expect(installed).to.equal(true);
    await tick;
    expect(applied).to.deep.equal(['healthy']);
  });

  it('should share the time left among silent homes and preserve a healthy lease', async function it() {
    const clock = this.sinon.useFakeTimers();
    for (let i = 0; i < 6; i++) {
      homes.push(home(`idle${i}`));
      leases[`idle${i}`] = new Promise(() => {});
    }
    const tick = command.tick();
    await clock.tickAsync(45000);
    await tick;
    expect(installed).to.equal(true);
    expect(released).to.deep.equal(['healthy', 'other']);
    expect(applied).to.deep.equal(['healthy', 'other']);
  });

  ['expiry', 'lease'].forEach((loss) => {
    it(`should release every lease and defer before launch on ${loss}`, async function it() {
      const clock = this.sinon.useFakeTimers();
      if (loss === 'expiry') { command.inventory.onSecondCall().returns(new Promise(() => {})); }
      if (loss === 'lease') { command.lost = 'healthy'; }
      const tick = command.tick();
      await clock.tickAsync(60000);
      await tick;
      expect(installed).to.equal(false);
      expect(released).to.deep.equal(['healthy', 'other']);
      expect(results[0].outcome).to.equal('deferred');
    });
  });

  it('should still apply eligible homes when the host cannot inventory running projects', async () => {
    command.inventory.rejects(new Error('Docker unavailable'));
    command.environment.DASHMATE_AUTO_UPDATE_ALLOW_SHARED_PACKAGE = '1';
    await command.tick();
    expect(command.packagePhase.called).to.equal(false);
    expect(applied).to.deep.equal(['healthy', 'other']);
  });

  it('should defer a changed daemon before any container operation', async function it() {
    command.homeDir = dir;
    command.stateFile = dir.joinPath(AUTO_UPDATE_STATE);
    const previous = { package: { outcome: 'failed' }, configs: { node: { outcome: 'interrupted-restart' } } };
    writeState(command.stateFile, previous);
    command.environment.DASHMATE_AUTO_UPDATE_DAEMON = 'system';
    const listContainers = this.sinon.stub();
    this.sinon.stub(command, 'readConfigs').resolves({
      configs: [{}], docker: { info: async () => ({ ID: 'other' }) }, listContainers,
    });
    const packageResult = {
      outcome: 'off', message: 'A running Dashmate home vetoed the shared package upgrade.', blocker: 'dashmate_other',
    };
    await command.apply({ packageResult });
    expect(listContainers.called).to.equal(false);
    const report = JSON.parse(command.log.firstCall.firstArg);
    expect(report.outcome).to.equal('deferred');
    expect(report.package).to.deep.equal(packageResult);
    const saved = readState(command.stateFile);
    expect(saved.outcome).to.equal('deferred');
    expect(saved.message).to.include('Docker daemon');
    expect(saved.package).to.deep.equal(previous.package);
    expect(saved.configs).to.deep.equal(previous.configs);
  });

  it('should record an upgrade with a deferred apply when the supervisor omitted the daemon ID', async function it() {
    command.homeDir = dir;
    command.stateFile = dir.joinPath(AUTO_UPDATE_STATE);
    const packageResult = { outcome: 'upgraded', version: DASHMATE_VERSION };
    this.sinon.stub(command, 'readConfigs').resolves({
      configs: [{}], docker: { info: async () => ({ ID: 'system' }) },
    });
    command.dryRun = true;
    await command.apply({ packageResult });
    expect(fs.existsSync(command.stateFile)).to.equal(false);
    command.dryRun = false;
    await command.apply({ packageResult });
    const saved = readState(command.stateFile);
    expect(saved.outcome).to.equal('deferred');
    expect(saved.package).to.deep.equal(packageResult);
    expect(process.exitCode).to.equal(0);
  });
});
