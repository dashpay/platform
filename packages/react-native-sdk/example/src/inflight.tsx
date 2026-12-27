/**
 * The calls still running, app-wide, for the bar above every screen: each
 * `Action` press is listed as `<call> #<press>` from the moment it is made
 * until its promise settles. The package has no cancel call, so nothing here
 * stops one; the bar's reload button is the only way to drop a running call,
 * and this list shows what a reload would drop.
 *
 * Two contexts, so that a call starting or ending re-renders only the list,
 * not every screen: the tracker function is stable.
 */
import React, {
  createContext,
  ReactNode,
  useCallback,
  useContext,
  useRef,
  useState,
} from 'react';

/** Adds `label` to the list and returns the function that removes it again. */
export type InFlightTracker = (label: string) => () => void;

const TrackerContext = createContext<InFlightTracker>(() => () => {});
const ListContext = createContext<readonly string[]>([]);

export function InFlightProvider({ children }: { children: ReactNode }) {
  const nextId = useRef(1);
  const [entries, setEntries] = useState<{ id: number; label: string }[]>([]);
  const track = useCallback<InFlightTracker>(label => {
    const id = nextId.current;
    nextId.current += 1;
    setEntries(previous => [...previous, { id, label }]);
    return () =>
      setEntries(previous => previous.filter(entry => entry.id !== id));
  }, []);
  const labels = entries.map(entry => entry.label);
  return (
    <TrackerContext.Provider value={track}>
      <ListContext.Provider value={labels}>{children}</ListContext.Provider>
    </TrackerContext.Provider>
  );
}

export function useInFlightTracker(): InFlightTracker {
  return useContext(TrackerContext);
}

/** The running calls, oldest first. */
export function useInFlight(): readonly string[] {
  return useContext(ListContext);
}
