/**
 * Test only: one person at a page over a real core. The real `PageModel` over the app's `LiveFileSession`, wired as
 * `page-session.ts` wires them; and the ledger of all that was written and taken away, which says what a page must hold.
 */
import type { ChangeSet } from "@codemirror/state";
import { vi } from "vitest";
import { LiveFileSession } from "@/components/viewers/live/live-session";
import type { LiveFileState } from "@/components/viewers/live/types";
import type { CoreClient } from "@/lib/core";
import { parsePage } from "../format";
import { createPageModel, newElementId } from "../page-model";
import { htmlTokens } from "../sanitize";
import type { JournalLocks, JournalStore } from "../session/journal-store";
import { MemoryDisk, MemoryLocks } from "../session/memory-store";
import { changeOf, pageChangeSet, splicesOf } from "../session/page-lines";
import type { OpenedPage } from "../session/page-session";
import type {
  ImageElement,
  PageDoc,
  PageElement,
  PageModel,
  PageOp,
  StrokeElement,
  TextElement,
  TextSplice,
} from "../types";
import { BAND_HEIGHT } from "../types";
import { type RealCore, sleep, until } from "./real-core";

/** Letters of this block are written once in a trial, so each can be looked for. */
const GLYPHS_FROM = 0x4e00;

/** All that was written on a page, by whomever, and what somebody took away on purpose. */
export class Ledger {
  private readonly versions = new Map<string, PageElement[]>();
  private readonly removed = new Set<string>();
  private readonly letters = new Map<string, string>();
  private readonly removedLetters = new Set<string>();
  private glyphs = 0;
  readonly acts: Record<string, number> = {};
  /** The openings of the live page that somebody joined: closed and opened again it is another document. */
  readonly openings = new Set<string>();
  /** How long each join took, and whether it said offline over a standing connection. */
  readonly joins: { readonly ms: number; readonly wrongly: boolean }[] = [];

  /** So many letters nobody wrote before. */
  fresh(count: number): string {
    let out = "";
    for (let i = 0; i < count; i += 1) {
      out += String.fromCharCode(GLYPHS_FROM + this.glyphs);
      this.glyphs += 1;
    }
    return out;
  }

  note(name: string, before: PageDoc, after: PageDoc): void {
    this.acts[name] = (this.acts[name] ?? 0) + 1;
    for (const [id, element] of after.elements) {
      if (before.elements.get(id) === element) continue;
      this.versions.set(id, [...(this.versions.get(id) ?? []), element]);
    }
    for (const id of before.elements.keys()) if (!after.elements.has(id)) this.removed.add(id);
    const now = lettersOf(after);
    for (const [letter, id] of now) this.letters.set(letter, id);
    for (const letter of lettersOf(before).keys()) {
      if (!now.has(letter)) this.removedLetters.add(letter);
    }
  }

  get written(): number {
    return this.versions.size;
  }

  /** What is wrong with `text` as the page after all this; `[]` when nobody lost anything. */
  losses(text: string): string[] {
    const doc = parsePage(text);
    const out: string[] = [];
    // What a merge may leave (`docs/keeperbook.md`): attributes without their tag, and what was typed into a box that somebody
    // removed at that moment. Every other loose letter is a piece of something torn.
    for (const line of text.slice(text.indexOf("<main")).split("\n").slice(1)) {
      const loose = line.replace(WHOLE, "").replace(REMNANT, "");
      const typed = [...loose].filter((it) => this.removed.has(this.letters.get(it) ?? ""));
      // A space goes with letters that somebody typed, and is nothing by itself.
      const known = typed.length === [...loose].filter((it) => it !== " ").length;
      if (!known) out.push(`torn: ${line}`);
    }
    for (const [id, versions] of this.versions) {
      if (this.removed.has(id)) continue;
      const element = doc.elements.get(id);
      if (element === undefined) out.push(`${versions[0].type} ${id} is lost`);
      else if (element.type !== "text" && !versions.some((one) => same(one, element))) {
        out.push(`${element.type} ${id} is as nobody left it`);
      }
    }
    for (const id of doc.elements.keys()) {
      if (!this.versions.has(id)) out.push(`${id} was written by nobody`);
    }
    const words = [...doc.elements.values()]
      .map((it) => (it.type === "text" ? it.html : ""))
      .join("");
    for (const [letter, id] of this.letters) {
      if (this.removedLetters.has(letter) || this.removed.has(id)) continue;
      const times = words.split(letter).length - 1;
      if (times !== 1) out.push(`letter ${letter} of ${id} stands ${times} times`);
    }
    return out;
  }
}

/** What keeper writes on a line, whole. */
const WHOLE =
  /<section id="[^"]+">|<\/(section|main|body|html)>|<svg [^>]*><path [^>]*><\/svg>|<div [^>]*>.*?<\/div>|<img [^>]*>/g;
const REMNANT = / (class|data-r|style)="[^"<>]*"/g;
/** What stood in a row that is gone stands in the one above, so many rows lower: the same place. */
const content = (element: PageElement) => {
  const y = Math.round((((element.y % BAND_HEIGHT) + BAND_HEIGHT) % BAND_HEIGHT) * 10);
  return JSON.stringify({ ...element, rev: 0, band: "", y });
};
const same = (a: PageElement, b: PageElement) => content(a) === content(b);

function lettersOf(doc: PageDoc): Map<string, string> {
  const out = new Map<string, string>();
  for (const element of doc.elements.values()) {
    if (element.type !== "text") continue;
    for (const letter of htmlTokens(element.html)) {
      if (letter.charCodeAt(0) >= GLYPHS_FROM) out.set(letter, element.id);
    }
  }
  return out;
}

/** One person at the page, however its text reaches the core. */
export abstract class Someone {
  /** What this person is at, for a trial that does not go on. */
  step = "";
  /** A new one each time the page is opened again. */
  model: PageModel = createPageModel("");
  constructor(
    readonly core: RealCore,
    readonly entryId: string,
    protected readonly ledger: Ledger,
  ) {}

  /** The core as one window has it: a killed one asks nothing more and hears nothing more. */
  protected through(window: { readonly alive: boolean }): CoreClient {
    const never = <T>() => new Promise<T>(() => {});
    const { client } = this.core;
    const call = client.call as (operation: string, input: unknown) => Promise<unknown>;
    return {
      ...client,
      call: async (operation: string, input: unknown) => {
        if (!window.alive) return never();
        if (operation === "files.put") {
          // Into a page that others may have live, the server merges it by letters (KB/AD-18).
          this.ledger.acts.put = (this.ledger.acts.put ?? 0) + 1;
        }
        try {
          const from = performance.now();
          const answer = await call(operation, input);
          if (operation === "files.live_join") {
            const { status, link_state } = answer as { status?: string; link_state?: string };
            this.ledger.joins.push({
              ms: Math.round(performance.now() - from),
              // It says offline though the connection stands: the person reads it without a cause.
              wrongly: status === "offline" && link_state === "connected",
            });
          }
          const { opening } = (answer ?? {}) as { opening?: string };
          if (opening !== undefined) this.ledger.openings.add(opening);
          return answer;
        } finally {
          if (!window.alive) await never();
        }
      },
      watch: ((operation, input, handlers) =>
        client.watch(operation, input, {
          ...handlers,
          onEvent: (event) => {
            if (window.alive) handlers.onEvent(event);
          },
        })) as CoreClient["watch"],
    } as CoreClient;
  }

  /** Opens the page, for the first time or again. */
  abstract join(): Promise<void>;
  /** Leaves as a window does that was closed. */
  abstract leave(): Promise<unknown>;
  /** The window is gone without a word, as with its process. */
  abstract drop(): void;
  abstract flush(): Promise<void>;
  /** Whether the page says that everything written here has gone. */
  abstract get sent(): boolean;
  abstract get isAway(): boolean;
  abstract get mayWrite(): boolean;
  /** Whether it was said that the page is too large to be live. */
  abstract get isFull(): boolean;
  /** How it stands, for a failure. */
  abstract get told(): string;
  protected abstract handOver(splices: readonly TextSplice[], length: number): void;

  get text(): string {
    return this.model.text;
  }

  get doc(): PageDoc {
    return this.model.doc;
  }

  /** One act of this person, noted in the ledger. */
  act(name: string, run: () => readonly TextSplice[]): boolean {
    const before = this.model.doc;
    const { length } = this.model.text;
    const splices = run();
    if (splices.length === 0) return false;
    this.ledger.note(name, before, this.model.doc);
    this.handOver(splices, length);
    return true;
  }

  do(name: string, op: PageOp | readonly PageOp[]): boolean {
    return this.act(name, () => this.model.apply(op));
  }

  write(at: { band?: string; points?: readonly number[] } = {}): string {
    const id = newElementId();
    const made = strokeAt(id, at.band ?? this.firstBand, at.points);
    this.do("write", { kind: "add", elements: [made] });
    return id;
  }

  box(html: string, band = this.firstBand): string {
    const id = newElementId();
    this.do("box", { kind: "add", elements: [boxAt(id, band, html)] });
    return id;
  }

  /** Puts `letters` into the words of a box at `at` letters from their start, or at the end. */
  type(id: string, letters: string, at?: number): void {
    const box = this.doc.elements.get(id);
    if (box?.type !== "text") throw new Error(`${id} is no box`);
    const all = htmlTokens(box.html);
    all.splice(at ?? all.length, 0, letters);
    this.do("type", { kind: "text", id, html: all.join("") });
  }

  get firstBand(): string {
    return this.doc.bands[0].id;
  }
}

/** The model over the app's live session alone, wired as `page-session.ts` wires them. */
export class LivePage extends Someone {
  private session: LiveFileSession | null = null;
  private state: LiveFileState | null = null;
  private window = { alive: true };

  async join(): Promise<void> {
    const { text } = await this.core.reads.text(this.core.target.domain, this.entryId);
    this.model = createPageModel(text);
    // A reader who comes before anybody wrote finds nothing live yet, and asks again as the page does.
    await until(`${this.core.actor} is live`, async () => {
      await this.ask();
      return this.session !== null;
    });
  }

  private async ask(): Promise<void> {
    const {
      session,
      state,
      text: joined,
    } = await LiveFileSession.join(
      this.through(this.window),
      this.core.target,
      this.entryId,
      null,
      {
        onState: (next) => {
          this.state = next;
        },
        onRemoteChange: (change: ChangeSet, next: string) => {
          this.model.acceptRemote(next, splicesOf(change));
        },
      },
      { diff: pageChangeSet, writer: newElementId() },
    );
    this.session = session;
    this.state = state;
    if (joined !== null) this.model.acceptRemote(joined);
  }

  protected handOver(splices: readonly TextSplice[], length: number): void {
    this.session?.bridge().onEditChange(changeOf(splices, length));
  }

  flush(): Promise<void> {
    return this.session?.flushNow() ?? Promise.resolve();
  }

  get sent(): boolean {
    return this.session?.hasLocalPending() !== true && this.state?.outboxPending === 0;
  }
  get isAway(): boolean {
    return this.state?.linkState !== "connected";
  }
  get mayWrite(): boolean {
    return this.session?.bridge().canWrite === true;
  }
  get isFull(): boolean {
    return this.state?.refusedCode === "files_live.too_large";
  }
  get told(): string {
    return JSON.stringify({ ...this.state, peers: undefined });
  }

  async leave(): Promise<unknown> {
    const { session } = this;
    this.session = null;
    return await session?.leave(true);
  }

  drop(): void {
    this.window.alive = false;
    this.window = { alive: true };
    this.session = null;
  }
}

/** The page as the app opens it: `openPageSession`, with its journal on a disk that outlives the window. */
export class SessionPage extends Someone {
  /** Whether opening waits for the page to be live; a trial of a page that cannot be says no. */
  mustBeLive = true;
  private readonly disk = new MemoryDisk();
  private readonly locks = new MemoryLocks();
  private window = { alive: true };
  private session: OpenedPage | null = null;

  async join(): Promise<void> {
    // A window of its own, as after a start of the app: it knows nothing of the one before.
    const window = { alive: true };
    this.window = window;
    // What the window before it left: with this a failure is replayed without a server.
    this.core.note("journal", this.disk.kept);
    vi.resetModules();
    const { openPageSession } = await import("../session/open-page");
    const { target, reads } = this.core;
    const mine = this.through(window);
    const { disk } = this;
    const never = <T>() => new Promise<T>(() => {});
    const store: JournalStore = {
      write: (change) => disk.write(change, () => window.alive),
      heads: (principal) => (window.alive ? disk.heads(principal) : never()),
      allHeads: () => (window.alive ? disk.allHeads() : never()),
      read: (id) => (window.alive ? disk.read(id) : never()),
      pictures: (owner) => (window.alive ? disk.pictures(owner) : never()),
      pictureOwners: (principal) => (window.alive ? disk.pictureOwners(principal) : never()),
      allPictureOwners: () => (window.alive ? disk.allPictureOwners() : never()),
    };
    const opening = openPageSession({
      client: mine,
      target,
      entryId: this.entryId,
      store,
      locks: this.locksOf(window),
      principal: this.core.actor,
      reads,
    });
    // It never waits for a connection, so it is soon there or refused.
    const late = sleep(45_000).then(() => {
      throw new Error(`not in 45000 ms: ${this.core.actor}'s page is open`);
    });
    late.catch(() => {});
    this.session = await Promise.race([opening, late]);
    this.model = this.session.model;
    if (!this.mustBeLive) return;
    await until(`${this.core.actor} is live`, () => this.session?.state.live !== false, 60_000);
  }

  /** The locks as one window has them: a killed one takes none any more, whatever it was in the middle of. */
  private locksOf(window: { readonly alive: boolean }): JournalLocks {
    const never = <T>() => new Promise<T>(() => {});
    const { locks } = this;
    return {
      hold: (writer) => (window.alive ? locks.hold(writer) : never()),
      take: (writer) => (window.alive ? locks.take(writer) : never()),
    };
  }

  protected handOver(): void {
    // The session watches its own model.
  }

  async flush(): Promise<void> {
    await this.session?.flush();
  }

  get sent(): boolean {
    return this.session?.state.save === "saved" || !this.mayWrite;
  }
  get isAway(): boolean {
    return this.session?.state.save === "offline";
  }
  get mayWrite(): boolean {
    return this.session?.state.writable === true;
  }
  get isFull(): boolean {
    const notice = this.session?.state.notice;
    return notice === "full" || notice === "busy";
  }
  get told(): string {
    return JSON.stringify({ ...this.session?.state, peers: undefined, kept: this.disk.work });
  }

  async leave(): Promise<unknown> {
    const { session } = this;
    this.session = null;
    return await session?.close();
  }

  /** Resolves in the very step in which the page says that all is saved. */
  toldSaved(): Promise<void> {
    const { session } = this;
    if (session === null || session.state.save === "saved") return Promise.resolve();
    return new Promise((resolve) => {
      const stop = session.subscribe(({ save }) => {
        if (save !== "saved") return;
        stop();
        resolve();
      });
    });
  }

  get isLive(): boolean {
    return this.session?.state.live === true;
  }

  drop(): void {
    this.window.alive = false;
    this.disk.kill();
    this.locks.kill();
    this.session = null;
  }
}

/** Which way the trial goes: `KEEPERBOOK_THROUGH=live`, or the page as the app opens it. */
export const THROUGH = process.env.KEEPERBOOK_THROUGH === "live" ? "live" : "session";

export async function sitDown(core: RealCore, entryId: string, ledger: Ledger): Promise<Someone> {
  const person = new (THROUGH === "live" ? LivePage : SessionPage)(core, entryId, ledger);
  await person.join();
  return person;
}

export const strokeAt = (
  id: string,
  band: string,
  points: readonly number[] = [0, 0, 40, 30, 90, 10],
  x = 100,
  y = 5,
): StrokeElement => ({
  type: "stroke",
  id,
  rev: 1,
  band,
  kind: "pen",
  ink: "blue",
  width: 2.4,
  x,
  y,
  points,
  pressure: null,
});

export const boxAt = (id: string, band: string, html: string): TextElement => ({
  type: "text",
  id,
  rev: 1,
  band,
  x: 200,
  y: 5,
  w: 400,
  ink: "ink",
  size: "body",
  html,
});

export const imageAt = (id: string, band: string, src: string): ImageElement => ({
  type: "image",
  id,
  rev: 1,
  band,
  x: 300,
  y: 5,
  w: 200,
  h: 100,
  src,
  alt: "",
});
