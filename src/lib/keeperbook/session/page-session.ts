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
import { onDomainsMoved } from "@/lib/domains-moved";
import { workBegan } from "@/lib/draft-writes";
import { logFailure } from "@/lib/failure";
import { type Erased, type PageAct, replay, type Stood, together, withoutErased } from "../acts";
import { hasTraces, parsePage, withRev, writeElement } from "../format";
import { sameContent, samePlace } from "../ops";
import { isConflictCopy, pageTitle } from "../page-name";
import { foldName, safeName } from "../page-naming";
import type { PageNames } from "../shelf";
import {
  PAGE_ROOMY_BYTES,
  PAGE_SUFFIX,
  type PageDoc,
  type PageElement,
  type PageModel,
  type PageNotice,
  type PagePeer,
  type PageSaveState,
  type PageSession,
  type PageSessionState,
  type TextSplice,
} from "../types";
import { Journal, type Orphan, orphansOf, type Told } from "./journal";
import type { JournalLocks, JournalStore, PageLies, Stand } from "./journal-store";
import { type FollowLink, followStatus, type Link, OFFLINE_AFTER_MS } from "./link";
import { pageMap } from "./on-the-map";
import {
  type CacheReads,
  type DomainTarget,
  type FileEntry,
  FileRefusal,
  isLater,
  PAGE_MAX_BYTES,
  type PageFiles,
  refusalOf,
} from "./page-files";
import { changeOf, elementAt, lineOfElement, pageChangeSet, splicesOf } from "./page-lines";
import { type PagePictures, type PictureTools, pagePictures } from "./pictures";
import { contentOf, type FileText, givesWords, goneSince, recovered, unlanded } from "./recover";
import { noticeSentence } from "./sentences";
import { watchedModel } from "./watched-model";

/** When what was written is sent. It is on this device at once. */
export const TIMES = {
  /** A page alone is saved this long after the last change… */
  quiet: 1_500,
  /** …and at the latest this long after the first. */
  latest: 10_000,
  /** Letters typed this close together go to the others as one edit; a stroke waits no longer than this. */
  together: 100,
  /** The live file is asked whether it let everything go at the latest this long after a change; sooner when it says so. */
  settle: 600,
  /** A page that is not live asks this often what became of its file, and of the live service. */
  look: 15_000,
  /** At most this long between checks while a page's file seems gone. */
  goneMax: 5 * 60_000,
  /** What the live file has let go is seen to be in the page's own file at the latest this long after the last time. */
  file: 30_000,
  /** A live file that has not taken in a newer version of the page's file after this long will not. */
  behind: 20_000,
  /** So long after an act a merge of the server is watched for what it tore. */
  watch: 5 * 60_000,
  /** So long after somebody else wrote, whoever is not live with them is told that their changes come later. */
  others: 5 * 60_000,
} as const;

/** The most bytes a page may have to be written in by several people at once. */
export const LIVE_MAX_BYTES = 512 * 1024;
/** How often one save meets a version somebody else wrote meanwhile before it says so. */
const MERGES = 4;
/** How often the file's history may be asked for in vain before the person is told. */
const UNTOLD = 6;
/** How often the live file may fail to save the page before it is left. */
const SAVES = 3;
/** How many acts are watched for being torn. */
const WATCHED = 500;
/** How often a page its server closed is joined again at once. */
const REJOINS = 2;
/** What a page is called by that no drive has made yet. */
const LOCAL = "new-";

export const newLocalId = (): string => `${LOCAL}${crypto.randomUUID()}`;
/** Whether the drive has not named the page yet. */
export const isLocalId = (entryId: string): boolean => entryId.startsWith(LOCAL);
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
  /** Tells whether this device is linked with the page's server, unless a test has its own. */
  readonly follow?: FollowLink;
}

/** The page's own session, with what the shelf asks beside the contract. */
export interface OpenedPage extends PageSession {
  /** The page's entry; it changes once when the drive makes a page that began here. */
  readonly entryId: string;
  /** Settles once a page that began here has its entry; at once for any other. */
  readonly made: Promise<string>;
  /** Where the page lies, `null` while nobody knows. */
  readonly place: PageLies | null;
  /**
   * Gives the page's file another name in its folder, and the page the title, as long as both are called what was `seen`.
   * Else answers how they are called now: the newer name stays, and the file has it too.
   */
  rename(fileName: string, title: string, seen: PageNames): Promise<PageNames | null>;
  /** The file behind a picture of this page, for a copy in another one; `null` where this device has none. */
  picture(src: string): Promise<Blob | null>;
  /** Whether this device's queue still has bytes of it: nobody can call them back. */
  readonly isQueued: boolean;
  /** Whether whoever it was opened for is at work still. */
  still(): boolean;
  /** The page was deleted on purpose: nothing of it is kept here, and nothing sent any more. */
  discard(): Promise<void>;
}

interface Live {
  readonly session: LiveFileSession;
  /** The page's text as the live file has it here, with everything handed to it. */
  view: string;
  state: LiveFileState;
}

export type Trouble = "gone" | "lost" | "not_held" | "outdated" | "conflict" | "failed" | null;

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
  /** Its text can be read here, and nothing else: this device's core does not know the drive's files. */
  readonly still: boolean;
  /** What this device keeps of the page could not be read: there may be more of it than is shown. */
  readonly unread: boolean;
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
  private readOnly: boolean;
  private still: boolean;
  private unread: boolean;
  /** The server gives this page no live place just now. */
  private noPlace = false;
  /** When somebody else's writing last came by way of the file, with no live file to bring it. */
  private othersMs = Number.NEGATIVE_INFINITY;

  /** The version of the file that is in the page. */
  private revision: string | null;
  /** The newest version this page has met, when its live text was behind that. */
  private met: string | null = null;
  /** The page holds what that version lacks though nobody wrote it here: its live text ran ahead of it. */
  private ahead: boolean;
  /** What went from the page, whoever took it: it does not come back out of a text that is older. */
  private readonly erased: Record<string, number>;
  /** The acts up to this one are in the live text on the server. The journal keeps them until the file has them. */
  private withOthers = 0;
  /** Since the window began, as all that is waited for: the clock of the day may be set back. */
  private savedMs = performance.now();
  private saveFails = 0;
  private joinFails = 0;
  /** The server closed the live file while nobody wrote: it is not opened again before somebody does. */
  private resting = false;
  /** Since when the file has a version that the live text has not taken in. */
  private behindSince: number | null = null;
  /** The live file does not get the page to its drive: the page goes on without it. */
  private stuck = false;
  /** This person's last acts, whole, whatever a merge makes of them. */
  private recent: { readonly act: PageAct; readonly at: number }[] = [];
  /** What was begun while this person could still write: it stands on the page and goes to nobody. */
  private aside: PageAct[] = [];
  /** A person decides about the bytes of this generation: they are not asked twice. */
  private proposed = -1;

  private role: "editor" | "reader" = "editor";
  private trouble: Trouble = null;
  private offline = false;
  private wasOffline = false;
  /** Whether this device is linked with the page's server, as keeper says; `null` while nobody knows. */
  private linked: Link = null;
  private sawLink = false;
  private unfollow: (() => void) | null = null;
  private stopDomains: (() => void) | null = null;
  private linkGone: ReturnType<typeof setTimeout> | null = null;
  private overLive = false;
  /** Whether the server has live files for this page, as far as it was asked. */
  private liveHere = true;
  private tooLarge = false;
  private busy = false;
  private saving: Promise<void> | null = null;
  private settling: Promise<void> | null = null;
  private dropping: Promise<void> | null = null;
  private lookingGone: Promise<boolean> | null = null;
  private lookGoneAgain = false;
  private goneTries = 0;
  private goneCycle = 0;
  private closing = false;
  private closed = false;
  private discarded = false;
  /** When this window last wrote on it or was sent somebody's writing; 0 for never. */
  editedMs = 0;
  private picturesWait = false;

  private saveTimer: ReturnType<typeof setTimeout> | null = null;
  private settleTimer: ReturnType<typeof setTimeout> | null = null;
  private lookTimer: ReturnType<typeof setTimeout> | null = null;
  private dirtySince: number | null = null;
  /** How often in a row nobody could say whether words given to the drive came. */
  private untold = 0;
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
    this.still = opening.still;
    this.unread = opening.unread;
    this.inner = opening.model;
    this.revision = opening.revision;
    this.ahead = opening.ahead;
    this.erased = { ...opening.erased };
    let { doc } = this.inner;
    this.inner.subscribe((change) => {
      const gone: Record<string, number> = {};
      for (const id of change.touched ?? doc.elements.keys()) {
        const was = doc.elements.get(id);
        if (change.doc.elements.has(id)) delete this.erased[id];
        else if (was !== undefined) gone[id] = was.rev;
      }
      Object.assign(this.erased, gone);
      if (change.origin === "remote") this.journal.saw(gone, change.doc.elements);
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
      folder: async (now) => {
        if (now && !this.journal.head.unborn) this.lies(await this.files.stat(this.entryId));
        const { drive, path } = now && this.at !== null ? this.at : await this.whereItLies();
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
    this.stopDomains = onDomainsMoved(this.onDomains);
    document.addEventListener("visibilitychange", this.onVisibility);
    window.addEventListener("focus", this.onFocus);
    window.addEventListener("pagehide", this.onHidden);
    window.addEventListener("online", this.onOnline);
    void this.start();
  }

  /** Somebody opened it who may write here, after one who may only read. */
  admitWriter(): void {
    if (!this.readOnly) return;
    this.readOnly = false;
    this.tell();
    void this.look();
  }

  private get writable(): boolean {
    return (
      !this.closed &&
      !this.discarded &&
      !this.reads &&
      this.trouble !== "lost" &&
      this.trouble !== "gone"
    );
  }

  /** Whether this person only reads here. */
  private get reads(): boolean {
    return this.readOnly || this.still || this.role === "reader";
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

  /**
   * The unsent acts up to `g`, done again on `text`, but for what somebody was seen to erase since. `told`: it is the live
   * text of a join, and the core says which of them it holds; without that the text itself is asked.
   */
  private again(text: string, g = this.journal.latest, told: Told = NOTHING_TOLD): string {
    const unsent = this.journal.unsent.filter((one) => one.g <= g);
    const known = unsent.map((one) => this.journal.known(one, told));
    return replay(
      text,
      unsent.map(({ act }) => withoutErased(act, this.erased)),
      {
        rows: this.inner.doc.bands.map(({ id }) => id),
        isThere: (index) => known[index] === "there",
        isErased: (_, id) => !hasTraces(text, id),
        mayBeThere: (index) => known[index] !== "not" && this.journal.mayBeThere(unsent[index].g),
        isSure: (index) => unsent[index].g <= (this.journal.head.sure ?? 0),
        writer: (index) => unsent[index].by,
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
    if (this.unread) return "device_unread";
    if (this.still) return "still";
    // First of the two: a deleted page counts as unsent, and whoever only reads it lost no right.
    if (this.discarded || this.trouble === "gone") return "deleted";
    if (unsent && (this.trouble === "lost" || this.reads)) return "role_lost";
    if (this.tooLarge) return "too_large";
    if (this.trouble === "not_held") return unsent ? "not_held" : null;
    if (this.trouble === "outdated") return "outdated";
    if (this.trouble === "conflict") return "conflict";
    if (this.trouble === "failed") return "failed";
    if (this.live?.state.noEligibleWriter === true) return "no_writer";
    if (this.overLive) return this.busy && unsent ? "busy" : "full";
    if (this.bytes >= PAGE_ROOMY_BYTES) return "nearly_full";
    if (this.wasOffline && unsent && !this.isOffline) return "syncing";
    return null;
  }

  private compute(): PageSessionState {
    const unsent = this.hasUnsent;
    const notice = this.notice(unsent);
    const save = ((): PageSaveState => {
      if (this.trouble === "lost" || this.reads) return "read_only";
      if (this.tooLarge) return "full";
      if (unsent && (this.trouble !== null || this.journal.failed)) return "failed";
      if (this.unread) return "failed";
      // Every other word says that at least this device has it.
      if (!this.journal.kept) return "saving";
      if (this.isOffline) return "offline";
      if (this.live?.state.noEligibleWriter === true) return "unsaved";
      if (!unsent) return "saved";
      return this.live !== null || this.saving !== null ? "saving" : "unsaved";
    })();
    return {
      save,
      live: this.live !== null,
      writable: this.writable,
      peers: this.isOffline ? [] : this.peers(),
      bytes: this.bytes,
      notice,
      message:
        notice === null
          ? null
          : noticeSentence(notice, this.journal.kept, !this.reads || this.hasOwn),
      late:
        this.live === null &&
        (this.noPlace || (!this.liveHere && performance.now() - this.othersMs < TIMES.others)),
      waits: this.waits,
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
  get hasUnsent(): boolean {
    return this.journal.head.gone || this.hasOwn;
  }

  /** The same without a page that was deleted: all of that one is only here, whoever wrote it. */
  private get hasOwn(): boolean {
    return this.journal.head.unborn || this.actsToSend || this.picturesWait;
  }

  private get actsToSend(): boolean {
    const { unsent } = this.journal;
    const last = unsent[unsent.length - 1]?.g ?? 0;
    return unsent.length > 0 && (this.live === null || last > this.withOthers);
  }

  private tell(): void {
    // The journal speaks while the page is still being put together.
    if (this.told === undefined) return;
    if (!this.hasUnsent) {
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
      next.message === was.message &&
      next.late === was.late &&
      next.waits === was.waits &&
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
    workBegan();
    this.watch(act);
    if (act.meta !== undefined) this.journal.update({ title: act.meta.after.title });
    if (kept) this.aside.push(act);
    else if (this.live !== null) this.handOver(this.live, before, splices);
    else if (this.resting) void this.liveAgain();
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
    live.session.holding(this.journal.holds());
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

  /**
   * A file put into an open live text is merged there letter by letter, which can tear a stroke. This person's last
   * strokes and pictures are known whole: one that a change from outside took apart is put back (KB/AD-18).
   */
  private mend(was: PageDoc): void {
    const { doc, text } = this.inner;
    if (this.recent.length === 0 || doc === was || !this.writable) return;
    const mine = new Set<string>();
    for (const { act } of this.recent) {
      for (const { id, after } of act.elements) {
        if (after === null) mine.delete(id);
        else mine.add(id);
      }
    }
    const elements: PageAct["elements"][number][] = [];
    for (const id of mine) {
      const [before, now] = [was.elements.get(id), doc.elements.get(id)];
      if (before === undefined || before === now) continue;
      // Gone without a trace somebody erased it; letters of it left behind, a merge did.
      const torn = now === undefined && hasPieces(text, before);
      // Whoever changes one raises its revision.
      const mixed =
        now !== undefined &&
        now.type !== "text" &&
        now.rev === before.rev &&
        !(samePlace(now, before) && sameContent(now, before));
      if (!torn && !mixed) continue;
      delete this.erased[id];
      const its = (one: PageElement): Stood => ({ band: one.band, line: writeElement(one) });
      const mended = now === undefined ? before : withRev(before, now.rev + 1);
      elements.push({ id, before: now === undefined ? null : its(now), after: its(mended) });
    }
    if (elements.length === 0) return;
    const act: PageAct = { elements };
    this.journal.act(act, this.stand(text));
    workBegan();
    this.accept(replay(text, [act], { mayBeThere: () => false }));
    if (this.live !== null) this.handOver(this.live);
    else this.saveSoon();
  }

  private watch(act: PageAct): void {
    const now = performance.now();
    this.recent = this.recent.filter(({ at }) => now - at < TIMES.watch).slice(1 - WATCHED);
    this.recent.push({ act, at: now });
  }

  // ---- What arrived ------------------------------------------------------

  /**
   * What the drive's file says of the unsent work: it is the very bytes given to the drive, or every act is
   * in it, whoever brought it there. The other way out of the journal is a live text that was saved ({@link saveLive}):
   * that it is in the live text alone is enough for the lamp and not for this, since that text may never get to the file.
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

  /**
   * Bytes whose answer was lost, or that others wrote over since: the file's history has them, or nobody took them. `false`:
   * it could not be read, and there are words among them. Then nothing is done again and nothing sent, until it can be.
   */
  private async confirmLanded(present: string | null): Promise<boolean> {
    const { journal } = this;
    const confirm = (had: ReadonlySet<string>) => {
      for (const one of journal.head.handed) {
        if (had.has(contentOf(one) ?? "")) journal.confirmed(one.g, one.since);
      }
    };
    if (present !== null) confirm(new Set([present]));
    const { handed } = journal.head;
    const landed = await this.files.had(
      this.entryId,
      handed.flatMap((one) => contentOf(one) ?? []),
    );
    if (this.closed || this.discarded || (this.trouble === "gone" && this.closing)) return false;
    if (landed === null && givesWords(journal.head, journal.unsent)) {
      this.untold += 1;
      this.stillWaits();
      if (this.untold >= UNTOLD && this.trouble !== "gone") this.trouble = "failed";
      return false;
    }
    if (this.untold > 0 && this.trouble === "failed") this.trouble = null;
    this.untold = 0;
    if (landed !== null) confirm(landed);
    return true;
  }

  // ---- Live --------------------------------------------------------------

  private async start(): Promise<void> {
    if (this.still) return this.lookLater();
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
    const stopped = () => this.closed || this.closing || this.discarded;
    if (over || waits || this.live !== null || this.joining || stopped()) return;
    this.joining = true;
    try {
      if (this.dropping !== null) await this.dropping;
      if (stopped()) return;
      if (!(await this.isToldOfWords())) {
        this.joinLater = true;
        return;
      }
      if (stopped()) return;
      for (let round = 0; round < REJOINS; round += 1) {
        const { revision } = this;
        const answer = await this.askToJoin();
        if (answer === null) return;
        if (stopped()) return void (await this.leaveUnused());
        const { LiveFileSession } = await import("@/components/viewers/live/live-file");
        if (stopped()) return void (await this.leaveUnused());
        // A save under way ends first: the live file would get it as somebody else's change.
        if (this.saving !== null) await this.saving;
        if (stopped()) return void (await this.leaveUnused());
        if (this.stuck && this.isBehind(answer.base_revision ?? null)) {
          // It still has not got over what it was left for.
          return void (await this.leaveUnused());
        }
        this.stuck = false;
        if (this.journal.unsent.length > 0) await this.journal.goLive(answer.opening ?? null);
        if (stopped()) return void (await this.leaveUnused());
        // The answer is from before the file changed: what was erased since would come back with it.
        if (this.revision === revision && !this.isOut) {
          return this.enter(answer, LiveFileSession);
        }
        await this.leaveUnused();
        if (this.isOut || stopped()) return;
      }
    } finally {
      this.joining = false;
      this.tell();
    }
  }

  /** Whether it is known what became of words given to the drive in bytes: a live text would get them a second time. */
  private async isToldOfWords(): Promise<boolean> {
    if (!givesWords(this.journal.head, this.journal.unsent)) return true;
    const now = await this.files.stat(this.entryId).catch(orNull(logPage));
    if (now === null || !this.isNews(now.revision)) return true;
    return this.confirmLanded(now.contentId);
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
      logPage(error);
      if (this.closed || this.closing || this.discarded) return null;
      const refusal = refusalOf(error);
      if (refusal.kind === "offline") this.offline = true;
      if (refusal.kind === "not_held") this.liveHere = false;
      if (refusal.kind === "forbidden") this.role = "reader";
      if (refusal.kind === "gone" && !this.journal.head.unborn) this.isGone();
      if (refusal.kind === "other") {
        this.joinFails += 1;
        // Others may be live on it, so nothing is put into the file: the person is told, and it is tried again.
        if (this.joinFails >= SAVES) this.trouble = "failed";
      }
      return null;
    }
    const joined = answer.status === "live" || answer.status === "read_only";
    if (this.closed || this.closing || this.discarded) {
      return joined && answer.live_key != null ? answer : null;
    }
    this.joinFails = 0;
    this.overLive = answer.status === "too_large";
    this.noPlace = answer.status === "too_many_open";
    // Neither has this device's core reached its server yet nor, for the last, held the drive.
    this.liveHere = ["live", "read_only", "offline", "unavailable"].includes(answer.status);
    this.offline = answer.status === "offline" || answer.status === "unavailable";
    // Said with or without a live file to read along in.
    if (answer.status === "read_only" || answer.role === "reader") this.role = "reader";
    else if (answer.role === "editor") this.role = "editor";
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
    // It has not taken in yet what the file has, or nobody says. The server brings that there, and not this page: of a file
    // that was saved from this very text it would be a second time.
    const behind = this.isBehind(base);
    const { unsent } = this.journal;
    const acts = unsent.length > 0;
    const told = { holds: answer.holds ?? null, opening: answer.opening ?? null };
    this.journal.sayAnew(told, this.missingIn(theirs, told));
    const known = this.again(theirs, this.journal.latest, told);
    // What the text holds already is not named again: an edit that names nothing new would be taken for one that came twice.
    const holds = unsent.every((one) => this.journal.known(one, told) === "there")
      ? {}
      : this.journal.holds();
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
        currentViewText: known,
        diff: pageChangeSet,
        // The page may be open in another window too: the core tells what arrived by this name.
        holds,
        coalesceMs: TIMES.together,
        writer: `${this.parts.writer.slice(0, 40)}:${newLocalId().slice(-12)}`,
      },
    );
    if (attached.session === null) return;
    live = { session: attached.session, view: attached.session.viewText(), state: attached.state };
    this.live = live;
    void this.journal.goLive(told.opening);
    this.trouble = null;
    if (this.saveTimer !== null) clearTimeout(this.saveTimer);
    this.saveTimer = null;
    this.offline = attached.state.linkState === "offline";
    this.unheard = 0;
    // A reader's own work stays on the page and out of the live file.
    this.aside = live.view === known ? [] : unsent.map(({ act }) => act);
    const before = { ...this.erased };
    this.accept(known);
    if (behind) {
      this.notErased(Object.keys(this.erased).filter((id) => !(id in before)));
      // It has no more of the file than the live text: put over that later, it would take away what is in between.
      this.met = this.newest;
      this.revision = base;
    }
    // Found again after a crash it must say that it may stand in the live file already.
    if (acts) void this.journal.keepText(this.stand(this.inner.text));
    if (acts || known !== theirs) this.settleSoon();
    this.onLiveState(live, live.session.currentState);
    this.model.takeIn?.();
  }

  /**
   * The acts on what this device put on the page and a live text that names them does not have. What somebody took away again
   * without this page having seen it is no different from what never came: it is said once more.
   */
  private missingIn(text: string, told: Told): Set<number> {
    const { unsent, head } = this.journal;
    const put = new Set<string>();
    for (const one of unsent) {
      // What the server had in this very opening, and has no more, somebody took away.
      const seen = one.g <= (head.sure ?? 0);
      const there = !seen && this.journal.known(one, told) === "there";
      for (const { id, before, after } of one.act.elements) {
        if (after === null) put.delete(id);
        else if (there && before === null && this.erased[id] === undefined) put.add(id);
      }
    }
    const missing = [...put].filter((id) => !text.includes(id));
    const isOn = ({ id }: { id: string }) => missing.includes(id);
    return new Set(unsent.flatMap(({ g, act }) => (act.elements.some(isOn) ? [g] : [])));
  }

  /** These went from the page and from nowhere else. */
  private notErased(ids: readonly string[]): void {
    for (const id of ids) delete this.erased[id];
    this.journal.saw({}, new Set(ids));
  }

  /** Whether a live text that has taken in version `base` of the file lacks what this page has of it. */
  private isBehind(base: string | null): boolean {
    const { newest } = this;
    return newest !== null && (base === null || isLater(newest, base));
  }

  private get newest(): string | null {
    if (this.met === null || this.revision === null) return this.revision ?? this.met;
    return isLater(this.met, this.revision) ? this.met : this.revision;
  }

  private onRemote(live: Live, change: ChangeSet, next: string): void {
    const same = this.inner.text === live.view;
    const { doc } = this.inner;
    live.view = next;
    if (same) this.accept(next, splicesOf(change));
    else this.accept(replay(next, this.aside));
    this.mend(doc);
    this.model.takeIn?.();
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
    } else if (waited && state.outboxPending === 0 && this.actsToSend) {
      this.unheard = 0;
      void this.settle();
    }
    if (state.role === "reader" || state.role === "editor") this.role = state.role;
    this.journal.compact(live.session.held);
    if (state.roleLost) {
      this.trouble = "lost";
      void this.dropLive(live);
    } else if (isEntryGone(state.refusedCode)) {
      void this.dropLive(live);
      this.isGone();
    } else if (state.refusedPending && state.refusedCode === "files_live.too_large") {
      // The stroke that crossed the limit stays, and is saved as an ordinary file.
      if (!this.overLive) void this.leaveFull(live);
      this.overLive = true;
    } else if (state.closed) {
      this.resting = this.journal.unsent.length === 0;
      void this.dropLive(live).then(() => this.afterClosing());
    }
    this.tell();
  }

  /** Who writes on does not put it off: the work before the last stroke is safe by then. */
  private settleSoon(): void {
    const wait = Math.min(5_000, TIMES.settle * 2 ** this.unheard);
    this.settleTimer ??= setTimeout(() => void this.settle(), wait);
  }

  /** Has the live file let everything go, and hears from it whether it did. */
  private settle(): Promise<void> {
    if (this.settleTimer !== null) clearTimeout(this.settleTimer);
    this.settleTimer = null;
    if (this.settling !== null) return this.settling.then(() => this.settle());
    const live = this.live;
    if (live === null || !this.writable || !this.actsToSend) return Promise.resolve();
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
      this.withOthers = Math.max(this.withOthers, g);
      this.journal.arrivedLive(g);
    } else if (!this.offline) {
      // On its way to the server: that it arrived will be told.
      if (live.state.outboxPending === 0) this.unheard += 1;
      this.settleSoon();
    }
  }

  /**
   * The page has grown over what the live file takes. That is saved first, so that this page is put over all it holds:
   * over an older file, words that are in both would come to the live text once more.
   */
  private async leaveFull(live: Live): Promise<void> {
    for (let round = 0; round < SAVES && this.live === live; round += 1) {
      if ((await this.saveLive(live)) !== "later") break;
      await new Promise((resolve) => setTimeout(resolve, TIMES.settle * 2 ** round));
    }
    await this.goOnAlone(live);
  }

  /** Goes on from the file and the journal, as one person at a time: the live text does not get to the file any more. */
  private async goOnAlone(live: Live): Promise<void> {
    this.behindSince = null;
    this.saveFails = 0;
    await this.dropLive(live);
    await this.save(this.toSend);
  }

  /**
   * Has the live text saved to the page's file, and what is in that let go from the journal. `"never"`: it cannot be
   * saved any more, and is of no use to the page.
   */
  private async saveLive(live: Live): Promise<"saved" | "later" | "never"> {
    if (this.offline || !this.writable) return "later";
    const [g, proven] = [this.journal.latest, this.withOthers];
    const { baseRevision: before } = live.state;
    try {
      const answer = await live.session.checkpoint();
      if (this.live !== live) return "later";
      if (answer.checkpointed) {
        const { baseRevision } = answer;
        if (this.isNews(baseRevision)) this.revision = baseRevision;
        const file = this.journal.unsent.length === 0 ? null : await this.seenSaved(answer, before);
        if (this.live !== live) return "later";
        if (this.journal.unsent.length > 0) {
          if (file === null) return "later";
          const { text } = file;
          if (text === live.view || this.again(text, g) === text) this.journal.confirmed(g);
          // In the text before it was saved, and changed there by others since; unless it was torn.
          else if (file.isLive && proven > 0 && !this.isTorn(text, proven)) {
            this.journal.confirmed(proven);
          }
        }
        this.savedMs = performance.now();
        this.saveFails = 0;
        return "saved";
      }
    } catch (error: unknown) {
      logPage(error);
      const { kind } = refusalOf(error);
      if (kind === "too_large") return "never";
      if (kind === "offline") return "later";
    }
    if (live.state.noEligibleWriter) return "later";
    this.saveFails += 1;
    return this.saveFails < SAVES ? "later" : "never";
  }

  /**
   * The text of the page's file after a save, as the file itself shows it; `null` for no evidence. A core of another version
   * than this window may call a page saved whose last edits never left the device: that it says so empties no journal.
   */
  private async seenSaved(
    { text, baseRevision }: { readonly text: string; readonly baseRevision: string },
    before: string | null,
  ): Promise<{ readonly text: string; readonly isLive: boolean } | null> {
    const digest = await this.files.digest(bytesOf(text));
    for (let round = 0; round < SAVES; round += 1) {
      const file = await this.files.stat(this.entryId);
      if (file.contentId === digest) return { text, isLive: true };
      if (before !== null && isLater(file.revision, before)) {
        return {
          text: await this.files.text(this.entryId),
          isLive: file.revision === baseRevision,
        };
      }
      // This device hears of the new version a moment after the server made it.
      await new Promise((resolve) => setTimeout(resolve, TIMES.together * 2 ** round));
    }
    return null;
  }

  /** Whether `text` has only pieces of what acts up to `g` put on the page. */
  private isTorn(text: string, g: number): boolean {
    const { elements } = parsePage(text);
    const put = this.journal.unsent.flatMap((one) =>
      one.g > g ? [] : one.act.elements.filter(({ after }) => after !== null).map(({ id }) => id),
    );
    return put.some((id) => !elements.has(id) && hasTraces(text, id));
  }

  /**
   * Looks whether the live text still gets to the file. One that is too large for it, or that has a newer file beside it
   * and does not take that in, never will: whoever stays there writes for nobody (K1-REQ-05).
   */
  private async lookAtFile(live: Live): Promise<void> {
    let file: FileEntry;
    try {
      file = await this.files.stat(this.entryId);
    } catch (error: unknown) {
      logPage(error);
      return;
    }
    if (this.live !== live) return;
    this.lies(file);
    const base = live.state.baseRevision;
    if (base === null || !isLater(file.revision, base)) this.behindSince = null;
    else {
      this.behindSince ??= performance.now();
      const full = (file.size ?? 0) > LIVE_MAX_BYTES;
      if (full) this.overLive = true;
      if (full || performance.now() - this.behindSince >= TIMES.behind) {
        this.stuck = true;
        return this.goOnAlone(live);
      }
    }
    if (this.journal.unsent.length === 0 || performance.now() - this.savedMs < TIMES.file) return;
    if ((await this.saveLive(live)) !== "never") return;
    this.stuck = true;
    await this.goOnAlone(live);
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
    this.withOthers = 0;
    this.journal.leftLive();
    const leave =
      live.state.closed || isEntryGone(live.state.refusedCode)
        ? atMost(live.session.abandon())
        : (() => {
            // Its last word takes this window's name out of the live text, if nobody will ask for its acts any more.
            live.session.holding(this.journal.holds(true));
            return atMost(live.session.leave(true));
          })();
    const previous = this.dropping;
    const dropping = (previous === null ? leave : previous.then(() => leave)).finally(() => {
      if (this.dropping === dropping) this.dropping = null;
    });
    this.dropping = dropping;
    await dropping;
  }

  private async afterClosing(): Promise<void> {
    if (this.closed) return;
    if (!this.resting && this.rejoins < REJOINS) {
      this.rejoins += 1;
      await this.join();
    } else if (this.toSend && this.goesLive) {
      // It opens and closes again each time: later, and later still.
      this.unheard += 1;
      this.saveSoon();
      return;
    }
    // Now, not at the next look: later nobody can tell what the file does not have yet from what was erased in it.
    if (this.live === null) await this.save(this.toSend);
  }

  /** The file is gone: the page as it is here is all there is of it. */
  private isGone(): void {
    if (this.closed || this.discarded) return;
    const wasGone = this.trouble === "gone";
    this.trouble = "gone";
    if (!wasGone) this.goneTries = 0;
    this.journal.update({ gone: true, unborn: false });
    if (!wasGone) {
      void this.journal.keepText(this.stand(this.inner.text));
      this.lookLater();
    }
    this.tell();
  }

  // ---- Alone -------------------------------------------------------------

  private saveSoon(): void {
    if (this.live !== null || this.closed || this.discarded || !this.toSend) return;
    const now = performance.now();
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
    if (this.live !== null || this.closed || this.discarded || (send && !this.toSend)) {
      return Promise.resolve();
    }
    if (send && this.goesLive) return this.liveAgain();
    this.saving = this.saveNow(send)
      .catch((error: unknown) => this.refused(refusalOf(error)))
      .finally(() => {
        this.saving = null;
        this.dirtySince = null;
        const blocked =
          this.closed ||
          this.closing ||
          this.discarded ||
          this.trouble !== null ||
          this.offline ||
          this.tooLarge;
        if (send && !blocked && this.toSend && this.goesLive) void this.liveAgain();
        else if (send && !blocked) this.saveSoon();
        this.tell();
        // Its file is there now, or is small enough again: others can be on it from here on.
        if (send && !blocked && !this.toSend && !this.joining && this.mayBeLive) void this.join();
      });
    this.tell();
    return this.saving;
  }

  /**
   * Whether the page's work goes by its live file alone. The server merges a file that is put into an open live text letter
   * by letter: it tears strokes both sides touched and has words twice that came both ways. So wherever others may be
   * live on the page nothing is put, nor left in this device's queue to be put later: the journal holds it until this
   * page is live too. Only a page that begins here is put, one the server has no live files for, and one that is
   * too large for them.
   */
  private get goesLive(): boolean {
    return this.liveHere && !this.overLive && !this.stuck && !this.journal.head.unborn;
  }

  /** Whether bytes given to the drive may still come to its file, so that the page waits for them before it is live. */
  private get isOut(): boolean {
    return this.journal.head.handed.length > 0 && !this.goesLive;
  }

  private async liveAgain(): Promise<void> {
    if (this.closed || this.closing || this.discarded) return;
    this.resting = false;
    await this.join();
    if (this.live !== null || this.closed || this.closing || this.discarded || this.joining) return;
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
    if (this.closed || this.discarded) return;
    const { kind } = refusal;
    if (kind === "offline") {
      this.offline = true;
      this.wasOffline = true;
    } else if (kind === "forbidden") this.trouble = "lost";
    else if (kind === "gone" && !this.journal.head.unborn) this.isGone();
    else if (kind === "not_held" || kind === "outdated") this.trouble = kind;
    else this.trouble = "failed";
  }

  /** Not heard of, though nothing newer is there either: it waits on this device, or is on its way back. */
  private stillWaits(): void {
    this.unheard += 1;
  }

  private async saveNow(send: boolean): Promise<void> {
    for (let round = 0; round < MERGES; round += 1) {
      if (this.journal.head.unborn && !(await this.isMade())) {
        if (this.closed || this.discarded || !send || !(await this.bear())) return;
        continue;
      }
      if ((await this.takeOthers()) === "untold") return;
      if (this.closed || this.discarded) return;
      if (!send || !this.toSend || this.live !== null || this.goesLive) return this.dropStrays();
      const { text } = this.inner;
      const g = this.journal.latest;
      if (this.proposed === g || this.revision === null) return;
      const bytes = bytesOf(text);
      this.tooLarge = bytes.length > PAGE_MAX_BYTES;
      if (this.tooLarge) return;
      const { revision } = this;
      const place = { entry: this.entryId, expected: revision };
      const put = await this.give(g, bytes, () => this.files.put(place, bytes));
      if (this.closed || this.discarded) return;
      if (put === "refused") {
        const others = await this.takeOthers();
        if (others === "untold") return;
        if (others) continue;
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
      if ((await this.takeOthers()) === "untold") return;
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
    bytes: Uint8Array<ArrayBuffer>,
    put: () => Promise<T>,
  ): Promise<T | "refused"> {
    await this.journal.hand(g, await this.files.digest(bytes).catch(orNull(logPage)));
    if (this.closed || this.discarded) throw new FileRefusal("other", "the page was closed");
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
    if (this.closed || this.discarded) return result;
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
    if (this.closed || this.discarded) return false;
    this.isBorn();
    return true;
  }

  private isBorn(): void {
    this.joinLater = true;
    // However it came to its drive: at once, as a copy, or long after it was written offline.
    if (this.journal.head.unborn && this.at !== null) {
      void pageMap(this.client).made(this.target, this.entryId, pageTitle(nameOf(this.at.path)));
    }
    this.journal.update({ unborn: false });
    this.settleMade(this.entryId);
  }

  /**
   * Makes the file of a page that began here, never over one that has its name. Whether there is more to do
   * now: another took the name and this page has the next one, or its file was there though the answer was lost.
   */
  private async bear(): Promise<boolean> {
    if (this.closed || this.discarded) return false;
    const { place, mark } = this.journal.head;
    if (place === null) throw new FileRefusal("other", "nobody knows where this page is to be");
    const { drive, path } = place;
    const folder = folderOf(path);
    const name = path.slice(folder.length + 1);
    // The first page of a notebook brings its folder with it.
    if ((await this.files.list({ drive, path: folder })) === null) {
      if (this.closed || this.discarded) return false;
      await this.files.folder(drive, folder);
    }
    if (this.closed || this.discarded) return false;
    const { text } = this.inner;
    const g = this.journal.latest;
    const bytes = bytesOf(text);
    this.tooLarge = bytes.length > PAGE_MAX_BYTES;
    if (this.tooLarge || this.proposed === g) return false;
    const given = this.journal.head.handed.length > 0;
    const put = await this.give(g, bytes, () => this.files.put(place, bytes));
    if (this.closed || this.discarded) {
      // Keep the newly created entry id so `shelf.remove` can delete the file that just landed.
      if (put !== "refused" && put.kind !== "copy" && put.entryId !== "") {
        this.entryId = put.entryId;
      }
      return false;
    }
    if (put === "refused" || put.kind === "copy") {
      const beside = (await this.files.list({ drive, path: folder })) ?? [];
      if (this.closed || this.discarded) return false;
      const there = beside.find((one) => foldName(one.name) === foldName(name));
      if (there !== undefined && !there.dir) {
        await this.files.bring(there.id);
        if (this.closed || this.discarded) return false;
        const theirs = await this.files.text(there.id).catch(orNull(logPage));
        if (this.closed || this.discarded) return false;
        // An earlier try landed though its answer was lost: that file is ours.
        if (theirs !== null && mark !== null && parsePage(theirs).bands[0].id === mark) {
          await this.isNow(there.id);
          if (this.closed || this.discarded) return false;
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
    if (this.closed || this.discarded) return false;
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
  private async takeOthers(): Promise<boolean | "untold"> {
    const now = await this.files.stat(this.entryId);
    if (this.closed || this.discarded) return false;
    if (this.trouble === "not_held") this.trouble = null;
    this.lies(now);
    if (!this.isNews(now.revision)) return false;
    const text = await this.files.text(this.entryId);
    if (this.live !== null || this.closed || this.discarded) return false;
    const file = { revision: now.revision, contentId: now.contentId, text };
    const gone = await goneSince(this.files, this.entryId, file, [this.stand("")]);
    // Another version came to this device: there is a connection, whatever the last answer was lost to.
    this.offline = false;
    // Live meanwhile: the live file has it, or will.
    if (this.live !== null || this.closed || this.discarded) return false;
    this.busy = this.overLive && this.journal.unsent.length > 0;
    if (!(await this.confirmLanded(now.contentId))) return "untold";
    this.confirmFrom(text, now.contentId, this.ahead);
    const { journal } = this;
    // Bytes that waited and are not what is there now may come up beside the file yet.
    for (const { how, contentId } of journal.head.handed) {
      if (how === "waiting" && contentId !== null) journal.stray(contentId);
    }
    const { doc } = this.inner;
    const known = this.again(text);
    const erased = { ...this.erased, ...gone };
    const next = this.ahead ? together(known, this.inner.text, erased, true) : known;
    // The file and the unsent acts are all the page has: it is not ahead any more.
    if (next === known) this.ahead = false;
    this.revision = now.revision;
    this.unheard = 0;
    if (next !== this.inner.text) this.othersMs = performance.now();
    this.accept(next);
    this.mend(doc);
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
    if (this.closed || this.closing || this.discarded) return;
    if (this.lookTimer !== null) {
      clearTimeout(this.lookTimer);
      this.lookTimer = null;
    }
    // While the shell says this domain is offline or unpaired, wait for link/domain/online signals.
    if (this.trouble === "gone" && this.linkAway) return;
    const wait =
      this.trouble === "gone"
        ? Math.min(TIMES.goneMax, TIMES.look * 2 ** this.goneTries)
        : TIMES.look;
    this.lookTimer = setTimeout(() => {
      this.lookTimer = null;
      void this.look().finally(() => this.lookLater());
    }, wait);
  }

  /**
   * Looks right away when something outside changed. Explicit connectivity/domain/retry signals reset
   * backoff; passive focus/visibility checks probe once without resetting backoff.
   */
  private lookAgain(resetBackoff = true): void {
    if (this.closed || this.closing || this.discarded) return;
    if (this.trouble === "gone") {
      if (resetBackoff) this.goneTries = 0;
      if (this.lookingGone !== null) {
        this.lookGoneAgain = true;
        return;
      }
      if (this.lookTimer !== null) {
        clearTimeout(this.lookTimer);
        this.lookTimer = null;
      }
      void this.look().finally(() => this.lookLater());
      return;
    }
    void this.look();
  }

  /** Checks whether a file that seemed gone is back, and if so reconciles and resumes live or solo save. */
  private async recoverFromGone(): Promise<void> {
    const ended = () => this.closed || this.closing || this.discarded;
    if (this.lookingGone !== null) {
      await this.lookingGone;
      if (this.trouble === "gone" && this.lookGoneAgain && !ended()) return this.recoverFromGone();
      return;
    }
    const probe = this.probeGone().finally(() => {
      if (this.lookingGone === probe) this.lookingGone = null;
    });
    this.lookingGone = probe;
    const returned = await probe;
    const cycle = this.goneCycle;
    const aborted = () =>
      ended() || this.trouble === "gone" || this.trouble === "lost" || this.goneCycle !== cycle;
    if (!returned || aborted()) return;
    await this.sendPictures();
    if (aborted()) return;
    await this.adoptLate().catch(logPage);
    if (aborted()) return;
    if (this.live === null) {
      if (!this.overLive || this.bytes < LIVE_MAX_BYTES) await this.join();
      if (aborted()) return;
      if (this.live === null) await this.save();
    }
    if (aborted()) return;
    await this.dropStrays().catch(logPage);
    if (aborted()) return;
    this.tell();
  }

  private async probeGone(): Promise<boolean> {
    const stopped = () => this.closed || this.closing || this.discarded || this.trouble !== "gone";
    for (;;) {
      this.lookGoneAgain = false;
      if (stopped()) return false;
      let now: FileEntry;
      let text: string;
      try {
        now = await this.files.stat(this.entryId);
        if (stopped()) return false;
        // A directory or an older revision from a lagging replica is not the page coming back.
        if (now.dir || (this.revision !== null && isLater(this.revision, now.revision))) {
          if (this.lookGoneAgain) continue;
          this.goneTries += 1;
          return false;
        }
        await this.files.bring(this.entryId).catch(logPage);
        if (stopped()) return false;
        text = await this.files.text(this.entryId);
      } catch (error: unknown) {
        logPage(error);
        if (stopped()) return false;
        if (this.lookGoneAgain) continue;
        this.goneTries += 1;
        return false;
      }
      if (stopped()) return false;
      const file = { revision: now.revision, contentId: now.contentId, text };
      const gone = await goneSince(this.files, this.entryId, file, [this.stand("")]);
      if (stopped()) return false;
      if (!(await this.confirmLanded(now.contentId))) {
        if (stopped()) return false;
        if (this.lookGoneAgain) continue;
        this.goneTries += 1;
        return false;
      }
      if (stopped()) return false;
      this.reconcileReturned(now, text, gone);
      return true;
    }
  }

  /** Brings a returned file together with what was kept on this device and exits `gone`. */
  private reconcileReturned(now: FileEntry, text: string, gone: Erased): void {
    this.goneCycle += 1;
    this.lies(now);
    this.offline = false;
    this.trouble = null;
    this.goneTries = 0;
    this.resting = false;
    this.stuck = false;
    this.behindSince = null;
    this.met = null;
    this.joinFails = 0;
    this.saveFails = 0;
    this.unheard = 0;
    this.rejoins = 0;
    const ahead = this.ahead;
    this.journal.update({ gone: false });
    this.confirmFrom(text, now.contentId, ahead);
    const { journal } = this;
    // Bytes that waited and are not what is there now may come up beside the file yet.
    for (const { how, contentId } of journal.head.handed) {
      if (how === "waiting" && contentId !== null) journal.stray(contentId);
    }
    const { doc } = this.inner;
    const known = this.again(text);
    const erased = { ...this.erased, ...gone };
    const next = ahead ? together(known, this.inner.text, erased, true) : known;
    this.ahead = ahead && next !== known;
    this.revision = now.revision;
    if (this.writable) this.aside = [];
    if (next !== this.inner.text) this.othersMs = performance.now();
    this.accept(next);
    this.mend(doc);
    this.bytes = bytesOf(this.inner.text).length;
    this.tooLarge = this.bytes > PAGE_MAX_BYTES;
    this.tell();
  }

  /** A page that is not live, or has something waiting, asks again. */
  private async look(): Promise<void> {
    if (this.closed || this.closing || this.discarded) return;
    // The drive may be bound a while after the window came.
    if (this.still) {
      this.still = (await this.files.stat(this.entryId).catch(orNull(logPage))) === null;
      if (this.still) return;
    }
    if (this.journal.owes) await this.journal.again(this.stand(this.inner.text));
    if (this.closed || this.closing || this.discarded) return;
    if (this.trouble === "lost") return;
    if (this.trouble === "gone") {
      await this.recoverFromGone();
      return;
    }
    await this.sendPictures();
    await this.adoptLate().catch(logPage);
    if (this.closed || this.closing || this.discarded) return;
    if (this.live === null) {
      if (!this.journal.head.unborn) {
        const { revision } = this;
        await this.save(false);
        if (this.closed || this.closing || this.discarded) return;
        // Somebody writes on it again.
        if (this.revision !== revision || this.toSend) this.resting = false;
        if (this.resting) return this.tell();
        if (!this.overLive || this.bytes < LIVE_MAX_BYTES) await this.join();
      }
      if (this.live === null && !this.closed && !this.closing && !this.discarded) {
        await this.save();
      }
    } else {
      await this.settle();
      if (this.live !== null) await this.lookAtFile(this.live);
    }
    if (this.closed || this.closing || this.discarded) return;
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
    if (this.closed || this.closing || this.discarded) return;
    const { store, locks, principal } = this.parts;
    const found = await orphansOf(store, locks, this.journal.head.owner, principal);
    if (this.closed || this.closing || this.discarded) {
      for (const { release } of found) release();
      return;
    }
    this.unread = false;
    if (found.length === 0) return;
    const orphans = await unlanded(this.files, this.entryId, found);
    // Nobody can say yet what of it is in the file: it is asked again, and stays theirs until then.
    if (this.closed || this.closing || this.discarded || orphans === null) {
      for (const { release } of found) release();
      return;
    }
    const acts = orphans.flatMap((one) => one.acts.map(({ act }) => act));
    // As when the page is opened: what that window had of the page beside its acts may be nowhere else.
    // This page has more than its file too, and none of it goes for the text of another.
    const { revision } = this.stand("");
    const open = { text: this.inner.text, revision, ahead: true, erased: this.erased };
    const { text } = recovered(null, orphans, {}, open) ?? open;
    if (orphans.some((one) => one.text?.ahead === true)) this.ahead = true;
    void this.journal.adopt(orphans, this.stand(text));
    this.accept(text);
    if (!this.writable) this.aside.push(...acts);
    else if (this.live !== null) this.handOver(this.live);
    if (this.live !== null) this.settleSoon();
    else this.saveSoon();
  }

  /**
   * What the drive answers tells of the connection only when something is asked of it: a page that is opened with its work in
   * this device's queue already asks nothing that would. The link itself is told at once.
   */
  followLink(follow: FollowLink = followStatus): void {
    if (this.unfollow !== null || this.closed) return;
    this.unfollow = follow((linked) => {
      const now = linked(this.target.domain);
      if (now === false) {
        // Told again and again while it lasts: the first word counts.
        this.linkGone ??= setTimeout(() => this.hearLink(false), OFFLINE_AFTER_MS);
        return;
      }
      if (this.linkGone !== null) clearTimeout(this.linkGone);
      this.linkGone = null;
      this.hearLink(now);
    });
  }

  private hearLink(now: Link): void {
    if (this.closed) return;
    const hadLink = this.sawLink;
    this.sawLink = true;
    if (now === this.linked) return;
    const was = this.linked;
    // The server answers again, or all of the drive is here now.
    const back =
      (now === true && (was !== null || (hadLink && this.trouble === "gone"))) ||
      (now === "reading" &&
        (was === false || was === "apart" || (hadLink && this.trouble === "gone")));
    this.linked = now;
    if (now === false && this.hasUnsent) this.wasOffline = true;
    this.tell();
    if (back) this.lookAgain(true);
    else if (this.trouble === "gone") this.lookLater();
  }

  /** Whether the shell says this domain has no connection or no server just now. */
  private get linkAway(): boolean {
    return this.linked === false || this.linked === "apart";
  }

  /** Whether the page is with this device alone for now, whatever the reason. */
  private get isOffline(): boolean {
    if (this.offline || this.linked === false) return true;
    return this.waits && this.live === null && this.hasUnsent;
  }

  /** The drive is still being read here, or no server is asked: what this device's core calls offline then is not. */
  private get waits(): boolean {
    return this.linked === "reading" || this.linked === "apart";
  }

  private readonly onDomains = (): void => {
    if (this.trouble === "gone" || this.trouble === "not_held" || this.still) this.lookAgain(true);
  };

  private readonly onOnline = (): void => {
    this.lookAgain(true);
  };

  private readonly onFocus = (): void => {
    if (this.trouble === "gone" && !this.linkAway) this.lookAgain(false);
  };

  private readonly onVisibility = (): void => {
    if (document.visibilityState === "hidden") this.onHidden();
    else if (this.trouble === "gone" && !this.linkAway) this.lookAgain(false);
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

  async rename(fileName: string, title: string, seen: PageNames): Promise<PageNames | null> {
    if (this.saving !== null) await this.saving;
    const { unborn } = this.journal.head;
    if (unborn && !this.entryId.startsWith(LOCAL)) {
      throw new FileRefusal("offline", "the page is still on its way to its drive");
    }
    const newer = (now: string, was: string | null, mine: string) =>
      was !== null && now !== was && now !== mine;
    const titleNow = () => this.model.doc.meta.title;
    const file = nameOf((await this.whereItLies()).path);
    // Who confirmed over a title confirmed over the file that is called so, too.
    const likeTitle = seen.title !== null && file === fileOf(seen.title);
    const news = newer(file, seen.file, fileName) && !likeTitle;
    if (newer(titleNow(), seen.title, title) || news) return { title: titleNow(), file };
    if (file !== fileName) await this.callFile(fileName);
    // The way to the drive takes its time, and somebody may have named the page in it.
    if (newer(titleNow(), seen.title, title)) {
      const lies = nameOf((await this.whereItLies()).path);
      const theirs = fileOf(titleNow());
      if (lies === fileName && theirs !== null) await this.callFile(theirs).catch(logPage);
      return { title: titleNow(), file: this.at === null ? null : nameOf(this.at.path) };
    }
    if (titleNow() !== title) this.model.apply({ kind: "meta", meta: { title } });
    await this.journal.settled();
    // A page still on its way is put on the map by its name of then.
    if (this.at !== null && !this.journal.head.unborn) {
      void pageMap(this.client).named(this.files, this.target, this.entryId, this.at);
    }
    return null;
  }

  /** Another name for the file, in the folder it lies in. */
  private async callFile(name: string): Promise<void> {
    if (this.at === null) return;
    const { drive, path } = this.at;
    const folder = folderOf(path);
    const next = { drive, path: folder === "" ? name : `${folder}/${name}` };
    if (!this.journal.head.unborn) await this.files.move(this.entryId, drive, next.path);
    this.lies(next);
  }

  async discard(): Promise<void> {
    this.discarded = true;
    this.trouble = "gone";
    const { live } = this;
    this.live = null;
    for (const timer of [this.saveTimer, this.settleTimer, this.lookTimer]) {
      if (timer !== null) clearTimeout(timer);
    }
    this.saveTimer = null;
    this.settleTimer = null;
    this.lookTimer = null;
    this.tell();
    if (this.saving !== null) await this.saving;
    this.trouble = "gone";
    const forgotten = this.journal.forget();
    if (live !== null) await live.session.abandon();
    await Promise.all([forgotten, this.pictures.forget().catch(logPage)]);
    this.picturesWait = false;
    this.settleMade(this.entryId);
    this.tell();
  }

  async retry(): Promise<void> {
    if (this.closed || this.closing || this.discarded) return;
    if (this.trouble !== "gone" && this.trouble !== "lost") this.trouble = null;
    if (this.trouble === "gone") {
      this.goneTries = 0;
      if (this.lookingGone !== null) this.lookGoneAgain = true;
    }
    this.unheard = 0;
    this.proposed = -1;
    await this.look();
    if (!this.closed && !this.closing && !this.discarded) this.lookLater();
  }

  /**
   * Leaves the page; whether it is over. It is not while neither the drive nor this device took the work: then the page
   * goes on by itself, and is found where it was left (UX §7).
   */
  async close(): Promise<boolean> {
    if (this.closed) return true;
    this.closing = true;
    if (this.lookTimer !== null) {
      clearTimeout(this.lookTimer);
      this.lookTimer = null;
    }
    // The journal has it: a core that does not answer keeps nobody from opening the page again.
    await Promise.all([this.journal.settled(), atMost(this.settle())]);
    if (this.live !== null) {
      const { live } = this;
      // The last one out has it saved on the drive, not at the server's next round.
      const waits = this.journal.unsent.length > 0;
      if (waits || (live.state.peers.length === 0 && live.state.dirty)) {
        await atMost(this.saveLive(live));
      }
      await this.dropLive(live);
    } else {
      if (this.saving !== null) await this.saving;
      await this.save();
    }
    await this.journal.again(this.stand(this.inner.text));
    await this.journal.settled();
    if (!this.journal.kept) {
      this.closing = false;
      this.lookLater();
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
    if (live !== null) [this.revision, this.ahead] = [this.stand("").revision, true];
    this.live = null;
    this.end();
    if (live !== null) await live.session.abandon();
  }

  /** Writes down once more what the disk has not taken; whether it has everything now. */
  async written(): Promise<boolean> {
    await this.journal.settled();
    await this.journal.again(this.stand(this.inner.text));
    return this.journal.kept;
  }

  /** The same for a page that ended: once the disk has all of it, its name is let go. */
  keep(): Promise<boolean> {
    this.keeping ??= (async () => {
      const kept = await this.written();
      this.letGo();
      this.keeping = null;
      return kept;
    })();
    return this.keeping;
  }
  private keeping: Promise<boolean> | null = null;

  /** Its name among the writers stays taken while the disk lacks some of it: nobody takes up a part. */
  private letGo(): void {
    if (this.released || !this.journal.kept) return;
    this.released = true;
    this.parts.release();
  }
  private released = false;

  /** A page that ended before a disk took it, for the same person's next opening of it. */
  get left(): Orphan {
    const { head, unsent, latest, pendingCleanup } = this.journal;
    let releasedInherited = false;
    return {
      head: { ...head, within: latest, erased: {} },
      text: { ...this.stand(this.inner.text), id: head.id },
      acts: unsent.map((one) => ({ journal: head.id, ...one })),
      gone: pendingCleanup.gone,
      move: pendingCleanup.move,
      // Called once somebody has all of it on disk (releasing this lock and every inherited ancestor lock).
      release: () => {
        if (!this.released) this.parts.release();
        this.released = true;
        if (!releasedInherited) {
          releasedInherited = true;
          for (const done of pendingCleanup.written) done();
        }
      },
    };
  }

  private end(): void {
    this.closed = true;
    this.closing = true;
    for (const timer of [this.saveTimer, this.settleTimer, this.lookTimer]) {
      if (timer !== null) clearTimeout(timer);
    }
    this.saveTimer = null;
    this.settleTimer = null;
    this.lookTimer = null;
    document.removeEventListener("visibilitychange", this.onVisibility);
    window.removeEventListener("focus", this.onFocus);
    window.removeEventListener("pagehide", this.onHidden);
    window.removeEventListener("online", this.onOnline);
    this.stopDomains?.();
    this.stopDomains = null;
    this.unfollow?.();
    if (this.linkGone !== null) clearTimeout(this.linkGone);
    this.pictures.close();
    this.tell();
    this.listeners.clear();
    void this.journal.settled().then(() => this.letGo());
  }
}

const isEntryGone = (code: string | null): boolean =>
  code === "files_live.entry_deleted" || code === "files_live.entry_not_found";

/** Whether `text` has letters left of an element that it has no more: of its id, or of a stretch of its line. */
function hasPieces(text: string, element: PageElement): boolean {
  if (hasTraces(text, element.id)) return true;
  const path = /\bd="([^"]*)"/.exec(writeElement(element))?.[1] ?? "";
  for (let at = 0; at + PIECE <= path.length; at += PIECE) {
    if (text.includes(path.slice(at, at + PIECE))) return true;
  }
  return false;
}
/** So many letters of one path are in no other. */
const PIECE = 24;

const NOTHING_TOLD: Told = { holds: null, opening: null };

/** So long a page that closes waits for a core that does not answer. */
const LEAVE_PATIENCE_MS = 5_000;
async function atMost(work: Promise<unknown>): Promise<void> {
  let timer: ReturnType<typeof setTimeout> | undefined;
  await Promise.race([
    work,
    new Promise<void>((resolve) => {
      timer = setTimeout(resolve, LEAVE_PATIENCE_MS);
    }),
  ]).finally(() => clearTimeout(timer));
}

/** Whether an act did nothing but put something new on the page. */
const onlyAdds = ({ elements, rows, meta }: PageAct): boolean =>
  meta === undefined &&
  (rows?.removed.length ?? 0) === 0 &&
  elements.every(({ before, after }) => before === null && after !== null);

/** How the file of a page with this title is called, `null` where nothing of it can stand in a name. */
const fileOf = (title: string): string | null => {
  const name = safeName(title);
  return name === null ? null : `${name}${PAGE_SUFFIX}`;
};
const nameOf = (path: string): string => path.slice(path.lastIndexOf("/") + 1);
const folderOf = (path: string): string => path.slice(0, Math.max(0, path.lastIndexOf("/")));
