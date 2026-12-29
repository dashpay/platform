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

/**
 * {@link useScoped} for a read that can be started again before it ended. Call the
 * function when one starts: it returns the setter of that read, which does nothing
 * once another one for the same scope started. So an older answer does not replace
 * a newer one, and a read for another scope does not count.
 */
export function useScopedRead<T>(
  scope: string,
): [T | null, () => (value: T | null) => void] {
  const [value, set] = useScoped<T>(scope);
  const started = useRef(new Map<string, number>());
  const start = useCallback(() => {
    const read = (started.current.get(scope) ?? 0) + 1;
    started.current.set(scope, read);
    return (answer: T | null) => {
      if (started.current.get(scope) === read) {
        set(answer);
      }
    };
  }, [scope, set]);
  return [value, start];
}
