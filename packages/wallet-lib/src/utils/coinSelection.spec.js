const {expect} = require('chai');
const {Transaction, Address, Script} = require('@dashevo/dashcore-lib');
const coinSelection = require('./coinSelection');
const {utxosList} = require('../../fixtures/crackspice');
const STRATEGIES = require('./coinSelections/strategies');
const TransactionEstimator = require('./coinSelections/TransactionEstimator')

const utxosListAsUnspentOutput = utxosList.map((utxo)=> Transaction.UnspentOutput(utxo));
const outputs = {
  ONE_DASH: {
    satoshis: 100000000,
    address: new Address('ybefxSHaEbDATvq5gVCxjV375NWus3ttV7'),
  },
  HUNDRED_DASH: {
    satoshis: 10000000000,
    address: new Address('ybefxSHaEbDATvq5gVCxjV375NWus3ttV7'),
  },
  TWENTY_FIVE_DASH: {
    satoshis: 2500000000,
    address: new Address('ybefxSHaEbDATvq5gVCxjV375NWus3ttV7'),
  },
  FORTY_FIVE_DASH: {
    satoshis: 4500000000,
    address: new Address('ybefxSHaEbDATvq5gVCxjV375NWus3ttV7'),
  },
  MILLION_DASH: {
    satoshis: 100000000000000,
    address: new Address('ybefxSHaEbDATvq5gVCxjV375NWus3ttV7'),
  },
};
describe('Utils - coinSelection', function suite() {
  this.timeout(10000);
  it('should require a utxosList', () => {
    expect(() => coinSelection()).to.throw('A utxosList is required');
  });
  it('should require a utxosList as an array', () => {
    expect(() => coinSelection({})).to.throw('UtxosList is expected to be an array of utxos');
  });
  it('should require a utxosList with at least one utxo', () => {
    expect(() => coinSelection([])).to.throw('utxosList must contain at least 1 utxo');
  });

  it('should require a utxosList with valid utxo', () => {
    expect(() => coinSelection([{
      toto: true,
    }])).to.throw('An outputsList is required in order to perform a selection');
  });


  it('should require a outputsList', () => {
    expect(() => coinSelection(utxosList)).to.throw('An outputsList is required in order to perform a selection');
  });
  // return;
  it('should require a outputsList as an array', () => {
    expect(() => coinSelection(utxosListAsUnspentOutput, {})).to.throw('outputsList must be an array of outputs');
  });
  it('should require a outputsList with at least one output', () => {
    expect(() => coinSelection(utxosList, [])).to.throw('outputsList must contains at least 1 output');
  });
  it('should require a outputsList with valid outputs', () => {
    expect(() => coinSelection(utxosListAsUnspentOutput, [{toto: true}])).to.throw('data parameter supplied is not a string.');
  });
  it('should alert if the total satoshis is not enough', () => {
    expect(() => coinSelection(utxosListAsUnspentOutput, [outputs.HUNDRED_DASH])).to.throw('Unsufficient utxos (7099960000) to cover the output : 10000000000. Diff : -2900040000');
  });
  it('should work with normal utxo format', () => {
    const output = new Transaction.UnspentOutput({
      address: 'yW5qRPWdp1NzvxPbE4v95FDCxjxNqDEi42',
      txId: 'd928aedc4ecc6c251cabee0672c19308573e5b4898c32779f3fd211dd8a1fbd8',
      outputIndex: 1,
      script: '76a9146b1e46d3f3d559dda4468cc30a7b612705eb810f88ac',
      satoshis: 12999997288,
    });

    const result = coinSelection([output], [{
      satoshis: 2999997288,
      address: 'ybefxSHaEbDATvq5gVCxjV375NWus3ttV7',
    }]);
    const expectedResult = {
      utxos: [output],
      outputs: [{satoshis: 2999997288, address: 'ybefxSHaEbDATvq5gVCxjV375NWus3ttV7', scriptType: 'P2PKH'}],
      feeCategory: 'normal',
      estimatedFee: 20800,
      utxosValue: 12999997288,
    };

    expect(result).to.deep.equal(expectedResult);
  });
  [
    ['ONE_DASH', [999990000], 20800],
    ['TWENTY_FIVE_DASH', [999990000, 849990000, 699980000], 50400],
    ['FORTY_FIVE_DASH', [
      999990000, 849990000, 699980000, 500000000, 500000000,
      400000000, 200000000, 200000000, 200000000,
    ], 139200],
  ].forEach(([name, values, estimatedFee]) => {
    it(`should select the largest utxos for ${name}`, () => {
      const result = coinSelection(utxosListAsUnspentOutput, [outputs[name]], false, 'normal', STRATEGIES.simpleDescendingAccumulator);

      expect(result.utxos.map(({ satoshis }) => satoshis)).to.deep.equal(values);
      expect(result.outputs).to.deep.equal([outputs[name]]);
      expect(result.feeCategory).to.equal('normal');
      expect(result.estimatedFee).to.equal(estimatedFee);
      expect(result.utxosValue).to.equal(values.reduce((total, value) => total + value, 0));
    });
  });
  it('should handle externally crafted strategy', function () {
    // A dummy strategy that takes a random selection of utxo
    const externalStrategy = (utxosList, outputsList, deductFee = false, feeCategory = 'normal') => {
      const copiedUtxos = [...utxosList];
      const txEstimator = new TransactionEstimator(feeCategory);

      txEstimator.addOutputs(outputsList);

      let inputValue = 0;
      let outputValue = txEstimator.getOutValue();
      const randomlySelectedUtxos = [];

      while(inputValue<outputValue){
        if(copiedUtxos.length === 0){
          throw new Error('Not enough UTXOs');
        }
        // Take a random item and add it to selection
        const utxo = copiedUtxos.splice(Math.floor(Math.random() * copiedUtxos.length),1)[0];
        inputValue+=utxo.satoshis;
        randomlySelectedUtxos.push(utxo);
      }

      txEstimator.addInputs(randomlySelectedUtxos);

      return {
        utxos: txEstimator.getInputs(),
        outputs: txEstimator.getOutputs(),
        feeCategory,
        estimatedFee: txEstimator.getFeeEstimate(),
        utxosValue: txEstimator.getInValue(),
      };
    }
    const result = coinSelection(
        utxosListAsUnspentOutput,
        [outputs.FORTY_FIVE_DASH],
        false,
        'normal',
        externalStrategy);

    expect(result).to.exist;
    expect(result.feeCategory).to.equal('normal');
    expect(result.utxosValue).to.gte(4500000000);
    expect(result.outputs).to.deep.equal([outputs.FORTY_FIVE_DASH]);
    expect(result.utxos.length).to.gte(0);
  });
  // Note : Removed, kept in case of fallback needed
  // it('should return an error in not any utxo has been found', () => {
  //   const utxo = utxosList[15];
  //   const utxos = [];
  //   for (let i = 0; i <= 45; i++) {
  //     utxos.push(utxosList[15]);
  //   }
  // expect(() => coinSelection(utxos, [outputs.FORTY_FIVE_DASH])).to.throw('Did not found any utxo, missing implementation of this case');
  // });
});
