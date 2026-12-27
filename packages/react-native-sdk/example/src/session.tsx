/**
 * The handles every screen calls with: the active manager, wallet and
 * identity. They are plain text the user can always edit, so a call can be
 * made with any value, a wrong one included. A few results fill them in as a
 * convenience (see the README); nothing checks them.
 */
import React, {
  createContext,
  ReactNode,
  useCallback,
  useContext,
  useMemo,
  useState,
} from 'react';
import type { Network } from '@dashevo/react-native-sdk';
import { storeName } from './networks';

export interface Session {
  managerId: string;
  walletId: string;
  identityId: string;
  setManagerId: (value: string) => void;
  setWalletId: (value: string) => void;
  setIdentityId: (value: string) => void;
  /**
   * The network each manager this app opened was opened for, by manager id,
   * recorded when its `openManager` resolves and forgotten when its
   * `closeManager` does. Kept here, not on a screen, so a path suggested for
   * the session's manager follows that manager's network after the screen
   * is left and opened again, whatever order overlapping calls end in.
   */
  managerNetworks: Readonly<Record<string, Network>>;
  /** The name of each manager's own files (`storeName`), by manager id: a devnet's names which devnet. */
  managerStoreNames: Readonly<Record<string, string>>;
  recordManagerNetwork: (
    managerId: string,
    network: Network,
    devnetName?: string,
  ) => void;
  forgetManagerNetwork: (managerId: string) => void;
  /**
   * The app's own files folder, from the native side at launch: the iOS
   * Documents directory, Android's `Context.getFilesDir()`. Only used to
   * suggest paths. Empty when native did not pass it.
   */
  filesDirectory: string;
}

const SessionContext = createContext<Session | null>(null);

/** `known` without the entry of `id`. */
function without<T>(
  known: Readonly<Record<string, T>>,
  id: string,
): Readonly<Record<string, T>> {
  const rest = { ...known };
  delete rest[id];
  return rest;
}

export function SessionProvider({
  filesDirectory,
  children,
}: {
  filesDirectory: string;
  children: ReactNode;
}) {
  const [managerId, setManagerId] = useState('');
  const [walletId, setWalletId] = useState('');
  const [identityId, setIdentityId] = useState('');
  const [managerNetworks, setManagerNetworks] = useState<
    Readonly<Record<string, Network>>
  >({});
  const [managerStoreNames, setManagerStoreNames] = useState<
    Readonly<Record<string, string>>
  >({});
  const recordManagerNetwork = useCallback(
    (id: string, network: Network, devnetName?: string) => {
      setManagerNetworks(known => ({ ...known, [id]: network }));
      setManagerStoreNames(known => ({
        ...known,
        [id]: storeName(network, devnetName),
      }));
    },
    [],
  );
  const forgetManagerNetwork = useCallback((id: string) => {
    setManagerNetworks(known => without(known, id));
    setManagerStoreNames(known => without(known, id));
  }, []);
  const session = useMemo(
    () => ({
      managerId,
      walletId,
      identityId,
      setManagerId,
      setWalletId,
      setIdentityId,
      managerNetworks,
      managerStoreNames,
      recordManagerNetwork,
      forgetManagerNetwork,
      filesDirectory,
    }),
    [
      managerId,
      walletId,
      identityId,
      managerNetworks,
      managerStoreNames,
      recordManagerNetwork,
      forgetManagerNetwork,
      filesDirectory,
    ],
  );
  return (
    <SessionContext.Provider value={session}>
      {children}
    </SessionContext.Provider>
  );
}

export function useSession(): Session {
  const session = useContext(SessionContext);
  if (session === null) {
    throw new Error('useSession outside SessionProvider');
  }
  return session;
}
