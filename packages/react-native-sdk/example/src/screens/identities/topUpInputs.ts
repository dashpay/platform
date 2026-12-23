/**
 * Which Platform addresses pay a top-up. The SDK leaves the choice to its
 * caller (`topUpIdentityFromAddresses`), and both reference apps make the
 * same one: `buildInputs` in SwiftExampleApp's `TopUpIdentityView`,
 * `packInputs` in KotlinExampleApp's `TopUpIdentityScreen`.
 */
import type {
  AddressCredits,
  PlatformAddressBalance,
} from '@dashevo/react-native-sdk';

/**
 * The inputs that add up to `credits`: the largest balances first, each
 * spent whole but the last. `null` when the balances do not cover it.
 */
export function topUpInputs(
  balances: readonly PlatformAddressBalance[],
  credits: bigint,
): AddressCredits[] | null {
  const largestFirst = balances
    .map(row => ({ ...row, held: BigInt(row.credits) }))
    .filter(row => row.held > 0n)
    .sort((a, b) => (a.held === b.held ? 0 : a.held > b.held ? -1 : 1));
  const inputs: AddressCredits[] = [];
  let remaining = credits;
  for (const { addressType, hash, held } of largestFirst) {
    if (remaining <= 0n) {
      break;
    }
    const spend = held < remaining ? held : remaining;
    inputs.push({ addressType, hash, credits: spend.toString() });
    remaining -= spend;
  }
  return credits > 0n && remaining <= 0n ? inputs : null;
}
