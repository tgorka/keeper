/** The connection to the device's journals: it stands in nobody's way, and says so when somebody stands in its own. */
import { describe, expect, it, vi } from "vitest";
import { indexedDbStore } from "./journal-store";

vi.mock("@/lib/crash-report", () => ({ reportFrontendError: vi.fn() }));

const settle = () => new Promise((resolve) => setTimeout(resolve, 0));

class Connection {
  closed = false;
  onversionchange: (() => void) | null = null;
  onclose: (() => void) | null = null;
  close() {
    this.closed = true;
  }
  transaction() {
    if (this.closed) throw new Error("the connection is closed");
    const transaction: Record<string, unknown> = { objectStore: () => ({}) };
    setTimeout(() => (transaction.oncomplete as () => void)(), 0);
    return transaction;
  }
}
interface Request {
  result: Connection;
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
    const store = indexedDbStore(databases);
    requests[0].onsuccess?.();
    await store.write({});
    requests[0].result.onversionchange?.();
    expect(requests[0].result.closed).toBe(true);
    const next = store.write({});
    await settle();
    expect(requests).toHaveLength(2);
    requests[1].onsuccess?.();
    await next;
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
