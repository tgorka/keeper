/**
 * Latest first, of the same moment the one with the lower id, so that no reading moves them. By itself, since the map loads it with
 * a page's session.
 */
export const latestFirst = <T extends { readonly changedMs: number; readonly id: string }>(
  items: readonly T[],
): T[] =>
  [...items].sort((a, b) => b.changedMs - a.changedMs || (a.id < b.id ? -1 : a.id > b.id ? 1 : 0));
