import { expect } from 'chai';
import { getLatestProtocolVersion } from '@dashevo/wasm-dpp';
import getDataContractFixture from '@dashevo/wasm-dpp/lib/test/fixtures/getDataContractFixture';
import { Platform } from './index';
import 'mocha';
import Client from '../Client';

describe('Dash - Platform', () => {
  it('should provide expected class', () => {
    expect(Platform.name).to.be.equal('Platform');
    expect(Platform.constructor.name).to.be.equal('Function');
  });

  it('should use the protocol version passed through options', async () => {
    const platform = new Platform({
      client: new Client({ network: 'testnet' }),
      network: 'testnet',
      driveProtocolVersion: 1,
    });

    await platform.initialize();

    expect(platform.protocolVersion).to.equal(1);
  });

  it('should default to the latest protocol version on testnet', async () => {
    // Regression: testnet must not be pinned to an old protocol version.
    // wasm-dpp deserializes fetched contracts at this version, and an old
    // version downgrades a V1 config (sized_integer_types) to V0, which the
    // network rejects on contract update ("config version 0 is not supported").
    const platform = new Platform({
      client: new Client({ network: 'testnet' }),
      network: 'testnet',
    });

    await platform.initialize();

    expect(platform.protocolVersion).to.equal(getLatestProtocolVersion());
  });

  describe('getContractWriteDpp()', () => {
    function platformWithNetworkStatus(
      getStatus: () => Promise<any>,
      driveProtocolVersion?: number,
    ) {
      const client = new Client({ network: 'testnet' });
      const platform = new Platform({
        client,
        network: 'testnet',
        driveProtocolVersion,
      });
      // @ts-ignore
      client.getDAPIClient().platform.getStatus = getStatus;
      return platform;
    }

    function statusAt(protocolVersion: number) {
      return async () => ({
        getVersionStatus: () => ({ getDriveCurrentProtocol: () => protocolVersion }),
      });
    }

    it('should build contract writes for the protocol version the network runs', async () => {
      const networkVersion = getLatestProtocolVersion() - 1;
      const platform = platformWithNetworkStatus(statusAt(networkVersion));

      const dpp = await platform.getContractWriteDpp();

      expect(dpp).to.not.equal(platform.dpp);
      expect(dpp.protocolVersion).to.equal(networkVersion);
      // Reads still use the latest version of the bundled DPP
      expect(platform.dpp.protocolVersion).to.equal(getLatestProtocolVersion());
      // The same instance serves the next write at that version
      expect(await platform.getContractWriteDpp()).to.equal(dpp);

      // A create built for protocol version 15 carries the contract as schemas, the format a
      // network at 15 takes, where the bundled latest version carries typed definitions
      const dataContract = await getDataContractFixture();
      const carriedFormat = (writeDpp: any) => writeDpp.dataContract
        .createDataContractCreateTransition(dataContract)
        .toObject().dataContract.$formatVersion;
      expect(carriedFormat(dpp)).to.equal(networkVersion >= 16 ? '3' : '1');
      expect(carriedFormat(platform.dpp)).to.equal('3');
    });

    it('should build contract writes at the latest version on a network that runs it', async () => {
      const platform = platformWithNetworkStatus(statusAt(getLatestProtocolVersion()));

      expect(await platform.getContractWriteDpp()).to.equal(platform.dpp);
    });

    it('should build contract writes at the protocol version passed through options', async () => {
      let asked = false;
      const platform = platformWithNetworkStatus(async () => {
        asked = true;
        throw new Error('not expected');
      }, 1);

      const dpp = await platform.getContractWriteDpp();

      expect(dpp).to.equal(platform.dpp);
      expect(dpp.protocolVersion).to.equal(1);
      expect(asked).to.equal(false);
    });

    it('should not guess a version when the network does not say', async () => {
      // Not on a failed lookup, and not after an earlier one succeeded
      let available = true;
      const networkVersion = getLatestProtocolVersion() - 1;
      const platform = platformWithNetworkStatus(async () => {
        if (!available) {
          throw new Error('unavailable');
        }
        return statusAt(networkVersion)();
      });

      expect((await platform.getContractWriteDpp()).protocolVersion).to.equal(networkVersion);

      available = false;
      let error: any;
      try {
        await platform.getContractWriteDpp();
      } catch (e) {
        error = e;
      }
      expect(error).to.be.an.instanceOf(Error);
      expect(error.message).to.include('Could not learn the protocol version');
      expect(error.message).to.include('unavailable');

      // Nor when the status holds no version
      const silent = platformWithNetworkStatus(statusAt(0));
      error = undefined;
      try {
        await silent.getContractWriteDpp();
      } catch (e) {
        error = e;
      }
      expect(error).to.be.an.instanceOf(Error);
      expect(error.message).to.include('Could not learn the protocol version');
    });
  });
});
