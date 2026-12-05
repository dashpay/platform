import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import sinon from 'sinon';
import * as scheduler from '../../../src/update/autoUpdateScheduler.js';
import * as state from '../../../src/update/autoUpdateState.js';
import * as supervisor from '../../../src/update/autoUpdateSupervisor.js';
import * as phases from '../../../src/update/autoUpdatePhases.js';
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
    expect(state.checkSoak(file, first, { now, nested: true })).to.equal(false);
    expect(state.checkSoak(file, first, { now: now + sixHours - 1, nested: true })).to.equal(false);
    expect(state.checkSoak(file, first, { now: now + sixHours, nested: true })).to.equal(true);
    const next = { ...first, packageVersion: '5.2.1-2' };
    expect(state.checkSoak(file, next, { now: now + sixHours, dryRun: true, nested: true })).to.equal(false);
    expect(state.readState(file).seen).to.deep.equal({ ...first, firstSeenAt: now });
    expect(state.checkSoak(file, next, { now: now + sixHours, nested: true })).to.equal(false);
    expect(state.readState(file).seen).to.deep.equal({ ...next, firstSeenAt: now + sixHours });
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
    const execute = sinon.stub().resolves('alias:x:0:0::/root:/bin/sh\n');
    await expect(supervisor.lookupUser('-root', execute)).to.be.rejectedWith('username');
    expect(execute.called).to.equal(false);
    await expect(supervisor.lookupUser('alias', execute)).to.be.rejectedWith('account');
    execute.rejects(new Error('not found'));
    await expect(supervisor.lookupUser('absent', execute)).to.be.rejectedWith('account');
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
    for (const stdout of ['patch\n\n', 'anything patch', 'patch minor', ' patch']) {
      expect(() => supervisor.readPlanMode(stdout)).to.throw('plan');
    }
    expect(supervisor.readPlanMode('patch\n')).to.equal('patch');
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

    expect(runApply.calledOnceWithExactly('pending')).to.equal(true);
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
    expect(state.readState(stateFile).configs.node.message).to.include('dashmate start');
    expect(runApply.called).to.equal(false);
  });
});
