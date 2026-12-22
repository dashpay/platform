import { expect } from 'chai';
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

  it('should request the deprecated RPC output Platform reads', () => {
    const dashConf = renderServiceTemplates(config)['core/dash.conf'];

    expect(dashConf.match(/^deprecatedrpc=.*$/gm))
      .to.deep.equal(['deprecatedrpc=service', 'deprecatedrpc=warnings']);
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
