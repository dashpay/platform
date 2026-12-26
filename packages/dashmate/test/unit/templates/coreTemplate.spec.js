import crypto from 'node:crypto';
import { expect } from 'chai';
import { applySingleNodeProfile } from '../../../src/core/quorum/detectSingleNodeQuorumSupport.js';
import HomeDir from '../../../src/config/HomeDir.js';
import getBaseConfigFactory from '../../../configs/defaults/getBaseConfigFactory.js';
import renderTemplateFactory from '../../../src/templates/renderTemplateFactory.js';
import renderServiceTemplatesFactory from '../../../src/templates/renderServiceTemplatesFactory.js';

describe('Core config template', () => {
  let config;
  let renderServiceTemplates;

  beforeEach(() => {
    config = getBaseConfigFactory(HomeDir.createTemp())();
    renderServiceTemplates = renderServiceTemplatesFactory(renderTemplateFactory());
  });

  it('should render the default local file byte for byte with fixed RPC salts', function test() {
    config.set('network', 'local');
    this.sinon.stub(crypto, 'randomBytes').callsFake((n) => Buffer.alloc(n));
    const file = renderServiceTemplates(config)['core/dash.conf'];
    expect(crypto.createHash('sha256').update(file).digest('hex'))
      .to.equal('1148ae490674789236ed3ca142df9326c22b02b64827cd1c0ca6e9830d105ad2');
  });

  ['rotation', 'legacy'].forEach((profile) => {
    it(`should render the ${profile} parameters and matching instant locks`, () => {
      config.set('network', 'local');
      applySingleNodeProfile(config, profile);
      const file = renderServiceTemplates(config)['core/dash.conf'];
      const rotation = profile === 'rotation';
      expect(file).to.include('\ndeprecatedrpc=warnings\n');
      expect(file.match(/^llmqtest.*params=.*$/gm)).to.have.length(rotation ? 5 : 3);
      if (rotation) {
        expect(file).to.include('llmqtestdip0024params=4:1').and.include('dip0024quorumsheight=2147483646');
        expect(file).to.include('llmqtestinstantsenddip0024=llmq_test_dip0024');
      } else {
        expect(file).to.include('llmqtestparams=1:1').and.not.include('dip0024quorumsheight');
      }
      expect(config.get('platform.drive.abci.instantLock.quorum')).to.deep.equal({
        llmqType: rotation ? 103 : 104, dkgInterval: 24, activeSigners: 2, rotation,
      });
    });
  });

  it('should let a local node sync from every peer however old its chain is', () => {
    config.set('network', 'local');

    const dashConf = renderServiceTemplates(config)['core/dash.conf'];
    const [maxTipAge] = dashConf.split('[regtest]')[1].match(/^maxtipage=(\d+)$/m).slice(1);

    // Core asks a single peer for headers while its best block is older than
    // this. A stopped local network, or one restored from a CI cache, is older
    // than Core's default of 6 hours, and its nodes then never ask the seed.
    const year = 365 * 24 * 60 * 60;
    expect(Number(maxTipAge)).to.be.at.least(year);
  });

  ['mainnet', 'testnet', 'devnet'].forEach((network) => {
    it(`should keep Core's default tip age on ${network}`, () => {
      config.set('network', network);

      const dashConf = renderServiceTemplates(config)['core/dash.conf'];

      expect(dashConf).to.not.match(/maxtipage/);
    });
  });
});
