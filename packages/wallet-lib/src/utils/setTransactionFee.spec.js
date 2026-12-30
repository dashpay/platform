const { expect } = require('chai');
const { PrivateKey, Script, Transaction } = require('@dashevo/dashcore-lib');

const createTransaction = require('../types/Account/methods/createTransaction');
const { simpleDescendingAccumulator } = require('./coinSelections/strategies');
const setTransactionFee = require('./setTransactionFee');

const RELAY_FEE_PER_BYTE = 100;

describe('Utils - setTransactionFee', () => {
  const privateKey = new PrivateKey(undefined, 'testnet');
  const address = privateKey.toAddress('testnet').toString();
  const recipient = new PrivateKey(undefined, 'testnet').toAddress('testnet').toString();

  const createUtxos = (values) => values.map((satoshis, outputIndex) => (
    new Transaction.UnspentOutput({
      txId: 'ab'.repeat(32),
      outputIndex,
      script: Script.buildPublicKeyHashOut(privateKey.toAddress('testnet')).toString(),
      satoshis,
      address,
    })
  ));

  const sum = (items) => items.reduce((total, { satoshis }) => total + satoshis, 0);

  const expectRelayable = (transaction, utxos) => {
    const paidFee = sum(utxos) - sum(transaction.outputs);

    expect(transaction.isFullySigned()).to.equal(true);
    expect(paidFee).to.be.at.least(transaction.toBuffer().length * RELAY_FEE_PER_BYTE);
    expect(transaction.getFee()).to.equal(paidFee);
    expect(() => transaction.serialize()).to.not.throw();

    return paidFee;
  };

  it('should price the signed size with the change output', () => {
    const utxos = createUtxos([1000000]);
    const transaction = new Transaction().from(utxos).to(recipient, 500000).change(address);

    const fee = setTransactionFee(transaction);
    transaction.sign(privateKey);

    expect(fee).to.equal(22600);
    expect(transaction.outputs).to.have.lengthOf(2);
    expect(expectRelayable(transaction, utxos)).to.equal(fee);
  });

  it('should keep the change output when it is worth less than a fee for a whole kB', () => {
    const utxos = createUtxos([560000]);
    const transaction = new Transaction().from(utxos).to(recipient, 500000).change(address);

    setTransactionFee(transaction);
    transaction.sign(privateKey);

    expect(transaction.outputs).to.have.lengthOf(2);
    expectRelayable(transaction, utxos);
  });

  it('should add change that would be dust to the fee', () => {
    const utxos = createUtxos([1000000]);
    const transaction = new Transaction().from(utxos).to(recipient, 977300).change(address);

    expect(setTransactionFee(transaction)).to.equal(19200);
    transaction.sign(privateKey);

    expect(transaction.outputs).to.have.lengthOf(1);
    expect(expectRelayable(transaction, utxos)).to.equal(22700);
  });

  it('should set the fee the inputs can pay and return the one needed', () => {
    const transaction = new Transaction()
      .from(createUtxos([1000000])).to(recipient, 990000).change(address);

    expect(setTransactionFee(transaction)).to.equal(19200);
    expect(transaction.getFee()).to.equal(10000);
  });

  it('should pay the minimum fee when it is higher', () => {
    const transaction = new Transaction()
      .from(createUtxos([1000000])).to(recipient, 500000).change(address);

    expect(setTransactionFee(transaction, 50000)).to.equal(50000);
    expect(transaction.getFee()).to.equal(50000);
  });

  describe('createTransaction', () => {
    const createAccount = (utxos) => ({
      strategy: simpleDescendingAccumulator,
      getUTXOS: () => utxos,
      getUnusedAddress: () => ({ address }),
      getPrivateKeys: () => [privateKey],
      keyChainStore: {
        getMasterKeyChain: () => ({ sign: (tx, privateKeys) => tx.sign(privateKeys) }),
      },
    });

    [1, 2, 6, 20, 100].forEach((count) => {
      it(`should pay the relay fee with ${count} inputs and change`, () => {
        const utxos = createUtxos(new Array(count).fill(10000000));

        const transaction = createTransaction.call(createAccount(utxos), {
          recipient, satoshis: count * 10000000 - 5000000,
        });

        expect(transaction.inputs).to.have.lengthOf(count);
        expect(transaction.outputs).to.have.lengthOf(2);
        expectRelayable(transaction, utxos);
      });

      it(`should pay the relay fee when it sweeps ${count} inputs`, () => {
        const utxos = createUtxos(new Array(count).fill(1000000));

        const transaction = createTransaction.call(createAccount(utxos), {
          recipient, satoshis: count * 1000000,
        });

        expect(transaction.inputs).to.have.lengthOf(count);
        expect(transaction.outputs).to.have.lengthOf(1);
        expectRelayable(transaction, utxos);
      });
    });

    it('should pay the relay fee for an InstantSend transaction', () => {
      const utxos = createUtxos([1000000]);

      expectRelayable(createTransaction.call(createAccount(utxos), {
        recipient, satoshis: 500000, isInstantSend: true,
      }), utxos);
    });

    [20000, 21000, 22600, 25000, 28000, 31000].forEach((remainder) => {
      it(`should pay the relay fee when ${remainder} duffs remain for it`, () => {
        const utxos = createUtxos([1000000]);

        expectRelayable(createTransaction.call(createAccount(utxos), {
          recipient, satoshis: 1000000 - remainder,
        }), utxos);
      });
    });

    it('should add a coin for the fee when it is not deducted', () => {
      const utxos = createUtxos([1000000, 1000000]);

      const transaction = createTransaction.call(createAccount(utxos), {
        recipient, satoshis: 990000, deductFee: false,
      });

      expect(transaction.inputs).to.have.lengthOf(2);
      expect(transaction.outputs[0].satoshis).to.equal(990000);
      expectRelayable(transaction, utxos);
    });

    it('should not ask for the fee of a change output there is no room for', () => {
      const utxos = createUtxos([1000000]);

      const transaction = createTransaction.call(createAccount(utxos), {
        recipient, satoshis: 979000, deductFee: false,
      });

      expect(transaction.outputs).to.have.lengthOf(1);
      expect(expectRelayable(transaction, utxos)).to.equal(21000);
    });

    it('should refuse a payment whose fee is neither covered nor deducted', () => {
      const utxos = createUtxos([1000000]);

      expect(() => createTransaction.call(createAccount(utxos), {
        recipient, satoshis: 1000000, deductFee: false,
      })).to.throw('Unsufficient funds to cover the output');
    });

    it('should refuse a strategy that does not add coins for the fee', () => {
      const utxos = createUtxos([1000000, 1000000]);
      const strategy = (utxosList, ...args) => (
        simpleDescendingAccumulator(utxosList.slice(0, 1), [{ address: recipient, satoshis: 1 }], ...args.slice(1))
      );

      expect(() => createTransaction.call(createAccount(utxos), {
        recipient, satoshis: 990000, deductFee: false, strategy,
      })).to.throw('do not cover the outputs and the fee');
    });

    it('should refuse an empty list of recipients', () => {
      expect(() => createTransaction.call(createAccount(createUtxos([1000000])), { recipients: [] }))
        .to.throw('outputsList must contains at least 1 output');
    });

    it('should spend the largest coin before small ones', () => {
      const utxos = createUtxos([...new Array(10).fill(1000), 1000000]);

      const transaction = createTransaction.call(createAccount(utxos), {
        recipient, satoshis: 900000,
      });

      expect(transaction.inputs).to.have.lengthOf(1);
      expect(transaction.outputs[0].satoshis).to.equal(900000);
      expectRelayable(transaction, utxos.slice(-1));
    });
  });
});
