/**
 * Forwarding cases of `wallet.ts` (native module `DashSdkWallet`), run by
 * `tests/forwarding.test.ts`.
 */
import { forward } from '../helpers/forwarding';
import type { ForwardCase } from '../helpers/forwarding';

const phrase = 'abandon '.repeat(11).concat('about');

/** The calls of `wallet.ts`, over the native module `DashSdkWallet`. */
export const cases: ForwardCase[] = [
  // Mnemonics
  forward('generateMnemonic', [12], 'generateMnemonic', [12], phrase),
  forward('generateMnemonic', [25], 'generateMnemonic', [25], phrase, 'a count the SDKs refuse is passed unchanged'),
  forward('validateMnemonic', [phrase], 'validateMnemonic', [phrase], true),
  forward('validateMnemonic', ['not a phrase'], 'validateMnemonic', ['not a phrase'], false, 'an invalid phrase'),
];
