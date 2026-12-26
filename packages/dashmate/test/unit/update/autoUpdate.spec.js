import childProcess from 'node:child_process';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { promisify } from 'node:util';
import sinon from 'sinon';
import * as state from '../../../src/update/autoUpdateState.js';
import * as supervisor from '../../../src/update/autoUpdateSupervisor.js';
import * as phases from '../../../src/update/autoUpdatePhases.js';
import { isUpdateWithinScope } from '../../../src/update/autoUpdatePolicy.js';

describe('auto-update', () => {
  // A final release: automatic updates never move a node to a prerelease, which the package may be.
  const dashmateVersion = '5.2.0';
  const applyUpdates = (configs, options) => phases.applyUpdates(configs, { dashmateVersion, ...options });
  let directory;
  beforeEach(() => {
    directory = fs.mkdtempSync(path.join(os.tmpdir(), 'dashmate-auto-update-'));
  });
  afterEach(() => fs.rmSync(directory, { recursive: true, force: true }));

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
    expect(await supervisor.lookupUser('ubuntu', execute)).to.deep.equal({ name: 'ubuntu', home: '/home/ubuntu', uid: 1000, gid: 1000 });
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
    for (const plan of ['patches', { mode: 'patches' }, { mode: 'bad', veto: false, unknown: false, projects: [], foreign: [] }]) {
      expect(() => supervisor.readHomePlan(JSON.stringify(plan))).to.throw('plan');
    }
    const plan = {
      mode: 'patches',
      veto: false,
      unknown: false,
      projects: ['dashmate_a_testnet'],
      foreign: [],
      rows: [{ mode: 'patches',
        project: 'dashmate_a_testnet',
        config: 'testnet',
        network: 'testnet',
        chainId: null,
        driveImage: null,
        lockIn: null,
        lockInApplies: false }],
    };
    expect(() => supervisor.readHomePlan(JSON.stringify({ ...plan, rows: Array(65).fill(plan.rows[0]) }))).to.throw('plan');
    const extra = { ...plan.rows[0], chainNextEpoch: 22 };
    expect(() => supervisor.readHomePlan(JSON.stringify({ ...plan, rows: [extra] }))).to.throw('plan');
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
    const failure = { mode: 'patches', packageResult: { outcome: 'failed', packageState: 'unapproved' } };
    await record(failure);
    expect(JSON.parse(fs.readFileSync(output, 'utf8'))).to.deep.equal(failure);
  });

  it('should keep a delegated config lease until the supervisor closes its control pipe', async () => {
    const output = path.join(directory, 'released');
    const plan = {
      mode: 'off', veto: false, unknown: false, foreign: [], projects: [], rows: [],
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

  // The shell and its child both ignore the stop signal and keep the pipes open, as a process stuck on a mount does.
  // It lets go of the error stream, which it shares with this test and not with the supervisor.
  const stuck = "exec 2>/dev/null; trap '' TERM; sleep 8 & wait; wait";
  [
    ['planning', 'runPlan(helper, { signal })', 'gave up'],
    ['taking a lease', 'startLeaseHolder(helper, { signal })', 'gave up'],
    ['releasing a lease', '(await startLeaseHolder(ready)).release()', 'did not finish cleanly'],
  ].forEach(([stage, call, expected]) => {
    it(`should be able to exit while a helper is stuck ${stage}`, async () => {
      const supervisorModule = new URL('../../../src/update/autoUpdateSupervisor.js', import.meta.url).href;
      const plan = JSON.stringify({
        mode: 'off', veto: false, unknown: false, foreign: [], projects: [], rows: [],
      });
      const { stdout } = await promisify(childProcess.execFile)(process.execPath, ['--input-type=module', '--eval', `
        import { runPlan, startLeaseHolder } from ${JSON.stringify(supervisorModule)};
        const wait = globalThis.setTimeout;
        globalThis.setTimeout = (run, delay) => wait(run, Math.min(delay, 1000));
        const controller = new AbortController();
        const { signal } = controller;
        wait(() => controller.abort(new Error('gave up')), 200).unref();
        const helper = { file: '/bin/sh', args: ['-c', ${JSON.stringify(stuck)}] };
        const ready = { file: '/bin/sh', args: ['-c', ${JSON.stringify(`echo "$1"; ${stuck}`)}, 'sh', ${JSON.stringify(plan)}] };
        const started = Date.now();
        process.on('exit', () => console.log(Date.now() - started));
        await (async () => ${call})().catch((error) => console.log(error.message));
      `]);
      const [message, elapsed] = stdout.trim().split('\n');
      expect(message).to.include(expected);
      expect(Number(elapsed)).to.be.below(5000);
    });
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
    getName: () => network,
    get: (key) => ({ network, 'dashmate.autoUpdate.mode': mode }[key]),
  });

  it('should count only running nodes and abstain on custom images, builds and Core-only defaults', async () => {
    const nodes = ['mainnet', 'testnet', 'base', 'local'].map((name) => ({
      getName: () => name,
      getStored: () => null,
      get: (key) => ({
        network: name === 'base' ? 'mainnet' : name,
        'platform.enable': true,
        'dashmate.autoUpdate.mode': name === 'mainnet' ? 'patches' : 'on-lock-in',
      }[key]),
    }));
    const running = new Set(['mainnet']);
    const plan = () => phases.planUpdate(nodes, async (node) => (running.has(node.getName()) ? [{}] : []));
    expect((await plan()).mode).to.equal('patches');
    running.add('testnet');
    expect((await plan()).mode).to.equal('on-lock-in');
    nodes[1].getStored = () => 'custom';
    expect((await plan()).mode).to.equal('patches');
    nodes[1] = config('testnet', 'on-lock-in');
    expect((await plan()).mode).to.equal('patches');
  });

  it('should plan the strictest enrolled mode, veto a running off node and fail closed without Docker', async () => {
    const off = config('mainnet', 'off');
    const configs = [config('mainnet', 'all'), config('testnet', 'patches'), config('local', 'all'), off];
    const containers = sinon.stub().resolves([{ State: 'running' }]);
    containers.withArgs(sinon.match.same(off)).resolves([]);
    expect((await phases.planUpdate(configs, containers)).mode).to.equal('patches');
    expect(containers.calledWith(off)).to.equal(true);
    containers.resetBehavior();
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
    const owner = { mode: 'all', veto: false, projects: ['dashmate_a_testnet'], foreign: ['dashmate_b_mainnet'] };
    const peer = { mode: 'patches', veto: false, projects: ['dashmate_b_mainnet'], foreign: ['dashmate_a_testnet'] };
    expect(phases.combineHomePlans([owner, peer]).mode).to.equal('patches');
    expect(phases.combineHomePlans([owner, { ...peer, veto: true }]).mode).to.equal('off');
    expect(phases.combineHomePlans([owner]).mode).to.equal('off');
    expect(phases.combineHomePlans([owner], true).mode).to.equal('all');
    expect(phases.combineHomePlans([owner, { ...peer, veto: true }], true).mode).to.equal('off');
  });

  it('should require final releases even when applying from a prerelease', () => {
    expect(isUpdateWithinScope('5.2.0-rc.1', '5.2.0-rc.2', 'major')).to.equal(false);
  });

  it('should report off and omit stopped presets when only the opted-out node runs', async () => {
    const stateFile = path.join(directory, state.AUTO_UPDATE_STATE);
    const preset = { ...config('testnet', 'on-lock-in'), getStored: () => null };
    const tick = await applyUpdates([config('mainnet', 'off'), preset], {
      stateFile,
      listContainers: async (node) => (node === preset ? [] : [{}]),
      packageResult: { outcome: 'off' },
    });
    expect(tick).to.include({ mode: 'off', outcome: 'off' });
    expect(state.readState(stateFile).configs).to.deep.equal({});
  });

  it('should apply pending software despite an offline package lookup, but skip off and stopped configs', async () => {
    const stateFile = path.join(directory, state.AUTO_UPDATE_STATE);
    const node = (name, mode) => ({ ...config('testnet', mode), getName: () => name });
    const configs = [node('pending', 'all'), node('stopped', 'all'), node('opted-out', 'off')];
    const listContainers = sinon.stub().resolves([]);
    const container = (service, image) => ({
      Labels: { 'com.docker.compose.service': service }, Image: image,
    });
    listContainers.withArgs(configs[0]).resolves([
      container('core', 'dashpay/dashd:24.0.0'), container('dashmate_helper', 'dashpay/dashmate-helper:0.0.1'),
    ]);
    const runApply = sinon.stub().resolves({ outcome: 'restarted' });
    const packageResult = { outcome: 'unknown', message: 'offline' };

    const tick = await applyUpdates(configs, {
      stateFile, listContainers, runApply, packageResult, dryRun: false,
    });

    expect(runApply.calledOnceWithExactly('pending', undefined)).to.equal(true);
    expect(tick.configs.stopped.outcome).to.equal('not-running');
    expect(Object.hasOwn(tick.configs, 'opted-out')).to.equal(false);
    expect(state.readState(stateFile)).to.include({ installedVersion: dashmateVersion, outcome: 'unknown' });
  });

  it('should not restart a node onto a prerelease', async () => {
    const runApply = sinon.stub();
    const tick = await applyUpdates([{ ...config('testnet', 'all'), getName: () => 'node' }], {
      dashmateVersion: '5.2.0-rc.1',
      stateFile: path.join(directory, state.AUTO_UPDATE_STATE),
      listContainers: async () => ['core', 'dashmate_helper'].map((service) => ({
        Labels: { 'com.docker.compose.service': service }, Image: 'dashpay/dashmate-helper:0.0.1',
      })),
      runApply,
      packageResult: { outcome: 'up-to-date' },
      dryRun: false,
    });
    expect(runApply.called).to.equal(false);
    expect(tick.configs.node.outcome).to.equal('outside-policy');
  });

  it('should keep interrupted restart guidance for a stopped node after opting out', async () => {
    const stateFile = path.join(directory, state.AUTO_UPDATE_STATE);
    state.recordRestart(stateFile, 'node');
    const runApply = sinon.stub();
    const tick = await applyUpdates([{ ...config('testnet', 'off'), getName: () => 'node' }], {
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
    const configs = ['a', 'b', 'c'].map((name) => ({ ...config('testnet', 'all'), getName: () => name }));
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
    const first = await applyUpdates(configs, options);
    expect(first.outcome).to.equal('deferred');
    expect(runApply.calledOnceWithExactly('a', 100)).to.equal(true);
    expect(state.readState(stateFile).nextConfig).to.equal('b');
    runApply.resetHistory();
    await applyUpdates(configs, { ...options, deadline: 200 });
    expect(runApply.calledOnceWithExactly('b', 200)).to.equal(true);
    expect(state.readState(stateFile).nextConfig).to.equal('c');
  });

  it('should rotate the first restart attempt when every config defers', async () => {
    for (const names of [['a', 'b'], ['a', 'b', 'c']]) {
      const stateFile = path.join(directory, `state-${names.length}.json`);
      const configs = names.map((name) => ({ ...config('testnet', 'all'), getName: () => name }));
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
        await applyUpdates(configs, { ...options, runApply });
        firstAttempts.push(runApply.firstCall.firstArg);
        expect(state.readState(stateFile).nextConfig).to.equal(names[(tick + 1) % names.length]);
      }
      expect(firstAttempts).to.deep.equal(names.length === 2 ? ['a', 'b', 'a'] : ['a', 'b', 'c']);
    }
  });

  it('should let a restart finish after lock loss without starting another or replacing the next tick’s status', async () => {
    const stateFile = path.join(directory, 'state.json');
    const configs = ['a', 'b'].map((name) => ({ ...config('testnet', 'all'), getName: () => name }));
    const cancellation = new AbortController();
    let finishedRestart = false;
    const nextTickState = { outcome: 'up-to-date', mode: 'patches' };
    const runApply = sinon.stub().callsFake(async () => {
      cancellation.abort(new Error('Lost the automatic update lock.'));
      state.writeState(stateFile, nextTickState);
      await Promise.resolve();
      finishedRestart = true;
      return { outcome: 'restarted' };
    });
    await expect(applyUpdates(configs, {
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
    state.recordRestart(stateFile, 'node', { targetVersion: dashmateVersion });
    const configs = [{ ...config('testnet', 'patches'), getName: () => 'node' }];
    const verifyRecovered = sinon.stub().resolves(false);
    const tick = await applyUpdates(configs, {
      stateFile,
      listContainers: async () => ['core', 'dashmate_helper'].map((service) => ({
        Labels: { 'com.docker.compose.service': service }, Image: `dashpay/dashmate-helper:${dashmateVersion}`,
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
    const configs = [{ ...config('testnet', 'patches'), getName: () => 'node' }];
    const runApply = sinon.stub();
    const tick = await applyUpdates(configs, {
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
    const configs = [{ ...config('testnet', 'all'), getName: () => 'node' }];
    const runApply = sinon.stub().resolves({ outcome: 'restarted' });
    const tick = await applyUpdates(configs, {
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
    const tick = await applyUpdates([{ ...config('testnet', 'patches'), getName: () => 'node' }], {
      stateFile: path.join(directory, state.AUTO_UPDATE_STATE),
      listContainers: async () => [{ Labels: { 'com.docker.compose.service': 'core' } }],
      packageResult: { outcome: 'up-to-date' },
      dryRun: false,
    });
    expect(tick.outcome).to.equal('unknown');
  });
});
