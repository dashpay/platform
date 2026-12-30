/**
 * Tells `postQuantumSearches` when the app goes to the background and when a
 * Platform address sync pass succeeded for a wallet. Mounted once, beside the app's other
 * always-shown parts; renders nothing.
 */
import { useEffect } from 'react';
import { AppState } from 'react-native';
import { addListener } from '@dashevo/react-native-sdk';
import { postQuantumSearches } from './postQuantumSearches';

export function PostQuantumSearchesWatcher(): null {
  useEffect(() => {
    // `inactive` is a call or the app switcher: the app may stay in front.
    const apply = (state: unknown) => {
      if (state === 'background' || state === 'active') {
        postQuantumSearches.setInBackground(state === 'background');
      }
    };
    const subscription = AppState.addEventListener('change', apply);
    // An app launched in the background gets no change to it.
    apply(AppState.currentState);
    return () => subscription.remove();
  }, []);

  useEffect(() => {
    const subscription = addListener(event => {
      // Sent once the pass ended, for each of its wallets.
      if (event.type === 'platformAddressSyncWalletResult' && event.success) {
        postQuantumSearches.passSucceeded(event.managerId, event.walletId);
      }
    });
    return () => subscription.remove();
  }, []);
  return null;
}
