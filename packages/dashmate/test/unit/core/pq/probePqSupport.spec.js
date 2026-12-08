import probePqSupport, { readPqSchedule } from '../../../../src/core/pq/probePqSupport.js';
import CorePqError from '../../../../src/core/pq/CorePqError.js';

/**
 * An answer to `protx pq_status`, shaped as Core writes it
 * (`src/rpc/evo.cpp`, protx_pq_status)
 *
 * @param {Object} [overrides]
 * @return {Object}
 */
function pqStatus(overrides = {}) {
  return {
    active: true,
    height: 1200,
    activationHeight: 900,
    selectionHeight: 1756,
    deadlineHeight: 1900,
    total: 4,
    valid: 4,
    validEvo: 4,
    ownerKey: 1,
    votingKey: 1,
    operatorKey: 2,
    fullSet: 1,
    withWithdrawalAddress: 0,
    validFullSet: 1,
    validFullSetRegular: 0,
    validFullSetEvo: 1,
    ...overrides,
  };
}

/**
 * @param {string} message
 * @param {number} code
 * @return {Error}
 */
function coreError(message, code) {
  return Object.assign(new Error(message), { code });
}

describe('probePqSupport', () => {
  let rpcClient;

  beforeEach(function beforeEach() {
    rpcClient = { callWithParams: this.sinon.stub() };
  });

  it('should report the schedule of a Core that supports post-quantum keys', async () => {
    rpcClient.callWithParams.resolves({ result: pqStatus() });

    const support = await probePqSupport(rpcClient);

    expect(rpcClient.callWithParams).to.have.been.calledOnceWithExactly('protx', ['pq_status']);
    expect(support).to.deep.equal({
      supported: true,
      schedule: {
        active: true,
        height: 1200,
        activationHeight: 900,
        selectionHeight: 1756,
        deadlineHeight: 1900,
      },
    });
  });

  // Core reports -1 for each height until post-quantum keys are active
  it('should report no heights while post-quantum keys are not active', async () => {
    rpcClient.callWithParams.resolves({
      result: pqStatus({
        active: false, activationHeight: -1, selectionHeight: -1, deadlineHeight: -1,
      }),
    });

    const { schedule } = await probePqSupport(rpcClient);

    expect(schedule).to.deep.equal({
      active: false,
      height: 1200,
      activationHeight: null,
      selectionHeight: null,
      deadlineHeight: null,
    });
  });

  // Builds with these keys have reported versions older Cores report too, so
  // support is read from Core's answer, never from its version
  it('should report no support where Core has no such protx command', async () => {
    rpcClient.callWithParams.rejects(coreError('Must be a valid command', -8));

    expect(await probePqSupport(rpcClient)).to.deep.equal({ supported: false });
  });

  it('should report no support where Core has no such method', async () => {
    rpcClient.callWithParams.rejects(coreError('Method not found', -32601));

    expect(await probePqSupport(rpcClient)).to.deep.equal({ supported: false });
  });

  // Saying "not supported" about a Core that only failed to answer would
  // hide the keys from an operator who needs them
  describe('when Core fails in any other way', () => {
    it('should throw while Core is still starting', async () => {
      rpcClient.callWithParams.rejects(coreError('Loading block index...', -28));

      const error = await probePqSupport(rpcClient).catch((e) => e);

      expect(error).to.be.an.instanceOf(CorePqError);
      expect(error.code).to.equal(-28);
    });

    it('should throw when Core cannot be reached', async () => {
      rpcClient.callWithParams.rejects(new TypeError('fetch failed'));

      const error = await probePqSupport(rpcClient).catch((e) => e);

      expect(error).to.be.an.instanceOf(CorePqError);
      expect(error.code).to.be.null();
    });
  });

  describe('readPqSchedule', () => {
    const malformed = {
      'is not an object': null,
      'has no active flag': pqStatus({ active: undefined }),
      'has no height': pqStatus({ height: undefined }),
      'has a height of -1': pqStatus({ height: -1 }),
      'has a fractional activation height': pqStatus({ activationHeight: 900.5 }),
      'has a negative selection height other than -1': pqStatus({ selectionHeight: -2 }),
      'has a deadline height that is a string': pqStatus({ deadlineHeight: '1900' }),
      'is an array with the fields of an answer': Object.assign([], pqStatus()),
    };

    Object.entries(malformed).forEach(([description, answer]) => {
      it(`should refuse an answer that ${description}`, () => {
        expect(() => readPqSchedule(answer)).to.throw(CorePqError);
      });
    });

    [null, 'ok', []].forEach((answer) => {
      it(`should say the answer ${JSON.stringify(answer)} is not an object`, () => {
        expect(() => readPqSchedule(answer)).to.throw(
          CorePqError,
          'Core answered protx pq_status with an unexpected result',
        );
      });
    });
  });
});
