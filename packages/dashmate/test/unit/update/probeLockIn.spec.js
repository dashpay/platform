import { execFileSync } from 'node:child_process';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import sinon from 'sinon';
import { applyDecision, applyUpdates, joinObservations, planUpdate } from '../../../src/update/autoUpdatePhases.js';
import probeLockIn, { driveSettings } from '../../../src/update/probeLockIn.js';

describe('local Drive probe', () => {
  const dashmateVersion = '5.2.0';
  const image = `sha256:${'a'.repeat(64)}`;
  const lockIn = { latest: 16, nextEpoch: 17 };
  const info = {
    Id: 'a',
    Image: image,
    Config: { Env: ['NETWORK=testnet', 'CHAIN_ID=devnet'] },
    State: { StartedAt: 'now' },
    NetworkSettings: { Networks: { bridge: { IPAddress: '172.16.0.2' } } },
  };
  function fixture() {
    const inspect = sinon.stub().resolves(info);
    const docker = { listContainers: async () => [{ Id: 'a' }], getContainer: () => ({ inspect }) };
    const query = sinon.stub().resolves(lockIn);
    const probe = (settings) => probeLockIn({ docker, project: 'dashmate_node', network: 'testnet', ...settings }, {
      query, sleep: async () => {},
    });
    return { query, inspect, probe, docker };
  }

  const config = (mode = 'on-lock-in') => ({
    getName: () => 'node',
    getStored: () => null,
    get: (key) => ({ network: 'testnet', 'dashmate.autoUpdate.mode': mode, 'platform.enable': true }[key]),
  });
  const row = {
    network: 'testnet',
    project: 'node',
    chainId: null,
    driveImage: image,
    lockIn,
    chainNextEpoch: 17,
    observedAt: 100,
  };

  it('should handle a config whose genesis has no chain ID', () => {
    const node = config();
    const { get } = node;
    const chain = 'platform.drive.tenderdash.genesis.chain_id';
    node.has = (key) => key !== chain;
    node.get = (key) => {
      if (!node.has(key)) { throw new Error('Invalid option path'); }
      return get(key);
    };
    expect(driveSettings(node, 'node').chainId).to.equal(null);
  });

  it('should close the gRPC channel and print just the plan after a refused call', () => {
    const module = new URL('../../../src/update/probeLockIn.js', import.meta.url).href;
    const output = execFileSync(process.execPath, ['--input-type=module', '--eval', `
      import api from '@dashevo/dapi-grpc';
      import probe from ${JSON.stringify(module)};
      import assert from 'node:assert/strict';
      let now = Date.now();
      Date.now = () => now;
      const remaining = [];
      let calls = 0;
      api.v0.PlatformPromiseClient = class {
        constructor(address, credentials, options) {
          now += 330;
          assert.equal(address, 'http://172.16.0.2:26670');
          assert.equal(credentials, undefined);
          assert.equal(options['grpc.enable_http_proxy'], 0);
          const timer = setInterval(() => {}, 1000);
          this.client = { close: () => clearInterval(timer) };
        }
        async getStatus(request, headers, { deadline }) {
          assert.ok(request.getV0());
          assert.ok(deadline instanceof Date);
          remaining.push(deadline - Date.now());
          if (++calls === 1) { throw new Error('refused'); }
          const drive = { getLatest: () => 16, getNextEpoch: () => 17 };
          const version = { getProtocol: () => ({ getDrive: () => drive }) };
          return { getV0: () => ({ getVersion: () => version }) };
        }
      };
      const docker = {
        listContainers: async () => [{ Id: 'a' }],
        getContainer: () => ({ inspect: async () => (${JSON.stringify(info)}) }),
      };
      const result = await probe({ docker, project: 'node', network: 'testnet' }, { sleep: async () => {} });
      assert.deepEqual(remaining, [2000, 2000]);
      process.stdout.write(JSON.stringify(result));
    `], { timeout: 5000 });
    expect(JSON.parse(output)).to.deep.equal({ driveImage: image, lockIn });
  }).timeout(6000);

  it('should keep a saved observation when the probe expires in Docker and apply cannot inspect', async function it() {
    const { docker, inspect, query } = fixture();
    const timeout = new AbortController();
    const timer = this.sinon.stub(AbortSignal, 'timeout').returns(timeout.signal);
    docker.listContainers = sinon.stub().resolves([{ Id: 'a' }]);
    docker.listContainers.onSecondCall().callsFake(() => {
      timeout.abort();
      return new Promise(() => {});
    });
    inspect.onSecondCall().resolves({ ...info, State: { StartedAt: 'later' } });
    const saved = {
      node: {
        project: 'node',
        network: row.network,
        chainId: null,
        driveImage: image,
        observedAt: 100,
        ...lockIn,
      },
    };
    const listContainers = async () => ['core', 'dashmate_helper'].map((service) => ({
      Labels: { 'com.docker.compose.service': service },
      Image: 'dashpay/dashmate-helper:4.0.0',
    }));
    const { rows } = await planUpdate([config()], listContainers, {
      docker,
      saved,
      probe: (settings) => probeLockIn(settings, { query, sleep: async () => {} }),
    });
    timer.restore();
    expect(docker.listContainers.callCount).to.equal(2);
    expect(rows[0].lockIn).to.deep.equal(lockIn);
    expect(rows[0].observedAt).to.equal(100);
    const dir = fs.mkdtempSync(path.join(os.tmpdir(), 'silent-drive-'));
    try {
      const stateFile = path.join(dir, 'state.json');
      fs.writeFileSync(stateFile, JSON.stringify({ lockIn: saved }));
      const options = {
        dashmateVersion,
        stateFile,
        docker,
        listContainers,
        lock: { protocolVersion: 17 },
        observations: { node: { ...rows[0], chainNextEpoch: 17 } },
        packageResult: { outcome: 'up-to-date' },
        runApply: sinon.stub().resolves({ outcome: 'deferred' }),
      };
      await applyUpdates([config()], options);
      expect(options.runApply.calledOnce).to.equal(true);
      expect(JSON.parse(fs.readFileSync(stateFile)).lockIn).to.deep.equal(saved);
      inspect.onCall(3).rejects(new Error('Docker busy'));
      await applyUpdates([config()], options);
      expect(JSON.parse(fs.readFileSync(stateFile)).lockIn).to.deep.equal(saved);
      await applyUpdates([config()], { ...options, observations: {} });
      expect(JSON.parse(fs.readFileSync(stateFile)).lockIn).to.deep.equal(saved);
      const offline = sinon.stub().rejects(new Error('Docker is unavailable'));
      await applyUpdates([config()], { ...options, listContainers: offline });
      expect(JSON.parse(fs.readFileSync(stateFile)).lockIn).to.deep.equal(saved);
      inspect.resolves({ ...info, Image: `sha256:${'b'.repeat(64)}` });
      await applyUpdates([config()], options);
      expect(JSON.parse(fs.readFileSync(stateFile)).lockIn).to.deep.equal({});
      for (const entry of [{ driveImage: `sha256:${'b'.repeat(64)}` }, { reason: 'other-chain' }]) {
        fs.writeFileSync(stateFile, JSON.stringify({ lockIn: saved }));
        await applyUpdates([config()], { ...options, observations: { node: entry } });
        expect(JSON.parse(fs.readFileSync(stateFile)).lockIn).to.deep.equal({});
      }
      expect(options.runApply.calledOnce).to.equal(true);
    } finally {
      fs.rmSync(dir, { recursive: true, force: true });
    }
  });

  it('should discard stale observations in the plan, under lease and at apply', async () => {
    const { docker } = fixture();
    const plan = async (node) => (await planUpdate([config()], async () => [{}], {
      docker,
      saved: { node },
      probe: async () => ({ driveImage: image, lockIn: null, reason: 'silent' }),
    })).rows[0];
    expect((await plan({ ...row, ...lockIn })).lockIn).to.deep.equal(lockIn);
    for (const changed of [{ driveImage: 'other' }, { chainId: 'new' }, { network: 'mainnet' }, { project: 'other' }]) {
      const previous = { ...row, ...changed };
      expect((await plan({ ...previous, ...lockIn })).lockIn).to.equal(null);
      expect(joinObservations([row], [previous])[0].lockIn).to.equal(null);
      const decision = await applyDecision(config(), 'node', previous, docker, undefined, '4.0.0', {
        lock: { protocolVersion: 17 }, dashmateVersion,
      });
      expect(decision.allowed).to.equal(false);
      expect(decision.recovering).to.deep.equal([]);
    }
  });

  it('should recover after installation and deferral only if the node needs the new protocol', async () => {
    const { docker } = fixture();
    const decision = (entry, lock, mode, version = '4.0.0') => (
      applyDecision(config(mode), 'node', entry, docker, undefined, version, { lock, dashmateVersion })
    );
    const lock = { protocolVersion: 17 };
    expect((await decision(row, lock)).recovering).to.deep.equal(['drive_abci', 'drive_tenderdash']);
    expect((await decision(row, lock, 'all', dashmateVersion)).outcome).to.equal('drive-outdated');
    for (const mode of ['all', 'patches', 'on-lock-in']) {
      expect((await decision(row, { ...lock, unattended: false }, mode)).allowed).to.equal(false);
      expect((await decision(null, lock, mode)).recovering).to.deep.equal([]);
      expect((await decision(row, { protocolVersion: 16 }, mode)).recovering).to.deep.equal([]);
      const current = { ...row, lockIn: { latest: 17, nextEpoch: 17 } };
      expect((await decision(current, lock, mode)).recovering).to.deep.equal([]);
    }
    const dir = fs.mkdtempSync(path.join(os.tmpdir(), 'drive-cache-'));
    try {
      const stateFile = path.join(dir, 'state.json');
      const runApply = sinon.stub().resolves({ outcome: 'deferred' });
      const options = {
        dashmateVersion,
        docker,
        lock,
        stateFile,
        runApply,
        packageResult: { outcome: 'up-to-date' },
        observations: { node: { ...row, lockIn: { latest: 16, nextEpoch: 16 } } },
        listContainers: async () => ['core', 'dashmate_helper'].map((service) => ({
          Labels: { 'com.docker.compose.service': service },
          Image: 'dashpay/dashmate-helper:4.0.0',
        })),
      };
      await applyUpdates([config()], { ...options, dryRun: true });
      expect(fs.existsSync(stateFile)).to.equal(false);
      await applyUpdates([config()], options);
      await applyUpdates([config()], options);
      expect(runApply.callCount).to.equal(2);
      await applyUpdates([config()], { ...options, deadline: Date.now() - 1 });
      expect(JSON.parse(fs.readFileSync(stateFile)).lockIn.node.nextEpoch).to.equal(16);
      await applyUpdates([config()], { ...options, lock: { ...lock, unattended: false } });
      expect(runApply.callCount).to.equal(2);
    } finally {
      fs.rmSync(dir, { recursive: true, force: true });
    }
  });

  it('should ignore wrong or missing chain settings before asking Drive', async () => {
    const { probe, query, inspect } = fixture();
    for (const settings of [{ network: 'mainnet' }, { chainId: 'old' }]) {
      expect((await probe(settings)).reason).to.equal('other-chain');
    }
    inspect.resolves({ ...info, Config: { Env: ['NETWORK=testnet'] } });
    expect((await probe()).reason).to.equal('other-chain');
    expect(query.called).to.equal(false);
  });

  it('should retry refused, replaced, restarted and moved containers and reject zero versions', async () => {
    const { probe, query, inspect } = fixture();
    query.onFirstCall().rejects(new Error('refused'));
    inspect.onCall(2).resolves({ ...info, Id: 'other' });
    inspect.onCall(4).resolves({ ...info, State: { StartedAt: 'later' } });
    inspect.onCall(6).resolves({ ...info, NetworkSettings: { Networks: { bridge: { IPAddress: '172.16.0.3' } } } });
    query.onCall(4).resolves({ latest: 16, nextEpoch: 0 });
    expect(await probe()).to.deep.equal({ driveImage: image, lockIn });
    expect(query.callCount).to.equal(6);
    expect((await probe({ budgetMs: 0 })).lockIn).to.equal(null);
  });
});
