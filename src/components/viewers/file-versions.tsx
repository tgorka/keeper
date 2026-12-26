/**
 * A file's versions (graph-modules E09 S1): one list for a file on the map, a file in the Files view
 * and a note of a drive. Rust says what a version is and whose (`files.versions`), which lines differ
 * between two (`files.compare`), and what became of one put back (`files.restore`); this draws it. A name
 * somebody gave a version stands beside its time (S3, D-90), and is given there (`version-name.tsx`). The
 * row of a version whose content the server removed (S5, D-97) says so and when, and does nothing.
 *
 * It stands beside the file, never over it: the host draws {@link FileVersions} and, after it, the file,
 * and takes the file out of sight only while an older version or a comparison is shown in its place
 * ({@link FileVersionsProps.onShowing}). So a list that cannot be read leaves the file as it was.
 *
 * It loads with the press that opens it: its hosts import it lazily.
 */
import { RotateCcw, Tag, X } from "lucide-react";
import {
  type KeyboardEvent,
  type MouseEvent,
  type ReactNode,
  useCallback,
  useEffect,
  useId,
  useLayoutEffect,
  useRef,
  useState,
} from "react";
import { Button } from "@/components/ui/button";
import { Checkbox } from "@/components/ui/checkbox";
import { type CoreClient, coreClient, isCoreError } from "@/lib/core";
import type {
  CompareAnswer,
  ComparedLine,
  FileVersion,
  OutsideText,
  TextComparison,
  TextEnds,
} from "@/lib/core/gen/operations";
import { logFailure } from "@/lib/failure";
import { formatFileSize } from "@/lib/file-size";
import { cn } from "@/lib/utils";
import type { ViewerFile } from "@/lib/viewers";
import { type ComparedWords, SIDE_WORDS } from "./compared-words";
import { VersionBody } from "./version-body";
import { type NameEntry, otherNames, stillNamed, VersionNames } from "./version-name";

/** How many versions one page asks for, and the most it may. */
export const VERSIONS_PAGE = 50;
const VERSIONS_MOST = 100;

export const VERSIONS_LABEL = "Versions";
export const VERSIONS_CLOSE_LABEL = "Close versions";
export const VERSIONS_MORE_LABEL = "Older versions";
export const VERSION_NOW_LABEL = "Now";
export const VERSIONS_OUTSIDE_LABEL = "From outside";
export const VERSION_BACK_LABEL = "Back to the file";
export const VERSION_COMPARE_NOW_LABEL = "Compare with now";
export const VERSION_RESTORE_LABEL = "Restore this version";
export const VERSIONS_NAMED_LABEL = "Only named";
export const VERSIONS_NONE_NAMED = "No version of this file has a name yet.";
/** The second press is the one that writes. */
export const VERSION_RESTORE_CONFIRM = "Restore: press again";

export const VERSIONS_UNREACHABLE =
  "The server cannot be reached, so the versions of this file cannot be listed. The file stays open.";
export const VERSIONS_FORBIDDEN = "You may not see the versions of this file. The file stays open.";
export const VERSIONS_UNREADABLE = "keeper could not list the versions of this file.";
export const RESTORED_SENTENCE = "Restored as the newest version. All others are kept.";
export const RESTORE_CHANGED_SENTENCE =
  "This file has a newer version by now, so nothing was restored. It is the first of the list.";
export const RESTORE_UNSENT_SENTENCE =
  "This device has changes of this file that were not sent yet, so nothing was restored. Try again once they are sent.";
export const RESTORE_SAME_SENTENCE = "The file holds this content now.";
export const RESTORE_FAILED = "keeper could not restore this version.";
export const RESTORE_UNREACHABLE = "The server cannot be reached, so nothing was restored.";
export const RESTORE_UNANSWERED =
  "The server did not answer, so keeper cannot say whether this version was restored. The list says so once it does.";
export const RESTORE_GONE_SENTENCE =
  "The server no longer holds the content of this version, so it cannot be restored.";
/** The version's content went before somebody wanted it, and that nothing brings it back is the end of it. */
export const removedSentence = (atMs: number | null | undefined): string =>
  `The content of this version was removed${
    atMs == null ? "" : ` on ${removedDay(atMs)}`
  }, so it cannot be restored. Nothing brings it back in keeper.`;
export const RESTORE_FORBIDDEN_SENTENCE = "You may not change this file, so nothing was restored.";
export const COMPARE_UNREACHABLE =
  "The server cannot be reached, so these versions cannot be compared.";
export const COMPARE_FAILED = "keeper could not compare these versions.";
export const NAME_FAILED = "keeper could not change this name.";
export const NAME_UNREACHABLE =
  "keeper's map of this drive cannot be reached, so nothing was named.";
export const NOT_TEXT_SENTENCE = "This file is no text, so here is what is known of both versions.";
export const TOO_LARGE_SENTENCE =
  "This file is too large to compare line by line, so here is what is known of both versions.";

/** The file whose versions are shown. */
export interface VersionedFile {
  domain: string;
  /** The domain's server; asked for when the host does not know it. */
  server?: string;
  /** How the drive names it. */
  at: { entry: string } | { drive: string; path: string };
  /** What the viewer registry goes by: an older version opens in the viewer the file has now. */
  name: string;
  kind: ViewerFile["kind"];
}

export interface FileVersionsProps {
  file: VersionedFile;
  /** Whether a version may be put back here: where the file can be saved. */
  canRestore: boolean;
  /** Whether a version may be named here, where its drive takes names. */
  canName?: boolean;
  /** Why not at the moment, though it may be otherwise: unsaved text of the file. */
  restoreOff?: string | null;
  /** Counts the saves of the file made beside the list: each is a version it has to show. */
  saves?: number;
  /** Something stands in the file's place now, or no longer does. */
  onShowing?(showing: boolean): void;
  /**
   * The file holds something else than it did: a version was put back (`restored`), or another device
   * saved it. The host reads it again, and never over text that was not saved.
   */
  onAnother?(restored: boolean): void;
  onClose?(): void;
}

const CHANGES: Record<FileVersion["change"], string> = {
  created: "Created",
  changed: "Changed",
  reversed: "A change taken back",
  restored: "Restored",
};

/** What a version's maker is, where that is no person. */
const MAKERS: Record<string, string> = {
  agent: "agent",
  tool: "tool",
  import: "import",
  job: "job",
};

export function versionTime(version: FileVersion): string {
  return new Date(version.at_ms).toLocaleString(undefined, {
    dateStyle: "medium",
    timeStyle: "short",
  });
}

const removedDay = (atMs: number): string =>
  new Date(atMs).toLocaleDateString(undefined, { dateStyle: "medium" });

/** What the row of a removed version says; `null` while its content is there. */
export const versionRemoved = ({ removed_at_ms: at }: FileVersion): string | null =>
  at == null ? null : `Content removed on ${removedDay(at)}`;

/** The names a version was given, as one text; `null` without any. */
export const versionNames = ({ names }: FileVersion): string | null =>
  names === undefined || names.length === 0 ? null : names.map(({ name }) => name).join(", ");

/** What a version is called: its name before its time, where it has one. */
export function versionCalled(version: FileVersion): string {
  const names = versionNames(version);
  return names === null ? versionTime(version) : `${names} · ${versionTime(version)}`;
}

export function versionBy({ by, origin, approved_by }: FileVersion): string {
  const maker = MAKERS[origin ?? ""];
  const named = maker === undefined ? by : `${by} (${maker})`;
  return approved_by == null ? named : `${named}, approved by ${approved_by}`;
}

export const versionSize = (version: FileVersion): string =>
  version.size == null ? "size not known" : formatFileSize(version.size);

const ENDS: Record<TextEnds["lines"], string> = {
  none: "none",
  lf: "LF (Linux, macOS)",
  crlf: "CRLF (Windows)",
  cr: "CR",
  mixed: "mixed",
};

/** What differs in the line ends, which are no part of the lines shown. */
export function lineEndsSentence({ from_ends: from, to_ends: to }: TextComparison): string | null {
  const said: string[] = [];
  if (from.lines !== to.lines && from.lines !== "none" && to.lines !== "none") {
    said.push(`The line ends changed from ${ENDS[from.lines]} to ${ENDS[to.lines]}.`);
  }
  if (from.last !== to.last) {
    said.push(
      to.last ? "The last line has a line end now." : "The last line has no line end any more.",
    );
  }
  return said.length === 0 ? null : said.join(" ");
}

const lines = (count: number): string => `${count} ${count === 1 ? "line" : "lines"}`;

export function comparedSentence({ added, removed }: TextComparison): string {
  return added === 0 && removed === 0
    ? "No line differs."
    : `${lines(added)} added, ${lines(removed)} removed.`;
}

/** Why the list is not there, in a sentence. */
function unlisted(error: unknown): string {
  if (!isCoreError(error)) return VERSIONS_UNREADABLE;
  if (error.code === "UNAVAILABLE") return VERSIONS_UNREACHABLE;
  if (error.code === "REFUSED") return VERSIONS_FORBIDDEN;
  return VERSIONS_UNREADABLE;
}

/** Why a version was not put back, in a sentence. */
function unrestored(error: unknown): string {
  if (!isCoreError(error)) return RESTORE_FAILED;
  if (error.reason === "offline") return RESTORE_UNREACHABLE;
  if (error.code === "UNAVAILABLE") return RESTORE_UNANSWERED;
  // Rust's own sentence: the note stays its person's own writing (D-59).
  if (error.reason === "marked") return error.message;
  if (error.reason === "content_absent") return RESTORE_GONE_SENTENCE;
  return error.reason === "forbidden" ? RESTORE_FORBIDDEN_SENTENCE : RESTORE_FAILED;
}

async function targetOf(client: CoreClient, { server, domain }: VersionedFile) {
  if (server !== undefined) return { server, domain };
  const { domains } = await client.call("app.domains", {});
  const held = domains.find((one) => one.domain === domain);
  if (held === undefined) {
    throw { code: "UNAVAILABLE", reason: "not_held", message: "", retryable: true };
  }
  return { server: held.server, domain };
}

const entryOf = (entry: unknown): string =>
  typeof entry === "object" && entry !== null && "id" in entry ? String(entry.id) : "";

interface Listed {
  entryId: string;
  versions: FileVersion[];
  /** The texts from outside that stand or stood beside the file (D-95). */
  outside: readonly OutsideText[];
  next: string | null;
  newest: string | null;
  canName: boolean;
}

type Shown =
  | { kind: "file" }
  | { kind: "version"; revision: string }
  | { kind: "outside"; text: OutsideText }
  | { kind: "compared"; answer: CompareAnswer; words?: ComparedWords }
  | { kind: "comparing" }
  | { kind: "not-compared"; sentence: string };

const log = logFailure("files.versions");

export function FileVersions({
  file,
  canRestore,
  canName = true,
  restoreOff = null,
  saves = 0,
  onShowing,
  onAnother,
  onClose,
}: FileVersionsProps) {
  const [listed, setListed] = useState<Listed | null>(null);
  const [failure, setFailure] = useState<string | null>(null);
  const [reading, setReading] = useState(true);
  const [notice, setNotice] = useState<string | null>(null);
  const [ticked, setTicked] = useState<readonly string[]>([]);
  const [shown, setShown] = useState<Shown>({ kind: "file" });
  const [armed, setArmed] = useState(false);
  const [restoring, setRestoring] = useState(false);
  /** Only the versions that have a name are listed. */
  const [named, setNamed] = useState(false);
  /** The version whose name is being written, by its revision. */
  const [naming, setNaming] = useState<string | null>(null);
  const namingAt = useRef(naming);
  namingAt.current = naming;
  const sectionRef = useRef<HTMLElement>(null);
  const fileRef = useRef(file);
  fileRef.current = file;
  /** What was asked last: an answer to anything before it is no longer wanted. */
  const listing = useRef(0);
  /** The page asked for last: what is asked again when it did not come. */
  const page = useRef<string | undefined>(undefined);
  const comparing = useRef(0);
  const onlyNamed = useRef(false);
  /** The newest version somebody saw here, and what the file is called: known to a list of named ones too. */
  const [first, setFirst] = useState<FileVersion | null>(null);
  const key = JSON.stringify([file.domain, file.at]);

  /** Reads the page before `before`, or the first; `least` is how many versions that has to hold. */
  const read = useCallback(async (before?: string, least = VERSIONS_PAGE): Promise<void> => {
    const mine = ++listing.current;
    page.current = before;
    setReading(true);
    setFailure(null);
    try {
      const client = coreClient();
      const target = await targetOf(client, fileRef.current);
      const ask = (from: string | undefined, limit: number) =>
        client.call("files.versions", {
          target,
          ...fileRef.current.at,
          limit,
          ...(from === undefined ? {} : { before: from }),
          ...(onlyNamed.current ? { named: true } : {}),
        });
      const came = await ask(before, Math.min(least, VERSIONS_MOST));
      while (came.next != null && came.versions.length < least && listing.current === mine) {
        const more = await ask(came.next, VERSIONS_MOST);
        came.versions.push(...more.versions);
        came.next = more.next;
      }
      if (listing.current !== mine) return;
      const top = came.versions.find((one) => one.revision === came.newest);
      if (top !== undefined) setFirst(top);
      setListed((had) => {
        const older = before === undefined ? null : had;
        return {
          entryId: entryOf(came.entry),
          versions: older === null ? came.versions : [...older.versions, ...came.versions],
          outside: older === null ? (came.outside ?? []) : older.outside,
          next: came.next ?? null,
          // A restore is asked over the newest version somebody saw here, and an older page may know
          // of one that came since.
          newest: older === null ? (came.newest ?? null) : older.newest,
          canName: came.can_name,
        };
      });
    } catch (error: unknown) {
      if (listing.current !== mine) return;
      log(error);
      setFailure(unlisted(error));
    } finally {
      if (listing.current === mine) setReading(false);
    }
  }, []);

  const show = useCallback((next: Shown) => {
    comparing.current += 1;
    setArmed(false);
    setShown(next);
  }, []);

  // biome-ignore lint/correctness/useExhaustiveDependencies: another file is another list.
  useEffect(() => {
    setListed(null);
    setFirst(null);
    setNamed(false);
    onlyNamed.current = false;
    setNaming(null);
    setNotice(null);
    setTicked([]);
    show({ kind: "file" });
    void read();
    return () => {
      listing.current += 1;
      comparing.current += 1;
    };
  }, [key, read, show]);

  const listedSaves = useRef(saves);
  useEffect(() => {
    if (listedSaves.current === saves) return;
    listedSaves.current = saves;
    void read();
  }, [saves, read]);

  useEffect(() => sectionRef.current?.focus(), []);

  const known = (revision: string | null) =>
    listed?.versions.find((one) => one.revision === revision) ??
    (first !== null && first.revision === revision && revision === listed?.newest ? first : null);
  const versionShown = shown.kind === "version" ? known(shown.revision) : null;
  const newest = known(listed?.newest ?? null);
  /** Two of them have a content to compare. */
  const comparable = (listed?.versions.filter((one) => one.removed_at_ms == null).length ?? 0) > 1;

  // Before the next frame is drawn, or it would hold both, or neither.
  const showing = shown.kind === "version" ? versionShown !== null : shown.kind !== "file";
  useLayoutEffect(() => {
    onShowing?.(showing);
    return () => onShowing?.(false);
  }, [showing, onShowing]);

  const compare = async (pair: readonly string[]): Promise<void> => {
    // A revision is a number that only grows, so the older of the two has the lower one.
    const [to, from] = [...pair].sort((a, b) => Number(b) - Number(a));
    await compared({ from, to });
  };

  const compared = async (
    pair: { from: string; to: string; to_entry?: string },
    words?: ComparedWords,
  ): Promise<void> => {
    show({ kind: "comparing" });
    const mine = comparing.current;
    try {
      const client = coreClient();
      const target = await targetOf(client, fileRef.current);
      const answer = await client.call("files.compare", {
        target,
        ...fileRef.current.at,
        ...pair,
      });
      if (comparing.current === mine) setShown({ kind: "compared", answer, words });
    } catch (error: unknown) {
      if (comparing.current !== mine) return;
      log(error);
      const away = isCoreError(error) && error.code === "UNAVAILABLE";
      setShown({ kind: "not-compared", sentence: away ? COMPARE_UNREACHABLE : COMPARE_FAILED });
    }
  };

  const tick = (revision: string, on: boolean) => {
    // A third one takes the place of the one ticked first; one the list lost counts no more.
    const others = ticked.filter((other) => other !== revision && known(other) !== null);
    const next = on ? [...others, revision].slice(-2) : others;
    setTicked(next);
    if (next.length === 2) void compare(next);
    else if (shown.kind !== "version") show({ kind: "file" });
  };

  const pick = (revision: string) => {
    setTicked([]);
    show(revision === listed?.newest ? { kind: "file" } : { kind: "version", revision });
  };

  const back = () => {
    setTicked([]);
    show({ kind: "file" });
    sectionRef.current?.focus();
  };

  const restore = async (version: FileVersion): Promise<void> => {
    if (listed?.newest == null || restoring) return;
    if (!armed) {
      setArmed(true);
      setNotice(null);
      return;
    }
    const mine = key;
    const here = () => JSON.stringify([fileRef.current.domain, fileRef.current.at]) === mine;
    setRestoring(true);
    setArmed(false);
    let said: string;
    try {
      const client = coreClient();
      const target = await targetOf(client, fileRef.current);
      const { outcome, removed_at_ms: removedAt } = await client.call("files.restore", {
        target,
        ...fileRef.current.at,
        revision: version.revision,
        over: listed.newest,
      });
      said =
        outcome === "restored"
          ? RESTORED_SENTENCE
          : outcome === "changed"
            ? RESTORE_CHANGED_SENTENCE
            : outcome === "unsent"
              ? RESTORE_UNSENT_SENTENCE
              : outcome === "removed"
                ? removedSentence(removedAt)
                : RESTORE_SAME_SENTENCE;
      if (!here()) return;
      if (outcome === "restored" || outcome === "changed") onAnother?.(outcome === "restored");
    } catch (error: unknown) {
      log(error);
      said = unrestored(error);
      if (!here()) return;
    } finally {
      setRestoring(false);
    }
    setNotice(said);
    back();
    // Whatever became of it, the list says it.
    await read();
  };

  const narrow = (only: boolean) => {
    onlyNamed.current = only;
    setNamed(only);
    setNaming(null);
    setTicked([]);
    show({ kind: "file" });
    void read();
  };

  /** Reads again what is listed, as far down as it was: the version somebody names stays in sight. */
  const readAgain = () => read(undefined, Math.max(VERSIONS_PAGE, listed?.versions.length ?? 0));

  /** A name given, changed or taken away: why not, or `null` once it is so and the list says it. */
  const say = async (
    version: FileVersion,
    entry: NameEntry,
    name: string | null,
  ): Promise<string | null> => {
    /** Another version may be written at by now, or none: its form is not this one's to close. */
    const open = () => namingAt.current === version.revision;
    if (listed === null) return NAME_FAILED;
    const mine = key;
    const here = () => JSON.stringify([fileRef.current.domain, fileRef.current.at]) === mine;
    try {
      const client = coreClient();
      const target = await targetOf(client, fileRef.current);
      const answer = await client.call("graph.edit_version", {
        target,
        edit: {
          kind: "name",
          entry_id: listed.entryId,
          revision: entry.revision,
          ...(name === null ? {} : { name }),
        },
      });
      if (!here()) return null;
      // Whatever became of it, the list says it: another device may have named one meanwhile.
      if (!answer.ok) {
        void readAgain();
        if (!open()) setNotice(answer.sentence);
        return answer.sentence;
      }
      const waits = answer.kept && answer.sentence !== "Saved." ? ` ${answer.sentence}` : "";
      const others = otherNames(version, entry);
      const gone = others === null ? answer.note : stillNamed(others);
      const done = name === null ? (gone ?? "The name is gone.") : `Named “${name.trim()}”.`;
      setNotice(`${done}${waits}`);
      if (open()) {
        setNaming(null);
        sectionRef.current?.focus();
      }
      await readAgain();
      return null;
    } catch (error: unknown) {
      log(error);
      if (isCoreError(error) && error.code === "UNAVAILABLE") return NAME_UNREACHABLE;
      return NAME_FAILED;
    }
  };

  /** Escape leads back a step: from what stands in the file's place, then out of the list. */
  const onKeyDown = (event: KeyboardEvent) => {
    if (event.key !== "Escape" || event.defaultPrevented) return;
    if (!showing && onClose === undefined) return;
    event.preventDefault();
    event.stopPropagation();
    if (showing) back();
    else onClose?.();
  };

  return (
    <>
      <section
        ref={sectionRef}
        tabIndex={-1}
        aria-label={VERSIONS_LABEL}
        aria-busy={reading}
        data-slot="file-versions"
        onKeyDown={onKeyDown}
        className="flex max-h-72 min-h-0 w-full shrink-0 flex-col border-b bg-background text-foreground outline-none @2xl:max-h-none @2xl:w-72 @2xl:border-r @2xl:border-b-0"
      >
        <header className="flex min-h-10 shrink-0 items-center gap-2 border-b px-3 py-1">
          <h2 className="min-w-0 flex-1 truncate text-sm font-medium">{VERSIONS_LABEL}</h2>
          {canName && listed?.canName === true && (named || listed.versions.length > 1) && (
            <Button
              type="button"
              size="xs"
              variant={named ? "secondary" : "ghost"}
              aria-pressed={named}
              onClick={() => narrow(!named)}
            >
              {VERSIONS_NAMED_LABEL}
            </Button>
          )}
          {onClose !== undefined && (
            <Button
              type="button"
              size="icon-sm"
              variant="ghost"
              aria-label={VERSIONS_CLOSE_LABEL}
              onClick={onClose}
            >
              <X className="size-4" aria-hidden />
            </Button>
          )}
        </header>
        {notice !== null && (
          <p role="status" className="shrink-0 border-b px-3 py-2 text-xs text-muted-foreground">
            {notice}
          </p>
        )}
        {failure !== null && (
          <div role="alert" className="flex shrink-0 flex-col items-start gap-2 px-3 py-2 text-xs">
            <p>{failure}</p>
            <Button
              type="button"
              size="xs"
              variant="outline"
              onClick={() => void read(page.current)}
            >
              Try again
            </Button>
          </div>
        )}
        {listed === null && failure === null && (
          <p role="status" className="px-3 py-2 text-xs text-muted-foreground">
            Reading the versions…
          </p>
        )}
        {listed !== null && (
          <div className="min-h-0 flex-1 overflow-y-auto">
            {named && listed.versions.length === 0 && (
              <p className="px-3 pt-2 text-meta text-muted-foreground">{VERSIONS_NONE_NAMED}</p>
            )}
            {comparable && (
              <p className="px-3 pt-2 text-meta text-muted-foreground">
                Press one to read it, tick two to compare them.
              </p>
            )}
            <ol className="flex flex-col py-1">
              {listed.versions.map((version) => (
                <VersionRow
                  key={version.revision}
                  version={version}
                  now={version.revision === listed.newest}
                  current={
                    versionShown === null
                      ? !showing && version.revision === listed.newest
                      : versionShown.revision === version.revision
                  }
                  ticked={ticked.includes(version.revision)}
                  tickable={comparable}
                  onPick={() => pick(version.revision)}
                  onTick={(on) => tick(version.revision, on)}
                  onName={
                    canName && listed.canName
                      ? () => setNaming((at) => (at === version.revision ? null : version.revision))
                      : undefined
                  }
                  naming={
                    naming === version.revision && (
                      <VersionNames
                        version={version}
                        now={version.revision === listed.newest}
                        onSay={(entry, name) => say(version, entry, name)}
                        onClose={() => {
                          setNaming(null);
                          sectionRef.current?.focus();
                        }}
                      />
                    )
                  }
                />
              ))}
            </ol>
            {listed.outside.length > 0 && (
              <OutsideTexts
                texts={listed.outside}
                shown={shown.kind === "outside" ? shown.text : null}
                onPick={(text) => {
                  setTicked([]);
                  show({ kind: "outside", text });
                }}
              />
            )}
            {listed.next !== null && (
              <div className="px-3 pb-3">
                <Button
                  type="button"
                  size="sm"
                  variant="outline"
                  className="w-full"
                  disabled={reading}
                  onClick={() => void read(listed.next ?? undefined)}
                >
                  {VERSIONS_MORE_LABEL}
                </Button>
              </div>
            )}
          </div>
        )}
      </section>
      {versionShown !== null && listed !== null && (
        <Stand
          label={`The version of ${versionTime(versionShown)}`}
          title={versionCalled(versionShown)}
          said="An older version, read only"
          onBack={back}
          onKeyDown={onKeyDown}
          acts={
            <>
              {newest !== null && (
                <Button
                  type="button"
                  size="sm"
                  variant="ghost"
                  onClick={() => {
                    const pair = [newest.revision, versionShown.revision];
                    setTicked(pair);
                    void compare(pair);
                    // The button goes with the version it stood over.
                    sectionRef.current?.focus();
                  }}
                >
                  {VERSION_COMPARE_NOW_LABEL}
                </Button>
              )}
              {canRestore && (
                <RestoreButton
                  armed={armed}
                  off={
                    newest?.content_id === versionShown.content_id
                      ? RESTORE_SAME_SENTENCE
                      : restoreOff
                  }
                  busy={restoring}
                  onPress={() => void restore(versionShown)}
                />
              )}
            </>
          }
        >
          <VersionBody
            key={versionShown.content_id}
            domain={file.domain}
            entryId={listed.entryId}
            name={file.name}
            kind={file.kind}
            version={versionShown}
          />
        </Stand>
      )}
      {shown.kind === "outside" && (
        <Stand
          label={`The outside text of ${versionTime(shown.text.version)}`}
          title={versionTime(shown.text.version)}
          said="A text from outside, read only"
          onBack={back}
          onKeyDown={onKeyDown}
          acts={
            newest !== null && (
              <Button
                type="button"
                size="sm"
                variant="ghost"
                onClick={() => {
                  const { entry_id: to_entry, version } = shown.text;
                  void compared(
                    { from: newest.revision, to: version.revision, to_entry },
                    SIDE_WORDS,
                  );
                  sectionRef.current?.focus();
                }}
              >
                {VERSION_COMPARE_NOW_LABEL}
              </Button>
            )
          }
        >
          <VersionBody
            key={shown.text.version.content_id}
            domain={file.domain}
            entryId={shown.text.entry_id}
            name={file.name}
            kind={file.kind}
            version={shown.text.version}
          />
        </Stand>
      )}
      {shown.kind !== "file" && shown.kind !== "version" && shown.kind !== "outside" && (
        <Stand
          label="Two versions compared"
          title={
            shown.kind === "compared"
              ? (shown.words?.title ??
                `${versionCalled(shown.answer.from)} → ${versionCalled(shown.answer.to)}`)
              : "Two versions"
          }
          onBack={back}
          onKeyDown={onKeyDown}
        >
          {shown.kind === "compared" ? (
            <Compared answer={shown.answer} words={shown.words} />
          ) : shown.kind === "comparing" ? (
            <p role="status" className="px-3 py-2 text-xs text-muted-foreground">
              Bringing both versions to this device…
            </p>
          ) : (
            <p role="alert" className="px-3 py-2 text-sm">
              {shown.sentence}
            </p>
          )}
        </Stand>
      )}
    </>
  );
}

/**
 * What a connection's runner put beside the file while it was changed on two sides: the text that is there
 * now, and those that stood there and that the file itself never held byte for byte (D-95). Which of them a
 * person chose is not told: a chosen one may come into the file with lines of the person's own.
 */
function OutsideTexts({
  texts,
  shown,
  onPick,
}: {
  texts: readonly OutsideText[];
  shown: OutsideText | null;
  onPick(text: OutsideText): void;
}) {
  const heading = useId();
  return (
    <section aria-labelledby={heading} className="border-t pt-2 pb-1">
      <h3 id={heading} className="px-3 text-meta text-muted-foreground">
        {VERSIONS_OUTSIDE_LABEL}
      </h3>
      <ol className="flex flex-col py-1">
        {texts.map((text) => (
          <li
            key={`${text.entry_id}/${text.version.revision}`}
            className={cn("px-3", text === shown && "bg-accent")}
          >
            <button
              type="button"
              aria-current={text === shown}
              className="w-full rounded-sm py-1.5 text-left outline-none focus-visible:ring-2 focus-visible:ring-ring"
              onClick={() => onPick(text)}
            >
              <span className="block text-xs tabular-nums">{versionTime(text.version)}</span>
              <span className="block text-meta break-words text-muted-foreground">
                {text.now ? "Beside the file now" : "Stood beside the file"} ·{" "}
                {versionSize(text.version)}
              </span>
            </button>
          </li>
        ))}
      </ol>
    </section>
  );
}

/**
 * One version: a name a person gave it stands beside its time, and its button gives one. One whose content
 * was removed keeps who made it, when and how large it was, and has nothing to press: there is nothing to
 * read, to compare or to restore, and a name would keep nothing.
 */
function VersionRow({
  version,
  now,
  current,
  ticked,
  tickable,
  onPick,
  onTick,
  onName,
  naming,
}: {
  version: FileVersion;
  now: boolean;
  current: boolean;
  ticked: boolean;
  tickable: boolean;
  onPick(): void;
  onTick(on: boolean): void;
  /** Absent where a version cannot have a name. */
  onName?(): void;
  /** Where its name is written, while it is. */
  naming: ReactNode;
}) {
  const time = versionTime(version);
  const names = versionNames(version);
  const removed = versionRemoved(version);
  const first = (
    <span className="flex flex-wrap items-baseline gap-x-2 text-xs">
      <span className="tabular-nums">{time}</span>
      {names !== null && <span className="max-w-full font-semibold break-words">{names}</span>}
      {now && <span className="font-medium text-primary">{VERSION_NOW_LABEL}</span>}
    </span>
  );
  const whose = (
    <span className="block text-meta break-words text-muted-foreground">
      {CHANGES[version.change]} · {versionBy(version)} · {versionSize(version)}
    </span>
  );
  if (removed !== null) {
    return (
      // In line with the others, whose words stand after a box to tick.
      <li data-removed="" className={cn("py-1.5 pr-3", tickable ? "pl-10" : "pl-3")}>
        {first}
        <span className="block text-meta">{removed}</span>
        {whose}
      </li>
    );
  }
  return (
    <li className={cn("flex flex-wrap items-start gap-x-3 px-3", current && "bg-accent")}>
      {tickable && (
        <Checkbox
          className="mt-2.5"
          checked={ticked}
          aria-label={`Compare the version of ${time}`}
          onCheckedChange={(on) => onTick(on === true)}
        />
      )}
      <button
        type="button"
        aria-current={current}
        className="min-w-0 flex-1 rounded-sm py-1.5 text-left outline-none focus-visible:ring-2 focus-visible:ring-ring"
        onClick={onPick}
      >
        {first}
        {whose}
      </button>
      {onName !== undefined && (
        <Button
          type="button"
          size="icon-xs"
          variant="ghost"
          className="mt-1.5"
          aria-expanded={naming !== false}
          aria-label={
            names === null
              ? `Name the version of ${time}`
              : `Change the name “${names}” of the version of ${time}`
          }
          onClick={onName}
        >
          <Tag className="size-3" aria-hidden />
        </Button>
      )}
      {naming !== false && <div className="w-full">{naming}</div>}
    </li>
  );
}

function RestoreButton({
  armed,
  off,
  busy,
  onPress,
}: {
  armed: boolean;
  off: string | null;
  busy: boolean;
  onPress(): void;
}) {
  const why = useId();
  return (
    <>
      <Button
        type="button"
        size="sm"
        variant={armed ? "default" : "outline"}
        disabled={busy || off !== null}
        aria-describedby={off === null ? undefined : why}
        onClick={onPress}
      >
        <RotateCcw className="size-3.5" aria-hidden />
        {busy ? "Restoring…" : armed ? VERSION_RESTORE_CONFIRM : VERSION_RESTORE_LABEL}
      </Button>
      {off !== null && (
        <span id={why} className="text-meta text-muted-foreground">
          {off}
        </span>
      )}
    </>
  );
}

/** What stands in the file's place, with the way back to it. */
function Stand({
  label,
  title,
  said,
  acts,
  onBack,
  onKeyDown,
  children,
}: {
  label: string;
  title: string;
  said?: string;
  acts?: ReactNode;
  onBack(): void;
  onKeyDown(event: KeyboardEvent): void;
  children: ReactNode;
}) {
  // A link in an old version leads nowhere by itself: the webview never navigates. A host that opens
  // links hears the click before this does.
  const onLink = (event: MouseEvent) => {
    // A page's own is behind a shadow root, which the target alone does not look into.
    const inside = event.nativeEvent.composedPath();
    if (inside.some((at) => at instanceof HTMLAnchorElement)) event.preventDefault();
  };
  return (
    <section
      aria-label={label}
      className="flex min-h-0 min-w-0 flex-1 flex-col bg-background text-foreground"
      onKeyDown={onKeyDown}
    >
      <header className="flex min-h-10 shrink-0 flex-wrap items-center gap-x-2 gap-y-1 border-b px-3 py-1">
        <div className="min-w-0 flex-1 basis-40">
          <h3 className="text-sm font-medium break-words tabular-nums">{title}</h3>
          {said !== undefined && <p className="text-meta text-muted-foreground">{said}</p>}
        </div>
        {acts}
        <Button type="button" size="sm" variant="ghost" onClick={onBack}>
          {VERSION_BACK_LABEL}
        </Button>
      </header>
      {/* What a file styles stays in here, away from the controls above it. */}
      <div
        className="isolate flex min-h-0 flex-1 flex-col overflow-auto [contain:layout_paint]"
        onClickCapture={onLink}
        onAuxClickCapture={onLink}
      >
        {children}
      </div>
    </section>
  );
}

const VERSION_WORDS: ComparedWords = {
  counted: comparedSentence,
  ends: lineEndsSentence,
  place: ({ from_line: from, to_line: to }) => `From line ${from}, now line ${to}`,
  spoken: { same: "", added: "Added: ", removed: "Removed: " },
  names: ["Older", "Newer"],
};

export function Compared({
  answer,
  words = VERSION_WORDS,
}: {
  answer: CompareAnswer;
  words?: ComparedWords;
}) {
  const { from, to, text, not_compared: why } = answer;
  if (text == null) {
    return (
      <div className="flex flex-col gap-3 p-3">
        <p className="text-sm">{why === "too_large" ? TOO_LARGE_SENTENCE : NOT_TEXT_SENTENCE}</p>
        <Facts from={from} to={to} names={words.names} />
      </div>
    );
  }
  const ends = words.ends(text);
  return (
    <div className="flex flex-col">
      <div className="flex flex-col gap-1 border-b px-3 py-2 text-xs last:border-b-0">
        <p>{words.counted(text)}</p>
        {ends !== null && <p>{ends}</p>}
        {text.cut && <p>More differs than is shown here.</p>}
      </div>
      {text.parts.map((part) => (
        <div
          key={`${part.from_line}-${part.to_line}`}
          className="border-b py-2 font-mono text-xs last:border-b-0"
        >
          <p className="px-3 pb-1 text-meta text-muted-foreground">{words.place(part)}</p>
          {numbered(part.lines, part.from_line, part.to_line).map(({ line, from, to }) => (
            <ComparedRow
              key={`${from ?? ""}/${to ?? ""}`}
              line={line}
              at={to ?? from ?? 0}
              spoken={words.spoken[line.change]}
            />
          ))}
        </div>
      ))}
    </div>
  );
}

/** Each line with its number in either text. */
function numbered(compared: readonly ComparedLine[], fromLine: number, toLine: number) {
  let [from, to] = [fromLine, toLine];
  return compared.map((line) => ({
    line,
    from: line.change === "added" ? null : from++,
    to: line.change === "removed" ? null : to++,
  }));
}

const SIGNS = { same: " ", added: "+", removed: "−" } as const;

function ComparedRow({ line, at, spoken }: { line: ComparedLine; at: number; spoken: string }) {
  return (
    <div
      data-change={line.change}
      className={cn(
        "flex gap-2 px-3",
        line.change === "added" && "bg-primary/15",
        line.change === "removed" && "bg-destructive/15",
      )}
    >
      <span
        className="w-10 shrink-0 text-right text-muted-foreground tabular-nums select-none"
        aria-hidden
      >
        {at}
      </span>
      <span className="w-3 shrink-0 select-none" aria-hidden>
        {SIGNS[line.change]}
      </span>
      <span className="min-w-0 flex-1 break-words whitespace-pre-wrap">
        <span className="sr-only">{spoken}</span>
        {line.text}
      </span>
    </div>
  );
}

function Facts({
  from,
  to,
  names: [older, newer],
}: {
  from: FileVersion;
  to: FileVersion;
  names: ComparedWords["names"];
}) {
  const named = versionNames(from) !== null || versionNames(to) !== null;
  const rows: [string, (version: FileVersion) => string][] = [
    ...(named
      ? [["Name", (one: FileVersion) => versionNames(one) ?? "none"] as [string, typeof versionBy]]
      : []),
    ["Time", versionTime],
    ["By", versionBy],
    ["Size", versionSize],
    ["Change", (version) => CHANGES[version.change]],
  ];
  return (
    <>
      <table className="w-full table-fixed text-left text-xs">
        <thead>
          <tr className="border-b">
            <th scope="col" className="w-16 py-1.5 pr-2 font-medium">
              <span className="sr-only">What</span>
            </th>
            <th scope="col" className="py-1.5 pr-2 font-medium">
              {older}
            </th>
            <th scope="col" className="py-1.5 font-medium">
              {newer}
            </th>
          </tr>
        </thead>
        <tbody>
          {rows.map(([name, of]) => (
            <tr key={name} className="border-b align-top last:border-b-0">
              <th scope="row" className="py-1.5 pr-2 font-normal text-muted-foreground">
                {name}
              </th>
              <td className="py-1.5 pr-2 break-words tabular-nums">{of(from)}</td>
              <td className="py-1.5 break-words tabular-nums">{of(to)}</td>
            </tr>
          ))}
        </tbody>
      </table>
      <p className="text-xs">
        {from.content_id === to.content_id
          ? "Both hold the same bytes."
          : "They hold different bytes."}
      </p>
    </>
  );
}
