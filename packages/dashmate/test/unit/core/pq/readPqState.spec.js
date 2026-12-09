import fs from 'fs';
import path from 'path';
import { PACKAGE_ROOT_DIR } from '../../../../src/constants.js';
import CorePqError from '../../../../src/core/pq/CorePqError.js';
import { readPqChainState, readPqNodeState } from '../../../../src/core/pq/readPqState.js';

const OWNER_KEY_ID = '0a'.repeat(32);
const VOTING_KEY_ID = '0b'.repeat(32);
const OPERATOR_KEY_ID = '1d'.repeat(32);
const OTHER_KEY_ID = '3f'.repeat(32);
const BLS24_PUBLIC_KEY = '9e'.repeat(256);

/**
 * `masternode status` of an EvoNode, recorded from Dash Core 24.0.3, which
 * has no post-quantum keys
 *
 * @return {Object}
 */
function readCore24MasternodeStatus() {
  return JSON.parse(fs.readFileSync(
    path.join(PACKAGE_ROOT_DIR, 'test/fixtures/coreRpc/24.0.3/masternode-status-evonode.json'),
    'utf8',
  ));
}

/**
 * The same answer from a Core with post-quantum keys, which adds the entry's
 * `pq` and the node's `pqOperatorKey` (`src/rpc/masternode.cpp`,
 * `src/pqmn/keys.cpp`)
 *
 * @param {Object|undefined} pqOperatorKey
 * @param {Object|undefined} [pq]
 * @return {Object}
 */
function masternodeStatus(pqOperatorKey, pq = undefined) {
  const status = readCore24MasternodeStatus();

  if (pq !== undefined) {
    status.dmnState.pq = pq;
  }

  if (pqOperatorKey !== undefined) {
    status.pqOperatorKey = pqOperatorKey;
  }

  return status;
}

describe('readPqState', () => {
  describe('readPqNodeState', () => {
    it('should read no lattice key from Core 24', () => {
      expect(readPqNodeState(readCore24MasternodeStatus())).to.deep.equal({
        registeredKeyId: null,
        requiredFromHeight: null,
        heldKeyId: null,
        missing: false,
      });
    });

    it('should read a key Core holds that the entry does not name yet', () => {
      const status = masternodeStatus({
        configuredKeyId: OPERATOR_KEY_ID,
        missing: false,
        status: 'configured, not registered',
      });

      expect(readPqNodeState(status)).to.deep.equal({
        registeredKeyId: null,
        requiredFromHeight: null,
        heldKeyId: OPERATOR_KEY_ID,
        missing: false,
      });
    });

    it('should read a registered key Core holds', () => {
      const status = masternodeStatus({
        registeredKeyId: OPERATOR_KEY_ID,
        requiredFromHeight: 1500,
        configuredKeyId: OPERATOR_KEY_ID,
        missing: false,
        status: 'ok',
      });

      expect(readPqNodeState(status)).to.deep.equal({
        registeredKeyId: OPERATOR_KEY_ID,
        requiredFromHeight: 1500,
        heldKeyId: OPERATOR_KEY_ID,
        missing: false,
      });
    });

    // From `requiredFromHeight` peers stop authenticating a masternode that
    // cannot sign with its registered key
    it('should read a registered key Core does not hold and the height it is needed from', () => {
      const status = masternodeStatus({
        registeredKeyId: OPERATOR_KEY_ID,
        requiredFromHeight: 1500,
        missing: true,
        status: `MISSING: this masternode is registered with the operator lattice key ${OPERATOR_KEY_ID}; `
          + 'start the node with that key\'s seed (-masternodepqkey) before block 1500, from which its '
          + 'peers do not authenticate it without, and it takes part in no quorum',
      });

      expect(readPqNodeState(status)).to.deep.equal({
        registeredKeyId: OPERATOR_KEY_ID,
        requiredFromHeight: 1500,
        heldKeyId: null,
        missing: true,
      });
    });

    it('should read a registered key other than the one Core holds', () => {
      const status = masternodeStatus({
        registeredKeyId: OPERATOR_KEY_ID,
        requiredFromHeight: 1500,
        configuredKeyId: OTHER_KEY_ID,
        missing: true,
        status: 'MISMATCH: …',
      });

      expect(readPqNodeState(status)).to.include({
        registeredKeyId: OPERATOR_KEY_ID,
        heldKeyId: OTHER_KEY_ID,
        missing: true,
      });
    });

    it('should read identifiers in lower case', () => {
      const status = masternodeStatus({
        configuredKeyId: OPERATOR_KEY_ID.toUpperCase(), missing: false, status: 'configured, not registered',
      });

      expect(readPqNodeState(status).heldKeyId).to.equal(OPERATOR_KEY_ID);
    });

    describe('an answer that is not what Core writes', () => {
      const malformed = {
        'is not an object': null,
        'has a pqOperatorKey that is not an object': masternodeStatus('ok'),
        'has no missing flag': masternodeStatus({ configuredKeyId: OPERATOR_KEY_ID }),
        'has an identifier that is not hex': masternodeStatus({ configuredKeyId: 'not hex', missing: false }),
        'has an identifier of an odd number of hex digits': masternodeStatus({
          configuredKeyId: `${OPERATOR_KEY_ID}a`, missing: false,
        }),
        'has a negative height': masternodeStatus({
          registeredKeyId: OPERATOR_KEY_ID, requiredFromHeight: -1, missing: true,
        }),
      };

      Object.entries(malformed).forEach(([description, answer]) => {
        it(`should refuse one that ${description}`, () => {
          expect(() => readPqNodeState(answer)).to.throw(CorePqError);
        });
      });

      // The text of an error can reach a terminal or a log
      it('should name the field, not its value', () => {
        const status = masternodeStatus({ configuredKeyId: 'zz-secret-zz', missing: false });

        expect(() => readPqNodeState(status)).to.throw(
          CorePqError,
          'Core answered masternode status pqOperatorKey with an unexpected configuredKeyId',
        );
      });
    });
  });

  describe('readPqChainState', () => {
    it('should read no keys from an entry without post-quantum data', () => {
      expect(readPqChainState(readCore24MasternodeStatus().dmnState)).to.deep.equal({
        ownerKeyId: null,
        votingKeyId: null,
        operatorKeyId: null,
        operatorKeyHeight: null,
        operatorBls24PublicKey: null,
        quorumExcluded: false,
      });
    });

    it('should read every key the entry names', () => {
      const { dmnState } = masternodeStatus(undefined, {
        ownerKeyId: OWNER_KEY_ID,
        votingKeyId: VOTING_KEY_ID,
        operatorKeyId: OPERATOR_KEY_ID,
        operatorKeyHeight: 1452,
        pubKeyOperatorBls24: BLS24_PUBLIC_KEY,
        classicalAuthHeight: 1452,
        withdrawalAddressSet: false,
      });

      expect(readPqChainState(dmnState)).to.deep.equal({
        ownerKeyId: OWNER_KEY_ID,
        votingKeyId: VOTING_KEY_ID,
        operatorKeyId: OPERATOR_KEY_ID,
        operatorKeyHeight: 1452,
        operatorBls24PublicKey: BLS24_PUBLIC_KEY,
        quorumExcluded: false,
      });
    });

    // A registration by the owner alone can name the owner's keys only
    it('should read an entry that names only the owner\'s keys', () => {
      const chain = readPqChainState({
        pq: {
          ownerKeyId: OWNER_KEY_ID, classicalAuthHeight: 1452, withdrawalAddressSet: false,
        },
      });

      expect(chain).to.include({ ownerKeyId: OWNER_KEY_ID, operatorKeyId: null, operatorBls24PublicKey: null });
    });

    // Core writes quorumExcluded only when it is true
    it('should read a masternode that is selected for no new quorum', () => {
      const chain = readPqChainState({
        pq: { quorumExcluded: true, classicalAuthHeight: 0, withdrawalAddressSet: false },
      });

      expect(chain.quorumExcluded).to.be.true();
    });

    // `protx info` and `masternode status` write the entry the same way
    it('should read the state of `protx info`', () => {
      const protxInfo = {
        type: 'Evo',
        proTxHash: '7f'.repeat(32),
        state: { pq: { operatorKeyId: OPERATOR_KEY_ID, operatorKeyHeight: 1452 } },
      };

      expect(readPqChainState(protxInfo.state).operatorKeyId).to.equal(OPERATOR_KEY_ID);
    });

    describe('an entry that is not what Core writes', () => {
      const malformed = {
        'is not an object': undefined,
        'has pq that is not an object': { pq: [] },
        'has pq that is null': { pq: null },
        'has a BLS24-509 public key of an odd number of hex digits': { pq: { pubKeyOperatorBls24: `${BLS24_PUBLIC_KEY}a` } },
        'has an operator key id that is not hex': { pq: { operatorKeyId: 42 } },
        'has a BLS24-509 public key that is not hex': { pq: { pubKeyOperatorBls24: 'xyz' } },
        'has a fractional operator key height': { pq: { operatorKeyHeight: 1.5 } },
        'has quorumExcluded that is not a flag': { pq: { quorumExcluded: 'true' } },
      };

      Object.entries(malformed).forEach(([description, entryState]) => {
        it(`should refuse one that ${description}`, () => {
          expect(() => readPqChainState(entryState)).to.throw(CorePqError);
        });
      });
    });
  });
});
