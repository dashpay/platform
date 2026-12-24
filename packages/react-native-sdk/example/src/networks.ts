/** The networks a screen offers to choose from, and how a network's own files are named. */
import type { Network } from '@dashevo/react-native-sdk';

/** Every network the package takes, the test networks first. */
export const NETWORKS: readonly Network[] = ['testnet', 'devnet', 'mainnet'];

/**
 * The name suggested files of a network carry: the network, and for a devnet
 * also which one (`devnet-mezcal`), so two devnets do not share a store.
 */
export function storeName(network: Network, devnetName = ''): string {
  return network === 'devnet' && devnetName !== ''
    ? `devnet-${devnetName}`
    : network;
}
