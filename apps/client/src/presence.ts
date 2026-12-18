import { useLayoutEffect, useRef, useState } from 'react';

export interface Presence<T> {
  item: T;
  key: string;
  /** Gone from the list; still shown for a moment so it can animate out. */
  leaving: boolean;
}

/** Keeps items that drop out of `items` for `ms` more, marked `leaving`, at
 *  the place they had. An item that comes back before then is live again. */
export function usePresence<T>(items: T[], keyOf: (item: T) => string, ms = 280): Presence<T>[] {
  const [gone, setGone] = useState<Map<string, { item: T; index: number }>>(() => new Map());
  const prev = useRef(items);
  const keyRef = useRef(keyOf);
  keyRef.current = keyOf;

  useLayoutEffect(() => {
    const before = prev.current;
    prev.current = items;
    if (before === items) return;
    const key = keyRef.current;
    const now = new Set(items.map(key));
    const left = before.flatMap((item, index) => (now.has(key(item)) ? [] : [{ item, index }]));
    setGone((m) => {
      let changed = false;
      const next = new Map(m);
      for (const k of m.keys()) {
        if (now.has(k)) {
          next.delete(k);
          changed = true;
        }
      }
      for (const g of left) {
        next.set(key(g.item), g);
        changed = true;
      }
      return changed ? next : m;
    });
    if (left.length === 0) return;
    window.setTimeout(() => {
      setGone((m) => {
        const next = new Map(m);
        for (const g of left) {
          if (next.get(key(g.item))?.item === g.item) next.delete(key(g.item));
        }
        return next.size === m.size ? m : next;
      });
    }, ms);
  }, [items, ms]);

  const out: Presence<T>[] = items.map((item) => ({ item, key: keyOf(item), leaving: false }));
  const live = new Set(out.map((o) => o.key));
  [...gone.entries()]
    .filter(([k]) => !live.has(k))
    .sort((a, b) => a[1].index - b[1].index)
    .forEach(([key, g]) => out.splice(Math.min(g.index, out.length), 0, { item: g.item, key, leaving: true }));
  return out;
}
