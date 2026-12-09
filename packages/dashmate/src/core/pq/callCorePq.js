import CorePqError from './CorePqError.js';

/**
 * What stands in an error message for an argument that was sent
 */
const REMOVED_ARGUMENT = '***';

/**
 * @param {string} text
 * @return {string}
 */
function escapeRegExp(text) {
  return text.replace(/[.*+?^${}()|[\]\\]/g, '\\$&');
}

/**
 * @param {string} text
 * @param {Array<*>} args
 * @return {string} the text with every argument removed, in any letter case:
 *   a key in hex is the same key in either. Each is also removed without the
 *   whitespace around it, which Core can drop before it quotes a value.
 */
function removeArguments(text, args) {
  return [...new Set(args.flatMap((arg) => [String(arg), String(arg).trim()]))]
    // Whitespace alone carries no secret, and removing it would mangle the text
    .filter((arg) => arg.trim().length > 0)
    // Longest first, so an argument that contains another is removed whole
    .sort((a, b) => b.length - a.length)
    .reduce(
      (removed, arg) => removed.replace(new RegExp(escapeRegExp(arg), 'gi'), REMOVED_ARGUMENT),
      text,
    );
}

/**
 * Call a Core RPC about the operator's post-quantum keys.
 *
 * Arguments are sent as given, over the RPC client's HTTP connection, so no
 * seed or secret key appears in a process list. When the call fails the
 * error is replaced by one that says what failed, with Core's error code and
 * Core's message with every argument removed from it.
 *
 * A failure without a Core error code, such as an answer that is not JSON,
 * can carry the whole answer. For a call whose answer holds a secret the call
 * did not send, a new seed or a derived secret key, `redactResponse` keeps
 * nothing of such a failure but what failed.
 *
 * @param {RpcClient} rpcClient - with callWithParams (see createRpcClient)
 * @param {string} method - e.g. `protx`
 * @param {string} command - the method's command, e.g. `pq_keygen`
 * @param {Array<*>} args - the command's arguments
 * @param {string} failure - what failed, as the operator reads it
 * @param {Object} [options]
 * @param {boolean} [options.redactResponse=false] - Core's answer can hold a
 *   secret
 * @return {Promise<*>} Core's result
 */
export default async function callCorePq(
  rpcClient,
  method,
  command,
  args,
  failure,
  { redactResponse = false } = {},
) {
  try {
    const { result } = await rpcClient.callWithParams(method, [command, ...args]);

    return result;
  } catch (e) {
    const code = Number.isInteger(e?.code) ? e.code : null;

    if (code === null && redactResponse) {
      throw new CorePqError(`${failure}: no readable answer from Core`);
    }

    const detail = removeArguments(String(e?.message ?? e), args);

    throw new CorePqError(
      `${failure}: ${code === null ? '' : `Core error ${code}: `}${detail}`,
      code,
    );
  }
}
