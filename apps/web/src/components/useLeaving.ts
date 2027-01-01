import * as React from "react";

export interface ListEntry<T> {
  readonly item: T;
  /** The item's place in the list itself, or null for one that has just been taken out. */
  readonly index: number | null;
}

/** As long as `--dur-3`, the time a row takes to fold away. */
const LEAVE_MS = 300;

/**
 * The list with the items that have just been taken out of it still in their old places for a
 * moment, so they can fold away rather than vanish and make the rest jump.
 */
export function useLeaving<T extends { readonly id: string }>(
  items: readonly T[],
): readonly ListEntry<T>[] {
  const [seen, setSeen] = React.useState<{
    readonly items: readonly T[];
    readonly gone: readonly { readonly item: T; readonly at: number }[];
  }>({ items, gone: [] });
  let current = seen;
  if (seen.items !== items) {
    const kept = new Set(items.map((item) => item.id));
    const left = seen.items
      .map((item, at) => ({ item, at }))
      .filter(({ item }) => !kept.has(item.id));
    const stillLeaving = seen.gone.filter(({ item }) => !kept.has(item.id));
    // A list that is read again meanwhile does not cut short, or start over, what is folding away.
    const gone =
      left.length === 0 && stillLeaving.length === seen.gone.length
        ? seen.gone
        : [...stillLeaving, ...left];
    current = { items, gone };
    setSeen(current);
  }

  const { gone } = current;
  React.useEffect(() => {
    if (gone.length === 0) {
      return undefined;
    }
    const timer = window.setTimeout(() => {
      setSeen((prev) => (prev.gone === gone ? { ...prev, gone: [] } : prev));
    }, LEAVE_MS);
    return () => {
      window.clearTimeout(timer);
    };
  }, [gone]);

  const entries: ListEntry<T>[] = items.map((item, index) => ({ item, index }));
  for (const { item, at } of gone) {
    entries.splice(at, 0, { item, index: null });
  }
  return entries;
}
