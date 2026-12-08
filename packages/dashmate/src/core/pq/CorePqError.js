import AbstractError from '../../errors/AbstractError.js';

/**
 * A call to Core about the operator's post-quantum keys failed, or Core
 * answered it with something dashmate cannot read.
 *
 * The message is dashmate's own. Several of these calls send a seed or a
 * secret key, and Core can quote an argument in its error, so the error
 * never carries what was sent, nor Core's original error.
 */
export default class CorePqError extends AbstractError {
  /**
   * @param {string} message
   * @param {number|null} [code] - Core's JSON-RPC error code, when Core sent one
   */
  constructor(message, code = null) {
    super(message);

    this.code = code;
  }
}
