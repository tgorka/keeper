/** The connection to the device's journals: it stands in nobody's way, and says so when somebody stands in its own. */
import { describe, expect, it, vi } from "vitest";
import { indexedDbStore, type JournalHead } from "./journal-store";

vi.mock("@/lib/crash-report", () => ({ reportFrontendError: vi.fn() }));

const settle = () => new Promise((resolve) => setTimeout(resolve, 0));

class Connection {
  closed = false;
  onversionchange: ((event: { newVersion: number | null }) => void) | null = null;
  onclose: (() => void) | null = null;
  close() {
    this.closed = true;
  }
  /** Which journals it has a head of. */
  readonly heads = new Set<string>();
  transaction() {
    if (this.closed) throw new Error("the connection is closed");
    let aborted = false;
    const transaction: Record<string, unknown> = {
      error: null,
      abort: () => {
        aborted = true;
      },
      objectStore: (name: string) => ({
        put: (one: { id: string }) => name === "heads" && this.heads.add(one.id),
        getAll: () => {
          const request: { result: unknown[]; onsuccess?: () => void } = { result: [] };
          setTimeout(() => request.onsuccess?.(), 0);
          return request;
        },
        count: (id: string) => {
          const request: { result: number; onsuccess?: () => void } = {
            result: this.heads.has(id) ? 1 : 0,
          };
          setTimeout(() => request.onsuccess?.(), 0);
          return request;
        },
      }),
    };
    setTimeout(() => (transaction[aborted ? "onabort" : "oncomplete"] as () => void)(), 5);
    return transaction;
  }
}
interface Request {
  result: Connection;
  error?: Partial<DOMException>;
  onerror?: () => void;
  onsuccess?: () => void;
  onblocked?: () => void;
}
/** What opens databases, with every request in the test's hand. */
function factory() {
  const requests: Request[] = [];
  const open = () => {
    const request = { result: new Connection() };
    requests.push(request);
    return request;
  };
  return { requests, factory: { open } as unknown as IDBFactory };
}

describe("the connection", () => {
  it("closes for a window that brings a newer version, and is opened anew when it is needed", async () => {
    const { requests, factory: databases } = factory();
    const outrun = vi.fn();
    const store = indexedDbStore(databases, outrun);
    requests[0].onsuccess?.();
    await store.write({});
    requests[0].result.onversionchange?.({ newVersion: 2 });
    expect(outrun).toHaveBeenCalledTimes(1);
    expect(requests[0].result.closed).toBe(true);
    const next = store.write({});
    await settle();
    expect(requests).toHaveLength(2);
    requests[1].onsuccess?.();
    await next;
  });

  it("keeps no act without its journal: the storage was emptied under an open window", async () => {
    const { requests, factory: databases } = factory();
    const outrun = vi.fn();
    const store = indexedDbStore(databases, outrun);
    requests[0].onsuccess?.();
    const head = { id: "j" } as JournalHead;
    const acts = [{ journal: "j", g: 1, by: "w", act: { elements: [] } }];
    await store.write({ heads: [head], acts });
    await store.write({ acts });
    requests[0].result.onversionchange?.({ newVersion: null });
    // Emptied is not outrun: it is made anew.
    expect(outrun).not.toHaveBeenCalled();
    const next = expect(store.write({ acts })).rejects.toThrow("not written");
    await settle();
    requests[1].onsuccess?.();
    await next;
    // Its window writes everything then.
    await store.write({ heads: [head], acts });
    await store.write({ acts });
  });

  it("says that it is outrun where a newer version has been there already", async () => {
    const { requests, factory: databases } = factory();
    const outrun = vi.fn();
    indexedDbStore(databases, outrun);
    requests[0].error = { name: "VersionError" };
    requests[0].onerror?.();
    expect(outrun).toHaveBeenCalledTimes(1);
  });

  it("says that nothing is kept while an older window blocks it, and keeps again once it is gone", async () => {
    const { requests, factory: databases } = factory();
    const store = indexedDbStore(databases);
    const waiting = expect(store.write({})).rejects.toThrow("another window");
    requests[0].onblocked?.();
    await waiting;
    await expect(store.write({})).rejects.toThrow("another window");
    // One question is asked, and its answer still counts.
    expect(requests).toHaveLength(1);
    requests[0].onsuccess?.();
    await store.write({});
    expect(requests).toHaveLength(1);
  });
});
