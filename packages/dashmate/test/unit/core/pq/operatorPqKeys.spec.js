import {
  createOperatorPqProof,
  deriveBls24SecretKey,
  generateOperatorPqKey,
  getOperatorPqPublicKey,
} from '../../../../src/core/pq/operatorPqKeys.js';
import CorePqError from '../../../../src/core/pq/CorePqError.js';
import { PQ_OPERATOR_ROLES } from '../../../../src/core/pq/pqOperatorRoles.js';

// Answers shaped as Core writes them (`src/rpc/evo.cpp`: protx_pq_keygen,
// protx_pq_pop, bls24_fromseed)
const SEED = 'a1b2c3d4'.repeat(8);
const ML_DSA_PUBLIC_KEY = '4c'.repeat(1952);
const KEY_ID = '1d'.repeat(32);
const BLS24_SEED = 'e5f60718'.repeat(8);
const BLS24_SECRET_KEY = 'c0ffee42'.repeat(13);
const BLS24_PUBLIC_KEY = '9e'.repeat(256);
const BLS24_KEY_ID = '2e'.repeat(32);
const PRO_TX_HASH = '7f'.repeat(32);

/**
 * @param {string} message
 * @param {number} code
 * @return {Error}
 */
function coreError(message, code) {
  return Object.assign(new Error(message), { code });
}

describe('operatorPqKeys', () => {
  let rpcClient;

  beforeEach(function beforeEach() {
    rpcClient = { callWithParams: this.sinon.stub() };
  });

  describe('generateOperatorPqKey', () => {
    it('should have Core draw a lattice key and return its seed and public parts', async () => {
      rpcClient.callWithParams.resolves({
        result: {
          role: 'operator',
          algorithm: 'ML-DSA-65',
          seed: SEED,
          publicKey: ML_DSA_PUBLIC_KEY,
          keyId: KEY_ID,
        },
      });

      const key = await generateOperatorPqKey(rpcClient, PQ_OPERATOR_ROLES.OPERATOR);

      expect(rpcClient.callWithParams).to.have.been.calledOnceWithExactly('protx', ['pq_keygen', 'operator']);
      expect(key).to.deep.equal({ seed: SEED, publicKey: ML_DSA_PUBLIC_KEY, keyId: KEY_ID });
    });

    it('should have Core draw a BLS24-509 key under its own role name', async () => {
      rpcClient.callWithParams.resolves({
        result: {
          role: 'operatorBls24',
          algorithm: 'BLS24-509',
          seed: BLS24_SEED,
          publicKey: BLS24_PUBLIC_KEY,
          keyId: BLS24_KEY_ID,
        },
      });

      const key = await generateOperatorPqKey(rpcClient, PQ_OPERATOR_ROLES.OPERATOR_BLS24);

      expect(rpcClient.callWithParams).to.have.been.calledOnceWithExactly('protx', ['pq_keygen', 'operatorBls24']);
      expect(key).to.deep.equal({ seed: BLS24_SEED, publicKey: BLS24_PUBLIC_KEY, keyId: BLS24_KEY_ID });
    });

    // Keys are stored and compared in lower case
    it('should return hex in lower case', async () => {
      rpcClient.callWithParams.resolves({
        result: { seed: SEED.toUpperCase(), publicKey: ML_DSA_PUBLIC_KEY.toUpperCase(), keyId: KEY_ID.toUpperCase() },
      });

      expect(await generateOperatorPqKey(rpcClient, PQ_OPERATOR_ROLES.OPERATOR))
        .to.deep.equal({ seed: SEED, publicKey: ML_DSA_PUBLIC_KEY, keyId: KEY_ID });
    });

    // A key without its seed can never be backed up or proven
    it('should refuse an answer without a seed', async () => {
      rpcClient.callWithParams.resolves({ result: { publicKey: ML_DSA_PUBLIC_KEY, keyId: KEY_ID } });

      const error = await generateOperatorPqKey(rpcClient, PQ_OPERATOR_ROLES.OPERATOR).catch((e) => e);

      expect(error).to.be.an.instanceOf(CorePqError);
      expect(error.message).to.equal('Core answered protx pq_keygen with an unexpected seed');
    });

    ['owner', 'toString', '__proto__'].forEach((role) => {
      it(`should refuse a role ${role} that is not one of the operator's keys`, async () => {
        const error = await generateOperatorPqKey(rpcClient, role).catch((e) => e);

        expect(error).to.be.an.instanceOf(TypeError);
        expect(rpcClient.callWithParams).to.not.have.been.called();
      });
    });

    // Every key, identifier and proof is whole bytes
    it('should refuse hex of an odd length', async () => {
      rpcClient.callWithParams.resolves({
        result: { seed: SEED, publicKey: ML_DSA_PUBLIC_KEY, keyId: `${KEY_ID}a` },
      });

      const error = await generateOperatorPqKey(rpcClient, PQ_OPERATOR_ROLES.OPERATOR).catch((e) => e);

      expect(error).to.be.an.instanceOf(CorePqError);
      expect(error.message).to.equal('Core answered protx pq_keygen with an unexpected keyId');
    });
  });

  describe('getOperatorPqPublicKey', () => {
    it('should return the public key and identifier of the key a seed makes', async () => {
      // Core returns no seed for a seed it was given
      rpcClient.callWithParams.resolves({
        result: {
          role: 'operator', algorithm: 'ML-DSA-65', publicKey: ML_DSA_PUBLIC_KEY, keyId: KEY_ID,
        },
      });

      const key = await getOperatorPqPublicKey(rpcClient, PQ_OPERATOR_ROLES.OPERATOR, SEED);

      expect(rpcClient.callWithParams).to.have.been.calledOnceWithExactly('protx', ['pq_keygen', 'operator', SEED]);
      expect(key).to.deep.equal({ publicKey: ML_DSA_PUBLIC_KEY, keyId: KEY_ID });
    });

    it('should not quote the seed when Core refuses it', async () => {
      rpcClient.callWithParams.rejects(coreError(`seed: a 32-byte seed in hex is expected, not ${SEED}`, -8));

      const error = await getOperatorPqPublicKey(rpcClient, PQ_OPERATOR_ROLES.OPERATOR, SEED)
        .catch((e) => e);

      expect(error).to.be.an.instanceOf(CorePqError);
      expect(error.code).to.equal(-8);
      expect(error.message).to.not.contain(SEED);
      expect(error.message).to.contain('ML-DSA-65 operator key');
    });
  });

  describe('deriveBls24SecretKey', () => {
    // Core takes the secret key at start, while the key RPCs take the seed
    it('should return the secret and public key a seed makes, without echoing the seed', async () => {
      rpcClient.callWithParams.resolves({
        result: {
          seed: BLS24_SEED, secret: BLS24_SECRET_KEY, public: BLS24_PUBLIC_KEY, scheme: 'bls24-509',
        },
      });

      const key = await deriveBls24SecretKey(rpcClient, BLS24_SEED);

      expect(rpcClient.callWithParams).to.have.been.calledOnceWithExactly('bls24', ['fromseed', BLS24_SEED]);
      expect(key).to.deep.equal({ privateKey: BLS24_SECRET_KEY, publicKey: BLS24_PUBLIC_KEY });
    });

    it('should not quote the seed when Core refuses it', async () => {
      rpcClient.callWithParams.rejects(coreError(`seed must be hexadecimal string (not '${BLS24_SEED}')`, -8));

      const error = await deriveBls24SecretKey(rpcClient, BLS24_SEED).catch((e) => e);

      expect(error.message).to.not.contain(BLS24_SEED);
    });

    // A message about a broken answer names the field, never its value: the
    // field may be the secret key
    it('should refuse an answer whose secret key is not hex without quoting it', async () => {
      const notHex = `${BLS24_SECRET_KEY}zz`;
      rpcClient.callWithParams.resolves({ result: { secret: notHex, public: BLS24_PUBLIC_KEY } });

      const error = await deriveBls24SecretKey(rpcClient, BLS24_SEED).catch((e) => e);

      expect(error).to.be.an.instanceOf(CorePqError);
      expect(error.message).to.equal('Core answered bls24 fromseed with an unexpected secret');
    });
  });

  describe('createOperatorPqProof', () => {
    it('should make the proof of possession for this masternode', async () => {
      rpcClient.callWithParams.resolves({
        result: {
          role: 'operator', algorithm: 'ML-DSA-65', publicKey: ML_DSA_PUBLIC_KEY, keyId: KEY_ID, pop: '5b'.repeat(3309),
        },
      });

      const proof = await createOperatorPqProof(rpcClient, PQ_OPERATOR_ROLES.OPERATOR, SEED, PRO_TX_HASH);

      expect(rpcClient.callWithParams).to.have.been.calledOnceWithExactly(
        'protx',
        ['pq_pop', 'operator', SEED, PRO_TX_HASH],
      );
      expect(proof).to.deep.equal({ publicKey: ML_DSA_PUBLIC_KEY, keyId: KEY_ID, proof: '5b'.repeat(3309) });
    });

    it('should make the proof of the BLS24-509 key from its seed', async () => {
      rpcClient.callWithParams.resolves({
        result: {
          role: 'operatorBls24', algorithm: 'BLS24-509', publicKey: BLS24_PUBLIC_KEY, keyId: BLS24_KEY_ID, pop: '6c'.repeat(64),
        },
      });

      await createOperatorPqProof(rpcClient, PQ_OPERATOR_ROLES.OPERATOR_BLS24, BLS24_SEED, PRO_TX_HASH);

      expect(rpcClient.callWithParams).to.have.been.calledOnceWithExactly(
        'protx',
        ['pq_pop', 'operatorBls24', BLS24_SEED, PRO_TX_HASH],
      );
    });

    it('should refuse an answer without a proof', async () => {
      rpcClient.callWithParams.resolves({ result: { publicKey: ML_DSA_PUBLIC_KEY, keyId: KEY_ID } });

      const error = await createOperatorPqProof(rpcClient, PQ_OPERATOR_ROLES.OPERATOR, SEED, PRO_TX_HASH)
        .catch((e) => e);

      expect(error).to.be.an.instanceOf(CorePqError);
      expect(error.message).to.equal('Core answered protx pq_pop with an unexpected pop');
    });
  });

  // Core draws a new random key when `protx pq_keygen` gets no seed, so a
  // missing seed would come back as a key nobody has. The other calls would
  // fail at Core, after the call was made.
  describe('without a seed', () => {
    const calls = {
      getOperatorPqPublicKey: (seed) => getOperatorPqPublicKey(
        rpcClient,
        PQ_OPERATOR_ROLES.OPERATOR,
        seed,
      ),
      deriveBls24SecretKey: (seed) => deriveBls24SecretKey(rpcClient, seed),
      createOperatorPqProof: (seed) => createOperatorPqProof(
        rpcClient,
        PQ_OPERATOR_ROLES.OPERATOR,
        seed,
        PRO_TX_HASH,
      ),
    };

    Object.entries(calls).forEach(([name, call]) => {
      [null, undefined, ''].forEach((seed) => {
        it(`should refuse ${name} with a seed of ${JSON.stringify(seed) ?? 'undefined'} before calling Core`, async () => {
          const error = await call(seed).catch((e) => e);

          expect(error).to.be.an.instanceOf(TypeError);
          expect(rpcClient.callWithParams).to.not.have.been.called();
        });
      });
    });

    [null, undefined, ''].forEach((proTxHash) => {
      it(`should refuse a proof for a masternode of ${JSON.stringify(proTxHash) ?? 'undefined'} before calling Core`, async () => {
        const error = await createOperatorPqProof(
          rpcClient,
          PQ_OPERATOR_ROLES.OPERATOR,
          SEED,
          proTxHash,
        ).catch((e) => e);

        expect(error).to.be.an.instanceOf(TypeError);
        expect(rpcClient.callWithParams).to.not.have.been.called();
      });
    });
  });

  // An answer that is not JSON comes back whole in the client's error, and
  // the answers of these calls hold seeds and secret keys
  describe('when Core\'s answer cannot be read', () => {
    const body = `{"result":{"seed":"${SEED}","secret":"${BLS24_SECRET_KEY}","pop":"`;

    const calls = {
      generateOperatorPqKey: () => generateOperatorPqKey(rpcClient, PQ_OPERATOR_ROLES.OPERATOR),
      getOperatorPqPublicKey: () => getOperatorPqPublicKey(
        rpcClient,
        PQ_OPERATOR_ROLES.OPERATOR,
        BLS24_SEED,
      ),
      deriveBls24SecretKey: () => deriveBls24SecretKey(rpcClient, BLS24_SEED),
      createOperatorPqProof: () => createOperatorPqProof(
        rpcClient,
        PQ_OPERATOR_ROLES.OPERATOR,
        BLS24_SEED,
        PRO_TX_HASH,
      ),
    };

    Object.entries(calls).forEach(([name, call]) => {
      it(`should keep what Core returned out of the error of ${name}`, async () => {
        rpcClient.callWithParams.rejects(new Error(`Dash JSON-RPC: HTTP 200: ${body}`));

        const error = await call().catch((e) => e);

        expect(error).to.be.an.instanceOf(CorePqError);
        expect(error.message).to.not.contain(SEED);
        expect(error.message).to.not.contain(BLS24_SECRET_KEY);
        expect(error.message).to.match(/: no readable answer from Core$/);
      });
    });
  });
});
