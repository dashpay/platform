/**
 * Tells `postQuantumSearches` when the app goes to the background and when a
 * manager's Core SPV has synced. Mounted once, beside the app's other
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
      if (event.type === 'spvProgress') {
        // Both parts are `null` while SPV does not run.
        postQuantumSearches.setSpvServesQuorums(
          event.managerId,
          event.headers?.state === 'synced' &&
            event.masternodes?.state === 'synced',
        );
      }
    });
    return () => subscription.remove();
  }, []);
  return null;
}
