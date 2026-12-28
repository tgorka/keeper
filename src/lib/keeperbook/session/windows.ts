/**
 * Test-only: devices with several windows of keeper, each with its own modules as it is in the app, that can be
 * closed or killed. A killed window sends nothing more and hears nothing more; what its disk had completed stays.
 */
import { vi } from "vitest";
import type { CoreClient } from "@/lib/core";
import { FakeDrive, TARGET } from "./fake-drive";
import type { JournalLocks, JournalStore } from "./journal-store";
import { MemoryDisk, MemoryLocks } from "./memory-store";
import { strokeElement } from "./page-fixture";
import type { OpenedPage, PageSessionOptions } from "./page-session";
import type { SenderOptions } from "./send-waiting";
import type { ShelfOptions } from "./shelf-data";

const never = <T>() => new Promise<T>(() => {});

export class Window {
  alive = true;
  private readonly held = new Set<() => void>();

  constructor(
    readonly device: Device,
    private readonly pages: typeof import("./open-page"),
    private readonly shelves: typeof import("./shelf-data"),
    private readonly senders: typeof import("./send-waiting"),
    private readonly writes: typeof import("@/lib/draft-writes"),
    private readonly counts: typeof import("@/lib/close-edits"),
  ) {}

  /** What sends the work of closed pages; it ends with the window. */
  sender(more: SenderOptions = {}) {
    const { client, store, locks } = this;
    const sender = this.senders.createSender(client, {
      store,
      locks,
      reads: this.device.drive.reads,
      principal: () => this.device.principal,
      follow: () => () => {},
      ...more,
    });
    this.sending.push(sender);
    return sender;
  }
  private readonly sending: { stop(): void }[] = [];

  /** keeper quits or locks, and asks every window: whether it says that nothing of it would be lost. */
  asked(): Promise<boolean> {
    return this.writes.writeAllNow("lock");
  }
  /** What this window has at this moment that is not safe on this disk. */
  counted(): { files: number; drafts: number } {
    return this.counts.countNow();
  }

  get client(): CoreClient {
    const { client } = this.device.drive;
    const call = client.call as (operation: string, input: unknown) => Promise<unknown>;
    const watch = client.watch as unknown as (
      operation: string,
      input: unknown,
      handlers: { onEvent(event: unknown): void },
    ) => unknown;
    return {
      ...client,
      call: async (operation: string, input: unknown) => {
        if (!this.alive) return never();
        if (operation === "app.domains") return { domains: [TARGET] };
        try {
          return await call(operation, input);
        } finally {
          if (!this.alive) await never();
        }
      },
      watch: (operation: string, input: unknown, handlers: { onEvent(event: unknown): void }) =>
        watch(operation, input, {
          onEvent: (event) => {
            if (this.alive) handlers.onEvent(event);
          },
        }),
    } as unknown as CoreClient;
  }

  get store(): JournalStore {
    const { disk } = this.device;
    return {
      write: (change) => disk.write(change, () => this.alive),
      heads: (principal) => (this.alive ? disk.heads(principal) : never()),
      allHeads: () => (this.alive ? disk.allHeads() : never()),
      read: (id) => (this.alive ? disk.read(id) : never()),
      pictures: (owner) => (this.alive ? disk.pictures(owner) : never()),
      pictureOwners: (principal) => (this.alive ? disk.pictureOwners(principal) : never()),
      allPictureOwners: () => (this.alive ? disk.allPictureOwners() : never()),
    };
  }

  get locks(): JournalLocks {
    const keep = (release: (() => void) | null) => {
      if (release === null) return null;
      // Killed while it asked: a window that is no more holds nothing.
      if (!this.alive) {
        release();
        return never<() => void>();
      }
      this.held.add(release);
      return release;
    };
    const { locks } = this.device;
    return {
      hold: async (writer) => keep(await locks.hold(writer)) ?? (() => {}),
      take: async (writer) => keep(await locks.take(writer)),
    };
  }

  open(entryId = "p1", more: Partial<PageSessionOptions> = {}): Promise<OpenedPage> {
    const { client, store, locks } = this;
    const { reads } = this.device.drive;
    const { principal } = this.device;
    const follow = () => () => {};
    const mine = {
      client,
      store,
      locks,
      reads,
      principal,
      target: TARGET,
      entryId,
      follow,
      ...more,
    };
    return this.pages.openPageSession(mine);
  }

  shelf(more: ShelfOptions = {}) {
    const { client, store, locks } = this;
    return this.shelves.createShelf(client, {
      store,
      locks,
      reads: this.device.drive.reads,
      principal: () => this.device.principal,
      roots: async () => [{ domain: TARGET.domain, drive: "main", writable: true }],
      memory: null,
      follow: () => () => {},
      ...more,
    });
  }

  /** The process of the window ends, now. */
  kill(): void {
    this.alive = false;
    for (const sender of this.sending) sender.stop();
    for (const release of this.held) release();
  }
}

export class Device {
  readonly disk = new MemoryDisk();
  readonly locks = new MemoryLocks();
  readonly windows: Window[] = [];
  principal: string | null = "me";

  constructor(readonly drive = new FakeDrive()) {}

  /** Another device of the same drive. */
  twin(): Device {
    return new Device(this.drive.twin());
  }

  async window(): Promise<Window> {
    vi.resetModules();
    const pages = await import("./open-page");
    const shelves = await import("./shelf-data");
    const senders = await import("./send-waiting");
    // The lazy chunk is loaded before a fake clock would have to wait for it.
    await import("@/components/viewers/live/live-file");
    await import("../page-model");
    const writes = await import("@/lib/draft-writes");
    const counts = await import("@/lib/close-edits");
    const window = new Window(this, pages, shelves, senders, writes, counts);
    this.windows.push(window);
    return window;
  }

  /** The app ends on this device: its windows, what its disk was writing, and what its core had of live files. */
  kill(): void {
    for (const window of this.windows.splice(0)) window.kill();
    this.disk.kill();
    this.drive.killCore();
  }
}

export const write = (session: OpenedPage, id: string, at = "b1") =>
  session.model.apply({ kind: "add", elements: [strokeElement(id, at)] });
/** Lets everything due within `ms` happen. */
export const pass = (ms: number) => vi.advanceTimersByTimeAsync(ms);
