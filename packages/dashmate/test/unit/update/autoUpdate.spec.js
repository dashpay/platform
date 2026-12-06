import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import sinon from 'sinon';
import * as scheduler from '../../../src/update/autoUpdateScheduler.js';
import * as state from '../../../src/update/autoUpdateState.js';
import * as supervisor from '../../../src/update/autoUpdateSupervisor.js';
import * as phases from '../../../src/update/autoUpdatePhases.js';
import { isUpdateWithinPolicy } from '../../../src/update/autoUpdatePolicy.js';
import { DASHMATE_VERSION } from '../../../src/constants.js';
import { INSTALL_METHODS } from '../../../src/update/detectInstallMethod.js';

describe('auto-update', () => {
  let directory;
  beforeEach(() => {
    directory = fs.mkdtempSync(path.join(os.tmpdir(), 'dashmate-auto-update-'));
  });
  afterEach(() => fs.rmSync(directory, { recursive: true, force: true }));

  it('should soak an exact package version for six elapsed hours and reset on change', () => {
    const file = path.join(directory, '.auto-update.json');
    const first = { source: 'apt', packageVersion: '5.2.1-1' };
    const now = 1000;
    const sixHours = 6 * 3600000;
    expect(state.checkSoak(file, first, { now })).to.equal(false);
    expect(state.checkSoak(file, first, { now: now + sixHours - 1 })).to.equal(false);
    expect(state.checkSoak(file, first, { now: now + sixHours })).to.equal(true);
    const next = { ...first, packageVersion: '5.2.1-2' };
    expect(state.checkSoak(file, next, { now: now + sixHours, dryRun: true })).to.equal(false);
    expect(state.checkSoak(file, first, { now: now + sixHours, dryRun: true })).to.equal(true);
    expect(state.checkSoak(file, next, { now: now + sixHours })).to.equal(false);
    expect(state.checkSoak(file, next, { now: now + sixHours, dryRun: true })).to.equal(false);
  });

  it('should soak alternating patch and minor candidates independently on a shared deb host', () => {
    const file = path.join(directory, 'seen.json');
    const patch = { source: 'apt', packageVersion: '5.2.1-1' };
    const minor = { source: 'apt', packageVersion: '5.3.0-1' };
    const sixHours = 6 * 3600000;
    expect(state.checkSoak(file, patch, { now: 1000 })).to.equal(false);
    expect(state.checkSoak(file, minor, { now: 2000 })).to.equal(false);
    expect(state.checkSoak(file, patch, { now: 1000 + sixHours })).to.equal(true);
    expect(state.checkSoak(file, minor, { now: 2000 + sixHours })).to.equal(true);
  });

  it('should restart npm soak when switching registry mirrors for the same version', () => {
    const file = path.join(directory, 'state.json');
    const candidate = (registryUrl) => ({
      source: 'npm-registry', packageVersion: '5.2.1', details: { registryUrl },
    });
    state.checkSoak(file, candidate('https://registry.npmjs.org/'), { now: 1000 });
    expect(state.checkSoak(file, candidate('https://mirror.example/'), {
      now: 1000 + 6 * 3600000,
    })).to.equal(false);
  });

  it('should refuse a preexisting symlink or user-owned supervisor state directory', function it() {
    const stateDir = '/var/lib/dashmate-auto-update';
    const mkdir = this.sinon.stub(fs, 'mkdirSync').throws(Object.assign(new Error('exists'), { code: 'EEXIST' }));
    const stat = this.sinon.stub(fs, 'lstatSync');
    stat.withArgs(stateDir).returns({ isDirectory: () => false, uid: 0, mode: 0o700 });
    expect(() => supervisor.prepareDebStateDirectory()).to.throw('root-owned directory');
    stat.withArgs(stateDir).returns({ isDirectory: () => true, uid: 1000, mode: 0o700 });
    expect(() => supervisor.prepareDebStateDirectory()).to.throw('root-owned directory');
    stat.withArgs(stateDir).returns({ isDirectory: () => true, uid: 0, mode: 0o700 });
    expect(() => supervisor.prepareDebStateDirectory()).not.to.throw();
    expect(mkdir.calledWithExactly(stateDir, { mode: 0o700 })).to.equal(true);
  });

  it('should generate a stable six-hourly cron offset specific to each host', () => {
    const options = { home: '/home/ubuntu/.dashmate', node: '/opt/bin/node', dashmate: "/opt/it's/bin/dashmate" };
    const generate = (machineId) => scheduler.getCronLine({ ...options, machineId });
    expect(generate('machine-a')).to.equal(generate('machine-a'));
    expect(new Set(Array.from({ length: 100 }, (_, i) => generate(`machine-${i}`))).size).to.be.greaterThan(75);
    const [minute, hours] = generate('machine-b').split(' ');
    expect(+minute).to.be.within(0, 59);
    const [h, ...later] = hours.split(',').map(Number);
    expect(h).to.be.within(0, 5);
    expect(later).to.deep.equal([h + 6, h + 12, h + 18]);
    expect(generate('machine-b')).to.include("'/opt/it'\\''s/bin/dashmate' auto-update");
  });

  it('should reject option-like names, UID 0 aliases and unknown accounts before user dispatch', async () => {
    const execute = sinon.stub().resolves({ stdout: 'alias:x:0:0::/root:/bin/sh\n' });
    await expect(supervisor.lookupUser('-root', execute)).to.be.rejectedWith('username');
    expect(execute.called).to.equal(false);
    await expect(supervisor.lookupUser('alias', execute)).to.be.rejectedWith('Invalid non-root Dashmate account');
    execute.rejects(new Error('not found'));
    await expect(supervisor.lookupUser('absent', execute)).to.be.rejectedWith('Could not resolve');
    execute.resolves({ stdout: 'malformed:x:1000:1000::relative:/bin/bash\n' });
    await expect(supervisor.lookupUser('malformed', execute)).to.be.rejectedWith('Invalid non-root Dashmate account');
    execute.resolves({ stdout: 'ubuntu:x:1000:1000::/home/ubuntu:/bin/bash\n' });
    expect(await supervisor.lookupUser('ubuntu', execute)).to.deep.equal({ name: 'ubuntu', home: '/home/ubuntu' });
  });

  it('should retain NSS group initialization and pass only an explicit clean environment', () => {
    const invocation = supervisor.asUser(
      { name: 'ubuntu', home: '/home/ubuntu' },
      ['auto-update', '--phase', 'plan'],
      { DASHMATE_HOME_DIR: '/var/dashmate node', NODE_OPTIONS: 'untrusted' },
    );
    expect(invocation).to.deep.equal({
      file: '/usr/sbin/runuser',
      args: [
        '-u', 'ubuntu', '--', '/usr/bin/env', '-i',
        'PATH=/usr/sbin:/usr/bin:/sbin:/bin', 'HOME=/home/ubuntu', 'USER=ubuntu', 'LOGNAME=ubuntu',
        'DASHMATE_HOME_DIR=/var/dashmate node',
        '/usr/bin/dashmate', 'auto-update', '--phase', 'plan',
      ],
    });
    for (const plan of ['patch', { mode: 'patch' }, { mode: 'bad', veto: false, unknown: false, projects: [], foreign: [] }]) {
      expect(() => supervisor.readHomePlan(JSON.stringify(plan))).to.throw('plan');
    }
    const plan = { mode: 'patch', veto: false, unknown: false, projects: ['dashmate_a_testnet'], foreign: [] };
    expect(supervisor.readHomePlan(JSON.stringify(plan))).to.deep.equal(plan);
  });

  it('should read a quoted systemd home assignment without treating other values as overrides', async () => {
    const execute = sinon.stub().resolves({
      stdout: 'Environment=EMPTY= "OTHER=DASHMATE_HOME_DIR=/elsewhere" "DASHMATE_HOME_DIR=/mnt/a \\"quoted\\" home"\n',
    });
    expect(await supervisor.readTimerHomeOverride('peer', { execute })).to.equal('/mnt/a "quoted" home');
    expect(execute.firstCall.args.slice(0, 2)).to.deep.equal([
      '/usr/bin/systemctl', [
        'show', '-p', 'Environment', '-p', 'EnvironmentFiles', '-p', 'UnsetEnvironment', 'dashmate-auto-update@peer.service',
      ],
    ]);

    execute.resolves({ stdout: 'Environment=SOME_OTHER_VAR=/default\n' });
    expect(await supervisor.readTimerHomeOverride('peer', { execute })).to.equal(undefined);

    execute.resolves({ stdout: 'Environment=DASHMATE_HOME_DIR=relative\n' });
    await expect(supervisor.readTimerHomeOverride('peer', { execute })).to.be.rejectedWith('Invalid DASHMATE_HOME_DIR');
    execute.resolves({ stdout: 'Environment="DASHMATE_HOME_DIR=/mnt/unclosed\n' });
    await expect(supervisor.readTimerHomeOverride('peer', { execute })).to.be.rejectedWith('service environment');
  });

  it('should apply environment files in order, preserving quoted values and ignoring comments', async () => {
    const first = path.join(directory, 'first file.env');
    const second = path.join(directory, 'second.env');
    fs.writeFileSync(first, 'DASHMATE_HOME_DIR=/mnt/first\n');
    fs.writeFileSync(second, [
      '# DASHMATE_HOME_DIR=/comment',
      ' ; DASHMATE_HOME_DIR=/another-comment',
      '',
      'OTHER=ignored',
      'DASHMATE_HOME_DIR = "/mnt/dashmate data"',
      'IGNORED="multiline\nDASHMATE_HOME_DIR=/not-an-assignment\n"',
    ].join('\r'));
    const execute = sinon.stub().resolves({
      stdout: `Environment=DASHMATE_HOME_DIR=/inline\nEnvironmentFiles=${first} (ignore_errors=no)\n`
        + `EnvironmentFiles=${second} (ignore_errors=no)\nUnsetEnvironment=\n`,
    });
    expect(await supervisor.readTimerHomeOverride('peer', { execute })).to.equal('/mnt/dashmate data');
  });

  it('should unset the final home by name or by matching value', async () => {
    const execute = sinon.stub();
    const file = path.join(directory, 'override.env');
    fs.writeFileSync(file, "DASHMATE_HOME_DIR='/mnt/peer home'\n");
    const lookup = (unset) => {
      execute.resolves({
        stdout: `Environment=DASHMATE_HOME_DIR=/inline\nEnvironmentFiles=${file} (ignore_errors=no)\n`
          + `UnsetEnvironment=${unset}\n`,
      });
      return supervisor.readTimerHomeOverride('peer', { execute });
    };
    expect(await lookup('DASHMATE_HOME_DIR')).to.equal(undefined);
    expect(await lookup('"DASHMATE_HOME_DIR=/mnt/peer home"')).to.equal(undefined);
    expect(await lookup('DASHMATE_HOME_DIR=/inline')).to.equal('/mnt/peer home');
  });

  it('should apply the last matching systemd environment file in path order', async () => {
    fs.writeFileSync(path.join(directory, '20.env'), 'DASHMATE_HOME_DIR=/mnt/last\n');
    fs.writeFileSync(path.join(directory, '10.env'), 'DASHMATE_HOME_DIR=/mnt/first\n');
    const execute = sinon.stub().resolves({
      stdout: `EnvironmentFiles=${directory}/*.env (ignore_errors=no)\n`,
    });
    expect(await supervisor.readTimerHomeOverride('peer', { execute })).to.equal('/mnt/last');
  });

  it('should skip a missing optional environment file', async () => {
    const missing = path.join(directory, 'missing.env');
    const execute = sinon.stub().resolves({
      stdout: `Environment=DASHMATE_HOME_DIR=/inline\nEnvironmentFiles=-${missing}\n`
        + `EnvironmentFiles=${missing} (ignore_errors=yes)\n`,
    });
    expect(await supervisor.readTimerHomeOverride('peer', { execute })).to.equal('/inline');
  });

  it('should fail closed on a missing mandatory environment file even when a home was set inline', async () => {
    const execute = sinon.stub().resolves({
      stdout: `Environment=DASHMATE_HOME_DIR=/inline\nEnvironmentFiles=${path.join(directory, 'missing.env')} (ignore_errors=no)\n`,
    });
    const error = await expect(supervisor.readTimerHomeOverride('peer', { execute })).to.be.rejectedWith('service environment');
    expect(error.cause).to.have.property('code', 'ENOENT');
  });

  it('should start the package failure recorder before the package result is known', async () => {
    const output = path.join(directory, 'report.json');
    const record = await supervisor.startStatusRecorder({
      file: process.execPath,
      args: ['--input-type=module', '--eval', `
        import fs from 'node:fs';
        process.stdout.write('ready\\n');
        let input = '';
        for await (const chunk of process.stdin) input += chunk;
        fs.writeFileSync(process.argv[1], input);
      `, output],
    });
    expect(fs.existsSync(output)).to.equal(false);
    const failure = { mode: 'patch', packageResult: { outcome: 'failed', packageState: 'unapproved' } };
    await record(failure);
    expect(JSON.parse(fs.readFileSync(output, 'utf8'))).to.deep.equal(failure);
  });

  it('should keep a delegated config lease until the supervisor closes its control pipe', async () => {
    const output = path.join(directory, 'released');
    const plan = {
      mode: 'patch', veto: false, unknown: false, foreign: [], projects: [],
    };
    const lease = await supervisor.startLeaseHolder({
      file: process.execPath,
      args: ['--input-type=module', '--eval', `
        import fs from 'node:fs';
        console.log(JSON.stringify(${JSON.stringify(plan)}));
        process.stdin.resume();
        await new Promise((resolve) => process.stdin.once('end', resolve));
        fs.writeFileSync(process.argv[1], 'released');
      `, output],
    });
    try {
      expect(lease.plan).to.deep.equal(plan);
      expect(() => lease.assertHeld()).not.to.throw();
      expect(fs.existsSync(output)).to.equal(false);
    } finally {
      await lease.release();
    }
    expect(fs.existsSync(output)).to.equal(true);
    expect(() => lease.assertHeld()).to.throw('Lost a delegated automatic update config lease');
  });

  it('should let a child finish after forwarding cancellation across its control pipe', async () => {
    const controller = new AbortController();
    const supervisorModule = new URL('../../../src/update/autoUpdateSupervisor.js', import.meta.url).href;
    const child = supervisor.spawnPhase({
      file: process.execPath,
      args: ['--input-type=module', '--eval', `
        import { watchPhaseAbort } from ${JSON.stringify(supervisorModule)};
        import { setTimeout as delay } from 'node:timers/promises';
        const controller = new AbortController();
        const cleanup = watchPhaseAbort(controller, { pipe: true });
        await new Promise((resolve) => controller.signal.addEventListener('abort', resolve, { once: true }));
        await delay(10);
        cleanup();
        process.stdout.write('restart finished');
      `],
    }, { signal: controller.signal, capture: true });
    controller.abort();
    expect(await child).to.deep.equal({ code: 0, stdout: 'restart finished' });
  });

  const config = (network, mode) => ({
    get: (key) => ({ network, 'dashmate.autoUpdate.mode': mode }[key]),
  });

  it('should plan the strictest enrolled mode, veto a running off node and fail closed without Docker', async () => {
    const off = config('mainnet', 'off');
    const configs = [config('mainnet', 'minor'), config('testnet', 'patch'), config('local', 'major'), off];
    const containers = sinon.stub().resolves([]);
    expect((await phases.planUpdate(configs, containers)).mode).to.equal('patch');
    expect(containers.calledOnceWithExactly(off)).to.equal(true);
    containers.resolves([{ State: 'running' }]);
    expect((await phases.planUpdate(configs, containers)).packageMode).to.equal('off');
    containers.rejects(new Error('Docker not reachable'));
    expect((await phases.planUpdate(configs, containers)).packageMode).to.equal('off');
  });

  it('should report a running opt-out even when the peer home has no enrolled configs', async () => {
    const configs = [config('mainnet', 'off')];
    const plan = await phases.planUpdate(configs, async () => [{ State: 'running' }], { checkOptOutsWhenOff: true });
    expect(plan.mode).to.equal('off');
    expect(plan.veto).to.equal(true);
  });

  it('should intersect enrolled home policies and reject unknown or opted-out running homes', () => {
    const owner = { mode: 'minor', veto: false, projects: ['dashmate_a_testnet'], foreign: ['dashmate_b_mainnet'] };
    const peer = { mode: 'patch', veto: false, projects: ['dashmate_b_mainnet'], foreign: ['dashmate_a_testnet'] };
    expect(phases.combineHomePlans([owner, peer]).mode).to.equal('patch');
    expect(phases.combineHomePlans([owner, { ...peer, veto: true }]).mode).to.equal('off');
    expect(phases.combineHomePlans([owner]).mode).to.equal('off');
    expect(phases.combineHomePlans([owner], true).mode).to.equal('minor');
    expect(phases.combineHomePlans([owner, { ...peer, veto: true }], true).mode).to.equal('off');
  });

  it('should preview package selection without refreshing apt, writing soak state or upgrading', async () => {
    const seenFile = path.join(directory, 'seen.json');
    const updater = {
      ensureRootAccess: sinon.stub().resolves({}),
      refreshAptLists: sinon.stub().rejects(new Error('No network')),
      resolveUpdateCandidate: sinon.stub().resolves({
        state: 'update-available',
        source: 'apt',
        packageVersion: '5.2.1-1',
        installableVersion: '5.2.1',
      }),
      upgradePackage: sinon.stub(),
    };
    const options = { updater, installMethod: { method: INSTALL_METHODS.DEB }, mode: 'patch', seenFile };
    expect((await phases.updatePackage({ ...options, dryRun: true })).outcome).to.equal('soaking');
    expect(updater.refreshAptLists.called).to.equal(false);
    expect(updater.upgradePackage.called).to.equal(false);
    expect(fs.existsSync(seenFile)).to.equal(false);
    expect((await phases.updatePackage(options)).outcome).to.equal('unknown');
  });

  it('should preserve the installer state and report replacement failure', async () => {
    const seenFile = path.join(directory, 'seen.json');
    for (const packageState of ['unapproved', 'unverified', 'uncertain', 'unchanged']) {
      const candidate = {
        state: 'update-available', source: 'apt', packageVersion: '5.2.1-1', installableVersion: '5.2.1',
      };
      state.checkSoak(seenFile, candidate, { now: Date.now() - 6 * 3600000 });
      const result = await phases.updatePackage({
        updater: {
          ensureRootAccess: sinon.stub().resolves({}),
          refreshAptLists: sinon.stub().resolves({ state: 'refreshed' }),
          resolveUpdateCandidate: sinon.stub().resolves(candidate),
          upgradePackage: sinon.stub().rejects(Object.assign(new Error('Installer failed'), { packageState })),
        },
        installMethod: { method: INSTALL_METHODS.DEB },
        mode: 'patch',
        seenFile,
      });
      expect(result).to.include({ outcome: 'failed', packageState, message: 'Installer failed' });
    }
  });

  it('should reauthorize a soaked package before calling the installer', async () => {
    const seenFile = path.join(directory, 'seen.json');
    const candidate = {
      state: 'update-available', source: 'apt', packageVersion: '5.2.1-1', installableVersion: '5.2.1',
    };
    const upgradePackage = sinon.stub().callsFake(async ({ authorizeBeforeLaunch }) => {
      expect(await authorizeBeforeLaunch()).to.equal(null);
      throw Object.assign(new Error('Policy refused launch'), {
        code: 'PACKAGE_LAUNCH_REFUSED', packageState: 'unchanged',
      });
    });
    const authorize = sinon.stub().resolves(null);
    state.checkSoak(seenFile, candidate, { now: Date.now() - 6 * 3600000 });
    const result = await phases.updatePackage({
      updater: {
        ensureRootAccess: sinon.stub().resolves({}),
        refreshAptLists: sinon.stub().resolves({ state: 'refreshed' }),
        resolveUpdateCandidate: sinon.stub().resolves(candidate),
        upgradePackage,
      },
      installMethod: { method: INSTALL_METHODS.DEB },
      mode: 'patch',
      seenFile,
      authorize,
    });
    expect(authorize.calledOnceWithExactly(candidate)).to.equal(true);
    expect(upgradePackage.calledOnce).to.equal(true);
    expect(result.outcome).to.equal('outside-policy');
  });

  it('should limit unattended npm installation to the remaining tick budget', async () => {
    const seenFile = path.join(directory, 'seen.json');
    const candidate = {
      state: 'update-available',
      source: 'npm-registry',
      packageVersion: '5.2.1',
      installableVersion: '5.2.1',
      details: { registryUrl: 'https://registry.npmjs.org/' },
    };
    const upgradePackage = sinon.stub().resolves();
    state.checkSoak(seenFile, candidate, { now: Date.now() - 6 * 3600000 });
    const result = await phases.updatePackage({
      updater: { resolveUpdateCandidate: sinon.stub().resolves(candidate), upgradePackage },
      installMethod: { method: INSTALL_METHODS.NPM },
      mode: 'patch',
      seenFile,
      deadline: Date.now() + 1000,
      authorize: async () => () => {},
    });
    expect(result.outcome).to.equal('upgraded');
    expect(upgradePackage.firstCall.firstArg.installTimeoutMs).to.be.within(1, 1000);
  });

  it('should require final releases even when applying from a prerelease', () => {
    expect(isUpdateWithinPolicy('5.2.0-rc.1', '5.2.0-rc.2', 'major')).to.equal(false);
  });

  it('should apply pending software despite an offline package lookup, but skip off and stopped configs', async () => {
    const stateFile = path.join(directory, state.AUTO_UPDATE_STATE);
    const node = (name, mode) => ({ ...config('testnet', mode), getName: () => name });
    const configs = [node('pending', 'major'), node('stopped', 'major'), node('opted-out', 'off')];
    const listContainers = sinon.stub().resolves([]);
    const container = (service, image) => ({
      Labels: { 'com.docker.compose.service': service }, Image: image,
    });
    listContainers.withArgs(configs[0]).resolves([
      container('core', 'dashpay/dashd:24.0.0'), container('dashmate_helper', 'dashpay/dashmate-helper:0.0.1'),
    ]);
    const runApply = sinon.stub().resolves({ outcome: 'restarted' });
    const packageResult = { outcome: 'unknown', message: 'offline' };

    const tick = await phases.applyUpdates(configs, {
      stateFile, listContainers, runApply, packageResult, dryRun: false,
    });

    expect(runApply.calledOnceWithExactly('pending', undefined)).to.equal(true);
    expect(tick.configs.stopped.outcome).to.equal('not-running');
    expect(Object.hasOwn(tick.configs, 'opted-out')).to.equal(false);
    expect(state.readState(stateFile)).to.include({ installedVersion: DASHMATE_VERSION, outcome: 'unknown' });
  });

  it('should keep interrupted restart guidance for a stopped node after opting out', async () => {
    const stateFile = path.join(directory, state.AUTO_UPDATE_STATE);
    state.recordRestart(stateFile, 'node');
    const runApply = sinon.stub();
    const tick = await phases.applyUpdates([{ ...config('testnet', 'off'), getName: () => 'node' }], {
      stateFile, listContainers: async () => [], runApply, packageResult: { outcome: 'off' }, dryRun: false,
    });
    expect(tick.outcome).to.equal('interrupted-restart');
    expect(state.readState(stateFile).configs.node.message).to.include('dashmate start --config');
    expect(runApply.called).to.equal(false);
  });

  it('should cap individual DKG waits at four hours and share time remaining with later configs', () => {
    const hour = 3600000;
    const deadline = 5 * hour;
    expect(phases.getDkgWaitBudget(deadline, 0)).to.equal(4 * hour);
    expect(phases.getDkgWaitBudget(deadline, 4 * hour)).to.equal(hour);
    expect(phases.getDkgWaitBudget(deadline, 6 * hour)).to.equal(0);
  });

  it('should defer once the shared budget is used and resume at the next config', async () => {
    const stateFile = path.join(directory, state.AUTO_UPDATE_STATE);
    const configs = ['a', 'b', 'c'].map((name) => ({ ...config('testnet', 'major'), getName: () => name }));
    const listContainers = async () => ['core', 'dashmate_helper'].map((service) => ({
      Labels: { 'com.docker.compose.service': service }, Image: 'dashpay/dashmate-helper:0.0.1',
    }));
    let now = 0;
    const runApply = sinon.stub().callsFake(async () => {
      now += 100;
      return { outcome: 'deferred' };
    });
    const options = {
      listContainers,
runApply,
stateFile,
packageResult: { outcome: 'up-to-date' },
dryRun: false,
      deadline: 100,
now: () => now,
    };
    const first = await phases.applyUpdates(configs, options);
    expect(first.outcome).to.equal('deferred');
    expect(runApply.calledOnceWithExactly('a', 100)).to.equal(true);
    expect(state.readState(stateFile).nextConfig).to.equal('b');
    runApply.resetHistory();
    await phases.applyUpdates(configs, { ...options, deadline: 200 });
    expect(runApply.calledOnceWithExactly('b', 200)).to.equal(true);
    expect(state.readState(stateFile).nextConfig).to.equal('c');
  });

  it('should rotate the first restart attempt when every config defers', async () => {
    for (const names of [['a', 'b'], ['a', 'b', 'c']]) {
      const stateFile = path.join(directory, `state-${names.length}.json`);
      const configs = names.map((name) => ({ ...config('testnet', 'major'), getName: () => name }));
      const firstAttempts = [];
      const options = {
        stateFile,
        listContainers: async () => ['core', 'dashmate_helper'].map((service) => ({
          Labels: { 'com.docker.compose.service': service }, Image: 'dashpay/dashmate-helper:0.0.1',
        })),
        packageResult: { outcome: 'up-to-date' },
        dryRun: false,
      };
      for (let tick = 0; tick < 3; tick += 1) {
        const runApply = sinon.stub().resolves({ outcome: 'deferred' });
        await phases.applyUpdates(configs, { ...options, runApply });
        firstAttempts.push(runApply.firstCall.firstArg);
        expect(state.readState(stateFile).nextConfig).to.equal(names[(tick + 1) % names.length]);
      }
      expect(firstAttempts).to.deep.equal(names.length === 2 ? ['a', 'b', 'a'] : ['a', 'b', 'c']);
    }
  });

  it('should let a restart finish after lock loss without starting another or replacing the next tick’s status', async () => {
    const stateFile = path.join(directory, 'state.json');
    const configs = ['a', 'b'].map((name) => ({ ...config('testnet', 'major'), getName: () => name }));
    const cancellation = new AbortController();
    let finishedRestart = false;
    const nextTickState = { outcome: 'up-to-date', mode: 'patch' };
    const runApply = sinon.stub().callsFake(async () => {
      cancellation.abort(new Error('Lost the automatic update lock.'));
      state.writeState(stateFile, nextTickState);
      await Promise.resolve();
      finishedRestart = true;
      return { outcome: 'restarted' };
    });
    await expect(phases.applyUpdates(configs, {
      stateFile,
      listContainers: async () => ['core', 'dashmate_helper'].map((service) => ({
        Labels: { 'com.docker.compose.service': service }, Image: 'dashpay/dashmate-helper:0.0.1',
      })),
      runApply,
      signal: cancellation.signal,
      packageResult: { outcome: 'up-to-date' },
      dryRun: false,
    })).to.be.rejectedWith('Lost the automatic update lock');
    expect(runApply.calledOnce).to.equal(true);
    expect(finishedRestart).to.equal(true);
    expect(state.readState(stateFile)).to.deep.equal(nextTickState);
  });

  it('should retain interrupted restart until all expected replicas are running', async () => {
    const stateFile = path.join(directory, state.AUTO_UPDATE_STATE);
    state.recordRestart(stateFile, 'node');
    const configs = [{ ...config('testnet', 'patch'), getName: () => 'node' }];
    const verifyRecovered = sinon.stub().resolves(false);
    const tick = await phases.applyUpdates(configs, {
      stateFile,
      listContainers: async () => ['core', 'dashmate_helper'].map((service) => ({
        Labels: { 'com.docker.compose.service': service }, Image: `dashpay/dashmate-helper:${DASHMATE_VERSION}`,
      })),
      verifyRecovered,
packageResult: { outcome: 'up-to-date' },
dryRun: false,
    });
    expect(tick.configs.node.outcome).to.equal('interrupted-restart');
    expect(tick.configs.node.message).to.include('dashmate restart --config');
    expect(verifyRecovered.calledOnce).to.equal(true);
  });

  it('should defer stalled Docker discovery at the tick deadline', async () => {
    const stateFile = path.join(directory, 'state.json');
    const configs = [{ ...config('testnet', 'patch'), getName: () => 'node' }];
    const runApply = sinon.stub();
    const tick = await phases.applyUpdates(configs, {
      stateFile,
listContainers: () => new Promise(() => {}),
runApply,
      deadline: Date.now() + 10,
      packageResult: { outcome: 'up-to-date' },
      dryRun: false,
    });
    expect(tick.outcome).to.equal('deferred');
    expect(tick.nextConfig).to.equal('node');
    expect(runApply.called).to.equal(false);
  }).timeout(200);

  it('should clear a recovered older target and allow the next update', async () => {
    const stateFile = path.join(directory, 'state.json');
    state.recordRestart(stateFile, 'node', { targetVersion: '0.0.1', expectedReplicas: { core: 1, gateway: 1 } });
    const configs = [{ ...config('testnet', 'major'), getName: () => 'node' }];
    const runApply = sinon.stub().resolves({ outcome: 'restarted' });
    const tick = await phases.applyUpdates(configs, {
      stateFile,
      listContainers: async () => ['core', 'dashmate_helper'].map((service) => ({
        Labels: { 'com.docker.compose.service': service }, Image: 'dashpay/dashmate-helper:0.0.1',
      })),
      verifyRecovered: async (snapshot, containers, signal, expectedReplicas) => {
        expect(expectedReplicas).to.deep.equal({ core: 1, gateway: 1 });
        return true;
      },
      runApply,
      packageResult: { outcome: 'up-to-date' },
      dryRun: false,
    });
    expect(runApply.calledOnce).to.equal(true);
    expect(tick.configs.node.outcome).to.equal('restarted');
  });

  it('should roll an unreadable running helper into the tick outcome', async () => {
    const tick = await phases.applyUpdates([{ ...config('testnet', 'patch'), getName: () => 'node' }], {
      stateFile: path.join(directory, state.AUTO_UPDATE_STATE),
      listContainers: async () => [{ Labels: { 'com.docker.compose.service': 'core' } }],
      packageResult: { outcome: 'up-to-date' },
      dryRun: false,
    });
    expect(tick.outcome).to.equal('unknown');
  });
});
