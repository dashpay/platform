import util from 'util';
import callCorePq from '../../../../src/core/pq/callCorePq.js';
import CorePqError from '../../../../src/core/pq/CorePqError.js';

/**
 * An error as the RPC client throws it for a Core error answer
 *
 * @param {string} message
 * @param {number} code
 * @return {Error}
 */
function coreError(message, code) {
  return Object.assign(new Error(message), { code });
}

describe('callCorePq', () => {
  const seed = 'a1b2c3d4'.repeat(8);
  const proTxHash = '7f'.repeat(32);

  let rpcClient;

  beforeEach(function beforeEach() {
    rpcClient = { callWithParams: this.sinon.stub() };
  });

  it('should send the command and its arguments as given and return Core\'s result', async () => {
    rpcClient.callWithParams.resolves({ result: { keyId: '1d'.repeat(32) }, error: null, id: 1 });

    const result = await callCorePq(rpcClient, 'protx', 'pq_pop', ['operator', seed, proTxHash], 'failed');

    expect(result).to.deep.equal({ keyId: '1d'.repeat(32) });
    expect(rpcClient.callWithParams).to.have.been.calledOnceWithExactly(
      'protx',
      ['pq_pop', 'operator', seed, proTxHash],
    );
  });

  // Core quotes an argument it cannot parse, and several of these arguments
  // are seeds or secret keys. A message can reach the terminal, a task's
  // output or a log, so none of it may carry what was sent.
  describe('when Core answers with an error', () => {
    it('should remove every argument it sent, in any letter case, and keep Core\'s code', async () => {
      rpcClient.callWithParams.rejects(coreError(
        `seed must be hexadecimal string (not '${seed}'), got ${seed.toUpperCase()} for ${proTxHash}`,
        -8,
      ));

      const error = await callCorePq(rpcClient, 'protx', 'pq_pop', ['operator', seed, proTxHash], 'Core could not make the proof')
        .catch((e) => e);

      expect(error).to.be.an.instanceOf(CorePqError);
      expect(error.code).to.equal(-8);
      expect(error.message).to.equal(
        "Core could not make the proof: Core error -8: seed must be hexadecimal string (not '***'), got *** for ***",
      );
    });

    it('should keep nothing of the error Core sent, which carries the arguments', async () => {
      const original = coreError(`invalid seed ${seed}`, -8);
      rpcClient.callWithParams.rejects(original);

      const error = await callCorePq(rpcClient, 'bls24', 'fromseed', [seed], 'failed').catch((e) => e);

      expect(error.cause).to.be.undefined();
      expect(util.inspect(error)).to.not.contain(seed);
      expect(JSON.stringify(error)).to.not.contain(seed);
    });

    it('should remove an argument that contains another whole', async () => {
      const shorter = seed.slice(0, 16);
      rpcClient.callWithParams.rejects(coreError(`got ${seed}`, -8));

      const error = await callCorePq(rpcClient, 'protx', 'pq_keygen', [shorter, seed], 'failed')
        .catch((e) => e);

      expect(error.message).to.equal('failed: Core error -8: got ***');
    });

    it('should leave Core\'s message as it is when it quotes no argument', async () => {
      rpcClient.callWithParams.rejects(coreError('Loading block index...', -28));

      const error = await callCorePq(rpcClient, 'protx', 'pq_keygen', ['operator', seed], 'failed')
        .catch((e) => e);

      expect(error.code).to.equal(-28);
      expect(error.message).to.equal('failed: Core error -28: Loading block index...');
    });
  });

  // Core can also fail before it answers: it is not running, or it answers
  // with something other than JSON, which the RPC client quotes.
  it('should remove the arguments from a failure with no Core error code', async () => {
    rpcClient.callWithParams.rejects(new Error(`Dash JSON-RPC: HTTP 500: bad request ${seed}`));

    const error = await callCorePq(rpcClient, 'bls24', 'fromseed', [seed], 'failed').catch((e) => e);

    expect(error).to.be.an.instanceOf(CorePqError);
    expect(error.code).to.be.null();
    expect(error.message).to.equal('failed: Dash JSON-RPC: HTTP 500: bad request ***');
  });

  // A seed read from a file or a prompt can carry whitespace that Core drops
  // before it quotes the value
  it('should remove an argument Core quotes without its surrounding whitespace', async () => {
    rpcClient.callWithParams.rejects(coreError(`seed must be hexadecimal string (not '${seed}')`, -8));

    const error = await callCorePq(rpcClient, 'bls24', 'fromseed', [` ${seed}\n`], 'failed')
      .catch((e) => e);

    expect(error.message).to.equal("failed: Core error -8: seed must be hexadecimal string (not '***')");
  });

  it('should remove an argument that holds pattern characters as written, and nothing else', async () => {
    rpcClient.callWithParams.rejects(coreError('got a.b*c(d) and aXbbc(d)', -8));

    const error = await callCorePq(rpcClient, 'protx', 'pq_keygen', ['a.b*c(d)'], 'failed')
      .catch((e) => e);

    expect(error.message).to.equal('failed: Core error -8: got *** and aXbbc(d)');
  });

  it('should leave the message as it is for an empty argument', async () => {
    rpcClient.callWithParams.rejects(coreError('role must be one of owner, voting, operator', -8));

    const error = await callCorePq(rpcClient, 'protx', 'pq_keygen', ['', '  '], 'failed')
      .catch((e) => e);

    expect(error.message).to.equal('failed: Core error -8: role must be one of owner, voting, operator');
  });

  // A failure to connect carries a system error code, not one of Core's
  it('should report no Core error code for a code that is not a number', async () => {
    rpcClient.callWithParams.rejects(Object.assign(new Error('connect ECONNREFUSED 127.0.0.1:9998'), {
      code: 'ECONNREFUSED',
    }));

    const error = await callCorePq(rpcClient, 'protx', 'pq_status', [], 'failed').catch((e) => e);

    expect(error.code).to.be.null();
    expect(error.message).to.equal('failed: connect ECONNREFUSED 127.0.0.1:9998');
  });

  // A key RPC can return a secret the call never sent: a new seed, a derived
  // secret key. An answer that is not JSON comes back whole in the error, so
  // for those calls nothing of such a failure is kept.
  describe('for a call whose answer holds secrets', () => {
    const newSeed = 'e5f60718'.repeat(8);

    it('should report a failure without a Core error code in a fixed message', async () => {
      rpcClient.callWithParams.rejects(new Error(
        `Dash JSON-RPC: HTTP 200: {"result":{"seed":"${newSeed}","publicKey":`,
      ));

      const error = await callCorePq(
        rpcClient,
        'protx',
        'pq_keygen',
        ['operator'],
        'failed',
        { redactResponse: true },
      ).catch((e) => e);

      expect(error).to.be.an.instanceOf(CorePqError);
      expect(error.code).to.be.null();
      expect(error.message).to.equal('failed: no readable answer from Core');
    });

    // Core's own errors carry no result
    it('should keep Core\'s error, without the arguments, when Core sends one', async () => {
      rpcClient.callWithParams.rejects(coreError(`seed must be hexadecimal string (not '${seed}')`, -8));

      const error = await callCorePq(
        rpcClient,
        'bls24',
        'fromseed',
        [seed],
        'failed',
        { redactResponse: true },
      ).catch((e) => e);

      expect(error.code).to.equal(-8);
      expect(error.message).to.equal("failed: Core error -8: seed must be hexadecimal string (not '***')");
    });
  });
});
