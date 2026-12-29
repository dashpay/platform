const { Transaction } = require('@dashevo/dashcore-lib');
const { FEES, TXIN_P2PKH_SCRIPT_SIG_BYTES } = require('../CONSTANTS');

/**
 * Sets the fee of an unsigned transaction with P2PKH inputs from the size it has once signed.
 * `Transaction#_estimateSize` is not used: it counts neither the whole input nor the extra payload.
 *
 * @param {Transaction} transaction - with all its inputs, outputs, change address and extra payload
 * @param {number} [minimumFee=0] - fee in duffs to pay when it is higher
 * @return {number} fee in duffs the transaction needs, which its inputs may not cover
 */
function setTransactionFee(transaction, minimumFee = 0) {
  // A zero fee keeps the change output in the measured size
  transaction.feePerKb(FEES.NORMAL).fee(0);

  const change = transaction.getChangeOutput();
  const available = transaction.inputAmount - transaction.outputAmount
    + (change ? change.satoshis : 0);
  const signedSize = transaction.toBuffer().length
    + transaction.inputs.length * TXIN_P2PKH_SCRIPT_SIG_BYTES;
  const fee = Math.max(minimumFee, Math.ceil((signedSize * FEES.NORMAL) / 1000));

  // Change that would be dust goes to the fee
  transaction.fee(available - fee < Transaction.DUST_AMOUNT ? available : fee);

  return fee;
}

module.exports = setTransactionFee;
