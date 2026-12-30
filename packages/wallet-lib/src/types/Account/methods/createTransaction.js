/* eslint-disable no-underscore-dangle */
const _ = require('lodash');
const {
  Transaction, PrivateKey, HDPrivateKey, crypto, Script,
} = require('@dashevo/dashcore-lib');
const { CreateTransactionError } = require('../../../errors');
const {
  dashToDuffs, coinSelection, setTransactionFee, is,
} = require('../../../utils');
const _loadStrategy = require('../_loadStrategy');

const parseUtxos = (utxos) => {
  // We do not allow mixmatch types (output, object together) utxo list
  if (utxos[0] && utxos[0].constructor !== Transaction.UnspentOutput) {
    return utxos.map((utxo) => new Transaction.UnspentOutput(utxo));
  }
  return utxos;
};
/**
 * Create a transaction based around on the provided information
 * @param {createTransactionOptions} opts - Options object
 * @param opts.amount - Amount in dash that you want to send
 * @param opts.satoshis - Amount in satoshis
 * @param opts.recipient - Address of the recipient
 * @param opts.recipients - Optional - replace individual satoshis/amount/recipient args
 * @param opts.change - String - A valid Dash address - optional
 * @param opts.utxos - Array - A utxo set - optional
 * @param opts.isInstantSend - If you want to use IS or stdTx.
 * @param opts.deductFee - Deduct fee
 * @param opts.privateKeys - Overwrite default behavior : auto-searching local matching keys.
 * @param opts.strategy - Overwrite default strategy
 * @return {Transaction} - Transaction object
 */
function createTransaction(opts = {}) {
  let outputs = [];

  if (_.has(opts, 'recipients')) {
    if (!is.arr(opts.recipients)) throw new Error('Expected recipients to be an array of recipient');
    _.each(opts.recipients, (recipient) => {
      if (_.has(recipient, 'recipient') && _.has(recipient, 'satoshis')) {
        outputs.push({ address: recipient.recipient, satoshis: recipient.satoshis });
      } else {
        throw new Error(`Invalid recipient provided ${recipient}`);
      }
    });
  } else {
    // FIXME : Remove amount support in next release.
    if (!opts || (!opts.amount && !opts.satoshis)) {
      throw new Error('An amount in dash or in satoshis is expected to create a transaction');
    }
    const satoshis = (opts.amount && !opts.satoshis) ? dashToDuffs(opts.amount) : opts.satoshis;
    if (!opts || !opts.recipient) {
      throw new Error('A recipient is expected to create a transaction');
    }
    outputs = [{ address: opts.recipient, satoshis }];
  }

  const deductFee = _.has(opts, 'deductFee')
    ? opts.deductFee
    : true;

  const strategy = _.has(opts, 'strategy')
    ? _loadStrategy(opts.strategy)
    : this.strategy;

  const utxosList = _.has(opts, 'utxos') ? parseUtxos(opts.utxos) : this.getUTXOS();

  const feeCategory = (opts.isInstantSend) ? 'instant' : 'normal';
  const changeAddress = _.has(opts, 'change') ? opts.change : this.getUnusedAddress('internal').address;
  const amount = outputs.reduce((total, { satoshis }) => total + satoshis, 0);

  let tx;
  let selection;
  let fee = 0;

  // Without fee deduction the coins have to cover the fee too, so select again until they do
  do {
    const feeToCover = deductFee ? 0 : fee;
    const outputsToCover = outputs.map((output, index) => (
      index === 0 ? { ...output, satoshis: output.satoshis + feeToCover } : output
    ));

    try {
      selection = coinSelection(utxosList, outputsToCover, deductFee, feeCategory, strategy);
    } catch (e) {
      throw new CreateTransactionError(e);
    }

    tx = new Transaction()
      .to(deductFee ? selection.outputs : outputs)
      .from(selection.utxos)
      // In case or excessive fund, we will get that to an address in our possession
      .change(changeAddress);

    // A custom strategy may not add coins when asked for more
    if (!deductFee && tx.inputAmount < amount + feeToCover) {
      throw new CreateTransactionError(new Error('The selected utxos do not cover the outputs and the fee'));
    }

    fee = setTransactionFee(tx, selection.estimatedFee);
  } while (!deductFee && tx.inputAmount < amount + fee);

  const selectedUTXOs = selection.utxos;
  const addressList = selectedUTXOs.map((el) => {
    if (el.address) return el.address.toString();
    return Script
      .fromHex(el.script)
      .toAddress(this.getNetwork())
      .toString();
  });

  const privateKeys = _.has(opts, 'privateKeys')
    ? opts.privateKeys
    : this.getPrivateKeys(addressList);
  const transformedPrivateKeys = [];
  privateKeys.forEach((pk) => {
    if (pk.constructor.name === PrivateKey.name) {
      transformedPrivateKeys.push(pk);
    } else if (pk.constructor.name === HDPrivateKey.name) {
      transformedPrivateKeys.push(pk.privateKey);
    } else {
      throw new Error(`Unexpected pk of type ${pk.constructor.name}`);
    }
  });
  try {
    const signedTx = this.keyChainStore.getMasterKeyChain().sign(
      tx,
      transformedPrivateKeys,
      crypto.Signature.SIGHASH_ALL,
    );
    return signedTx;
  } catch (e) {
    throw new Error(`CreateTransaction failed with error ${e.message}`);
  }
}

module.exports = createTransaction;
