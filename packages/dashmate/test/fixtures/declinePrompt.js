import Enquirer from 'enquirer';

/**
 * Run a command that asks for confirmation in a terminal, and answer No
 *
 * Listr picks its default renderer only for a terminal, so stdout has to look
 * like one while the command runs.
 *
 * @param {Object} sinon
 * @param {function(): Promise<void>} run
 * @return {Promise<{ error: Error|undefined, output: string }>} what the command
 *  threw, and what it showed on the terminal
 */
export default async function declinePrompt(sinon, run) {
  sinon.stub(Enquirer.prototype, 'prompt').resolves({ default: false });

  const isTTY = Object.getOwnPropertyDescriptor(process.stdout, 'isTTY');
  Object.defineProperty(process.stdout, 'isTTY', { value: true, configurable: true });

  let output = '';
  const write = sinon.stub(process.stdout, 'write').callsFake((chunk) => {
    output += chunk;

    return true;
  });

  let error;

  try {
    await run();
  } catch (e) {
    error = e;
  } finally {
    write.restore();

    if (isTTY) {
      Object.defineProperty(process.stdout, 'isTTY', isTTY);
    } else {
      delete process.stdout.isTTY;
    }
  }

  return { error, output };
}
