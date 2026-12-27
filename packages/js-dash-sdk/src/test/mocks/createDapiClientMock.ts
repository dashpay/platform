import { getLatestProtocolVersion } from '@dashevo/wasm-dpp';
import { SinonSandbox } from 'sinon';

export function createDapiClientMock(sinon: SinonSandbox) {
  return {
    platform: {
      broadcastStateTransition: sinon.stub(),
      getIdentity: sinon.stub(),
      waitForStateTransitionResult: sinon.stub().resolves({ proof: {}, metadata: {} }),
      getDataContract: sinon.stub(),
      getIdentityContractNonce: sinon.stub().resolves({ identityContractNonce: BigInt(1) }),
      getIdentityNonce: sinon.stub().resolves({ identityNonce: BigInt(1) }),
      // A network at the latest protocol version the bundled DPP knows
      getStatus: sinon.stub().callsFake(async () => ({
        getVersionStatus: () => ({ getDriveCurrentProtocol: () => getLatestProtocolVersion() }),
      })),
    },
  };
}
