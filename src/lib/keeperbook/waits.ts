/**
 * Whether any unsent work of Keeperbook's lies on this device: all that keeper's start asks, so it brings nothing of
 * Keeperbook with it. Whose it is, and what becomes of it, the journals' own code decides.
 */
export const JOURNAL_NAME = "keeperbook-journal";
export const [HEADS, PICTURES] = ["heads", "pictures"];

export function somethingWaits(
  factory: IDBFactory | undefined = globalThis.indexedDB,
): Promise<boolean> {
  if (factory === undefined) return Promise.resolve(false);
  return new Promise((resolve) => {
    const request = factory.open(JOURNAL_NAME);
    // There is none, and asking makes none.
    request.onupgradeneeded = () => request.transaction?.abort();
    request.onerror = () => resolve(false);
    request.onsuccess = () => {
      const database = request.result;
      const answer = (waits: boolean) => {
        database.close();
        resolve(waits);
      };
      const transaction = database.transaction([HEADS, PICTURES], "readonly");
      const counts = [HEADS, PICTURES].map((name) => transaction.objectStore(name).count());
      let [left, found] = [counts.length, 0];
      for (const count of counts) {
        count.onsuccess = () => {
          left -= 1;
          found += count.result;
          if (left === 0) answer(found > 0);
        };
        // Unknown is not "nothing": who can read it better looks.
        count.onerror = () => answer(true);
      }
    };
  });
}
