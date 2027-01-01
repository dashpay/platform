import getBaseConfigFactory from '../../../configs/defaults/getBaseConfigFactory.js';
import getLocalConfigFactory from '../../../configs/defaults/getLocalConfigFactory.js';
import getMainnetConfigFactory from '../../../configs/defaults/getMainnetConfigFactory.js';
import getTestnetConfigFactory from '../../../configs/defaults/getTestnetConfigFactory.js';
import getConfigFileMigrationsFactory from '../../../configs/getConfigFileMigrationsFactory.js';
import migrateConfigFileFactory from '../../../src/config/configFile/migrateConfigFileFactory.js';
import Config from '../../../src/config/Config.js';
import InvalidOptionError from '../../../src/config/errors/InvalidOptionError.js';
import { DEFAULT_INITIAL_PROTOCOL_VERSION } from '../../../src/constants.js';
import renderServiceTemplatesFactory from '../../../src/templates/renderServiceTemplatesFactory.js';
import renderTemplateFactory from '../../../src/templates/renderTemplateFactory.js';
import deriveTenderdashNodeId from '../../../src/tenderdash/deriveTenderdashNodeId.js';
import generateTenderdashNodeKey from '../../../src/tenderdash/generateTenderdashNodeKey.js';

describe('Tenderdash config template', () => {
  const render = renderServiceTemplatesFactory(renderTemplateFactory());
  const configPath = 'platform/drive/tenderdash/config.toml';

  const genesisPath = 'platform/drive/tenderdash/genesis.json';
  const getBaseConfig = getBaseConfigFactory();
  const tenderdashPath = 'platform.drive.tenderdash';
  const anchor = {
    height: 500,
    hash: 'ab'.repeat(32),
    partsTotal: 2,
    partsHash: 'cd'.repeat(32),
    stateId: 'ef'.repeat(32),
  };

  it('should use the Tenderdash 3.0.0-dev.1 image and retain all witnesses by default', () => {
    const config = getBaseConfig();
    expect(config.get(`${tenderdashPath}.docker.image`)).to.equal('dashpay/tenderdash:3.0.0-dev.1');
    expect(config.get(`${tenderdashPath}.storage`)).to.deep.equal({
      sidecarPruning: false,
      sidecarRetention: 0,
    });
    expect(config.get(`${tenderdashPath}.p2p.witnessArchivePeers`)).to.deep.equal([]);
    expect(config.get(`${tenderdashPath}.witnessTrustAnchor`)).to.equal(null);

    const toml = render(config)[configPath];
    // Tenderdash 3 reads these storage options from the root table and the archive list from [p2p].
    const root = toml.split('\n[abci]')[0];
    const p2p = toml.split('\n[p2p]')[1].split('\n[mempool]')[0];
    expect(root.split('\n')).to.include.members(['sidecar-pruning = false', 'sidecar-retention = 0']);
    expect(p2p.split('\n')).to.include('witness-archive-peers = ""');
    expect(toml).not.to.include('[witness-trust-anchor]');
  });

  for (const [name, config] of [
    ['base', getBaseConfig()],
    ['local', getLocalConfigFactory(getBaseConfig)()],
    ['testnet', getTestnetConfigFactory(null, getBaseConfig)()],
    ['mainnet', getMainnetConfigFactory(null, getBaseConfig)()],
  ]) {
    it(`should check a refused transaction again when it is resent to a ${name} node`, () => {
      const mempool = render(config)[configPath].split('\n[mempool]')[1].split('\n[')[0];

      // Some refusals end: a pause, a shielded pool below its minimum, a Core height not seen yet.
      expect(mempool.split('\n')).to.include('keep-invalid-txs-in-cache = false');
    });
  }

  it('should accept saved configs without witness settings and render safe defaults', () => {
    const options = getBaseConfig().getStoredOptions();
    const { tenderdash } = options.platform.drive;
    delete tenderdash.storage;
    delete tenderdash.p2p.witnessArchivePeers;
    delete tenderdash.witnessTrustAnchor;

    const config = new Config('old-node', options);
    const lines = render(config)[configPath].split('\n');
    expect(lines).to.include.members([
      'sidecar-pruning = false',
      'sidecar-retention = 0',
      'witness-archive-peers = ""',
    ]);
    expect(lines).not.to.include('[witness-trust-anchor]');
    config.set(`${tenderdashPath}.storage.sidecarRetention`, 1200);
    expect(render(config)[configPath].split('\n')).to.include('sidecar-retention = 1200');
  });

  it('should validate and render operator witness settings with a custom Tenderdash image', () => {
    const config = getBaseConfig();
    config.set(`${tenderdashPath}.docker.image`, 'operator/tenderdash:segwit');
    config.set(`${tenderdashPath}.storage`, { sidecarPruning: true, sidecarRetention: 1200 });
    config.set(`${tenderdashPath}.p2p.witnessArchivePeers`, [
      { id: 'a'.repeat(40), host: 'archive.example.org', port: 26656 },
      { id: 'b'.repeat(40), host: '192.0.2.1', port: 26657 },
    ]);
    config.set(`${tenderdashPath}.witnessTrustAnchor`, anchor);

    const lines = render(config)[configPath].split('\n');
    expect(lines).to.include.members([
      'sidecar-pruning = true',
      'sidecar-retention = 1200',
      `witness-archive-peers = "${'a'.repeat(40)}@archive.example.org:26656,${'b'.repeat(40)}@192.0.2.1:26657"`,
    ]);
    expect(lines.slice(lines.indexOf('[witness-trust-anchor]')).filter(Boolean)).to.deep.equal([
      '[witness-trust-anchor]',
      'height = 500',
      `hash = "${anchor.hash}"`,
      'parts-total = 2',
      `parts-hash = "${anchor.partsHash}"`,
      `state-id = "${anchor.stateId}"`,
    ]);
  });

  it('should reject negative or fractional retention and malformed peers and anchors', () => {
    const config = getBaseConfig();
    for (const [path, value] of [
      ['storage.sidecarRetention', -1],
      ['storage.sidecarRetention', 0.5],
      ['storage.sidecarRetention', Number.MAX_SAFE_INTEGER + 1],
      ['p2p.witnessArchivePeers', [{ id: 'a'.repeat(40), port: 26656 }]],
      ['witnessTrustAnchor', { height: anchor.height }],
      ['witnessTrustAnchor', { ...anchor, height: 0 }],
      ['witnessTrustAnchor', { ...anchor, partsTotal: 2 ** 32 }],
      ['witnessTrustAnchor', { ...anchor, stateId: 'invalid' }],
    ]) {
      expect(() => config.set(`${tenderdashPath}.${path}`, value)).to.throw(InvalidOptionError);
    }
  });

  const legacyVersions = [
    ['15', 15], ['0'], ['invalid'], ['-1'], ['1.5'], ['9007199254740992'],
  ];

  function devnetWithLegacyVersion(appVersion) {
    const options = getBaseConfig().getStoredOptions();
    options.network = 'devnet';
    options.platform.drive.tenderdash.genesis.consensus_params.version = {
      app_version: appVersion,
    };
    return options;
  }

  const version12 = Buffer.from('{"version":1,"initial_protocol_version":12}').toString('base64');
  for (const [name, appState] of [['version 12', version12], ['empty', '']]) {
    it(`should preserve the published devnet app_state (${name}) over node settings`, () => {
      const config = getBaseConfig();
      const options = devnetWithLegacyVersion('15');
      options.platform.drive.tenderdash.initialProtocolVersion = 14;
      options.platform.drive.tenderdash.genesis.app_state = appState;
      config.setOptions(options);

      expect(JSON.parse(render(config)[genesisPath])).to.deep.equal(
        options.platform.drive.tenderdash.genesis,
      );
    });
  }

  for (const [legacy, expected = DEFAULT_INITIAL_PROTOCOL_VERSION] of legacyVersions) {
    it(`should resolve legacy devnet app_version "${legacy}" when rendering genesis`, () => {
      const config = getBaseConfig();
      config.setOptions(devnetWithLegacyVersion(legacy));

      const genesis = JSON.parse(render(config)[genesisPath]);
      const state = JSON.parse(Buffer.from(genesis.app_state, 'base64').toString('utf8'));
      expect(state.initial_protocol_version).to.equal(expected);
    });
  }

  for (const network of ['local', 'devnet']) {
    it(`should encode the configured initial protocol version in ${network} genesis`, () => {
      const config = getLocalConfigFactory(getBaseConfig)();
      config.set('network', network);
      config.set('platform.drive.tenderdash.genesis', {
        consensus_params: { version: { app_version: '15' } },
      });
      config.set('platform.drive.tenderdash.initialProtocolVersion', 12);

      const genesis = JSON.parse(render(config)[genesisPath]);
      expect(Buffer.from(genesis.app_state, 'base64').toString('utf8'))
        .to.equal('{"version":1,"initial_protocol_version":12}');
      expect(config.get('platform.drive.tenderdash.genesis')).not.to.have.property('app_state');
    });
  }

  it('should render a numeric protocol version even for older local configs', () => {
    const config = getLocalConfigFactory(getBaseConfig)();
    const options = config.getStoredOptions();
    const { initialProtocolVersion } = options.platform.drive.tenderdash;
    expect(initialProtocolVersion).to.be.a('number');
    delete options.platform.drive.tenderdash.initialProtocolVersion;
    config.setOptions(options);

    const genesis = JSON.parse(render(config)[genesisPath]);
    expect(JSON.parse(Buffer.from(genesis.app_state, 'base64').toString('utf8')))
      .to.deep.equal({ version: 1, initial_protocol_version: initialProtocolVersion });
  });

  it('should pin the private genesis version on migration without replacing a custom value', () => {
    const local = getLocalConfigFactory(getBaseConfig)();
    const defaults = new Map([
      ['base', getBaseConfig()],
      ['local', local],
      ['testnet', getTestnetConfigFactory(null, getBaseConfig)()],
      ['mainnet', getMainnetConfigFactory(null, getBaseConfig)()],
    ]);
    const migrate = migrateConfigFileFactory(getConfigFileMigrationsFactory(null, defaults));
    const configs = Object.fromEntries(
      [...defaults].map(([name, config]) => [name, config.getStoredOptions()]),
    );
    delete configs.local.platform.drive.tenderdash.initialProtocolVersion;
    configs.devnet = { ...getBaseConfig().getStoredOptions(), network: 'devnet' };
    configs.custom = devnetWithLegacyVersion('15');
    configs.custom.platform.drive.tenderdash.initialProtocolVersion = 12;
    for (const [legacy] of legacyVersions) {
      configs[legacy] = devnetWithLegacyVersion(legacy);
    }

    const { configs: migrated } = migrate({ configs }, '5.2.0-dev.3', '5.2.0-dev.4');
    expect(migrated.local.platform.drive.tenderdash.initialProtocolVersion).to.equal(16);
    expect(migrated.devnet.platform.drive.tenderdash.initialProtocolVersion).to.equal(15);
    expect(migrated.custom.platform.drive.tenderdash.initialProtocolVersion).to.equal(12);
    for (const [legacy, expected = 15] of legacyVersions) {
      expect(migrated[legacy].platform.drive.tenderdash.initialProtocolVersion, legacy)
        .to.equal(expected);
    }
    for (const name of ['mainnet', 'testnet']) {
      expect(migrated[name].platform.drive.tenderdash).not.to.have.property('initialProtocolVersion');
    }
  });

  for (const factory of [getMainnetConfigFactory, getTestnetConfigFactory]) {
    const config = factory(null, getBaseConfig)();
    it(`should preserve the published ${config.get('network')} genesis`, () => {
      const genesis = JSON.parse(render(config)[genesisPath]);
      expect(genesis).to.deep.equal(config.get('platform.drive.tenderdash.genesis'));
      expect(genesis).not.to.have.property('app_state');
    });
  }

  it('should preserve explicit consensus version 3 genesis parameters on a devnet', () => {
    const config = getLocalConfigFactory(getBaseConfig)();
    config.set('network', 'devnet');
    config.set(`${tenderdashPath}.initialProtocolVersion`, 17);
    const genesis = config.getStored(`${tenderdashPath}.genesis`);
    genesis.chain_id = 'dashmate-devnet';
    genesis.validator_quorum_type = 106;
    const params = genesis.consensus_params;
    params.version = { consensus: '3' };
    params.block.max_witness_bytes = '2097152';
    params.block.witness_retention = '100';
    params.timeout.proposer_heartbeat = '1000000000';
    params.timeout.proposer_silence = '5000000000';
    params.validator.threshold = 0;
    config.set(`${tenderdashPath}.genesis`, genesis);

    const rendered = JSON.parse(render(config)[genesisPath]);
    expect(rendered.consensus_params).to.deep.equal(params);
    expect(Buffer.from(rendered.app_state, 'base64').toString('utf8'))
      .to.equal('{"version":1,"initial_protocol_version":17}');
  });

  it('should omit the first and last bootstrap peers when they match the local node ID', () => {
    const config = getBaseConfigFactory()();
    const self = { id: 'a'.repeat(40), host: '192.0.2.1', port: 26656 };
    const first = { id: 'b'.repeat(40), host: '192.0.2.2', port: 26657 };
    const second = { id: 'c'.repeat(40), host: '192.0.2.3', port: 26658 };
    config.set('platform.drive.tenderdash.node.id', self.id);
    config.set('platform.drive.tenderdash.p2p.seeds', [self, first, second, self]);
    config.set('platform.drive.tenderdash.p2p.persistentPeers', [second]);

    const lines = render(config)[configPath].split('\n');
    expect(lines).to.include(`bootstrap-peers = "${first.id}@192.0.2.2:26657,${second.id}@192.0.2.3:26658"`);
    expect(lines).to.include(`persistent-peers = "${second.id}@192.0.2.3:26658"`);
  });

  it('should omit custom bootstrap peers matching the key-derived ID in another case', () => {
    const config = getBaseConfigFactory()();
    const key = generateTenderdashNodeKey();
    const self = { id: deriveTenderdashNodeId(key).toUpperCase(), host: '192.0.2.1', port: 26656 };
    const stale = { id: 'a'.repeat(40), host: '192.0.2.2', port: 26657 };
    config.set('platform.drive.tenderdash.node', { id: stale.id, key });
    config.set('platform.drive.tenderdash.p2p.seeds', [self, stale]);

    expect(render(config)[configPath].split('\n'))
      .to.include(`bootstrap-peers = "${stale.id}@192.0.2.2:26657"`);
    expect(config.getStored('platform.drive.tenderdash.p2p.seeds')).to.deep.equal([self, stale]);
  });

  for (const seeds of [null, undefined, {}, 'peer']) {
    it(`should render an empty bootstrap list when seeds are ${JSON.stringify(seeds)}`, () => {
      const config = getBaseConfigFactory()();
      const options = config.getStoredOptions();
      const { p2p } = options.platform.drive.tenderdash;
      if (seeds === undefined) {
        delete p2p.seeds;
      } else {
        p2p.seeds = seeds;
      }
      config.setOptions(options, true);

      expect(render(config)[configPath].split('\n')).to.include('bootstrap-peers = ""');
      expect(config.getStored('platform.drive.tenderdash.p2p')).to.deep.equal(p2p);
    });
  }
});
