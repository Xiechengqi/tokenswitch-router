"use client";

import * as React from "react";

export function usePersistentState<T>(key: string, initialValue: T, { writeOnHydrate = true } = {}) {
  const [value, setValue] = React.useState<T>(initialValue);
  const [hydrated, setHydrated] = React.useState(false);
  const storedValue = React.useRef(initialValue);

  React.useEffect(() => {
    try {
      const stored = window.localStorage.getItem(key);
      if (stored != null) {
        storedValue.current = JSON.parse(stored) as T;
        setValue(storedValue.current);
      }
    } catch {
      // Invalid or inaccessible local preferences should never block the dashboard.
    } finally {
      setHydrated(true);
    }
  }, [key]);

  React.useEffect(() => {
    if (!hydrated || (!writeOnHydrate && Object.is(storedValue.current, value))) return;
    try {
      window.localStorage.setItem(key, JSON.stringify(value));
      storedValue.current = value;
    } catch {
      // Storage can be unavailable in private browsing or locked-down contexts.
    }
  }, [hydrated, key, value, writeOnHydrate]);

  return [value, setValue, hydrated] as const;
}
