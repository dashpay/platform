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

export interface Session {
  managerId: string;
  walletId: string;
  identityId: string;
  setManagerId: (value: string) => void;
  setWalletId: (value: string) => void;
  setIdentityId: (value: string) => void;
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
  const session = useMemo(
    () => ({
      managerId,
      walletId,
      identityId,
      setManagerId,
      setWalletId,
      setIdentityId,
      filesDirectory,
    }),
    [managerId, walletId, identityId, filesDirectory],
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
