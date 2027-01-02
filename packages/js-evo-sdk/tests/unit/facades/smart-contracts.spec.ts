import type { SinonStub } from 'sinon';
import init, * as wasmSDKPackage from '@dashevo/wasm-sdk';
import { contractValues, EvoSDK } from '../../../dist/sdk.js';

const contractId = 'GWRSAVFMjXx8HpQFaNJMqBV7MBgMK4br5UESsB4S31Ec';

describe('SmartContractsFacade', () => {
  let wasmSdk: wasmSDKPackage.WasmSdk;
  let client: EvoSDK;
  let getContractExecutionStub: SinonStub;
  let getContractExecutionWithProofInfoStub: SinonStub;
  let smartContractCallStub: SinonStub;
  let smartContractActStub: SinonStub;
  let contractVoteStub: SinonStub;

  beforeEach(async function setup() {
    await init();
    wasmSdk = await wasmSDKPackage.WasmSdkBuilder.testnet().build();
    client = EvoSDK.fromWasm(wasmSdk);

    getContractExecutionStub = this.sinon.stub(wasmSdk, 'getContractExecution').resolves(undefined);
    getContractExecutionWithProofInfoStub = this.sinon
      .stub(wasmSdk, 'getContractExecutionWithProofInfo')
      .resolves({ data: ['main'], proof: {}, metadata: {} } as never);
    smartContractCallStub = this.sinon
      .stub(wasmSdk, 'smartContractCall')
      .resolves({ returned: 7n, receiptId: contractId, receipt: undefined });
    smartContractActStub = this.sinon
      .stub(wasmSdk, 'smartContractAct')
      .resolves({ $type: 'codeStored', hashes: [] });
    contractVoteStub = this.sinon
      .stub(wasmSdk, 'contractVote')
      .resolves(wasmSDKPackage.Vote.contractVote(contractId, true));
  });

  describe('query()', () => {
    it('should forward the question and type its answer', async () => {
      const query = { $type: 'versions', contractId, limit: 5 } as const;
      await client.smartContracts.query(query);
      expect(getContractExecutionStub).to.be.calledOnceWithExactly(query);

      const { data } = await client.smartContracts.queryWithProof({ $type: 'buckets', contractId });
      const names: string[] = data;
      expect(names).to.deep.equal(['main']);
      expect(getContractExecutionWithProofInfoStub)
        .to.be.calledOnceWithExactly({ $type: 'buckets', contractId });
    });

    it('should ask for the state of a contract', async () => {
      const state = await client.smartContracts.state(contractId);
      expect(state).to.equal(undefined);
      expect(getContractExecutionStub).to.be.calledOnceWithExactly({ $type: 'state', contractId });
    });
  });

  describe('call()', () => {
    const options = {
      contractId, method: 'count.add', arguments: [], maxFee: 1n,
    } as unknown as wasmSDKPackage.SmartContractCallOptions;

    it('should return what the method returned', async () => {
      const receipt = await client.smartContracts.call<bigint>(options);
      expect(smartContractCallStub).to.be.calledOnceWithExactly(options);
      expect(receipt).to.deep.equal({ returned: 7n, receiptId: contractId, receipt: undefined });
    });

    it('should convert it to the declared type', async () => {
      const { returned } = await client.smartContracts.call(options, (value) => Number(value));
      expect(returned).to.equal(7);
    });

    it('should convert nothing when no receipt tells what was returned', async () => {
      smartContractCallStub.resolves({ returned: undefined, receiptId: contractId });
      const { returned } = await client.smartContracts.call(options, (value) => Number(value));
      expect(returned).to.equal(undefined);
    });
  });

  describe('act()', () => {
    it('should forward the action', async () => {
      const options = {
        contractId, action: { $type: 'storeCode', modules: [] },
      } as unknown as wasmSDKPackage.SmartContractActOptions;
      const outcome = await client.smartContracts.act(options);
      expect(smartContractActStub).to.be.calledOnceWithExactly(options);
      expect(outcome).to.deep.equal({ $type: 'codeStored', hashes: [] });
    });
  });

  describe('vote()', () => {
    it('should forward the vote', async () => {
      const options = { contractId, inFavour: true } as unknown as wasmSDKPackage.ContractVoteOptions;
      const vote = await client.smartContracts.vote(options);
      expect(contractVoteStub).to.be.calledOnceWithExactly(options);
      expect(vote.inFavour).to.equal(true);
    });
  });

  describe('tokenHolderId()', () => {
    it('should name the contract itself for its main bucket only', async () => {
      expect(await client.smartContracts.tokenHolderId(contractId, 'main')).to.equal(contractId);
      const holderId = await client.smartContracts.tokenHolderId(contractId, 'prizes');
      expect(holderId).to.match(/^[1-9A-HJ-NP-Za-km-z]{42,44}$/).and.not.equal(contractId);
    });
  });
});

describe('contractValues', () => {
  it('should mark what JavaScript has no type for', () => {
    expect(contractValues.identifier(contractId)).to.deep.equal({ $identifier: contractId });
    expect(contractValues.float(1)).to.deep.equal({ $float: 1 });
  });
});
