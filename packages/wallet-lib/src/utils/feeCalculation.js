const { FEES } = require('../CONSTANTS');

module.exports = function feeCalculation() {
  return {
    type: 'perBytes',
    value: FEES.NORMAL,
  };
};
