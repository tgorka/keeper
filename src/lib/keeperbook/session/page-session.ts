/**
 * A page that is open in this window (KB/AD-1, KB/AD-9, KB/AD-14; K1-REQ-04, K1-REQ-05): its model,
 * and where its text goes. Live while the server knows live files and the page is small enough;
 * alone otherwise, saved by itself.
 *
 * Three texts are kept apart. `model.text` is what the person sees. `base` is the last text known to
 * be with the others: on the drive, or taken by the live file. `live.view` is what the live file
 * makes of the page here. Whatever differs from `base` is in this device's drafts until it does not
 * (INV-1), and texts that went apart are brought together by element id, never by overwriting.
 *
 * Nothing here is waited for by the pen (INV-4): an act changes the model at once and is sent after.
 */
import type { ChangeSet } from "@codemirror/state";
import type { LiveFileState, RawLiveJoinAnswer } from "@/components/viewers/live/live-file";
import type { LiveFileSession } from "@/components/viewers/live/live-session";
import type { CoreClient } from "@/lib/core";
import { logFailure } from "@/lib/failure";
import {
  PAGE_ROOMY_BYTES,
  type PageModel,
  type PageNotice,
  type PagePeer,
  type PageSaveState,
  type PageSession,
  type PageSessionState,
  type TextSplice,
} from "../types";
import { draftKey, type PageBirth, type PageDraft, type PageDrafts, WINDOW_ID } from "./drafts";
import {
  type CacheReads,
  type DomainTarget,
  type FileEntry,
  type FileRefusal,
  PAGE_MAX_BYTES,
  type PageFiles,
  type PutResult,
  refusalOf,
} from "./page-files";
import {
  changeOf,
  elementAt,
  lineOfElement,
  mergePages,
  pageChangeSet,
  splicesOf,
} from "./page-lines";
import { type PagePictures, type PictureTools, pagePictures } from "./pictures";
import { NOTICE_SENTENCE } from "./sentences";
import { watchedModel } from "./watched-model";

/** When what was written is saved. */
export const TIMES = {
  /** A page alone is saved this long after the last change… */
  quiet: 1_500,
  /** …and at the latest this long after the first. */
  latest: 10_000,
  /** A draft is on this device this long after the last change, and at the latest after `draftLatest`. */
  draft: 250,
  draftLatest: 1_000,
  /** The live file is asked to let everything go this long after the last change. */
  settle: 600,
  /** A page that is not live asks this often what became of its file, and of the live service. */
  look: 15_000,
  /** "Saving…" is told only of what takes longer. */
  patience: 400,
} as const;

/** How often one save meets a version somebody else wrote meanwhile before it says so. */
const MERGES = 4;
/** How often a page its server closed is joined again at once. */
const REJOINS = 2;
/** How many looks bytes in the device's queue are waited for: five minutes of them. */
const MOST_LOOKS = 20;

export const logPage = logFailure("keeperbook.session");
/** A failure that only means "nothing there": in the log, and `null`. */
export const orNull =
  (log: (error: unknown) => void) =>
  (error: unknown): null => {
    log(error);
    return null;
  };
const bytesOf = (text: string): Uint8Array => new TextEncoder().encode(text);

export interface PageSessionOptions {
  readonly client: CoreClient;
  readonly target: DomainTarget;
  readonly entryId: string;
  /** What to call it until its text is read. */
  readonly title?: string;
  /** Makes the model of a text: `createPageModel`, unless a test has its own. */
  readonly createModel?: (text: string) => PageModel;
  readonly drafts?: PageDrafts;
  readonly reads?: CacheReads;
  readonly pictureTools?: PictureTools;
}

/** The page's own session, with what the shelf asks beside the contract. */
export interface OpenedPage extends PageSession {
  /** The page's entry; it changes once when the drive makes a page that began here. */
  readonly entryId: string;
  /** Settles once the drive has made a page that began here; at once for any other. */
  readonly made: Promise<string>;
  /** Where the page lies, `null` while nobody knows. */
  readonly place: PageBirth | null;
  /** Gives the page's file another name in its folder, and the page the title. */
  rename(fileName: string, title: string): Promise<void>;
  /** The file behind a picture of this page, for a copy in another one; `null` where this device has none. */
  picture(src: string): Promise<Blob | null>;
  /** Whether this device's queue still has bytes of it: nobody can call them back. */
  readonly isQueued: boolean;
  /** The page was deleted on purpose: nothing of it is kept here, and nothing sent any more. */
  discard(): Promise<void>;
}

interface Live {
  readonly session: LiveFileSession;
  /** The page's text as the live file has it here, with everything handed to it. */
  view: string;
  state: LiveFileState;
}

export type Trouble = "gone" | "lost" | "not_held" | "conflict" | "failed" | null;

export class Page {
  private readonly client: CoreClient;
  private readonly target: DomainTarget;
  private readonly drafts: PageDrafts;
  private readonly files: PageFiles;
  private readonly inner: PageModel;
  private readonly pictures: PagePictures;
  private readonly listeners = new Set<(state: PageSessionState) => void>();
  readonly model: PageModel;
  readonly made: Promise<string>;
  private settleMade: (entryId: string) => void = () => {};

  entryId: string;
  private readonly title: string;
  private birth: PageBirth | null;
  private base: string;
  private live: Live | null = null;
  private joining = false;
  private rejoins = 0;

  /** The versions of the file this page has taken in, by content; the revision once it is known. */
  private readonly taken = new Map<string, string | null>();
  /** Bytes this device still has to send for us: until the drive has them, no other put. */
  private queued: { contentId: string; looks: number } | null = null;
  /** Where the page was to be made, while that waits in the device's queue. */
  private birthplace: PageBirth | null = null;
  /** The live file ran ahead of the drive's: what is read there next may be from before. */
  private mayBeOlder = false;

  private role: "editor" | "reader" = "editor";
  private trouble: Trouble = null;
  private offline = false;
  private wasOffline = false;
  private overLive = false;
  private tooLarge = false;
  private busy = false;
  private draftFailed = false;
  private saving: Promise<void> | null = null;
  private closed = false;
  /** When this window last wrote on it or was sent somebody's writing; 0 for never. */
  editedMs = 0;
  private at: PageBirth | null;
  private picturesWait = false;

  private draftTimer: ReturnType<typeof setTimeout> | null = null;
  private saveTimer: ReturnType<typeof setTimeout> | null = null;
  private settleTimer: ReturnType<typeof setTimeout> | null = null;
  private lookTimer: ReturnType<typeof setTimeout> | null = null;
  private patienceTimer: ReturnType<typeof setTimeout> | null = null;
  private draftSince: number | null = null;
  private dirtySince: number | null = null;
  private waitedLong = false;
  /** Everything typed was handed to the live file and let go there. */
  private settled = true;
  private draftWrites: Promise<void> = Promise.resolve();
  private hasDraft: boolean;
  /** Whose drafts of this page this session has in hand: its own, and the one it was opened with. */
  private readonly writers = new Set([WINDOW_ID]);
  private bytes: number;
  private told: PageSessionState;

  constructor(
    options: PageSessionOptions & { drafts: PageDrafts; files: PageFiles },
    opened: {
      model: PageModel;
      base: string;
      birth: PageBirth | null;
      draft: PageDraft | null;
      trouble: Trouble;
      offline: boolean;
      stat: FileEntry | null;
      /** The content id of what the device's queue still has to send. */
      queued: string | null;
    },
    /** The page has another key: the drive made it. */
    private readonly onKey: (was: string, now: string) => void,
  ) {
    this.client = options.client;
    this.target = options.target;
    this.drafts = options.drafts;
    this.files = options.files;
    this.entryId = options.entryId;
    this.title = options.title ?? "";
    this.inner = opened.model;
    this.base = opened.base;
    this.birth = opened.queued === null ? opened.birth : null;
    this.birthplace = opened.birth;
    if (opened.queued !== null) this.queued = { contentId: opened.queued, looks: 0 };
    this.hasDraft = opened.draft !== null;
    if (opened.draft !== null) this.writers.add(opened.draft.writer);
    this.trouble = opened.trouble;
    this.offline = opened.offline;
    this.bytes = bytesOf(opened.model.text).length;
    if (opened.stat?.contentId != null) this.taken.set(opened.stat.contentId, opened.stat.revision);
    this.at = opened.birth ?? opened.stat;
    this.model = watchedModel(
      this.inner,
      (before, splices) => this.onLocal(before, splices),
      () => this.writable,
      (before, splices) => this.onKept(before, splices),
    );
    this.made =
      this.birth === null
        ? Promise.resolve(this.entryId)
        : new Promise((resolve) => {
            this.settleMade = resolve;
          });
    this.pictures = pagePictures({
      target: this.target,
      files: this.files,
      drafts: this.drafts,
      page: this.key,
      tools: options.pictureTools,
      folder: async () => {
        this.at ??= await this.files.stat(this.entryId);
        const { at } = this;
        const slash = at.path.lastIndexOf("/");
        return { drive: at.drive, path: slash === -1 ? "" : at.path.slice(0, slash) };
      },
    });
    this.told = this.compute();
    document.addEventListener("visibilitychange", this.onVisibility);
    window.addEventListener("pagehide", this.onHidden);
    window.addEventListener("online", this.onOnline);
    void this.start();
  }

  private get key(): string {
    return draftKey(this.target.server, this.target.domain, this.entryId);
  }

  private get dirty(): boolean {
    return this.inner.text !== this.base;
  }

  private get writable(): boolean {
    return (
      !this.closed && this.role === "editor" && this.trouble !== "lost" && this.trouble !== "gone"
    );
  }

  // ---- What is told ------------------------------------------------------

  get state(): PageSessionState {
    return this.told;
  }

  subscribe(listener: (state: PageSessionState) => void): () => void {
    this.listeners.add(listener);
    return () => this.listeners.delete(listener);
  }

  private notice(unsent: boolean): PageNotice | null {
    if (this.draftFailed && unsent) return "device_failed";
    if (unsent && (this.trouble === "lost" || this.role === "reader")) return "role_lost";
    if (this.trouble === "gone") return "deleted";
    if (this.tooLarge) return "too_large";
    if (this.trouble === "not_held") return unsent ? "not_held" : null;
    if (this.trouble === "conflict") return "conflict";
    if (this.trouble === "failed") return "failed";
    if (this.live?.state.noEligibleWriter === true) return "no_writer";
    if (this.overLive) return this.busy && unsent ? "busy" : "full";
    if (this.bytes >= PAGE_ROOMY_BYTES) return "nearly_full";
    if (this.wasOffline && unsent && !this.offline) return "syncing";
    return null;
  }

  private compute(): PageSessionState {
    const unsent = this.unsent;
    const notice = this.notice(unsent);
    const save = ((): PageSaveState => {
      if (this.trouble === "lost" || this.role === "reader") return "read_only";
      if (this.tooLarge) return "full";
      if (this.trouble !== null && unsent) return "failed";
      if (this.draftFailed && unsent) return "failed";
      if (this.offline) return "offline";
      if (this.live?.state.noEligibleWriter === true) return "unsaved";
      if (!unsent || !this.waitedLong) return "saved";
      return this.live !== null || this.saving !== null ? "saving" : "unsaved";
    })();
    return {
      save,
      live: this.live !== null,
      writable: this.writable,
      peers: this.offline ? [] : this.peers(),
      bytes: this.bytes,
      notice,
      message: notice === null ? null : NOTICE_SENTENCE[notice],
    };
  }

  private peers(): readonly PagePeer[] {
    const live = this.live;
    if (live === null) return [];
    return live.state.peers.map((peer) => ({
      actorId: peer.actorId,
      clientId: peer.clientId,
      name: peer.displayName,
      elementId:
        peer.head === null ? null : elementAt(live.view, peer.anchor ?? peer.head, peer.head),
    }));
  }

  /** Whether this device's queue still has bytes of it: nobody can call them back. */
  get isQueued(): boolean {
    return this.queued !== null;
  }

  /** Whether something written here is not with the others yet. */
  private get unsent(): boolean {
    return this.dirty || this.queued !== null || this.birth !== null || this.picturesWait;
  }

  private tell(): void {
    if (!this.unsent) {
      this.waitedLong = false;
      this.wasOffline = false;
      this.busy = false;
      if (this.patienceTimer !== null) clearTimeout(this.patienceTimer);
      this.patienceTimer = null;
    } else if (!this.waitedLong && this.patienceTimer === null && !this.closed) {
      this.patienceTimer = setTimeout(() => {
        this.patienceTimer = null;
        this.waitedLong = true;
        this.tell();
      }, TIMES.patience);
    }
    const next = this.compute();
    const was = this.told;
    const same =
      next.save === was.save &&
      next.live === was.live &&
      next.writable === was.writable &&
      next.bytes === was.bytes &&
      next.notice === was.notice &&
      JSON.stringify(next.peers) === JSON.stringify(was.peers);
    if (same) return;
    this.told = next;
    for (const listener of [...this.listeners]) listener(next);
  }

  // ---- What this person does ---------------------------------------------

  private count(before: string, splices: readonly TextSplice[]): void {
    for (const { from, to, insert } of splices) {
      this.bytes += bytesOf(insert).length - bytesOf(before.slice(from, to)).length;
    }
  }

  /**
   * A stroke that was under the pen when the right to write went: it is this device's alone. Nothing is sent, neither
   * now nor by a later save, which ask `writable` themselves.
   */
  private onKept(before: string, splices: readonly TextSplice[]): void {
    this.count(before, splices);
    this.draftSoon();
    this.tell();
  }

  private onLocal(before: string, splices: readonly TextSplice[]): void {
    this.editedMs = Date.now();
    const text = this.inner.text;
    this.count(before, splices);
    this.settled = false;
    const live = this.live;
    if (live !== null) {
      const exact = before === live.view;
      const change = exact ? changeOf(splices, before.length) : pageChangeSet(live.view, text);
      if (change.newLength === text.length) {
        live.session.bridge().onEditChange(change);
      } else {
        live.session.bridge().onEditChange(pageChangeSet(live.view, text));
      }
      live.view = text;
      this.settleSoon();
    } else {
      this.saveSoon();
    }
    this.draftSoon();
    this.tell();
  }

  /** Takes a text the others have a part in; the person's own acts stay theirs to undo. */
  private accept(next: string, splices?: readonly TextSplice[]): void {
    if (next === this.inner.text) return;
    this.editedMs = Date.now();
    this.inner.acceptRemote(next, splices ?? splicesOf(pageChangeSet(this.inner.text, next)));
    this.bytes = bytesOf(this.inner.text).length;
  }

  // ---- The draft on this device ------------------------------------------

  private draftSoon(): void {
    const now = Date.now();
    this.draftSince ??= now;
    if (this.draftTimer !== null) clearTimeout(this.draftTimer);
    const wait = Math.min(TIMES.draft, Math.max(0, this.draftSince + TIMES.draftLatest - now));
    this.draftTimer = setTimeout(() => void this.draftNow(), wait);
  }

  /** The draft as it must be now: written while something is unsent, else taken away. */
  private draftNow(): Promise<void> {
    if (this.draftTimer !== null) clearTimeout(this.draftTimer);
    this.draftTimer = null;
    this.draftSince = null;
    // One after another: what is written last is the last.
    this.draftWrites = this.draftWrites.then(async () => {
      try {
        if (this.dirty || this.birth !== null || this.queued !== null) {
          const draft: PageDraft = {
            key: this.key,
            server: this.target.server,
            domain: this.target.domain,
            entryId: this.entryId,
            title: this.inner.doc.meta.title || this.title,
            base: this.base,
            text: this.inner.text,
            changedMs: Date.now(),
            writer: WINDOW_ID,
            birth: this.birth ?? (this.queued === null ? null : this.birthplace),
            queued: this.queued?.contentId ?? null,
          };
          this.hasDraft = true;
          await this.drafts.put(draft);
        } else if (this.hasDraft) {
          await this.drafts.remove(this.key, this.writers);
          this.hasDraft = false;
        }
        this.draftFailed = false;
      } catch (error: unknown) {
        logPage(error);
        this.draftFailed = true;
      }
      this.tell();
    });
    return this.draftWrites;
  }

  /** `text` is with the others now. */
  private agree(text: string): void {
    this.base = text;
    if (!this.dirty) {
      this.dirtySince = null;
      this.settled = true;
    }
    if (this.hasDraft || this.draftFailed) void this.draftNow();
  }

  // ---- Live --------------------------------------------------------------

  private async start(): Promise<void> {
    this.picturesWait = !(await this.pictures.send());
    if (this.birth === null) await this.join();
    else await this.save();
    if (this.live === null && this.dirty) this.saveSoon();
    this.lookLater();
    this.tell();
  }

  private async join(): Promise<void> {
    // Any other trouble may be over by now: a device binds its domains a while after it starts.
    const over = this.trouble === "gone" || this.trouble === "lost";
    const possible = this.birth === null && this.queued === null && !over;
    if (!possible || this.live !== null || this.joining || this.closed) return;
    this.joining = true;
    try {
      const answer = await this.askToJoin();
      if (answer === null || this.closed) return;
      const { LiveFileSession } = await import("@/components/viewers/live/live-file");
      // A save under way ends first: the live file would get it as somebody else's change.
      if (this.saving !== null) await this.saving;
      if (this.closed || this.queued !== null) {
        void this.leaveUnused();
        return;
      }
      this.enter(answer, LiveFileSession);
    } finally {
      this.joining = false;
      this.tell();
    }
  }

  private async askToJoin(): Promise<RawLiveJoinAnswer | null> {
    let answer: RawLiveJoinAnswer;
    try {
      answer = (await this.client.call("files.live_join", {
        target: this.target,
        entry_id: this.entryId,
        // This page brings its own unsent changes, by element id: the core would by letters.
        unsaved: null,
      })) as RawLiveJoinAnswer;
    } catch (error: unknown) {
      const refusal = refusalOf(error);
      if (refusal.kind === "offline") this.offline = true;
      if (refusal.kind === "forbidden") this.role = "reader";
      logPage(error);
      return null;
    }
    this.overLive = answer.status === "too_large";
    this.offline = answer.status === "offline";
    const joined = answer.status === "live" || answer.status === "read_only";
    return joined && answer.live_key != null ? answer : null;
  }

  private leaveUnused(): Promise<unknown> {
    return this.client
      .call("files.live_leave", {
        target: this.target,
        entry_id: this.entryId,
        close_if_alone: true,
      })
      .catch(logPage);
  }

  private enter(answer: RawLiveJoinAnswer, Session: typeof LiveFileSession): void {
    const theirs = answer.text ?? "";
    this.role = answer.role === "editor" ? "editor" : "reader";
    const merged = mergePages(this.base, this.inner.text, theirs);
    let live: Live | null = null;
    const attached = Session.attach(
      this.client,
      this.target,
      this.entryId,
      answer,
      {
        onState: (state) => {
          if (live !== null && this.live === live) this.onLiveState(live, state);
        },
        onRemoteChange: (change, next) => {
          if (live !== null && this.live === live) this.onRemote(live, change, next);
        },
      },
      {
        typedBaseText: theirs,
        currentViewText: merged,
        diff: pageChangeSet,
        // The page may be open in a window of its own too: by the clock, later is higher in both.
        nextEditId: (last) => Math.max(last + 1, Date.now() * 1_000),
      },
    );
    if (attached.session === null) return;
    live = { session: attached.session, view: attached.session.viewText(), state: attached.state };
    this.live = live;
    this.trouble = null;
    if (this.saveTimer !== null) clearTimeout(this.saveTimer);
    this.saveTimer = null;
    this.offline = attached.state.linkState === "offline";
    this.accept(merged);
    // What the live file holds is with the others; a text this device could not send yet is not told
    // apart from it while it is offline, so the older base stays then.
    if (!this.offline) this.agree(theirs);
    this.settled = !this.dirty;
    if (!this.settled) this.settleSoon();
    this.onLiveState(live, live.session.currentState);
  }

  private onRemote(live: Live, change: ChangeSet, next: string): void {
    if (this.inner.text === live.view) this.accept(next, splicesOf(change));
    else this.accept(mergePages(live.view, this.inner.text, next));
    live.view = next;
    if (this.settled) this.agree(next);
    this.tell();
  }

  private onLiveState(live: Live, state: LiveFileState): void {
    live.state = state;
    if (state.linkState === "offline") {
      this.offline = true;
      this.wasOffline = true;
    } else if (this.offline) {
      this.offline = false;
      this.settleSoon();
    }
    if (state.roleLost) {
      this.trouble = "lost";
      void this.dropLive(live);
    } else if (state.refusedCode === "files_live.entry_deleted") {
      this.trouble = "gone";
      void this.dropLive(live).then(() => this.keepAll());
    } else if (state.refusedPending && state.refusedCode === "files_live.too_large") {
      // The stroke that crossed the limit stays, and is saved as an ordinary file.
      this.overLive = true;
      void this.dropLive(live).then(() => this.save());
    } else if (state.closed) {
      void this.dropLive(live).then(() => this.afterClosing());
    } else {
      this.confirm(live);
    }
    this.tell();
  }

  /** Whether the live file has let everything go, and with it the draft. */
  private confirm(live: Live): void {
    const { state, session } = live;
    if (!this.settled || this.offline || state.outboxPending > 0 || session.hasLocalPending()) {
      return;
    }
    if (this.inner.text === live.view && this.dirty) this.agree(live.view);
  }

  private settleSoon(): void {
    if (this.settleTimer !== null) clearTimeout(this.settleTimer);
    this.settleTimer = setTimeout(() => void this.settle(), TIMES.settle);
  }

  private async settle(): Promise<void> {
    if (this.settleTimer !== null) clearTimeout(this.settleTimer);
    this.settleTimer = null;
    const live = this.live;
    if (live === null || this.settled) return;
    const text = this.inner.text;
    if (text !== live.view && this.writable) {
      // The model wrote a merged line anew: the others get it as this page has it.
      live.session.bridge().onEditChange(pageChangeSet(live.view, text));
      live.view = text;
    }
    await live.session.flushNow();
    if (this.live !== live) return;
    if (live.session.hasLocalPending()) {
      // Not taken: no connection to the core, or a newer change. Asked again by the next look.
      return;
    }
    if (this.inner.text === text) this.settled = true;
    this.confirm(live);
    this.tell();
  }

  /** Ends the live part; what it did not take stays in the page, and in its draft. */
  private async dropLive(live: Live): Promise<void> {
    if (this.live !== live) return;
    this.live = null;
    if (this.settleTimer !== null) clearTimeout(this.settleTimer);
    this.settleTimer = null;
    if (!live.session.hasLocalPending() && live.state.outboxPending === 0 && !this.offline) {
      this.base = live.session.shadowText();
    }
    this.mayBeOlder = true;
    await this.draftNow();
    await live.session.leave(true, this.base);
  }

  /** The file is gone: all of the page is what only this device has. */
  private keepAll(): void {
    this.base = "";
    void this.draftNow();
    this.tell();
  }

  private async afterClosing(): Promise<void> {
    if (this.closed) return;
    if (this.rejoins < REJOINS) {
      this.rejoins += 1;
      await this.join();
    }
    if (this.live === null && this.dirty) await this.save();
  }

  // ---- Alone -------------------------------------------------------------

  private saveSoon(): void {
    if (this.live !== null || this.closed) return;
    const now = Date.now();
    this.dirtySince ??= now;
    if (this.saveTimer !== null) clearTimeout(this.saveTimer);
    const wait = Math.min(TIMES.quiet, Math.max(0, this.dirtySince + TIMES.latest - now));
    this.saveTimer = setTimeout(() => void this.save(), wait);
  }

  private save(): Promise<void> {
    if (this.saveTimer !== null) clearTimeout(this.saveTimer);
    this.saveTimer = null;
    if (this.saving !== null)
      return this.saving.then(() => (this.dirty ? this.saveSoon() : undefined));
    if (this.live !== null || !this.writable || (!this.dirty && this.birth === null)) {
      return Promise.resolve();
    }
    const unborn = this.birth !== null;
    this.saving = this.saveNow()
      .catch((error: unknown) => this.refused(refusalOf(error)))
      .finally(() => {
        this.saving = null;
        this.dirtySince = null;
        void this.draftNow();
        this.tell();
        const blocked = this.trouble !== null || this.offline || this.tooLarge;
        if (this.dirty && !blocked && this.queued === null) this.saveSoon();
        // Its file is there now: others can be on it from here on.
        if (unborn && this.birth === null) void this.join();
      });
    this.tell();
    return this.saving;
  }

  private refused(refusal: FileRefusal): void {
    logPage(refusal);
    if (refusal.kind === "offline") {
      this.offline = true;
      this.wasOffline = true;
    } else if (refusal.kind === "forbidden") {
      this.trouble = "lost";
    } else if (refusal.kind === "gone") {
      this.trouble = this.birth === null ? "gone" : "failed";
      if (this.trouble === "gone") this.keepAll();
    } else if (refusal.kind === "not_held") this.trouble = "not_held";
    else this.trouble = "failed";
  }

  private async saveNow(): Promise<void> {
    if (this.queued !== null) await this.takeOthers();
    if (this.queued !== null) return;
    /** Copies the drive kept of our own text beside the other's: taken away once all is one page. */
    const copies: string[] = [];
    for (let round = 0; round < MERGES; round += 1) {
      if (this.birth === null) await this.takeOthers();
      if (!this.dirty && this.birth === null) return this.dropCopies(copies);
      const text = this.inner.text;
      const bytes = bytesOf(text);
      this.tooLarge = bytes.length > PAGE_MAX_BYTES;
      if (this.tooLarge) return;
      const put =
        this.birth === null
          ? await this.files.put({ entry: this.entryId }, bytes)
          : await this.bear(this.birth, bytes);
      if (put === null) continue;
      if (put.kind === "copy") {
        if (put.copyId !== null) copies.push(put.copyId);
        continue;
      }
      this.trouble = null;
      if (put.contentId !== null && !this.taken.has(put.contentId)) {
        this.taken.set(put.contentId, null);
      }
      if (put.kind === "queued") {
        this.queued = { contentId: put.contentId ?? "", looks: 0 };
        this.birthplace = this.birth;
        this.offline = true;
        this.wasOffline = true;
        if (this.birth !== null) await this.born(put.entryId);
        return;
      }
      this.offline = false;
      this.mayBeOlder = false;
      if (put.entryId !== "" && put.entryId !== this.entryId) await this.born(put.entryId);
      this.birth = null;
      this.agree(text);
      return this.dropCopies(copies);
    }
    this.trouble = "conflict";
  }

  private async dropCopies(copies: readonly string[]): Promise<void> {
    // Every stroke of them is in the page the drive just took.
    for (const copy of copies) await this.files.remove(copy).catch(logPage);
  }

  /**
   * Makes the file of a page that began here, never over one that has its name: `null` when another
   * took the name, and this page has the next one. An earlier try may have landed though its answer
   * was lost; that file is ours.
   */
  private async bear(birth: PageBirth, bytes: Uint8Array): Promise<PutResult | null> {
    const slash = birth.path.lastIndexOf("/");
    const [folder, name] = [birth.path.slice(0, slash), birth.path.slice(slash + 1)];
    const listed = await this.files.list({ drive: birth.drive, path: folder });
    // The first page of a notebook brings its folder with it.
    if (listed === null) await this.files.folder(birth.drive, folder);
    const beside = listed ?? [];
    const fold = (one: string) => one.normalize("NFC").toLowerCase();
    const there = beside.find((one) => fold(one.name) === fold(name));
    if (there === undefined) return this.files.put(birth, bytes);
    await this.files.bring(there.id);
    const text = await this.files.text(there.id).catch(orNull(logPage));
    if (
      text !== null &&
      firstBand(text) !== null &&
      firstBand(text) === firstBand(this.inner.text)
    ) {
      this.accept(mergePages(this.base, this.inner.text, text));
      await this.born(there.id);
      this.agree(text);
      return null;
    }
    const names = new Set(beside.map((one) => fold(one.name)));
    let next = 2;
    const numbered = () => name.replace(/( \d+)?(\.page\.html)$/i, ` ${next}$2`);
    while (names.has(fold(numbered()))) next += 1;
    this.birth = { drive: birth.drive, path: `${folder}/${numbered()}` };
    this.at = this.birth;
    return null;
  }

  /** The drive gave the page its entry. */
  private async born(entryId: string): Promise<void> {
    const was = this.key;
    this.entryId = entryId;
    this.birth = null;
    if (this.key !== was) {
      this.onKey(was, this.key);
      await this.pictures.rekey(this.key).catch(logPage);
      this.draftWrites = this.draftWrites.then(() => this.drafts.remove(was)).catch(logPage);
      await this.draftNow();
    }
    this.settleMade(entryId);
  }

  /** What others made of the file since: taken in by element id (K1-REQ-05). */
  private async takeOthers(): Promise<void> {
    let now: FileEntry;
    try {
      now = await this.files.stat(this.entryId);
    } catch (error: unknown) {
      // The page this device is still to make is on no drive yet.
      if (this.queued === null || refusalOf(error).kind !== "gone") throw error;
      this.waited();
      return;
    }
    if (this.trouble === "not_held") this.trouble = null;
    const version = now.contentId ?? `revision:${now.revision}`;
    if (this.queued !== null && this.queued.contentId === version) {
      const text = await this.files.text(this.entryId);
      this.queued = null;
      this.birthplace = null;
      this.taken.set(version, now.revision);
      this.agree(text);
      return;
    }
    if (this.taken.has(version)) {
      const revision = this.taken.get(version);
      if (revision === null) this.taken.set(version, now.revision);
      // Known, or the row of a put of ours that did not come back yet.
      if (revision === null || revision === now.revision) {
        if (this.queued !== null) this.waited();
        return;
      }
    }
    const text = await this.files.text(this.entryId);
    this.taken.set(version, now.revision);
    this.queued = null;
    if (text === this.base) return;
    this.busy = this.dirty;
    this.accept(mergePages(this.base, this.inner.text, text, { mayBeOlder: this.mayBeOlder }));
    this.agree(text);
  }

  /** The device's queue still has our bytes. One that never lets them go is not waited for forever. */
  private waited(): void {
    const { queued } = this;
    if (queued === null) return;
    queued.looks += 1;
    if (queued.looks < MOST_LOOKS) return;
    this.queued = null;
    this.birth = this.birthplace;
  }

  // ---- Looking after it --------------------------------------------------

  private lookLater(): void {
    if (this.closed) return;
    if (this.lookTimer !== null) clearTimeout(this.lookTimer);
    this.lookTimer = setTimeout(() => {
      void this.look().finally(() => this.lookLater());
    }, TIMES.look);
  }

  /** A page that is not live, or has something waiting, asks again. */
  private async look(): Promise<void> {
    if (this.closed || this.trouble === "lost" || this.trouble === "gone") return;
    if (this.picturesWait) this.picturesWait = !(await this.pictures.send());
    if (this.live !== null) {
      await this.settle();
      this.tell();
      return;
    }
    if (this.birth === null && this.saving === null) {
      try {
        await this.takeOthers();
      } catch (error: unknown) {
        this.refused(refusalOf(error));
      }
    }
    if (!this.overLive) await this.join();
    if (this.live === null) await this.save();
    this.tell();
  }

  private readonly onOnline = (): void => {
    void this.look();
  };

  private readonly onVisibility = (): void => {
    if (document.visibilityState === "hidden") this.onHidden();
  };

  private readonly onHidden = (): void => {
    void this.draftNow();
    if (this.live !== null) void this.settle();
    else void this.save();
  };

  // ---- The contract ------------------------------------------------------

  touch(elementId: string | null): void {
    const live = this.live;
    if (live === null) return;
    // The whole line: whoever has other lines before it still knows it by its length.
    const at = elementId === null ? null : lineOfElement(live.view, elementId);
    live.session.bridge().onCursor(at?.from ?? null, at?.to ?? null);
  }

  imageUrl(src: string): Promise<string | null> {
    return this.pictures.url(src);
  }

  picture(src: string): Promise<Blob | null> {
    return this.pictures.blob(src);
  }

  async addImage(file: Blob): Promise<string> {
    const src = await this.pictures.add(file);
    void this.pictures.send().then((sent) => {
      this.picturesWait = !sent;
      this.tell();
    });
    return src;
  }

  /** Cheap: the draft and the live file at once, a page alone in its own time. */
  async flush(): Promise<void> {
    const draft = this.draftTimer === null ? this.draftWrites : this.draftNow();
    await Promise.all([draft, this.settle()]);
  }

  get place(): PageBirth | null {
    return this.at === null ? null : { drive: this.at.drive, path: this.at.path };
  }

  async rename(fileName: string, title: string): Promise<void> {
    if (this.saving !== null) await this.saving;
    this.at ??= await this.files.stat(this.entryId);
    const { drive, path } = this.at;
    const next = { drive, path: path.slice(0, path.lastIndexOf("/") + 1) + fileName };
    if (this.birth === null) await this.files.move(this.entryId, drive, next.path);
    else this.birth = next;
    this.at = next;
    if (this.model.doc.meta.title !== title) this.model.apply({ kind: "meta", meta: { title } });
    await this.draftNow();
  }

  async discard(): Promise<void> {
    if (this.saving !== null) await this.saving;
    this.birth = null;
    this.queued = null;
    this.base = this.inner.text;
    this.hasDraft = true;
    this.trouble = "gone";
    if (this.live !== null) await this.dropLive(this.live);
    await this.draftNow();
    this.settleMade(this.entryId);
    this.tell();
  }

  async retry(): Promise<void> {
    if (this.trouble === "failed" || this.trouble === "conflict" || this.trouble === "not_held") {
      this.trouble = null;
    }
    await this.draftNow();
    await this.look();
  }

  async close(): Promise<void> {
    if (this.closed) return;
    await this.flush();
    const live = this.live;
    if (live !== null) {
      const alone = live.state.peers.length === 0;
      if (alone && live.state.dirty && !this.offline && this.writable) {
        // The last one out has it saved on the drive, not at the server's next round.
        await live.session.checkpoint().catch(logPage);
        this.confirm(live);
      }
      await this.dropLive(live);
    } else {
      await this.save();
    }
    this.closed = true;
    await this.draftNow();
    for (const timer of [
      this.draftTimer,
      this.saveTimer,
      this.settleTimer,
      this.lookTimer,
      this.patienceTimer,
    ]) {
      if (timer !== null) clearTimeout(timer);
    }
    document.removeEventListener("visibilitychange", this.onVisibility);
    window.removeEventListener("pagehide", this.onHidden);
    window.removeEventListener("online", this.onOnline);
    this.pictures.close();
    this.listeners.clear();
  }
}

const firstBand = (text: string): string | null =>
  /<section\b[^>]*?\bid="([^"]+)"/.exec(text)?.[1] ?? null;
