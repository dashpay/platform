import { expect } from 'chai';
import {
  Address, HDPrivateKey, Script, Transaction,
} from '@dashevo/dashcore-lib';
import { createAssetLockTransaction } from './createAssetLockTransaction';

const RELAY_FEE_PER_BYTE = 100;

describe('Dash - Platform - createAssetLockTransaction', () => {
  // @ts-ignore
  const hdPrivateKey = new HDPrivateKey(undefined, 'testnet');
  // @ts-ignore
  const address: Address = hdPrivateKey.privateKey.toAddress('testnet');

  function createLock(values: number[], fundingAmount: number) {
    const utxos = values.map((satoshis, outputIndex) => new Transaction.UnspentOutput({
      txId: 'ab'.repeat(32),
      outputIndex,
      script: Script.buildPublicKeyHashOut(address).toString(),
      satoshis,
      address: address.toString(),
    } as any));

    const account = {
      getUnusedAddress: () => ({ address: address.toString() }),
      getUTXOS: () => utxos,
      getTotalBalance: () => values.reduce((total, value) => total + value, 0),
      getPrivateKeys: (addresses: string[]) => addresses.map(() => hdPrivateKey),
    };

    return createAssetLockTransaction.call(
      { client: { network: 'testnet', getWalletAccount: async () => account } } as any,
      fundingAmount,
    );
  }

  function expectRelayable(transaction: any, fundingAmount: number) {
    const inputAmount = transaction.inputs
      .reduce((total, input) => total + input.output.satoshis, 0);
    const outputAmount = transaction.outputs
      .reduce((total, output) => total + output.satoshis, 0);

    expect(transaction.isFullySigned()).to.equal(true);
    expect(transaction.outputs[0].satoshis).to.equal(fundingAmount);
    expect(inputAmount - outputAmount)
      .to.be.at.least(transaction.toBuffer().length * RELAY_FEE_PER_BYTE);
  }

  [1, 2, 10].forEach((count) => {
    it(`should pay the relay fee with ${count} inputs`, async () => {
      const fundingAmount = count * 10000000 - 5000000;

      const { transaction } = await createLock(new Array(count).fill(10000000), fundingAmount);

      expect(transaction.inputs).to.have.lengthOf(count);
      expect(transaction.outputs).to.have.lengthOf(2);
      expectRelayable(transaction, fundingAmount);
    });
  });

  it('should add a coin when the selected ones do not cover the fee', async () => {
    const { transaction } = await createLock([1000000, 1000000], 1000000);

    expect(transaction.inputs).to.have.lengthOf(2);
    expectRelayable(transaction, 1000000);
  });

  it('should not ask for the fee of a change output there is no room for', async () => {
    const { transaction } = await createLock([1000000], 978000);

    expect(transaction.outputs).to.have.lengthOf(1);
    expectRelayable(transaction, 978000);
  });

  it('should refuse a wallet that covers the amount but not the fee', async () => {
    let error;
    try {
      await createLock([1000000], 1000000);
    } catch (e) {
      error = e;
    }

    expect(error).to.be.an.instanceOf(Error);
    expect(error.message).to.include('Unsufficient utxos');
  });
});
