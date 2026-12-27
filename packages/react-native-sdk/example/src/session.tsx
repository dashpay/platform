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
  recordManagerNetwork: (managerId: string, network: Network) => void;
  forgetManagerNetwork: (managerId: string) => void;
  /**
   * The app's own files folder, from the native side at launch: the iOS
   * Documents directory, Android's `Context.getFilesDir()`. Only used to
   * suggest paths. Empty when native did not pass it.
   */
  filesDirectory: string;
}

const SessionContext = createContext<Session | null>(null);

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
  const recordManagerNetwork = useCallback(
    (id: string, network: Network) =>
      setManagerNetworks(known => ({ ...known, [id]: network })),
    [],
  );
  const forgetManagerNetwork = useCallback(
    (id: string) =>
      setManagerNetworks(known => {
        const rest = { ...known };
        delete rest[id];
        return rest;
      }),
    [],
  );
  const session = useMemo(
    () => ({
      managerId,
      walletId,
      identityId,
      setManagerId,
      setWalletId,
      setIdentityId,
      managerNetworks,
      recordManagerNetwork,
      forgetManagerNetwork,
      filesDirectory,
    }),
    [
      managerId,
      walletId,
      identityId,
      managerNetworks,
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
