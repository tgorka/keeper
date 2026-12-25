/**
 * A page that is open in this window (KB/AD-1, KB/AD-9, KB/AD-14; K1-REQ-04, K1-REQ-05): its model,
 * and where its text goes. Live while the server knows live files and the page is small enough;
 * alone otherwise, saved by itself.
 *
 * What a person does is written down in the page's {@link Journal} the moment it is done, and the journal alone says
 * what is safe (INV-1): `journal.confirmed` is called where the drive's file was seen to hold the work, or where the live file
 * let it go to the server, and nowhere else. Whatever text the others bring, the unsent acts are done again on it by
 * element id; no text is ever written over another.
 *
 * Nothing here is waited for by the pen (INV-4): an act changes the model at once and is sent after.
 */
import type { ChangeSet } from "@codemirror/state";
import type { LiveFileState, RawLiveJoinAnswer } from "@/components/viewers/live/live-file";
import type { LiveFileSession } from "@/components/viewers/live/live-session";
import type { CoreClient } from "@/lib/core";
import { logFailure } from "@/lib/failure";
import { type Erased, type PageAct, replay, together } from "../acts";
import { parsePage } from "../format";
import { foldName, isConflictCopy } from "../page-name";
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
import { Journal, type Orphan, orphansOf } from "./journal";
import type { JournalLocks, JournalStore, PageLies, Stand } from "./journal-store";
import {
  type CacheReads,
  type DomainTarget,
  FileRefusal,
  isLater,
  PAGE_MAX_BYTES,
  type PageFiles,
  refusalOf,
} from "./page-files";
import { changeOf, elementAt, lineOfElement, pageChangeSet, splicesOf } from "./page-lines";
import { type PagePictures, type PictureTools, pagePictures } from "./pictures";
import type { FileText } from "./recover";
import { NOTICE_SENTENCE } from "./sentences";
import { watchedModel } from "./watched-model";

/** When what was written is sent. It is on this device at once. */
export const TIMES = {
  /** A page alone is saved this long after the last change… */
  quiet: 1_500,
  /** …and at the latest this long after the first. */
  latest: 10_000,
  /** The live file is asked to let everything go this long after the last change. */
  settle: 600,
  /** A page that is not live asks this often what became of its file, and of the live service. */
  look: 15_000,
} as const;

/** The most bytes a page may have to be written in by several people at once. */
export const LIVE_MAX_BYTES = 512 * 1024;
/** How often one save meets a version somebody else wrote meanwhile before it says so. */
const MERGES = 4;
/** How often a page its server closed is joined again at once. */
const REJOINS = 2;
/** What a page is called by that no drive has made yet. */
const LOCAL = "new-";

export const newLocalId = (): string => `${LOCAL}${crypto.randomUUID()}`;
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
  /** Said by the place that opened it: this person may not write there. */
  readonly readOnly?: boolean;
  /** Makes the model of a text: `createPageModel`, unless a test has its own. */
  readonly createModel?: (text: string) => PageModel;
  readonly store?: JournalStore;
  readonly locks?: JournalLocks;
  /** Whose the page's journals are; the account at work, unless a test has its own. `null`: nobody is. */
  readonly principal?: string | null;
  readonly reads?: CacheReads;
  readonly pictureTools?: PictureTools;
}

/** The page's own session, with what the shelf asks beside the contract. */
export interface OpenedPage extends PageSession {
  /** The page's entry; it changes once when the drive makes a page that began here. */
  readonly entryId: string;
  /** Settles once a page that began here has its entry; at once for any other. */
  readonly made: Promise<string>;
  /** Where the page lies, `null` while nobody knows. */
  readonly place: PageLies | null;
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

/** What a page begins with. */
export interface Opening {
  readonly model: PageModel;
  /** The file as it was read, `null` where it was not. */
  readonly file: FileText | null;
  /** The version of the file that is in the model's text. */
  readonly revision: string | null;
  readonly ahead: boolean;
  readonly erased: Erased;
  readonly unborn: boolean;
  readonly mark: string | null;
  readonly place: PageLies | null;
  readonly trouble: Trouble;
  readonly offline: boolean;
  readonly orphans: readonly Orphan[];
}

export interface PageParts {
  readonly principal: string;
  readonly store: JournalStore;
  readonly locks: JournalLocks;
  readonly files: PageFiles;
  /** This session's own name among the writers, and the lock that says it lives. */
  readonly writer: string;
  readonly release: () => void;
}

export class Page {
  private readonly client: CoreClient;
  private readonly target: DomainTarget;
  private readonly files: PageFiles;
  private readonly inner: PageModel;
  private readonly pictures: PagePictures;
  private readonly listeners = new Set<(state: PageSessionState) => void>();
  readonly journal: Journal;
  readonly model: PageModel;
  readonly made: Promise<string>;
  private settleMade: (entryId: string) => void = () => {};

  entryId: string;
  private at: PageLies | null;
  private live: Live | null = null;
  private joining = false;
  private rejoins = 0;
  private readonly readOnly: boolean;

  /** The version of the file that is in the page. */
  private revision: string | null;
  /** The page holds what that version lacks though nobody wrote it here: its live text ran ahead of it. */
  private ahead: boolean;
  /** What went from the page, whoever took it: it does not come back out of a text that is older. */
  private readonly erased: Record<string, number>;
  /** What was begun while this person could still write: it stands on the page and goes to nobody. */
  private aside: PageAct[] = [];
  /** A person decides about the bytes of this generation: they are not asked twice. */
  private proposed = -1;

  private role: "editor" | "reader" = "editor";
  private trouble: Trouble = null;
  private offline = false;
  private wasOffline = false;
  private overLive = false;
  /** Whether the server has live files for this page, as far as it was asked. */
  private liveHere = true;
  private tooLarge = false;
  private busy = false;
  private saving: Promise<void> | null = null;
  private settling: Promise<void> | null = null;
  private closed = false;
  /** When this window last wrote on it or was sent somebody's writing; 0 for never. */
  editedMs = 0;
  private picturesWait = false;

  private saveTimer: ReturnType<typeof setTimeout> | null = null;
  private settleTimer: ReturnType<typeof setTimeout> | null = null;
  private lookTimer: ReturnType<typeof setTimeout> | null = null;
  private dirtySince: number | null = null;
  /** How often in a row the drive, or the live file, did not say that the work arrived. */
  private unheard = 0;
  private bytes: number;
  private told: PageSessionState;

  constructor(
    options: PageSessionOptions,
    private readonly parts: PageParts,
    opening: Opening,
    /** The page has another entry: the drive made it. */
    private readonly onEntry: (entryId: string) => void,
  ) {
    const { target } = options;
    this.client = options.client;
    this.target = target;
    this.files = parts.files;
    this.entryId = options.entryId;
    this.readOnly = options.readOnly ?? false;
    this.inner = opening.model;
    this.revision = opening.revision;
    this.ahead = opening.ahead;
    this.erased = { ...opening.erased };
    let { doc } = this.inner;
    this.inner.subscribe((change) => {
      for (const id of change.touched ?? doc.elements.keys()) {
        const was = doc.elements.get(id);
        if (change.doc.elements.has(id)) delete this.erased[id];
        else if (was !== undefined) this.erased[id] = was.rev;
      }
      doc = change.doc;
    });
    this.at = opening.place;
    this.trouble = opening.trouble;
    this.offline = opening.offline;
    this.bytes = bytesOf(opening.model.text).length;
    this.journal = new Journal(
      parts.store,
      {
        principal: parts.principal,
        server: target.server,
        domain: target.domain,
        entryId: this.entryId,
        writer: parts.writer,
        title: opening.model.doc.meta.title || (options.title ?? ""),
        place: opening.place,
        unborn: opening.unborn,
        gone: opening.trouble === "gone",
        mark: opening.mark,
      },
      () => this.tell(),
    );
    this.model = watchedModel(
      this.inner,
      (before, splices, act, kept) => this.onLocal(before, splices, act, kept),
      () => this.writable,
      true,
    );
    this.made = opening.unborn
      ? new Promise((resolve) => {
          this.settleMade = resolve;
        })
      : Promise.resolve(this.entryId);
    this.pictures = pagePictures({
      target,
      files: this.files,
      store: parts.store,
      owners: () => this.journal.owners,
      tools: options.pictureTools,
      folder: async () => {
        const { drive, path } = await this.whereItLies();
        return { drive, path: folderOf(path) };
      },
    });
    this.told = this.compute();
    // Theirs are this window's from here on, before anything is written on the page.
    if (opening.orphans.length > 0) {
      void this.journal.adopt(opening.orphans, this.stand(this.inner.text));
      const { file } = opening;
      if (file !== null) this.confirmFrom(file.text, file.contentId, this.ahead);
    }
    document.addEventListener("visibilitychange", this.onVisibility);
    window.addEventListener("pagehide", this.onHidden);
    window.addEventListener("online", this.onOnline);
    void this.start();
  }

  private get writable(): boolean {
    return !this.closed && !this.reads && this.trouble !== "lost" && this.trouble !== "gone";
  }

  /** Whether this person only reads here. */
  private get reads(): boolean {
    return this.readOnly || this.role === "reader";
  }

  /** Whether there is work the drive may lack that may be sent. */
  private get toSend(): boolean {
    return this.writable && (this.journal.unsent.length > 0 || this.journal.head.unborn);
  }

  /** What stands under the acts to come: the page as it is before them, and what it goes back to. */
  private stand(text: string): Stand {
    const base = this.live?.state.baseRevision ?? null;
    const revision = base !== null && this.isNews(base) ? base : this.revision;
    const ahead = this.ahead || this.live !== null;
    return { text, revision, ahead, erased: this.erased };
  }

  private isNews(revision: string): boolean {
    return this.revision === null || isLater(revision, this.revision);
  }

  /** The unsent acts, done again on `text`. */
  private again(text: string): string {
    const { unsent } = this.journal;
    return replay(
      text,
      unsent.map(({ act }) => act),
      {
        rows: this.inner.doc.bands.map(({ id }) => id),
        mayBeThere: (index) => this.journal.mayBeThere(unsent[index].g),
      },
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
    if (this.journal.failed && unsent) return "device_failed";
    if (unsent && (this.trouble === "lost" || this.reads)) return "role_lost";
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
    const { unsent } = this;
    const notice = this.notice(unsent);
    const save = ((): PageSaveState => {
      if (this.trouble === "lost" || this.reads) return "read_only";
      if (this.tooLarge) return "full";
      if (unsent && (this.trouble !== null || this.journal.failed)) return "failed";
      // Every other word says that at least this device has it.
      if (!this.journal.kept) return "saving";
      if (this.offline) return "offline";
      if (this.live?.state.noEligibleWriter === true) return "unsaved";
      if (!unsent) return "saved";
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

  get isQueued(): boolean {
    return this.journal.head.handed.some(({ how }) => how === "waiting");
  }

  /** Whether something written here is not known to be with the others. */
  private get unsent(): boolean {
    return this.journal.holdsWork || this.picturesWait;
  }

  private tell(): void {
    // The journal speaks while the page is still being put together.
    if (this.told === undefined) return;
    if (!this.unsent) {
      this.wasOffline = false;
      this.busy = false;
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

  private onLocal(
    before: string,
    splices: readonly TextSplice[],
    act: PageAct,
    kept: boolean,
  ): void {
    this.editedMs = Date.now();
    for (const { from, to, insert } of splices) {
      this.bytes += bytesOf(insert).length - bytesOf(before.slice(from, to)).length;
    }
    // Before anything is sent: what is sent and not written down would be lost with its answer.
    this.journal.act(act, this.stand(before));
    if (act.meta !== undefined) this.journal.update({ title: act.meta.after.title });
    if (kept) this.aside.push(act);
    else if (this.live !== null) this.handOver(this.live, before, splices);
    else this.saveSoon();
    this.tell();
  }

  /** Gives the live file what the page has and it does not. */
  private handOver(live: Live, before?: string, splices?: readonly TextSplice[]): void {
    const { text } = this.inner;
    if (text === live.view) return;
    const exact =
      splices !== undefined && before === live.view ? changeOf(splices, before.length) : null;
    const change = exact?.newLength === text.length ? exact : pageChangeSet(live.view, text);
    live.session.bridge().onEditChange(change);
    live.view = text;
    // Whatever was held back because this person could not write stands in it now.
    this.aside = [];
    this.settleSoon();
  }

  /** Takes a text the others have a part in; the person's own acts stay theirs to undo. */
  private accept(next: string, splices?: readonly TextSplice[]): void {
    if (next === this.inner.text) return;
    this.editedMs = Date.now();
    this.inner.acceptRemote(next, splices ?? splicesOf(pageChangeSet(this.inner.text, next)));
    this.bytes = bytesOf(this.inner.text).length;
  }

  // ---- What arrived ------------------------------------------------------

  /**
   * What the drive's file says of the unsent work: it is the very bytes given to the drive, or every act is
   * in it, whoever brought it there. The other way out of the journal is {@link settle}'s.
   *
   * `mayBeOlder`: the text is perhaps from before what the acts were done on, as a file is that its live text ran ahead
   * of. What was added and is there has arrived; that something is not there proves nothing of who took it away.
   */
  private confirmFrom(text: string, contentId: string | null, mayBeOlder: boolean): void {
    const { journal } = this;
    const landed = journal.head.handed.filter(
      (one) => one.contentId !== null && one.contentId === contentId,
    );
    for (const { g, since } of landed) journal.confirmed(g, since);
    const { unsent } = journal;
    if (unsent.length === 0 || (mayBeOlder && !unsent.every(({ act }) => onlyAdds(act)))) return;
    if (this.again(text) === text) journal.confirmed(journal.latest);
  }

  // ---- Live --------------------------------------------------------------

  private async start(): Promise<void> {
    void this.sendPictures();
    if (!this.journal.head.unborn) await this.join();
    if (this.live === null && this.toSend) await this.save();
    this.lookLater();
    this.tell();
  }

  private async join(): Promise<void> {
    // Any other trouble may be over by now: a device binds its domains a while after it starts.
    const over = this.trouble === "gone" || this.trouble === "lost";
    // Bytes that wait, or may have arrived, would come to the live file a second time as somebody else's.
    const waits = this.journal.head.unborn || this.isOut;
    this.joinLater = waits;
    if (over || waits || this.live !== null || this.joining || this.closed) return;
    this.joining = true;
    try {
      for (let round = 0; round < REJOINS; round += 1) {
        const { revision } = this;
        const answer = await this.askToJoin();
        if (answer === null || this.closed) return;
        const { LiveFileSession } = await import("@/components/viewers/live/live-file");
        // A save under way ends first: the live file would get it as somebody else's change.
        if (this.saving !== null) await this.saving;
        if (this.closed) return void (await this.leaveUnused());
        if (this.journal.unsent.length > 0) await this.journal.goLive();
        if (this.closed) return void (await this.leaveUnused());
        // The answer is from before the file changed: what was erased since would come back with it.
        if (this.revision === revision && !this.isOut) {
          return this.enter(answer, LiveFileSession);
        }
        await this.leaveUnused();
        if (this.isOut) return;
      }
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
      if (refusal.kind === "not_held") this.liveHere = false;
      if (refusal.kind === "forbidden") this.role = "reader";
      logPage(error);
      return null;
    }
    this.overLive = answer.status === "too_large";
    // Neither has this device's core reached its server yet nor, for the last, held the drive.
    this.liveHere = ["live", "read_only", "offline", "unavailable"].includes(answer.status);
    this.offline = answer.status === "offline" || answer.status === "unavailable";
    // Said with or without a live file to read along in.
    if (answer.status === "read_only" || answer.role === "reader") this.role = "reader";
    else if (answer.role === "editor") this.role = "editor";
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
    const base = answer.base_revision ?? null;
    // It has not taken in yet what the file has, or nobody says: what it lacks is not erased.
    const behind = this.revision !== null && (base === null || isLater(this.revision, base));
    const { unsent } = this.journal;
    const acts = unsent.length > 0;
    const known = this.again(theirs);
    const next = behind ? together(known, this.inner.text, this.erased) : known;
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
        onRemoteChange: (change, text) => {
          if (live !== null && this.live === live) this.onRemote(live, change, text);
        },
      },
      {
        typedBaseText: theirs,
        currentViewText: next,
        diff: pageChangeSet,
        // The page may be open in another window too: the core tells what arrived by this name.
        writer: `${this.parts.writer.slice(0, 40)}:${newLocalId().slice(-12)}`,
      },
    );
    if (attached.session === null) return;
    live = { session: attached.session, view: attached.session.viewText(), state: attached.state };
    this.live = live;
    void this.journal.goLive();
    this.trouble = null;
    if (this.saveTimer !== null) clearTimeout(this.saveTimer);
    this.saveTimer = null;
    this.offline = attached.state.linkState === "offline";
    this.unheard = 0;
    // A reader's own work stays on the page and out of the live file.
    this.aside = live.view === next ? [] : unsent.map(({ act }) => act);
    this.accept(next);
    // Found again after a crash it must say that it may stand in the live file already.
    if (acts) void this.journal.keepText(this.stand(this.inner.text));
    if (acts || next !== theirs) this.settleSoon();
    this.onLiveState(live, live.session.currentState);
  }

  private onRemote(live: Live, change: ChangeSet, next: string): void {
    const same = this.inner.text === live.view;
    live.view = next;
    if (same) this.accept(next, splicesOf(change));
    else this.accept(replay(next, this.aside));
    this.tell();
  }

  private onLiveState(live: Live, state: LiveFileState): void {
    const waited = live.state.outboxPending > 0;
    live.state = state;
    if (state.linkState === "offline") {
      this.offline = true;
      this.wasOffline = true;
    } else if (this.offline) {
      this.offline = false;
      this.settleSoon();
    } else if (waited && state.outboxPending === 0 && this.toSend) {
      this.unheard = 0;
      this.settleSoon();
    }
    if (state.role === "reader" || state.role === "editor") this.role = state.role;
    if (state.roleLost) {
      this.trouble = "lost";
      void this.dropLive(live);
    } else if (state.refusedCode === "files_live.entry_deleted") {
      void this.dropLive(live);
      this.isGone();
    } else if (state.refusedPending && state.refusedCode === "files_live.too_large") {
      // The stroke that crossed the limit stays, and is saved as an ordinary file.
      if (!this.overLive) void this.leaveFull(live);
      this.overLive = true;
    } else if (state.closed) {
      void this.dropLive(live).then(() => this.afterClosing());
    }
    this.tell();
  }

  private settleSoon(): void {
    if (this.settleTimer !== null) clearTimeout(this.settleTimer);
    const wait = Math.min(5_000, TIMES.settle * 2 ** this.unheard);
    this.settleTimer = setTimeout(() => void this.settle(), wait);
  }

  /** Has the live file let everything go, and hears from it whether it did. */
  private settle(): Promise<void> {
    if (this.settleTimer !== null) clearTimeout(this.settleTimer);
    this.settleTimer = null;
    if (this.settling !== null) return this.settling.then(() => this.settle());
    const live = this.live;
    if (live === null || !this.toSend) return Promise.resolve();
    this.settling = this.settleNow(live).finally(() => {
      this.settling = null;
      this.tell();
    });
    return this.settling;
  }

  private async settleNow(live: Live): Promise<void> {
    this.handOver(live);
    const g = this.journal.latest;
    const gone = await live.session.letGo();
    if (this.live !== live) return;
    if (gone) {
      this.unheard = 0;
      this.rejoins = 0;
      this.journal.confirmed(g);
    } else if (!this.offline) {
      this.unheard += 1;
      this.settleSoon();
    }
  }

  /**
   * The page has grown over what the live file takes. That is saved first, so that this page is put over all it holds:
   * over an older file, words that are in both would come to the live text once more.
   */
  private async leaveFull(live: Live): Promise<void> {
    await this.saveLive(live);
    await this.dropLive(live);
    await this.save();
  }

  /** Where the live file does not say that the work arrived: has it saved, and looks for it in the file. */
  private async saveLive(live: Live): Promise<void> {
    if (this.offline || !this.writable) return;
    try {
      const { checkpointed, text, baseRevision } = await live.session.checkpoint();
      if (!checkpointed || this.live !== live) return;
      if (this.isNews(baseRevision)) this.revision = baseRevision;
      this.confirmFrom(text, null, false);
    } catch (error: unknown) {
      logPage(error);
    }
  }

  /** Ends the live part; what it did not let go is still in the journal. */
  private async dropLive(live: Live): Promise<void> {
    if (this.live !== live) return;
    const { revision } = this.stand("");
    this.live = null;
    if (this.settleTimer !== null) clearTimeout(this.settleTimer);
    this.settleTimer = null;
    this.revision = revision;
    this.ahead = true;
    this.journal.leftLive();
    if (live.state.closed) await live.session.abandon();
    else await live.session.leave(true);
  }

  private async afterClosing(): Promise<void> {
    if (this.closed) return;
    if (this.rejoins < REJOINS) {
      this.rejoins += 1;
      await this.join();
    }
    // Now, not at the next look: later nobody can tell what the file does not have yet from what was erased in it.
    if (this.live === null) await this.save(this.toSend);
  }

  /** The file is gone: the page as it is here is all there is of it. */
  private isGone(): void {
    this.trouble = "gone";
    this.journal.update({ gone: true, unborn: false });
    void this.journal.keepText(this.stand(this.inner.text));
    this.tell();
  }

  // ---- Alone -------------------------------------------------------------

  private saveSoon(): void {
    if (this.live !== null || this.closed || !this.toSend) return;
    const now = Date.now();
    this.dirtySince ??= now;
    if (this.saveTimer !== null) clearTimeout(this.saveTimer);
    const wait =
      this.unheard > 0
        ? Math.min(TIMES.look, 1_000 * 2 ** this.unheard)
        : Math.min(TIMES.quiet, Math.max(0, this.dirtySince + TIMES.latest - now));
    this.saveTimer = setTimeout(() => void this.save(), wait);
  }

  /** Takes in what others wrote to the file, then sends what is unsent unless told to only look. */
  private save(send = true): Promise<void> {
    if (this.saveTimer !== null) clearTimeout(this.saveTimer);
    this.saveTimer = null;
    if (this.saving !== null) return this.saving.then(() => this.saveSoon());
    if (this.live !== null || this.closed || (send && !this.toSend)) return Promise.resolve();
    if (send && this.goesLive) return this.liveAgain();
    this.saving = this.saveNow(send)
      .catch((error: unknown) => this.refused(refusalOf(error)))
      .finally(() => {
        this.saving = null;
        this.dirtySince = null;
        const blocked = this.trouble !== null || this.offline || this.tooLarge;
        if (send && !blocked) this.saveSoon();
        this.tell();
        // Its file is there now, or is small enough again: others can be on it from here on.
        if (send && !blocked && !this.toSend && !this.joining && this.mayBeLive) void this.join();
      });
    this.tell();
    return this.saving;
  }

  /**
   * What stands here and not in the file came by the live file, or goes there: put into the file as well it
   * would reach the live text a second time, as somebody else's words.
   */
  private get goesLive(): boolean {
    const given = this.ahead || this.isQueued;
    return given && this.liveHere && !this.overLive && !this.journal.head.unborn;
  }

  /** Whether bytes given to the drive may still come to its file, so that the page waits for them before it is live. */
  private get isOut(): boolean {
    return this.journal.head.handed.length > 0 && !this.goesLive;
  }

  private async liveAgain(): Promise<void> {
    await this.join();
    if (this.live !== null || this.closed || this.joining) return;
    if (!this.goesLive) return this.save();
    this.unheard += 1;
    if (!this.offline && this.trouble === null) this.saveSoon();
  }

  /** Whether joining may give more than it gave last time. */
  private get mayBeLive(): boolean {
    return this.live === null && (this.joinLater || (this.overLive && this.bytes < LIVE_MAX_BYTES));
  }
  private joinLater = false;

  private refused(refusal: FileRefusal): void {
    logPage(refusal);
    const { kind } = refusal;
    if (kind === "offline") {
      this.offline = true;
      this.wasOffline = true;
    } else if (kind === "forbidden") this.trouble = "lost";
    else if (kind === "gone" && !this.journal.head.unborn) this.isGone();
    else if (kind === "not_held") this.trouble = "not_held";
    else this.trouble = "failed";
  }

  /** Not heard of, though nothing newer is there either: it waits on this device, or is on its way back. */
  private stillWaits(): void {
    this.unheard += 1;
  }

  private async saveNow(send: boolean): Promise<void> {
    for (let round = 0; round < MERGES; round += 1) {
      if (this.journal.head.unborn && !(await this.isMade())) {
        if (!send || !(await this.bear())) return;
        continue;
      }
      await this.takeOthers();
      if (!send || !this.toSend || this.live !== null) return this.dropStrays();
      const { text } = this.inner;
      const g = this.journal.latest;
      if (this.proposed === g || this.revision === null) return;
      const bytes = bytesOf(text);
      this.tooLarge = bytes.length > PAGE_MAX_BYTES;
      if (this.tooLarge) return;
      const { revision } = this;
      const place = { entry: this.entryId, expected: revision };
      const put = await this.give(g, () => this.files.put(place, bytes));
      if (put === "refused") {
        if (await this.takeOthers()) continue;
        return this.stillWaits();
      }
      if (put.kind === "copy") continue;
      this.trouble = null;
      if (put.kind === "waiting") return;
      if (put.entryId !== "" && put.entryId !== this.entryId) await this.isNow(put.entryId);
      if (put.revision !== null) {
        this.holds(put.revision, g);
        continue;
      }
      // Taken, and nobody says that the file holds just this: the file itself is asked.
      await this.takeOthers();
      if (this.journal.head.handed.some((one) => one.g === g)) return this.stillWaits();
    }
    if (this.toSend) this.trouble = "conflict";
  }

  /**
   * Gives the drive the bytes of everything up to `g`, written down as given before they go. `"refused"`:
   * the file has another version than they were made from, or the name is taken; nothing was written.
   */
  private async give<T extends Awaited<ReturnType<PageFiles["put"]>>>(
    g: number,
    put: () => Promise<T>,
  ): Promise<T | "refused"> {
    await this.journal.hand(g);
    if (this.closed) throw new FileRefusal("other", "the page was closed");
    let result: T;
    try {
      result = await put();
    } catch (error: unknown) {
      const { kind } = refusalOf(error);
      // No answer is no refusal: they may have arrived.
      if (kind !== "offline" && kind !== "other") this.journal.handed(g, null);
      if (kind === "changed" || kind === "exists") return "refused";
      throw error;
    }
    const { contentId } = result;
    this.offline = result.kind === "waiting" && result.queued;
    if (this.offline) this.wasOffline = true;
    if (result.kind === "copy") {
      this.journal.handed(g, null);
      if (contentId !== null) this.journal.stray(contentId);
    } else this.journal.handed(g, { contentId, how: "waiting" });
    if (result.kind === "waiting") {
      if (result.proposed) this.proposed = g;
      else this.stillWaits();
    }
    return result;
  }

  /** The file holds exactly the page as it was with everything up to `g`. */
  private holds(revision: string, g: number): void {
    this.revision = revision;
    this.ahead = false;
    this.unheard = 0;
    this.journal.confirmed(g);
  }

  /** Whether the drive has made the page's file by now: one that waited in the queue. */
  private async isMade(): Promise<boolean> {
    if (this.entryId.startsWith(LOCAL)) return false;
    try {
      await this.files.stat(this.entryId);
    } catch (error: unknown) {
      if (refusalOf(error).kind === "gone") return false;
      throw error;
    }
    this.isBorn();
    return true;
  }

  private isBorn(): void {
    this.joinLater = true;
    this.journal.update({ unborn: false });
    this.settleMade(this.entryId);
  }

  /**
   * Makes the file of a page that began here, never over one that has its name. Whether there is more to do
   * now: another took the name and this page has the next one, or its file was there though the answer was lost.
   */
  private async bear(): Promise<boolean> {
    const { place, mark } = this.journal.head;
    if (place === null) throw new FileRefusal("other", "nobody knows where this page is to be");
    const { drive, path } = place;
    const folder = folderOf(path);
    const name = path.slice(folder.length + 1);
    // The first page of a notebook brings its folder with it.
    if ((await this.files.list({ drive, path: folder })) === null) {
      await this.files.folder(drive, folder);
    }
    const { text } = this.inner;
    const g = this.journal.latest;
    const bytes = bytesOf(text);
    this.tooLarge = bytes.length > PAGE_MAX_BYTES;
    if (this.tooLarge || this.proposed === g) return false;
    const given = this.journal.head.handed.length > 0;
    const put = await this.give(g, () => this.files.put(place, bytes));
    if (put === "refused" || put.kind === "copy") {
      const beside = (await this.files.list({ drive, path: folder })) ?? [];
      const there = beside.find((one) => foldName(one.name) === foldName(name));
      if (there !== undefined && !there.dir) {
        await this.files.bring(there.id);
        const theirs = await this.files.text(there.id).catch(orNull(logPage));
        // An earlier try landed though its answer was lost: that file is ours.
        if (theirs !== null && mark !== null && parsePage(theirs).bands[0].id === mark) {
          await this.isNow(there.id);
          this.isBorn();
          return true;
        }
      } else if (there === undefined && given) {
        // Our own put of it still waits in this device's queue.
        this.stillWaits();
        return false;
      }
      const names = new Set([...beside.map((one) => foldName(one.name)), foldName(name)]);
      let next = 2;
      const numbered = () => name.replace(/( \d+)?(\.page\.html)$/i, ` ${next}$2`);
      while (names.has(foldName(numbered()))) next += 1;
      this.lies({ drive, path: `${folder}/${numbered()}` });
      return true;
    }
    this.trouble = null;
    await this.isNow(put.entryId);
    if (put.kind === "waiting") {
      return false;
    }
    this.isBorn();
    if (put.revision !== null) this.holds(put.revision, g);
    return true;
  }

  /** The drive gave the page its entry. */
  private async isNow(entryId: string): Promise<void> {
    if (entryId === this.entryId || entryId === "") return;
    this.entryId = entryId;
    this.onEntry(entryId);
    this.settleMade(entryId);
    await this.journal.moveTo(entryId, this.stand(this.inner.text));
  }

  private lies(at: PageLies): void {
    const { drive, path } = at;
    this.at = { drive, path };
    this.journal.update({ place: { drive, path } });
  }

  /**
   * Takes in what others made of the file since, by element id (K1-REQ-05); whether there was anything. A version
   * from before the one this page has says nothing: this device's copy of the drive is behind.
   */
  private async takeOthers(): Promise<boolean> {
    const now = await this.files.stat(this.entryId);
    if (this.trouble === "not_held") this.trouble = null;
    this.lies(now);
    if (!this.isNews(now.revision)) return false;
    const text = await this.files.text(this.entryId);
    // Live meanwhile: the live file has it, or will.
    if (this.live !== null || this.closed) return false;
    this.busy = this.overLive && this.journal.unsent.length > 0;
    this.confirmFrom(text, now.contentId, this.ahead);
    const { journal } = this;
    // Bytes that waited and are not what is there now may come up beside the file yet.
    for (const { how, contentId } of journal.head.handed) {
      if (how === "waiting" && contentId !== null) journal.stray(contentId);
    }
    const known = this.again(text);
    const next = this.ahead ? together(known, this.inner.text, this.erased) : known;
    // The file and the unsent acts are all the page has: it is not ahead any more.
    if (next === known) this.ahead = false;
    this.revision = now.revision;
    this.unheard = 0;
    this.accept(next);
    return true;
  }

  /**
   * Conflict copies made of this page's own bytes, once every act in them is in its file. Known by content: one that
   * somebody wrote in is another text, and the delete itself is refused if it changes just then.
   */
  private async dropStrays(): Promise<void> {
    const { journal } = this;
    const { strays } = journal.head;
    if (strays.length === 0 || journal.unsent.length > 0 || this.at === null) return;
    const { drive, path } = this.at;
    for (const one of (await this.files.list({ drive, path: folderOf(path) })) ?? []) {
      const { contentId } = one;
      if (contentId === null || !strays.includes(contentId) || !isConflictCopy(one.name)) continue;
      await this.files.removeVersion(one.id, one.revision).catch(logPage);
      journal.strayGone(contentId);
    }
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
    if (this.closed) return;
    if (this.journal.failed) await this.journal.again(this.stand(this.inner.text));
    if (this.trouble === "lost" || this.trouble === "gone") return;
    await this.sendPictures();
    await this.adoptLate().catch(logPage);
    if (this.live === null) {
      if (!this.journal.head.unborn) {
        await this.save(false);
        if (!this.overLive || this.bytes < LIVE_MAX_BYTES) await this.join();
      }
      if (this.live === null) await this.save();
    } else {
      await this.settle();
      if (this.live !== null && this.toSend) await this.saveLive(this.live);
    }
    await this.dropStrays().catch(logPage);
    this.tell();
  }

  private async sendPictures(): Promise<void> {
    // Its folder may be nobody's yet, and what may not be written is not sent.
    if (!this.writable) return;
    this.picturesWait = !(await this.pictures.send());
    this.tell();
  }

  /** Work of a window that ended while this one has the page open. */
  private async adoptLate(): Promise<void> {
    const { store, locks, principal } = this.parts;
    const orphans = await orphansOf(store, locks, this.journal.head.owner, principal);
    if (orphans.length === 0) return;
    if (this.closed) {
      for (const { release } of orphans) release();
      return;
    }
    const acts = orphans.flatMap((one) => one.acts.map(({ act }) => act));
    const text = replay(this.inner.text, acts);
    // Done on a live page it may stand in the live text already, whatever the file has.
    if (orphans.some((one) => one.text?.ahead === true)) this.ahead = true;
    void this.journal.adopt(orphans, this.stand(text));
    this.accept(text);
    if (!this.writable) this.aside.push(...acts);
    else if (this.live !== null) this.handOver(this.live);
    if (this.live !== null) this.settleSoon();
    else this.saveSoon();
  }

  private readonly onOnline = (): void => {
    void this.look();
  };

  private readonly onVisibility = (): void => {
    if (document.visibilityState === "hidden") this.onHidden();
  };

  private readonly onHidden = (): void => {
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
    this.picturesWait = true;
    this.tell();
    void this.sendPictures().catch(logPage);
    return src;
  }

  /**
   * Settles when this device has all that was done, or could not take it, whatever the connection does: the state says
   * which. The live file is asked at once to let it go, a page alone sends in its own time; neither is waited for.
   */
  async flush(): Promise<void> {
    void this.settle();
    await this.journal.settled();
  }

  get place(): PageLies | null {
    return this.at;
  }

  /** Where the page lies now: somebody may have moved it, or a folder above it. */
  private async whereItLies(): Promise<PageLies> {
    if (!this.journal.head.unborn) {
      try {
        this.lies(await this.files.stat(this.entryId));
      } catch (error: unknown) {
        if (this.at === null) throw error;
        logPage(error);
      }
    }
    if (this.at === null) throw new FileRefusal("other", "nobody knows where this page lies");
    return this.at;
  }

  async rename(fileName: string, title: string): Promise<void> {
    if (this.saving !== null) await this.saving;
    const { unborn } = this.journal.head;
    if (unborn && !this.entryId.startsWith(LOCAL)) {
      throw new FileRefusal("offline", "the page is still on its way to its drive");
    }
    const { drive, path } = await this.whereItLies();
    const folder = folderOf(path);
    const next = { drive, path: folder === "" ? fileName : `${folder}/${fileName}` };
    if (!unborn) await this.files.move(this.entryId, drive, next.path);
    this.lies(next);
    if (this.model.doc.meta.title !== title) this.model.apply({ kind: "meta", meta: { title } });
    await this.journal.settled();
  }

  async discard(): Promise<void> {
    if (this.saving !== null) await this.saving;
    this.trouble = "gone";
    const forgotten = this.journal.forget();
    const { live } = this;
    this.live = null;
    if (live !== null) await live.session.abandon();
    await Promise.all([forgotten, this.pictures.forget().catch(logPage)]);
    this.picturesWait = false;
    this.settleMade(this.entryId);
    this.tell();
  }

  async retry(): Promise<void> {
    if (this.trouble === "failed" || this.trouble === "conflict" || this.trouble === "not_held") {
      this.trouble = null;
    }
    this.unheard = 0;
    this.proposed = -1;
    await this.look();
  }

  /**
   * Leaves the page; whether it is over. It is not while neither the drive nor this device took the work: then the page
   * goes on by itself, and is found where it was left (UX §7).
   */
  async close(): Promise<boolean> {
    if (this.closed) return true;
    await Promise.all([this.journal.settled(), this.settle()]);
    if (this.live !== null) {
      const { live } = this;
      // The last one out has it saved on the drive, not at the server's next round.
      if (live.state.peers.length === 0 && live.state.dirty) await this.saveLive(live);
      await this.dropLive(live);
    } else {
      if (this.saving !== null) await this.saving;
      await this.save();
    }
    await this.journal.again(this.stand(this.inner.text));
    await this.journal.settled();
    if (!this.journal.kept) {
      this.tell();
      return false;
    }
    this.end();
    return true;
  }

  /** Somebody else is at work, or nobody: nothing of this is sent or shown any more; it stays on this device. */
  async suspend(): Promise<void> {
    if (this.closed) return;
    const { live } = this;
    this.live = null;
    this.end();
    if (live !== null) await live.session.abandon();
  }

  private end(): void {
    this.closed = true;
    for (const timer of [this.saveTimer, this.settleTimer, this.lookTimer]) {
      if (timer !== null) clearTimeout(timer);
    }
    document.removeEventListener("visibilitychange", this.onVisibility);
    window.removeEventListener("pagehide", this.onHidden);
    window.removeEventListener("online", this.onOnline);
    this.pictures.close();
    this.tell();
    this.listeners.clear();
    void this.journal.settled().then(this.parts.release);
  }
}

/** Whether an act did nothing but put something new on the page. */
const onlyAdds = ({ elements, rows, meta }: PageAct): boolean =>
  meta === undefined &&
  (rows?.removed.length ?? 0) === 0 &&
  elements.every(({ before, after }) => before === null && after !== null);

const folderOf = (path: string): string => path.slice(0, Math.max(0, path.lastIndexOf("/")));
