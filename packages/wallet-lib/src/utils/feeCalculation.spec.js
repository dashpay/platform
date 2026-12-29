const { expect } = require('chai');
const feeCalculation = require('./feeCalculation');

describe('Utils - feeCalculation', () => {
  it('should get the same feeRate for every transaction', () => {
    const expectedResult = {
      type: 'perBytes',
      value: 100000,
    };

    expect(feeCalculation()).to.deep.equal(expectedResult);
    expect(feeCalculation('standard')).to.deep.equal(expectedResult);
    expect(feeCalculation('instantSend')).to.deep.equal(expectedResult);
  });
});
