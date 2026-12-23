/**
 * State that was read for some handles (a manager, a wallet, an identity)
 * and says nothing about others.
 */
import { useCallback, useRef, useState } from 'react';

/**
 * A value read for `scope`, the handles it was read with. It is `null` while
 * the current scope is another one, and a value set by a read that started
 * under an earlier scope is dropped, so a screen never shows one wallet's
 * address, balance or link as another's.
 */
export function useScoped<T>(
  scope: string,
): [T | null, (value: T | null) => void] {
  const [state, setState] = useState<{ scope: string; value: T | null }>({
    scope,
    value: null,
  });
  const current = useRef(scope);
  current.current = scope;
  const set = useCallback(
    (value: T | null) => {
      if (current.current === scope) {
        setState({ scope, value });
      }
    },
    [scope],
  );
  return [state.scope === scope ? state.value : null, set];
}
