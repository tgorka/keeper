/**
 * What a window keeps in memory alone and nobody may find again after the lock (INV-1, D-118): what a
 * person searched for, what they had open. A store of that kind says here how it is forgotten, and
 * `App` calls for it as the unlocked window goes.
 */
const forgets = new Set<() => void>();

/** Have `forget` called once the window is locked. */
export function goesWithTheLock(forget: () => void): void {
  forgets.add(forget);
}

export function forgetWhatGoesWithTheLock(): void {
  for (const forget of forgets) forget();
}
