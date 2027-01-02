import fs from 'fs';
import path from 'path';
import semver from 'semver';
import { STOCK_PRERELEASE_IDS } from '../../../../src/config/stockImages.js';
import Config from '../../../../src/config/Config.js';
import HomeDir from '../../../../src/config/HomeDir.js';
import { NETWORK_LOCAL, PACKAGE_ROOT_DIR } from '../../../../src/constants.js';
import getConfigFormatVersion from '../../../../src/config/configFile/getConfigFormatVersion.js';
import createDIContainer from '../../../../src/createDIContainer.js';
import getConfigFileDataV0250 from '../../../../src/test/fixtures/getConfigFileDataV0250.js';

describe('migrateConfigFileFactory', () => {
  let mockConfigFileData;
  let container;
  let createConfigFile;
  let migrateConfigFile;
  let homeDir;

  beforeEach(async () => {
    container = await createDIContainer();
    migrateConfigFile = container.resolve('migrateConfigFile');
    createConfigFile = container.resolve('createConfigFile');

    homeDir = container.resolve('homeDir');
    homeDir.change(new HomeDir('/Users/dashmate/.dashmate', true));

    mockConfigFileData = getConfigFileDataV0250();
  });

  /**
   * The config file a release writes on a fresh install: today's defaults with
   * every default that changed since put back the way that release had it (see
   * configs/defaults at its tag), and the Drive and rs-dapi images it stored.
   *
   * A release that changes a default needs a step here as well, or the fixture
   * stops matching what earlier releases wrote.
   *
   * @param {string} release
   * @param {string|null} imageTag - tag stored for both images, or null for none
   * @return {Object}
   */
  function getConfigFileDataWrittenBy(release, imageTag) {
    const configFileData = createConfigFile().toObject();
    configFileData.configFormatVersion = release;

    for (const options of Object.values(configFileData.configs)) {
      options.platform.drive.abci.docker.image = imageTag === null ? null : `dashpay/drive:${imageTag}`;
      options.platform.dapi.rsDapi.docker.image = imageTag === null ? null : `dashpay/rs-dapi:${imageTag}`;

      const { whitelist } = options.core.rpc.users.drive_consensus;
      const removeFromWhitelist = (method) => {
        expect(whitelist, 'the default whitelist changed; update this fixture').to.include(method);
        whitelist.splice(whitelist.indexOf(method), 1);
      };

      if (semver.lt(release, '5.2.0-dev.12')) {
        delete options.platform.drive.tenderdash.engine;
      }
      if (semver.lt(release, '5.2.0-dev.10')) delete options.core.local;

      if (semver.lt(release, '5.2.0-dev.8')) {
        options.platform.drive.tenderdash.docker.image = 'dashpay/tenderdash:2.0';
      }

      if (semver.lt(release, '5.2.0-dev.5')) {
        const { tenderdash } = options.platform.drive;
        delete tenderdash.storage;
        delete tenderdash.witnessTrustAnchor;
        delete tenderdash.p2p.witnessArchivePeers;
      }

      if (semver.lt(release, '5.2.0-dev.4') && options.network === NETWORK_LOCAL) {
        delete options.platform.drive.tenderdash.initialProtocolVersion;
      }

      if (semver.lt(release, '5.2.0-dev.2')) {
        options.platform.drive.tenderdash.mempool.maxTxsBytes = 1073741824;
      }

      if (semver.lt(release, '5.1.0-dev.1')) {
        removeFromWhitelist('protxinfo');
        options.core.docker.image = 'dashpay/dashd:23';
      }

      if (semver.lt(release, '5.0.0-rc.2')) {
        removeFromWhitelist('getdeploymentinfo');
      }

      if (semver.lt(release, '5.0.0-beta.4')) {
        delete options.platform.quorumList.cacheTtlSeconds;
      }

      if (semver.lt(release, '5.0.0-beta.2')) {
        removeFromWhitelist('getspecialtxes');
      }

      if (semver.lt(release, '5.0.0-beta.1')) {
        delete options.core.tor;
        delete options.platform.gateway.ssl.providerConfigs.letsencrypt.acmeDirectoryUrl;
        options.platform.drive.tenderdash.docker.image = 'dashpay/tenderdash:1.7';
      }

      if (semver.lt(release, '4.1.1')) {
        options.platform.drive.tenderdash.docker.image = 'dashpay/tenderdash:1.6.0';
        options.platform.drive.tenderdash.consensus.unsafeOverride.commit = {
          timeout: null,
          bypass: null,
        };
      }

      if (semver.lt(release, '4.1.0')) {
        options.platform.gateway.docker.image = 'dashpay/envoy:1.35.11-impr.1';
      }
    }

    return configFileData;
  }

  // lego keys its on-disk ACME account directory by the contact address, so
  // that string decides which account a renewal runs under. A migration that
  // nulled, normalised or removed it would silently register a brand new
  // account on every node that has one, at its next renewal - a different
  // account key, a reset failed-authorization budget, and a new registration
  // spent against the per-address limit, network wide, in one release.
  //
  // 3.0.0 is where the provider config was introduced, so it is the oldest
  // format a stored address can have come from.
  it('should add local defaults without changing an existing instant lock quorum', () => {
    const raw = getConfigFileDataWrittenBy('5.2.0-dev.9', null);
    const quorum = { llmqType: 103, dkgInterval: 24, activeSigners: 2, rotation: true };
    raw.configs.local.platform.drive.abci.instantLock.quorum = { ...quorum };
    const { local } = migrateConfigFile(raw, '5.2.0-dev.9', '5.2.0-dev.10').configs;
    expect(local.core.local).to.deep.equal(createConfigFile().getConfig('local').get('core.local'));
    expect(local.platform.drive.abci.instantLock.quorum).to.deep.equal(quorum);
  });

  it('should carry a configured contact address through every migration', async () => {
    const { version } = JSON.parse(fs.readFileSync(path.join(PACKAGE_ROOT_DIR, 'package.json'), 'utf8'));

    const configFileData = createConfigFile().toObject();
    const [name] = Object.keys(configFileData.configs);
    configFileData.configs[name].platform.gateway.ssl.providerConfigs.letsencrypt.email = 'someone@example.org';

    const migrated = migrateConfigFile(configFileData, '3.0.0', version);

    expect(
      migrated.configs[name].platform.gateway.ssl.providerConfigs.letsencrypt.email,
    ).to.equal('someone@example.org');
  });

  it('should migrate v0.25.0 config file to the latest one', async () => {
    const currentConfigFile = createConfigFile();
    const currentConfigFileData = currentConfigFile.toObject();
    const { version } = JSON.parse(fs.readFileSync(path.join(PACKAGE_ROOT_DIR, 'package.json'), 'utf8'));

    const migratedConfigFileData = migrateConfigFile(
      mockConfigFileData,
      mockConfigFileData.configFormatVersion,
      version,
    );

    for (const [name, defaultConfig] of Object.entries(currentConfigFileData.configs)) {
      const migratedConfig = migratedConfigFileData.configs[name];
      // Upgrades keep Tor disabled, while new configs default to enabled.
      expect(migratedConfig.core.tor.enabled).to.equal(false);
      expect(defaultConfig.core.tor.enabled).to.equal(true);
      defaultConfig.core.tor.enabled = false;

      // The Tor control password is generated per node.
      expect(migratedConfig.core.tor.control.password)
        .to.match(/^[A-Za-z0-9]{12}$/);
      migratedConfig.core.tor.control.password = defaultConfig.core.tor.control.password;

      expect(defaultConfig).to.be.deep.equal(
        migratedConfig,
        `Migrated and default ${name} config do not match`,
      );
    }

    delete currentConfigFileData.configs;
    delete migratedConfigFileData.configs;

    expect(migratedConfigFileData).to.be.deep.equal(currentConfigFileData);
  });

  it('should refresh the version-derived platform images when upgrading from a version that has no migration of its own', async () => {
    // The drive and rs-dapi image tags are derived from the package major
    // version. An operator upgrading from a recent version (e.g. a prerelease
    // of the same major) sits past the legacy 0.25.x migrations that refresh
    // images from the base config, so a per-release migration must re-pin them
    // or they stay stuck on the old/prerelease tag.
    //
    // 4.0.0-rc.2 is deliberately not a migration key: the table walk below can
    // only start from versions that are keys, so this covers the case it
    // structurally cannot reach.
    const { version } = JSON.parse(fs.readFileSync(path.join(PACKAGE_ROOT_DIR, 'package.json'), 'utf8'));

    const defaultConfigFileData = createConfigFile().toObject();
    const [firstConfigName] = Object.keys(defaultConfigFileData.configs);
    const expectedDriveImage = defaultConfigFileData
      .configs[firstConfigName].platform.drive.abci.docker.image;
    const expectedRsDapiImage = defaultConfigFileData
      .configs[firstConfigName].platform.dapi.rsDapi.docker.image;

    const staleConfigFileData = createConfigFile().toObject();
    staleConfigFileData.configFormatVersion = '4.0.0-rc.2';
    for (const options of Object.values(staleConfigFileData.configs)) {
      options.platform.drive.abci.docker.image = 'dashpay/drive:4-rc';
      options.platform.dapi.rsDapi.docker.image = 'dashpay/rs-dapi:4-rc';
    }

    const migratedConfigFileData = migrateConfigFile(
      staleConfigFileData,
      staleConfigFileData.configFormatVersion,
      version,
    );

    for (const [name, options] of Object.entries(migratedConfigFileData.configs)) {
      expect(options.platform.drive.abci.docker.image).to.equal(
        expectedDriveImage,
        `drive image not refreshed for ${name}`,
      );
      expect(options.platform.dapi.rsDapi.docker.image).to.equal(
        expectedRsDapiImage,
        `rs-dapi image not refreshed for ${name}`,
      );
    }
  });

  it('should unset a stock version-derived tag and leave an operator image alone', async () => {
    // The migration records intent rather than re-pinning a value: a tag a
    // release published becomes unset, meaning "use the line this build ships",
    // while an image the operator chose stays exactly as they set it.
    //
    // This is the last time a stock tag is recognised by shape, so both halves
    // need pinning - a widened pattern would overwrite operator images, and a
    // narrowed one would strand operators on a tag that no longer moves.
    const fromVersion = '4.0.0';

    // Spelled out rather than only imported, so adding an identifier to the
    // shared list without deciding it belongs here fails instead of silently
    // widening what the migration unsets.
    const expectedPrereleaseIds = ['alpha', 'beta', 'dev', 'hotfix', 'pr', 'rc'];
    expect([...STOCK_PRERELEASE_IDS].sort()).to.deep.equal(
      expectedPrereleaseIds,
      'the published prerelease identifiers changed; confirm the new one should unset operators',
    );

    const { version } = JSON.parse(fs.readFileSync(path.join(PACKAGE_ROOT_DIR, 'package.json'), 'utf8'));
    const [firstConfigName] = Object.keys(createConfigFile().toObject().configs);

    const migrateImages = (driveImage, rsDapiImage) => {
      const configFileData = createConfigFile().toObject();
      configFileData.configFormatVersion = fromVersion;
      for (const options of Object.values(configFileData.configs)) {
        options.platform.drive.abci.docker.image = driveImage;
        options.platform.dapi.rsDapi.docker.image = rsDapiImage;
      }

      const migrated = migrateConfigFile(configFileData, fromVersion, version);

      return migrated.configs[firstConfigName].platform;
    };

    const stockTags = ['4', ...expectedPrereleaseIds.map((id) => `4-${id}`)];

    for (const tag of stockTags) {
      const platform = migrateImages(`dashpay/drive:${tag}`, `dashpay/rs-dapi:${tag}`);

      expect(platform.drive.abci.docker.image).to.equal(
        null,
        `stock drive image dashpay/drive:${tag} was not unset`,
      );
      expect(platform.dapi.rsDapi.docker.image).to.equal(
        null,
        `stock rs-dapi image dashpay/rs-dapi:${tag} was not unset`,
      );
    }

    const operatorImages = [
      // vendor-patched build under the stock namespace
      ['dashpay/drive:4-patched', 'dashpay/rs-dapi:4-patched'],
      // a major no release had published when this migration shipped, so it can
      // only be something the operator built themselves
      ['dashpay/drive:5', 'dashpay/rs-dapi:5'],
      ['dashpay/drive:999', 'dashpay/rs-dapi:999'],
      // locally built image, operator's own tag
      ['dashpay/drive:4-local', 'dashpay/rs-dapi:4-local'],
      // pinned to an exact version
      ['dashpay/drive:4.0.1', 'dashpay/rs-dapi:4.0.1'],
      // floating tag the operator opted into
      ['dashpay/drive:latest', 'dashpay/rs-dapi:latest'],
      // private registry
      ['registry.example.com/drive:4-rc', 'registry.example.com/rs-dapi:4-rc'],
    ];

    for (const [driveImage, rsDapiImage] of operatorImages) {
      const platform = migrateImages(driveImage, rsDapiImage);

      expect(platform.drive.abci.docker.image).to.equal(
        driveImage,
        `operator drive image ${driveImage} was overwritten`,
      );
      expect(platform.dapi.rsDapi.docker.image).to.equal(
        rsDapiImage,
        `operator rs-dapi image ${rsDapiImage} was overwritten`,
      );
    }
  });

  it('should move a node any earlier release set up onto the Drive and rs-dapi images this one ships', async () => {
    // Drive and rs-dapi carry the protocol, so a node `dashmate update` leaves
    // on an earlier release's image keeps running the old protocol and stops
    // when the network activates the new one.
    //
    // Each entry is a release and the tag it stored. Every release up to 4.1.1
    // stored the tag it derived from its own version. 4.2 and 5.0 prereleases
    // store none on a fresh install, but wrote their own tag into a config
    // stamped 4.1.0 when they ran the 4.1.1 migration on it.
    const releases = [
      ['4.0.0', '4'],
      ['4.1.0', '4'],
      ['4.1.1', '4'],
      ['4.2.0-beta.7', '4-beta'],
      ['5.0.0-beta.6', '5-beta'],
      ['5.0.0-rc.1', '5-rc'],
      ['5.0.0-rc.2', '5-rc'],
      ['5.0.0-rc.2', null],
    ];

    const { version } = JSON.parse(fs.readFileSync(path.join(PACKAGE_ROOT_DIR, 'package.json'), 'utf8'));

    for (const [release, imageTag] of releases) {
      const configFileData = getConfigFileDataWrittenBy(release, imageTag);

      const migrated = migrateConfigFile(configFileData, release, version);

      for (const [name, options] of Object.entries(migrated.configs)) {
        const written = imageTag === null
          ? `${name} config ${release} wrote with no image`
          : `${name} config ${release} wrote with the ${imageTag} tag`;

        // Unset, not re-pinned: a tag pinned here would strand the node again
        // at the next release.
        expect(options.platform.drive.abci.docker.image).to.equal(
          null,
          `drive image not unset for the ${written}`,
        );
        expect(options.platform.dapi.rsDapi.docker.image).to.equal(
          null,
          `rs-dapi image not unset for the ${written}`,
        );

        expect(() => new Config(name, options), `migrated ${written} does not load`).to.not.throw();
      }
    }
  });

  it('should pin the initial protocol version on a local config written before 5.2.0-dev.4', () => {
    const release = '5.2.0-dev.3';
    const configFileData = getConfigFileDataWrittenBy(release, null);
    expect(configFileData.configs.local.platform.drive.tenderdash)
      .not.to.have.property('initialProtocolVersion');

    const migrated = migrateConfigFile(configFileData, release, '5.2.0-dev.4');
    expect(migrated.configs.local.platform.drive.tenderdash.initialProtocolVersion).to.equal(16);
  });

  /**
   * The config file of an install with a local network: the `local` preset plus
   * the group `setup local` copied from it.
   */
  function getLocalGroupDataWrittenBy(release) {
    const configFileData = getConfigFileDataWrittenBy(release, null);

    for (const name of ['local_1', 'local_seed']) {
      configFileData.configs[name] = structuredClone(configFileData.configs.local);
      configFileData.configs[name].group = 'local';
    }

    return configFileData;
  }

  it('should start an upgraded 5.1 local group at protocol version 15', () => {
    const release = '5.1.1';
    const configFileData = getLocalGroupDataWrittenBy(release);
    const { version } = JSON.parse(fs.readFileSync(path.join(PACKAGE_ROOT_DIR, 'package.json'), 'utf8'));

    const { configs } = migrateConfigFile(configFileData, release, version);

    for (const name of ['local_1', 'local_seed']) {
      expect(configs[name].platform.drive.tenderdash.initialProtocolVersion, name).to.equal(15);
    }
    // Setup copies the preset into new groups, which are new chains.
    expect(configs.local.platform.drive.tenderdash.initialProtocolVersion).to.equal(16);
    for (const name of ['mainnet', 'testnet']) {
      expect(configs[name].platform.drive.tenderdash).not.to.have.property('initialProtocolVersion');
    }
  });

  it('should keep a local group already pinned at protocol version 16', () => {
    // A network born at 16 and one migrated by an earlier build are stored alike,
    // so no later migration may move the value.
    const { version } = JSON.parse(fs.readFileSync(path.join(PACKAGE_ROOT_DIR, 'package.json'), 'utf8'));

    for (const release of ['5.2.0-dev.4', '5.2.0-dev.8', '5.2.0-dev.10', '5.2.0-dev.11']) {
      const configFileData = getLocalGroupDataWrittenBy(release);
      for (const name of ['local', 'local_1', 'local_seed']) {
        configFileData.configs[name].platform.drive.tenderdash.initialProtocolVersion = 16;
      }

      const { configs } = migrateConfigFile(configFileData, release, version);

      for (const name of ['local', 'local_1', 'local_seed']) {
        expect(configs[name].platform.drive.tenderdash.initialProtocolVersion, `${name} ${release}`)
          .to.equal(16);
      }
    }
  });

  it('should fill missing Tenderdash witness settings and preserve operator values on 5.2.0-dev.5', () => {
    const release = '5.2.0-dev.4';
    const configFileData = getConfigFileDataWrittenBy(release, null);
    const { tenderdash: local } = configFileData.configs.local.platform.drive;
    const { tenderdash: mainnet } = configFileData.configs.mainnet.platform.drive;
    const anchor = {
      height: 500,
      hash: 'ab'.repeat(32),
      partsTotal: 2,
      partsHash: 'cd'.repeat(32),
      stateId: 'ef'.repeat(32),
    };
    const peers = [{ id: 'a'.repeat(40), host: 'archive.example.org', port: 26656 }];
    mainnet.storage = { sidecarPruning: true, sidecarRetention: 1200 };
    mainnet.witnessTrustAnchor = anchor;
    mainnet.p2p.witnessArchivePeers = peers;
    local.storage = { sidecarRetention: 900 };

    const migrated = migrateConfigFile(configFileData, release, '5.2.0-dev.5');

    expect(migrated.configFormatVersion)
      .to.equal(getConfigFormatVersion(container.resolve('getConfigFileMigrations')(), '5.2.0-dev.5'));
    const { tenderdash: migratedTestnet } = migrated.configs.testnet.platform.drive;
    expect(migratedTestnet.storage).to.deep.equal({ sidecarPruning: false, sidecarRetention: 0 });
    expect(migratedTestnet.witnessTrustAnchor).to.equal(null);
    expect(migratedTestnet.p2p.witnessArchivePeers).to.deep.equal([]);
    const { tenderdash: migratedLocal } = migrated.configs.local.platform.drive;
    expect(migratedLocal.storage).to.deep.equal({ sidecarPruning: false, sidecarRetention: 900 });
    const { tenderdash: migratedMainnet } = migrated.configs.mainnet.platform.drive;
    expect(migratedMainnet.storage).to.deep.equal({ sidecarPruning: true, sidecarRetention: 1200 });
    expect(migratedMainnet.witnessTrustAnchor).to.deep.equal(anchor);
    expect(migratedMainnet.p2p.witnessArchivePeers).to.deep.equal(peers);
  });

  it('should default platform.drive.tenderdash.engine to tenderdash and preserve operator choice on 5.2.0-dev.12', () => {
    const release = '5.2.0-dev.5';
    const configFileData = getConfigFileDataWrittenBy(release, null);
    expect(configFileData.configs.testnet.platform.drive.tenderdash)
      .not.to.have.property('engine');

    configFileData.configs.local.platform.drive.tenderdash.engine = 'embedded';

    const migrated = migrateConfigFile(configFileData, release, '5.2.0-dev.12');

    expect(migrated.configFormatVersion).to.equal('5.2.0-dev.12');
    expect(migrated.configs.testnet.platform.drive.tenderdash.engine).to.equal('tenderdash');
    expect(migrated.configs.mainnet.platform.drive.tenderdash.engine).to.equal('tenderdash');
    expect(migrated.configs.local.platform.drive.tenderdash.engine).to.equal('embedded');

    for (const [name, options] of Object.entries(migrated.configs)) {
      expect(() => new Config(name, options), `migrated ${name} config does not load`).to.not.throw();
    }
  });

  it('should lower the mempool byte budget an earlier release wrote to the one this release ships', async () => {
    const { version } = JSON.parse(fs.readFileSync(path.join(PACKAGE_ROOT_DIR, 'package.json'), 'utf8'));
    const defaults = createConfigFile().toObject().configs;

    for (const [release, imageTag] of [['4.0.0', '4'], ['5.0.0-rc.2', null], ['5.1.1', null], ['5.2.0-dev.1', null]]) {
      const configFileData = getConfigFileDataWrittenBy(release, imageTag);
      for (const options of Object.values(configFileData.configs)) {
        expect(options.platform.drive.tenderdash.mempool.maxTxsBytes).to.equal(1073741824);
      }

      const migrated = migrateConfigFile(configFileData, release, version);

      for (const [name, options] of Object.entries(migrated.configs)) {
        expect(options.platform.drive.tenderdash.mempool).to.deep.equal(
          defaults[name].platform.drive.tenderdash.mempool,
          `${name} config ${release} wrote`,
        );
      }
    }
  });

  it('should only ever unset a stock Drive or rs-dapi tag, never pin another', async () => {
    // A stored tag is pinned: no later release moves it. A migration that copies
    // the default with base.get() rather than base.getStored() stores this
    // build's own tag, which strands the node one release later - `5-rc` once
    // 5.0 is stable, `5` once 6.0 is out. So every migration must leave a tag
    // as it is or unset it.
    //
    // Each migration is run on its own, because a later one in the same upgrade
    // can hide what an earlier one stored. Migrations older than 4.0.0 expect
    // shapes today's config no longer has.
    const migrations = Object.entries(container.resolve('getConfigFileMigrations')())
      .filter(([key]) => semver.gte(key, '4.0.0'));

    const stockTags = ['4', '5'].flatMap((major) => [
      major,
      ...STOCK_PRERELEASE_IDS.map((id) => `${major}-${id}`),
    ]);

    for (const [key, migrate] of migrations) {
      for (const tag of stockTags) {
        const configFileData = getConfigFileDataWrittenBy('4.1.1', tag);

        const migrated = migrate(configFileData);

        for (const [name, options] of Object.entries(migrated.configs)) {
          expect(options.platform.drive.abci.docker.image).to.be.oneOf(
            [null, `dashpay/drive:${tag}`],
            `the ${key} migration pinned a drive image for ${name} holding ${tag}`,
          );
          expect(options.platform.dapi.rsDapi.docker.image).to.be.oneOf(
            [null, `dashpay/rs-dapi:${tag}`],
            `the ${key} migration pinned an rs-dapi image for ${name} holding ${tag}`,
          );
        }
      }
    }
  });

  it('should keep an operator Drive and rs-dapi image when updating from 4.1.1 or a 5.0 prerelease', async () => {
    // Only tags a release stored are unset. Anything else is the operator's
    // choice, even in the stock namespace or on a published tag no release
    // stored: an operator holding Drive to a line on purpose must not be moved
    // off it by an update.
    const { version } = JSON.parse(fs.readFileSync(path.join(PACKAGE_ROOT_DIR, 'package.json'), 'utf8'));

    const operatorTags = [
      // a published minor line or exact version
      '4.1',
      '4.1-rc',
      '4.1.1',
      '5.0.0-rc.2',
      // the stable 5 tag, which no release up to 5.0.0-rc.2 stored
      '5',
      // locally built or vendor-patched under the stock namespace
      '4-local',
      '5-rc-patched',
      'latest',
      // a stock tag pinned to a digest
      '4@sha256:0000000000000000000000000000000000000000000000000000000000000000',
    ];

    for (const release of ['4.1.1', '5.0.0-rc.2']) {
      for (const tag of operatorTags) {
        const migrated = migrateConfigFile(getConfigFileDataWrittenBy(release, tag), release, version);

        for (const [name, options] of Object.entries(migrated.configs)) {
          expect(options.platform.drive.abci.docker.image).to.equal(
            `dashpay/drive:${tag}`,
            `operator drive image overwritten for ${name} from ${release}`,
          );
          expect(options.platform.dapi.rsDapi.docker.image).to.equal(
            `dashpay/rs-dapi:${tag}`,
            `operator rs-dapi image overwritten for ${name} from ${release}`,
          );
        }
      }

      // The stock tag under another registry name, including the fully
      // qualified form of Docker Hub, which no release wrote.
      for (const registry of ['registry.example.com', 'docker.io/dashpay']) {
        const configFileData = getConfigFileDataWrittenBy(release, '4');
        for (const options of Object.values(configFileData.configs)) {
          options.platform.drive.abci.docker.image = `${registry}/drive:4`;
          options.platform.dapi.rsDapi.docker.image = `${registry}/rs-dapi:4`;
        }

        const migrated = migrateConfigFile(configFileData, release, version);

        for (const options of Object.values(migrated.configs)) {
          expect(options.platform.drive.abci.docker.image).to.equal(`${registry}/drive:4`);
          expect(options.platform.dapi.rsDapi.docker.image).to.equal(`${registry}/rs-dapi:4`);
        }
      }
    }
  });

  it('should apply both the 4.1.1 and 4.2.0 migrations to a 4.1.0 config', async () => {
    // Two release lines added migrations above 4.1.0 independently: the Tenderdash
    // pin and the ACME directory default. A node upgrading from 4.1.0 crosses both,
    // and the runner orders them by version rather than by their position in the
    // table, where the Tenderdash pin sits last.
    const fromVersion = '4.1.0';
    const { version } = JSON.parse(fs.readFileSync(path.join(PACKAGE_ROOT_DIR, 'package.json'), 'utf8'));

    const baseConfig = container.resolve('defaultConfigs').get('base');
    const expectedTenderdashImage = baseConfig.get('platform.drive.tenderdash.docker.image');

    const configFileData = createConfigFile().toObject();
    configFileData.configFormatVersion = fromVersion;
    for (const options of Object.values(configFileData.configs)) {
      // The shapes a config stamped 4.1.0 carries, before either migration ran.
      options.platform.drive.tenderdash.docker.image = 'dashpay/tenderdash:1.6.0';
      options.platform.drive.tenderdash.consensus.unsafeOverride.commit = { timeout: '1s' };
      delete options.platform.gateway.ssl.providerConfigs.letsencrypt.acmeDirectoryUrl;
    }

    const migrated = migrateConfigFile(configFileData, fromVersion, version);

    for (const [name, options] of Object.entries(migrated.configs)) {
      expect(options.platform.drive.tenderdash.docker.image).to.equal(
        expectedTenderdashImage,
        `4.1.1 did not pin the Tenderdash image for ${name}`,
      );
      expect(options.platform.drive.tenderdash.consensus.unsafeOverride.commit).to.equal(
        undefined,
        `4.1.1 did not drop the removed Commit timeout override for ${name}`,
      );
      expect(options.platform.gateway.ssl.providerConfigs.letsencrypt.acmeDirectoryUrl).to.equal(
        baseConfig.get('platform.gateway.ssl.providerConfigs.letsencrypt.acmeDirectoryUrl'),
        `4.2.0 did not set the ACME directory for ${name}`,
      );
    }
  });

  it('should load a config a development build stamped with its own prerelease version', async () => {
    // A development build records its own package version in the config, so
    // every node running one is stamped at a prerelease of the next release.
    // Semver orders such a stamp above a key named after an earlier patch
    // release, so a migration keyed there is skipped for exactly these configs.
    //
    // The migration that drops the Tenderdash Commit timeout overrides is keyed
    // that way. The schema stopped defining them and accepts no property it does
    // not define, so a config that keeps them cannot be loaded at all - which is
    // every node running a development build, the population these changes are
    // validated on.
    const fromVersion = '4.2.0-dev.1';
    const { version } = JSON.parse(fs.readFileSync(path.join(PACKAGE_ROOT_DIR, 'package.json'), 'utf8'));

    const configFileData = createConfigFile().toObject();
    configFileData.configFormatVersion = fromVersion;
    for (const options of Object.values(configFileData.configs)) {
      // The shape the base config carried while these overrides still existed.
      options.platform.drive.tenderdash.consensus.unsafeOverride.commit = {
        timeout: null,
        bypass: null,
      };
    }

    const migrated = migrateConfigFile(configFileData, fromVersion, version);

    for (const [name, options] of Object.entries(migrated.configs)) {
      let loadError = null;
      try {
        // Loading is what fails in production, so that is what is asserted
        // rather than the absence of the key on its own.
        new Config(name, options);
      } catch (e) {
        loadError = e;
      }

      expect(loadError, `migrated ${name} config does not load: ${loadError?.message}`)
        .to.equal(null);
    }
  });

  it('should add the Tor section disabled on a 4.1.x config', async () => {
    // Loading is what fails without it: the schema requires the section.
    const fromVersion = '4.1.1';
    const { version } = JSON.parse(fs.readFileSync(path.join(PACKAGE_ROOT_DIR, 'package.json'), 'utf8'));

    const baseConfig = container.resolve('defaultConfigs').get('base');

    const configFileData = createConfigFile().toObject();
    configFileData.configFormatVersion = fromVersion;
    for (const options of Object.values(configFileData.configs)) {
      delete options.core.tor;
    }

    const migrated = migrateConfigFile(configFileData, fromVersion, version);

    const passwords = new Set();
    for (const [name, options] of Object.entries(migrated.configs)) {
      // Existing nodes must opt in, with a password of their own ready to use.
      expect(options.core.tor.enabled, `Tor silently enabled for ${name}`).to.equal(false);
      expect(options.core.tor.docker).to.deep.equal(baseConfig.getStored('core.tor.docker'));
      expect(options.core.tor.control.password).to.match(/^[A-Za-z0-9]{12}$/);
      expect(options.core.tor.control.password).to.not.equal(baseConfig.get('core.tor.control.password'));
      passwords.add(options.core.tor.control.password);
      expect(() => new Config(name, options), `migrated ${name} config does not load`).to.not.throw();
    }
    expect(passwords.size).to.equal(Object.keys(migrated.configs).length);
    expect(baseConfig.get('core.tor.enabled')).to.equal(true);
  });

  it('should leave an existing Tor section alone when re-migrating', async () => {
    const fromVersion = '4.1.1';
    const { version } = JSON.parse(fs.readFileSync(path.join(PACKAGE_ROOT_DIR, 'package.json'), 'utf8'));

    const baseConfig = container.resolve('defaultConfigs').get('base');

    const configFileData = createConfigFile().toObject();
    configFileData.configFormatVersion = fromVersion;
    configFileData.configs.testnet.core.tor.enabled = false;
    configFileData.configs.testnet.core.tor.control.password = 'operator-chosen';
    configFileData.configs.mainnet.core.tor.enabled = true;
    configFileData.configs.mainnet.core.tor.control.password = 'operator-enabled';

    const migrated = migrateConfigFile(configFileData, fromVersion, version);

    expect(migrated.configs.testnet.core.tor).to.deep.equal({
      enabled: false,
      docker: baseConfig.getStored('core.tor.docker'),
      control: { password: 'operator-chosen' },
    });
    expect(migrated.configs.mainnet.core.tor).to.deep.equal({
      enabled: true,
      docker: baseConfig.getStored('core.tor.docker'),
      control: { password: 'operator-enabled' },
    });
  });

  it('should render a migrated legacy config before and after enabling Tor', async () => {
    const { version } = JSON.parse(fs.readFileSync(path.join(PACKAGE_ROOT_DIR, 'package.json'), 'utf8'));
    const baseConfig = container.resolve('defaultConfigs').get('base');
    const renderServiceTemplates = container.resolve('renderServiceTemplates');

    for (const fromVersion of ['4.1.0', '4.1.1', '4.2.0-dev.1']) {
      const configFileData = createConfigFile().toObject();
      configFileData.configFormatVersion = fromVersion;
      const devnetConfig = new Config('devnet', baseConfig.getStoredOptions());
      devnetConfig.set('network', 'devnet');
      configFileData.configs.devnet = devnetConfig.getStoredOptions();
      for (const options of Object.values(configFileData.configs)) {
        delete options.core.tor;
      }

      const migrated = migrateConfigFile(configFileData, fromVersion, version);

      for (const [name, options] of Object.entries(migrated.configs)) {
        const config = new Config(name, options);
        const disabledConf = renderServiceTemplates(config)['core/dash.conf'];
        expect(disabledConf).to.match(/^listenonion=0$/m);
        expect(disabledConf.match(/^bind=.*$/gm)).to.deep.equal(['bind=0.0.0.0']);

        config.set('core.tor.enabled', true);
        const enabledConf = renderServiceTemplates(config)['core/dash.conf'];
        expect(enabledConf).to.match(/^listenonion=1$/m);
        expect(enabledConf.match(/^bind=.*$/gm)).to.deep.equal([
          'bind=0.0.0.0',
          'bind=127.0.0.1=onion',
        ]);
      }
    }
  });

  it('should add the quorum list reload interval to a 5.0.0-beta.3 config, short only on local networks', async () => {
    // Loading is what fails without it: the schema requires the option.
    const fromVersion = '5.0.0-beta.3';
    const { version } = JSON.parse(fs.readFileSync(path.join(PACKAGE_ROOT_DIR, 'package.json'), 'utf8'));

    const configFileData = createConfigFile().toObject();
    configFileData.configFormatVersion = fromVersion;
    // `dashmate setup local` runs the service on `local_seed`, a config of its
    // own next to the `local` preset.
    configFileData.configs.local_seed = structuredClone(configFileData.configs.local);
    configFileData.configs.local_seed.group = 'local';
    for (const options of Object.values(configFileData.configs)) {
      delete options.platform.quorumList.cacheTtlSeconds;
    }
    configFileData.configs.testnet.platform.quorumList.cacheTtlSeconds = 5;

    const migrated = migrateConfigFile(configFileData, fromVersion, version);

    expect(migrated.configs.local.platform.quorumList.cacheTtlSeconds).to.equal(1);
    expect(migrated.configs.local_seed.platform.quorumList.cacheTtlSeconds).to.equal(1);
    expect(migrated.configs.base.platform.quorumList.cacheTtlSeconds).to.equal(60);
    expect(migrated.configs.mainnet.platform.quorumList.cacheTtlSeconds).to.equal(60);
    // An interval the operator chose is left alone.
    expect(migrated.configs.testnet.platform.quorumList.cacheTtlSeconds).to.equal(5);

    for (const [name, options] of Object.entries(migrated.configs)) {
      expect(() => new Config(name, options), `migrated ${name} config does not load`).to.not.throw();
    }
  });

  it('should let Drive call getdeploymentinfo on Core from a 5.0.0-rc.1 config', async () => {
    // Drive reads the platform activation fork with getdeploymentinfo on Core v24, and
    // Core answers a method missing from the consensus user's whitelist with HTTP 403.
    const fromVersion = '5.0.0-rc.1';
    const { version } = JSON.parse(fs.readFileSync(path.join(PACKAGE_ROOT_DIR, 'package.json'), 'utf8'));

    const configFileData = createConfigFile().toObject();
    configFileData.configFormatVersion = fromVersion;
    for (const options of Object.values(configFileData.configs)) {
      const { whitelist } = options.core.rpc.users.drive_consensus;
      expect(whitelist).to.include('getdeploymentinfo');
      whitelist.splice(whitelist.indexOf('getdeploymentinfo'), 1);
    }
    configFileData.configs.testnet.core.rpc.users.drive_consensus.whitelist.push('getblockcount');
    configFileData.configs.mainnet.core.rpc.users.drive_consensus.whitelist = null;

    const migrated = migrateConfigFile(configFileData, fromVersion, version);

    expect(migrated.configs.base.core.rpc.users.drive_consensus.whitelist)
      .to.include('getdeploymentinfo');
    expect(migrated.configs.local.core.rpc.users.drive_consensus.whitelist)
      .to.include('getdeploymentinfo');
    // A method the operator allowed stays allowed.
    expect(migrated.configs.testnet.core.rpc.users.drive_consensus.whitelist)
      .to.include.members(['getdeploymentinfo', 'getblockcount']);
    // A user without a whitelist may already call every method.
    expect(migrated.configs.mainnet.core.rpc.users.drive_consensus.whitelist).to.equal(null);

    for (const [name, options] of Object.entries(migrated.configs)) {
      expect(() => new Config(name, options), `migrated ${name} config does not load`).to.not.throw();
    }
  });

  it('should let Drive call protx info on Core from a 5.0.3 config', async () => {
    // From protocol version 15 Drive reads, with protx info, the operator payout of a
    // masternode whose operator key changed, and Core answers a method missing from the
    // consensus user's whitelist with HTTP 403.
    const fromVersion = '5.0.3';
    const { version } = JSON.parse(fs.readFileSync(path.join(PACKAGE_ROOT_DIR, 'package.json'), 'utf8'));

    const configFileData = createConfigFile().toObject();
    configFileData.configFormatVersion = fromVersion;
    for (const options of Object.values(configFileData.configs)) {
      const { whitelist } = options.core.rpc.users.drive_consensus;
      expect(whitelist).to.include('protxinfo');
      whitelist.splice(whitelist.indexOf('protxinfo'), 1);
    }
    configFileData.configs.testnet.core.rpc.users.drive_consensus.whitelist.push('getblockcount');
    configFileData.configs.mainnet.core.rpc.users.drive_consensus.whitelist = null;

    const migrated = migrateConfigFile(configFileData, fromVersion, version);

    expect(migrated.configs.base.core.rpc.users.drive_consensus.whitelist)
      .to.include('protxinfo');
    expect(migrated.configs.local.core.rpc.users.drive_consensus.whitelist)
      .to.include('protxinfo');
    // A method the operator allowed stays allowed.
    expect(migrated.configs.testnet.core.rpc.users.drive_consensus.whitelist)
      .to.include.members(['protxinfo', 'getblockcount']);
    // A user without a whitelist may already call every method.
    expect(migrated.configs.mainnet.core.rpc.users.drive_consensus.whitelist).to.equal(null);

    for (const [name, options] of Object.entries(migrated.configs)) {
      expect(() => new Config(name, options), `migrated ${name} config does not load`).to.not.throw();
    }
  });

  it('should move a node on the stock Core 23 image to Core 24 and keep an operator image', async () => {
    const fromVersion = '5.0.3';

    const configFileData = getConfigFileDataWrittenBy(fromVersion, null);
    configFileData.configs.testnet.core.docker.image = 'example/dashd:23';
    configFileData.configs.local.core.docker.image = 'dashpay/dashd:24.1.0-nightly';

    const migrated = migrateConfigFile(
      configFileData,
      fromVersion,
      container.resolve('configFormatVersion'),
    );

    expect(migrated.configs.base.core.docker.image).to.equal('dashpay/dashd:24');
    expect(migrated.configs.mainnet.core.docker.image).to.equal('dashpay/dashd:24');
    expect(migrated.configs.testnet.core.docker.image).to.equal('example/dashd:23');
    expect(migrated.configs.local.core.docker.image).to.equal('dashpay/dashd:24.1.0-nightly');

    for (const [name, options] of Object.entries(migrated.configs)) {
      expect(() => new Config(name, options), `migrated ${name} config does not load`).to.not.throw();
    }
  });

  it('should keep a local network or devnet already set up on Core 23', async () => {
    // Core 24 discards the sporks Core 23 stored. On a network whose nodes all
    // move to Core 24 at once no peer has them anymore, and dashmate signs a
    // local network's sporks only while setting it up.
    const fromVersion = '5.0.3';

    const configFileData = getConfigFileDataWrittenBy(fromVersion, null);
    for (const name of ['local_seed', 'local_1']) {
      configFileData.configs[name] = structuredClone(configFileData.configs.local);
      configFileData.configs[name].group = 'local';
    }
    configFileData.configs.devnet_1 = structuredClone(configFileData.configs.testnet);
    configFileData.configs.devnet_1.network = 'devnet';
    configFileData.configs.devnet_1.core.devnet.name = 'one';

    const migrated = migrateConfigFile(
      configFileData,
      fromVersion,
      container.resolve('configFormatVersion'),
    );

    expect(migrated.configs.local_seed.core.docker.image).to.equal('dashpay/dashd:23');
    expect(migrated.configs.local_1.core.docker.image).to.equal('dashpay/dashd:23');
    expect(migrated.configs.devnet_1.core.docker.image).to.equal('dashpay/dashd:23');
    // The preset a new local network is set up from moves, as do public networks.
    expect(migrated.configs.local.core.docker.image).to.equal('dashpay/dashd:24');
    expect(migrated.configs.testnet.core.docker.image).to.equal('dashpay/dashd:24');

    for (const [name, options] of Object.entries(migrated.configs)) {
      expect(() => new Config(name, options), `migrated ${name} config does not load`).to.not.throw();
    }
  });

  // Platform 5.1 needs Dash Core 24. A node whose operator pinned a Core 23 release
  // or build of dashpay/dashd, rather than the `23` tag earlier releases stored,
  // would otherwise stay on Core 23 after the upgrade. The 5.1 prereleases before
  // this one stamped configs without moving those images, so their formats move too.
  ['5.0.3', '5.1.0-dev.1', '5.1.0-dev.3', '5.1.0-dev.4', '5.1.0-rc.1'].forEach((fromVersion) => {
    it(`should move a node on any Core 23 image of dashpay/dashd to Core 24 from config format ${fromVersion}`, function it() {
      const warn = this.sinon.stub(console, 'warn');

      const core23Images = [
        'dashpay/dashd:23',
        'dashpay/dashd:23.1',
        'dashpay/dashd:23.0.2',
        'dashpay/dashd:23.1.4',
        'dashpay/dashd:23-nightly',
        'dashpay/dashd:23.1.8-nightly.2026.09.22',
        `dashpay/dashd:23@sha256:${'0'.repeat(64)}`,
        `dashpay/dashd:23.1.4@sha256:${'ab'.repeat(32)}`,
        // Docker resolves every Docker Hub spelling to the same repository.
        'docker.io/dashpay/dashd:23.0.2',
        'index.docker.io/dashpay/dashd:23.1',
        'registry-1.docker.io/dashpay/dashd:23',
        `docker.io/dashpay/dashd:23.1.4@sha256:${'cd'.repeat(32)}`,
      ];

      const configFileData = getConfigFileDataWrittenBy(fromVersion, null);
      const nodeNames = core23Images.map((image, i) => {
        const network = i % 2 === 0 ? 'mainnet' : 'testnet';
        const name = `${network}_${i}`;
        configFileData.configs[name] = structuredClone(configFileData.configs[network]);
        configFileData.configs[name].core.docker.image = image;

        return name;
      });
      configFileData.configs.local.core.docker.image = 'dashpay/dashd:23.1.4';

      const migrated = migrateConfigFile(
        configFileData,
        fromVersion,
        container.resolve('configFormatVersion'),
      );

      nodeNames.forEach((name, i) => {
        expect(migrated.configs[name].core.docker.image, core23Images[i])
          .to.equal('dashpay/dashd:24');
      });
      expect(migrated.configs.local.core.docker.image).to.equal('dashpay/dashd:24');
      expect(warn).to.not.have.been.called();

      for (const [name, options] of Object.entries(migrated.configs)) {
        expect(() => new Config(name, options), `migrated ${name} config does not load`).to.not.throw();
      }
    });
  });

  // 5.1.0-rc.1 was released without this migration and stamps configs with its own
  // version, so the move has to run for that format whichever release ships it.
  ['5.1.0-rc.2', '5.1.0'].forEach((release) => {
    it(`should move a Core 23 pin stamped by 5.1.0-rc.1 when ${release} ships the move`, function it() {
      this.sinon.stub(console, 'warn');

      const configFileData = getConfigFileDataWrittenBy('5.1.0-rc.1', null);
      configFileData.configs.mainnet.core.docker.image = 'dashpay/dashd:23.0.2';

      const migrated = migrateConfigFile(configFileData, '5.1.0-rc.1', release);

      expect(migrated.configs.mainnet.core.docker.image).to.equal('dashpay/dashd:24');
      expect(migrated.configFormatVersion)
        .to.equal(getConfigFormatVersion(container.resolve('getConfigFileMigrations')(), release));
    });
  });

  it('should keep a Core image from another repository and warn when it may not be Core 24', function it() {
    // An image from another repository is the operator's own build, so dashmate
    // cannot pick its replacement. The operator still has to learn that Platform
    // 5.1 refuses less than Core 24 when the tag names an older Core or none.
    const warn = this.sinon.stub(console, 'warn');
    const fromVersion = '5.0.3';

    const configFileData = getConfigFileDataWrittenBy(fromVersion, null);
    const addNode = (name, network, image) => {
      configFileData.configs[name] = structuredClone(configFileData.configs[network]);
      configFileData.configs[name].core.docker.image = image;
    };

    const mayNotBeCore24 = {
      mainnet: 'myorg/dashd:23.0.2-patched',
      testnet: 'myorg/dashd:patched',
      mainnet_digest: `dashpay/dashd@sha256:${'ab'.repeat(32)}`,
      testnet_registry: 'registry.example.org:5000/dashd:23.1.4',
      // The same path on another registry is another repository.
      mainnet_ghcr: 'ghcr.io/dashpay/dashd:23.0.2',
    };
    const core24 = {
      mainnet_core24: 'myorg/dashd:24.0.3',
      local: 'dashpay/dashd:24.1.0-nightly',
    };
    configFileData.configs.mainnet.core.docker.image = mayNotBeCore24.mainnet;
    configFileData.configs.testnet.core.docker.image = mayNotBeCore24.testnet;
    addNode('mainnet_digest', 'mainnet', mayNotBeCore24.mainnet_digest);
    addNode('testnet_registry', 'testnet', mayNotBeCore24.testnet_registry);
    addNode('mainnet_ghcr', 'mainnet', mayNotBeCore24.mainnet_ghcr);
    addNode('mainnet_core24', 'mainnet', core24.mainnet_core24);
    configFileData.configs.local.core.docker.image = core24.local;

    const migrated = migrateConfigFile(
      configFileData,
      fromVersion,
      container.resolve('configFormatVersion'),
    );

    const warnings = warn.getCalls().map(({ args: [message] }) => message);

    for (const [name, image] of Object.entries({ ...mayNotBeCore24, ...core24 })) {
      expect(migrated.configs[name].core.docker.image, name).to.equal(image);
    }

    expect(warnings).to.have.lengthOf(Object.keys(mayNotBeCore24).length);
    for (const [name, image] of Object.entries(mayNotBeCore24)) {
      const warning = warnings.find((message) => message.includes(`'${name}'`));

      expect(warning, `no warning for ${name}`).to.be.a('string');
      expect(warning).to.include(image);
      expect(warning).to.include('Core 24');
      expect(warning).to.include(`dashmate config set core.docker.image dashpay/dashd:24 --config=${name}`);
    }

    for (const [name, options] of Object.entries(migrated.configs)) {
      expect(() => new Config(name, options), `migrated ${name} config does not load`).to.not.throw();
    }
  });

  it('should keep a Core image pinned by digest and warn even when its tag names Core 24', function it() {
    // Docker runs the image the digest names, whatever the tag says. A tag changed
    // to 24 next to a Core 23 digest still runs Core 23, so the tag cannot vouch
    // for the version.
    const warn = this.sinon.stub(console, 'warn');
    const fromVersion = '5.1.0-rc.1';

    const configFileData = getConfigFileDataWrittenBy(fromVersion, null);
    const pinnedByDigest = {
      mainnet: `myorg/dashd:24.0.3@sha256:${'ab'.repeat(32)}`,
      testnet: `dashpay/dashd:24.0.1@sha256:${'cd'.repeat(32)}`,
    };
    for (const [name, image] of Object.entries(pinnedByDigest)) {
      configFileData.configs[name].core.docker.image = image;
    }

    const migrated = migrateConfigFile(
      configFileData,
      fromVersion,
      container.resolve('configFormatVersion'),
    );

    const warnings = warn.getCalls().map(({ args: [message] }) => message);

    expect(warnings).to.have.lengthOf(Object.keys(pinnedByDigest).length);
    for (const [name, image] of Object.entries(pinnedByDigest)) {
      expect(migrated.configs[name].core.docker.image, name).to.equal(image);

      const warning = warnings.find((message) => message.includes(`'${name}'`));

      expect(warning, `no warning for ${name}`).to.be.a('string');
      expect(warning).to.include(image);
      expect(warning).to.include('pinned by a digest');
      expect(warning).to.include(`dashmate config set core.docker.image dashpay/dashd:24 --config=${name}`);
    }
  });

  it('should keep a local network or devnet on a pinned Core 23 image', function it() {
    // The same reason as for the `23` tag: Core 24 discards the sporks Core 23
    // stored, and dashmate signs a local network's sporks only while setting it up.
    const warn = this.sinon.stub(console, 'warn');
    const fromVersion = '5.1.0-rc.1';

    const configFileData = getConfigFileDataWrittenBy(fromVersion, null);
    for (const name of ['local_seed', 'local_1']) {
      configFileData.configs[name] = structuredClone(configFileData.configs.local);
      configFileData.configs[name].group = 'local';
      configFileData.configs[name].core.docker.image = 'dashpay/dashd:23.1.4';
    }
    configFileData.configs.devnet_1 = structuredClone(configFileData.configs.testnet);
    configFileData.configs.devnet_1.network = 'devnet';
    configFileData.configs.devnet_1.core.devnet.name = 'one';
    configFileData.configs.devnet_1.core.docker.image = 'dashpay/dashd:23.0.2';
    configFileData.configs.local.core.docker.image = 'dashpay/dashd:23.1.4';

    const migrated = migrateConfigFile(
      configFileData,
      fromVersion,
      container.resolve('configFormatVersion'),
    );

    expect(migrated.configs.local_seed.core.docker.image).to.equal('dashpay/dashd:23.1.4');
    expect(migrated.configs.local_1.core.docker.image).to.equal('dashpay/dashd:23.1.4');
    expect(migrated.configs.devnet_1.core.docker.image).to.equal('dashpay/dashd:23.0.2');
    // The preset a new local network is set up from moves.
    expect(migrated.configs.local.core.docker.image).to.equal('dashpay/dashd:24');
    expect(warn).to.not.have.been.called();

    for (const [name, options] of Object.entries(migrated.configs)) {
      expect(() => new Config(name, options), `migrated ${name} config does not load`).to.not.throw();
    }
  });

  it('should keep an operator image that predates the 4.0.0 re-pin', async () => {
    // Every config older than 4.0.0 crosses the unconditional re-pin in that
    // migration, so it is the first place operator intent can be respected. It
    // used to overwrite unconditionally, which destroyed a custom image before
    // any later migration could tell it apart from a stale default.
    const fromVersion = '3.1.0';
    const customDriveImage = 'registry.example.com/security-patched-drive:stable';
    const customRsDapiImage = 'registry.example.com/security-patched-rs-dapi:stable';

    const { version } = JSON.parse(fs.readFileSync(path.join(PACKAGE_ROOT_DIR, 'package.json'), 'utf8'));

    const configFileData = createConfigFile().toObject();
    configFileData.configFormatVersion = fromVersion;
    for (const options of Object.values(configFileData.configs)) {
      options.platform.drive.abci.docker.image = customDriveImage;
      options.platform.dapi.rsDapi.docker.image = customRsDapiImage;
    }

    const migrated = migrateConfigFile(configFileData, fromVersion, version);

    for (const [name, options] of Object.entries(migrated.configs)) {
      expect(options.platform.drive.abci.docker.image).to.equal(
        customDriveImage,
        `operator drive image was overwritten for ${name}`,
      );
      expect(options.platform.dapi.rsDapi.docker.image).to.equal(
        customRsDapiImage,
        `operator rs-dapi image was overwritten for ${name}`,
      );
    }
  });

  it('should unset a stock tag carried across majors', async () => {
    // A config from before 4.0.0 carries a tag of its own era. Those still have
    // to be recognised as published defaults, or an operator who never chose an
    // image is stranded on a tag nothing moves any more.
    const fromVersion = '3.1.0';

    const { version } = JSON.parse(fs.readFileSync(path.join(PACKAGE_ROOT_DIR, 'package.json'), 'utf8'));

    // v1.0.0 and v1.0.1 derived major.minor tags; the derivation changed to the
    // major alone in v1.0.2, and the 0.x line used major.minor throughout.
    for (const tag of ['3', '2', '1-dev', '1.0', '1.0-rc', '0.25', '0.24']) {
      const configFileData = createConfigFile().toObject();
      configFileData.configFormatVersion = fromVersion;
      for (const options of Object.values(configFileData.configs)) {
        options.platform.drive.abci.docker.image = `dashpay/drive:${tag}`;
        options.platform.dapi.rsDapi.docker.image = `dashpay/rs-dapi:${tag}`;
      }

      const migrated = migrateConfigFile(configFileData, fromVersion, version);

      for (const [name, options] of Object.entries(migrated.configs)) {
        expect(options.platform.drive.abci.docker.image).to.equal(
          null,
          `stock drive image dashpay/drive:${tag} was not unset for ${name}`,
        );
      }
    }
  });

  it('should carry an operator image from the oldest migratable config to the newest', async () => {
    // The strongest form of the guarantee: a config old enough to cross every
    // migration in the table still arrives with the operator's image intact.
    // These re-pins used to overwrite unconditionally, so an operator running
    // their own build lost it at the first one they crossed - far earlier than
    // any guard could see it.
    const customDriveImage = 'registry.example.com/security-patched-drive:stable';
    const { version } = JSON.parse(fs.readFileSync(path.join(PACKAGE_ROOT_DIR, 'package.json'), 'utf8'));

    const oldConfigFileData = getConfigFileDataV0250();
    for (const options of Object.values(oldConfigFileData.configs)) {
      options.platform.drive.abci.docker.image = customDriveImage;
    }

    const migrated = migrateConfigFile(
      oldConfigFileData,
      oldConfigFileData.configFormatVersion,
      version,
    );

    for (const [name, options] of Object.entries(migrated.configs)) {
      expect(options.platform.drive.abci.docker.image).to.equal(
        customDriveImage,
        `operator drive image was overwritten for ${name}`,
      );
    }
  });

  // Upgrading Dashmate has to leave a mark on the config file even when nothing
  // needed migrating, because that recorded version is the only thing that tells
  // the next command every config is stale. `ConfigFileJsonRepository.read()`
  // marks all configs changed when the version moved, and that is what re-renders
  // service templates after an upgrade. Stamping the version only when a
  // migration happened to apply would leave nodes running templates rendered by
  // an older Dashmate, with nothing to signal it.
  it('should record the new version after an upgrade even when no migration applies', () => {
    const configFileData = getConfigFileDataV0250();

    // Both versions sit above every migration key, so nothing can match and the
    // recorded version is the only thing the upgrade can change.
    const installedVersion = '98.0.0';
    const upgradedVersion = '99.0.0';

    configFileData.configFormatVersion = installedVersion;

    const migrated = migrateConfigFile(
      configFileData,
      configFileData.configFormatVersion,
      upgradedVersion,
    );

    expect(migrated.configFormatVersion).to.equal(upgradedVersion);

    // And migrating again from there is a no-op, so the mark does not repeat.
    const again = migrateConfigFile(
      migrated,
      migrated.configFormatVersion,
      upgradedVersion,
    );

    expect(again.configFormatVersion).to.equal(upgradedVersion);
  });

  describe('SSL private key', () => {
    // The migrations copy the certificate files to their new location, and a copy
    // keeps the permissions of the source. Keys created before dashmate restricted
    // them are world-readable and must not be carried over that way.
    let tempHomeDir;

    beforeEach(() => {
      tempHomeDir = HomeDir.createTemp();

      homeDir.change(tempHomeDir);
    });

    afterEach(() => {
      tempHomeDir.remove();
    });

    /**
     * @param {string} filePath
     */
    function createWorldReadablePrivateKey(filePath) {
      fs.mkdirSync(path.dirname(filePath), { recursive: true });
      fs.writeFileSync(filePath, 'PRIVATE KEY', 'utf8');
      fs.chmodSync(filePath, 0o644);
    }

    /**
     * @param {string} filePath
     * @returns {number}
     */
    function getPermissions(filePath) {
      // eslint-disable-next-line no-bitwise
      return fs.statSync(filePath).mode & 0o777;
    }

    it('should restrict the private key moved out of the legacy ssl directory', () => {
      createWorldReadablePrivateKey(tempHomeDir.joinPath('ssl', 'testnet', 'private.key'));

      const getConfigFileMigrations = container.resolve('getConfigFileMigrations');

      getConfigFileMigrations()['0.25.7']({
        configs: {
          testnet: { network: 'testnet' },
        },
      });

      const newFilePath = tempHomeDir.joinPath(
        'testnet',
        'platform',
        'dapi',
        'envoy',
        'ssl',
        'private.key',
      );

      expect(getPermissions(newFilePath)).to.equal(0o600);
    });

    it('should restrict the private key moved from envoy to the gateway directory', () => {
      createWorldReadablePrivateKey(tempHomeDir.joinPath(
        'testnet',
        'platform',
        'dapi',
        'envoy',
        'ssl',
        'private.key',
      ));

      const { version } = JSON.parse(fs.readFileSync(path.join(PACKAGE_ROOT_DIR, 'package.json'), 'utf8'));

      migrateConfigFile(
        mockConfigFileData,
        mockConfigFileData.configFormatVersion,
        version,
      );

      const newFilePath = tempHomeDir.joinPath(
        'testnet',
        'platform',
        'gateway',
        'ssl',
        'private.key',
      );

      expect(getPermissions(newFilePath)).to.equal(0o600);
    });
  });
});
