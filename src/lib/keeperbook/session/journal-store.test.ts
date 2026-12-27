/** The connection to the device's journals: it stands in nobody's way, and says so when somebody stands in its own. */
import { describe, expect, it, vi } from "vitest";
import {
  indexedDbStore,
  type JournalHead,
  type JournalPicture,
  LEGACY_HEADS_CHANGED,
} from "./journal-store";

vi.mock("@/lib/crash-report", () => ({ reportFrontendError: vi.fn() }));

const settle = () => new Promise((resolve) => setTimeout(resolve, 0));

function req<T>(result: T) {
  const request: { result: T; onsuccess?: () => void } = { result };
  setTimeout(() => request.onsuccess?.(), 0);
  return request;
}

class Connection {
  closed = false;
  onversionchange: ((event: { newVersion: number | null }) => void) | null = null;
  onclose: (() => void) | null = null;
  close() {
    this.closed = true;
  }
  /** In-memory stores backing the minimal IDBConnection double. */
  readonly heads = new Map<string, JournalHead>();
  readonly texts = new Map<string, { id: string }>();
  readonly acts = new Map<string, { journal: string; g: number }>();
  readonly pictures = new Map<string, JournalPicture>();
  transaction() {
    if (this.closed) throw new Error("the connection is closed");
    let aborted = false;
    const keyOf = (pair: [string, string]) => `${pair[0]}\0${pair[1]}`;
    const transaction: Record<string, unknown> = {
      error: null,
      abort: () => {
        aborted = true;
      },
      objectStore: (name: string) => ({
        put: (one: unknown) => {
          if (name === "heads") {
            const head = one as JournalHead;
            this.heads.set(head.id, head);
          } else if (name === "texts") {
            const text = one as { id: string };
            this.texts.set(text.id, text);
          } else if (name === "acts") {
            const act = one as { journal: string; g: number };
            this.acts.set(`${act.journal}\0${act.g}`, act);
          } else if (name === "pictures") {
            const pic = one as JournalPicture;
            this.pictures.set(keyOf([pic.owner, pic.src]), pic);
          }
        },
        delete: (key: unknown) => {
          if (name === "heads") this.heads.delete(key as string);
          else if (name === "texts") this.texts.delete(key as string);
          else if (name === "acts") {
            const range = key as IDBKeyRange;
            const journal = (range.lower as [string, number])[0];
            for (const k of [...this.acts.keys()]) {
              if (k.startsWith(`${journal}\0`)) this.acts.delete(k);
            }
          } else if (name === "pictures") {
            this.pictures.delete(keyOf(key as [string, string]));
          }
        },
        get: (key: unknown) => {
          if (name === "pictures") return req(this.pictures.get(keyOf(key as [string, string])));
          if (name === "heads") return req(this.heads.get(key as string));
          return req(undefined);
        },
        getAll: (range?: IDBKeyRange) => {
          if (name === "heads") return req([...this.heads.values()]);
          if (name === "pictures") {
            const list = [...this.pictures.values()];
            if (range !== undefined) {
              const owner = (range.lower as [string, string])[0];
              return req(list.filter((one) => one.owner === owner));
            }
            return req(list);
          }
          return req([]);
        },
        getAllKeys: () => {
          if (name === "pictures") {
            return req([...this.pictures.values()].map((one) => [one.owner, one.src]));
          }
          return req([]);
        },
        count: (id: string) => req(this.heads.has(id) ? 1 : 0),
      }),
    };
    setTimeout(() => {
      const done = transaction[aborted ? "onabort" : "oncomplete"] as (() => void) | undefined;
      done?.();
    }, 15);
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

  it("lists all heads and picture owners and atomically adopts or discards a legacy owner", async () => {
    vi.stubGlobal("IDBKeyRange", {
      bound: (lower: unknown, upper: unknown, lowerOpen = false, upperOpen = false) => ({
        lower,
        upper,
        lowerOpen,
        upperOpen,
      }),
    });
    try {
      const { requests, factory: databases } = factory();
      const store = indexedDbStore(databases);
      requests[0].onsuccess?.();
      const conn = requests[0].result;
      const legacyOwner = "device\nhttps://hq.example\nalpha\np1";
      const targetPrincipal = "hq:https%3A%2F%2Fhq.example:alice";
      const targetOwner = `${targetPrincipal}\nhttps://hq.example\nalpha\np1`;

      await store.write({
        heads: [{ id: "j1", owner: legacyOwner, principal: "device" } as JournalHead],
        texts: [{ id: "j1", text: "t", revision: null, ahead: false, erased: {} }],
        acts: [{ journal: "j1", g: 1, by: "w", act: { elements: [] } }],
        pictures: [
          { owner: legacyOwner, src: "assets/a.png", blob: new Blob(["old"]) },
          { owner: targetOwner, src: "assets/keep.png", blob: new Blob(["newer"]) },
          { owner: legacyOwner, src: "assets/keep.png", blob: new Blob(["older"]) },
        ],
      });

      expect((await store.allHeads()).map((h) => h.id)).toEqual(["j1"]);
      expect(await store.allPictureOwners()).toEqual([legacyOwner, targetOwner]);

      // Adopt aborts cleanly without mutating if headIds does not match the current heads for that owner.
      await expect(
        store.write({
          adoptOwner: {
            from: legacyOwner,
            to: targetOwner,
            principal: targetPrincipal,
            headIds: ["stale-id"],
          },
        }),
      ).rejects.toThrow(LEGACY_HEADS_CHANGED);
      expect(conn.heads.get("j1")?.owner).toBe(legacyOwner);
      expect(conn.pictures.has(`${legacyOwner}\0assets/a.png`)).toBe(true);

      // Adopt re-keys head and moves pictures without overwriting newer dest picture of same src.
      await store.write({
        adoptOwner: {
          from: legacyOwner,
          to: targetOwner,
          principal: targetPrincipal,
          headIds: ["j1"],
        },
      });
      expect(conn.heads.get("j1")?.owner).toBe(targetOwner);
      expect(conn.heads.get("j1")?.principal).toBe(targetPrincipal);
      expect(conn.pictures.has(`${legacyOwner}\0assets/a.png`)).toBe(false);
      expect(conn.pictures.has(`${targetOwner}\0assets/a.png`)).toBe(true);
      expect(await conn.pictures.get(`${targetOwner}\0assets/keep.png`)?.blob.text()).toBe("newer");

      // Discard aborts cleanly if headIds changed.
      await expect(
        store.write({ discardOwner: { owner: targetOwner, headIds: [] } }),
      ).rejects.toThrow(LEGACY_HEADS_CHANGED);
      expect(conn.heads.size).toBe(1);

      // Discard removes head, text, acts, and pictures for that owner.
      await store.write({ discardOwner: { owner: targetOwner, headIds: ["j1"] } });
      expect(conn.heads.size).toBe(0);
      expect(conn.texts.size).toBe(0);
      expect(conn.acts.size).toBe(0);
      expect(conn.pictures.size).toBe(0);
    } finally {
      vi.unstubAllGlobals();
    }
  });
});
