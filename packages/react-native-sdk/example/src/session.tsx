/**
 * The handles every screen calls with: the active manager, wallet and
 * identity. They are plain text the user can always edit, so a call can be
 * made with any value, a wrong one included. A few results fill them in as a
 * convenience (see the README); nothing checks them.
 */
import React, {
  createContext,
  ReactNode,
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
   * The network the last `openManager` that resolved opened, `null` before
   * one did or after `closeManager`. Kept here, not on a screen, so a path
   * suggested for the open manager follows its network after the screen is
   * left and opened again.
   */
  managerNetwork: Network | null;
  setManagerNetwork: (value: Network | null) => void;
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
  const [managerNetwork, setManagerNetwork] = useState<Network | null>(null);
  const session = useMemo(
    () => ({
      managerId,
      walletId,
      identityId,
      setManagerId,
      setWalletId,
      setIdentityId,
      managerNetwork,
      setManagerNetwork,
      filesDirectory,
    }),
    [managerId, walletId, identityId, managerNetwork, filesDirectory],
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
