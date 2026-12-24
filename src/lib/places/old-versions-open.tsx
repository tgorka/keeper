/**
 * The page of one drive's old versions (graph-modules E09 S5, D-97): the module's fill of `node/open/v1`, in
 * the frame every module opens in (`node-open.tsx`). A chunk of its own, which comes with the press.
 *
 * It starts the one act of keeper that nothing undoes, so it is the plainest page: the numbers first, then
 * the setting and whose it is, then the versions, and the button last. The button asks the server anew and
 * then asks the person once, with the number, the size and the setting it just heard; the start is sent for
 * that setting and no other. Where the setting moved meanwhile, before the question or after it, nothing is
 * started, the new list stands there, and it is not tried again by itself.
 */
import {
  type KeyboardEvent,
  type ReactNode,
  useCallback,
  useEffect,
  useId,
  useLayoutEffect,
  useRef,
  useState,
} from "react";
import { Button } from "@/components/ui/button";
import { Label } from "@/components/ui/label";
import { RadioGroup, RadioGroupItem } from "@/components/ui/radio-group";
import type { NodeSlotProps } from "@/lib/contributions/nodes";
import { coreClient, isCoreError } from "@/lib/core";
import type { OldFileVersion, OldVersionsAnswer } from "@/lib/core/gen/operations";
import { countLabel } from "@/lib/count-label";
import { logFailure } from "@/lib/failure";
import { formatFileSize } from "@/lib/file-size";
import type { OldVersionsKeepVm } from "@/lib/ipc/gen/OldVersionsKeepVm";
import { meantForAnother } from "@/lib/stores/proposed-drafts";
import {
  type DriveVersions,
  dayOf,
  daysWords,
  dueWords,
  folderWords,
  goesBy,
  keepsWords,
  keepVersions,
  oldVersionsPage,
  readDrive,
  readVersions,
  scopeWords,
  sumWords,
  VERSIONS_UNREAD,
  whyFixed,
} from "./old-versions-read";
import { polled } from "./signals";

/** How many versions one page of the list holds. */
export const LISTED = 50;
/** The server removes in its own time: how often the page looks whether it did, while it is open. */
export const SWEPT_EVERY_MS = 60_000;
/** And whether it has the person's own change of the setting. */
export const SETTLES_EVERY_MS = 5_000;

export const REMOVE_LABEL = "Remove old versions";
export const KEEP_LABEL = "Keep them";
export const MORE_LABEL = "Show more";
export const TRY_LABEL = "I am now, try again";
export const STARTED_SENTENCE =
  "Started. The server removes what is due within the hour, and this page says so once it did.";
/** What is left of it: a version may have got a name meanwhile, so it is not said to be removed. */
export const SWEPT_SENTENCE = "Nothing of this drive is due any more.";
export const STARTED_BEFORE = "The removal was started already.";
export const MOVED_SENTENCE =
  "The setting of this drive was changed meanwhile, so nothing was started. This is the list by the setting it has now.";
/** What was asked about is not so any more. */
export const GREW_SENTENCE =
  "What may go changed since the question, so nothing was started. This is the question for what may go now.";
export const NOT_HEARD =
  "The server was asked once more and did not say what may go, so nothing was started.";
/** Until the server has the person's own change it lists, and would remove, by the setting before it. */
export const UNSETTLED =
  "Your change of the setting is not with the server yet. The removal can be started once it is.";
export const START_AWAY = "The server cannot be reached, so nothing was started.";
export const START_UNANSWERED =
  "The server did not answer, so keeper cannot say whether the removal was started. This page says so once it can be read again.";
export const START_FORBIDDEN =
  "Only an owner of this drive starts the removal, and the server says you are none. Nothing was started.";
export const START_REFUSED = "The server did not take it, so nothing was started.";
export const NOTHING_DUE = "Nothing is due yet, so there is nothing to remove.";
const GOES_ON =
  "The removal is started. The server removes what is due, and later what becomes due by the same setting. Keep old versions for ever to stop it.";
const NOT_STARTED =
  "Nothing is removed before an owner of this drive starts it. A setting that covers more has to be started anew.";
const NOBODYS = "nobody set anything for this drive or for the organisation.";
const NOT_OWNER = "Only an owner of this drive changes this or starts the removal.";
const DAYS_FROM =
  "The days run from when a newer version replaced the old one, and never before it was listed here. Moving the file or a stricter setting begins them anew.";
const NOTES = [
  "A version with a name is not in this list and stays. Take its name away, and it is listed for all its days before it may go.",
  "The current version of a file, files under files/legal and files/records, and deleted files are not touched.",
];
const FOLDER_NOTE = "The days of a folder are only for what its connection brought there.";
const GONE = "This drive is not on this device any more.";
const NO_FILE = "A file this device does not have yet";

const log = logFailure("places.versions.page");

/** What the person is asked about: as the server said it a moment ago, and as it will be sent. */
type Asked = Required<Pick<OldVersionsAnswer, "due">> & {
  setting: NonNullable<OldVersionsAnswer["setting"]>;
};

const keepOf = ({ keep_days: keepDays, scope }: Asked["setting"]): OldVersionsKeepVm => ({
  keepDays,
  scope,
});

/** The setting in full words, its folders too: what is started is all of it. */
export function settingInWords(setting: Asked["setting"]): string {
  const folders = (setting.folders ?? []).map(folderWords);
  return [keepsWords(keepOf(setting)), ...folders].join("; ");
}

/** The question: how many, how large, and that nothing brings them back. */
export const questionOf = ({ due }: Pick<Asked, "due">): string =>
  `Remove ${sumWords(due)}, from this drive? They cannot be brought back in keeper. Named versions stay.`;

const isLike = (...pair: [unknown, unknown]): boolean =>
  JSON.stringify(pair[0]) === JSON.stringify(pair[1]);

/** Whether two answers are of one list; what is started goes by its setting. */
const isSame = (a: OldVersionsAnswer, b: OldVersionsAnswer): boolean =>
  isLike([a.setting, a.state], [b.setting, b.state]);

/** All of a drive that the page says, but for the list itself. */
const toldOf = ({ setting, said, failed }: DriveVersions) => [
  setting,
  said && [said.setting, said.layer, said.state, said.due, said.waiting],
  failed,
];

/** Why it was not started, in a sentence; what nobody can say is said to be so. */
function unstarted(raw: unknown): string {
  if (!isCoreError(raw)) return START_UNANSWERED;
  if (raw.reason === "offline") return START_AWAY;
  if (raw.reason === "forbidden") return START_FORBIDDEN;
  return raw.code === "REFUSED" ? START_REFUSED : START_UNANSWERED;
}

const keyOf = ({ entry_id: entry, revision }: OldFileVersion) => `${entry}/${revision}`;

// ── Its parts ────────────────────────────────────────────────────────────────────────────────

function Says({ role = "status", children }: { role?: "status" | "alert"; children: ReactNode }) {
  return (
    <p role={role} className="text-sm text-muted-foreground">
      {children}
    </p>
  );
}

function Figure({ of, sum, says }: { of: string; sum: OldVersionsAnswer["due"]; says: string }) {
  return (
    <div className="min-w-0 rounded-md border px-3 py-2">
      <dt className="text-meta text-muted-foreground">{of}</dt>
      <dd className="flex flex-wrap items-baseline gap-x-2">
        <span className="text-display tabular-nums">{sum.count.toLocaleString()}</span>
        <span className="text-title tabular-nums">{formatFileSize(sum.bytes)}</span>
      </dd>
      <dd className="text-meta text-muted-foreground">{says}</dd>
    </div>
  );
}

function Choice<T extends string>({
  label,
  value,
  options,
  off,
  onChoose,
}: {
  label: string;
  value: T;
  options: readonly { id: T; label: string }[];
  off: boolean;
  onChoose(id: T): void;
}) {
  const id = useId();
  return (
    <div className="flex min-w-0 flex-col gap-1.5">
      <span id={id} className="text-xs text-muted-foreground">
        {label}
      </span>
      <RadioGroup
        aria-labelledby={id}
        value={value}
        disabled={off}
        onValueChange={(next) => onChoose(next as T)}
        className="flex flex-wrap gap-x-5 gap-y-2"
      >
        {options.map((option) => (
          <span key={option.id} className="flex items-center gap-2">
            <RadioGroupItem id={`${id}-${option.id}`} value={option.id} />
            <Label htmlFor={`${id}-${option.id}`} className="font-normal">
              {option.label}
            </Label>
          </span>
        ))}
      </RadioGroup>
    </div>
  );
}

/** Which days, of which files, whose word that is, and who may change it. */
function Setting({
  drive,
  why,
  busy,
  onKeep,
  onTry,
}: {
  drive: DriveVersions;
  /** Why this person changes nothing here, in a sentence; `null`: they may. */
  why: string | null;
  busy: boolean;
  onKeep(keep: OldVersionsKeepVm): void;
  /** The server said once that they are no owner: they may be one now. */
  onTry?: () => void;
}) {
  const { setting, said } = drive;
  const { keeps, layer, trouble } = goesBy(drive);
  const folders = said?.setting?.folders ?? [];
  const nobodys = trouble === null && (said === null ? setting?.layer : said.layer) == null;
  // For ever is for ever: a folder's own days count for nothing then.
  const on = keeps !== null && keeps.keepDays > 0;
  const now = setting?.keeps ?? null;
  const keepDays = now?.keepDays ?? 0;
  const scope = now?.scope ?? setting?.offered.scope ?? "media";
  return (
    <section aria-label="The setting" className="flex min-w-0 flex-col gap-3">
      <h3 className="text-title">The setting</h3>
      {trouble !== null ? (
        <p>{trouble}</p>
      ) : (
        <p>
          {keepsWords(keeps)}: {nobodys ? NOBODYS : `${layer} setting.`}{" "}
          {on && <span className="text-muted-foreground">{DAYS_FROM}</span>}
        </p>
      )}
      {on && folders.length > 0 && (
        <div className="flex flex-col gap-1">
          <ul aria-label="Folders with days of their own" className="flex flex-col gap-0.5">
            {folders.map((folder) => (
              <li key={folder.path} className="break-words">
                {folderWords(folder)}
              </li>
            ))}
          </ul>
          <p className="text-meta text-muted-foreground">{FOLDER_NOTE}</p>
        </div>
      )}
      {why !== null ? (
        // Of a server that is too old the sentence above says it already.
        why !== trouble && (
          <div className="flex flex-wrap items-center gap-2">
            <p data-who-may="">{why}</p>
            {onTry !== undefined && (
              <Button type="button" size="sm" variant="ghost" onClick={onTry}>
                {TRY_LABEL}
              </Button>
            )}
          </div>
        )
      ) : (
        <>
          <Choice
            label="Keep a replaced version for"
            value={now === null && trouble !== null ? "" : String(keepDays)}
            options={(setting?.choices ?? []).map((one) => ({
              id: String(one),
              label: daysWords(one),
            }))}
            off={busy}
            onChoose={(id) => onKeep({ keepDays: Number(id), scope })}
          />
          {keepDays > 0 && (
            <Choice
              label="Of which files"
              value={scope}
              options={(["media", "all"] as const).map((id) => ({ id, label: scopeWords(id) }))}
              off={busy}
              onChoose={(id) => onKeep({ keepDays, scope: id })}
            />
          )}
          {now === null && setting !== null && (
            <p className="text-meta text-muted-foreground">
              keeper suggests {keepsWords(setting.offered)}. A choice here is this drive's own and
              removes nothing.
            </p>
          )}
        </>
      )}
      {setting?.said != null && <Says>{setting.said}</Says>}
    </section>
  );
}

function VersionRows({
  title,
  versions,
  now,
  drives,
}: {
  title: string;
  versions: readonly OldFileVersion[];
  /** The server's time. */
  now: number;
  /** The domain has several drives, so a row says which. */
  drives: boolean;
}) {
  const id = useId();
  if (versions.length === 0) return null;
  return (
    <section aria-labelledby={id} className="flex min-w-0 flex-col gap-1">
      <h4 id={id} className="text-sm font-medium">
        {title}
      </h4>
      <ol className="divide-y rounded-md border">
        {versions.map((version) => {
          const { path, drive, size, due, replaced_at_ms: replaced } = version;
          const name = path?.split("/").pop() ?? NO_FILE;
          const folder = path?.split("/").slice(0, -1).join("/") ?? "";
          const where = [drives ? drive : null, folder].filter(Boolean).join(", ");
          return (
            <li key={keyOf(version)} className="flex items-baseline gap-3 px-3 py-1.5">
              <span className="min-w-0 flex-1">
                <span className="block break-words">{name}</span>
                <span className="block text-meta break-words text-muted-foreground">
                  {where !== "" && `${where} · `}replaced {dayOf(replaced)}
                  {!due && ` · due ${dueWords(version, now)}`}
                </span>
              </span>
              <span className="shrink-0 tabular-nums">{formatFileSize(size)}</span>
            </li>
          );
        })}
      </ol>
    </section>
  );
}

// ── The page ─────────────────────────────────────────────────────────────────────────────────

export function OldVersionsOpen({ opened }: Partial<NodeSlotProps>) {
  const domain = opened?.id ?? "";
  /** `undefined` until it was read, `null` for a drive that is not here any more. */
  const [drive, setDrive] = useState<DriveVersions | null | undefined>(undefined);
  const [rows, setRows] = useState<readonly OldFileVersion[]>([]);
  const [next, setNext] = useState<string | null>(null);
  const [notice, setNotice] = useState<string | null>(null);
  const [asked, setAsked] = useState<Asked | null>(null);
  const [busy, setBusy] = useState<"look" | "start" | "keep" | "more" | null>(null);
  /** The server refused their start: they are no owner of this drive. */
  const [noOwner, setNoOwner] = useState(false);
  /** They try in spite of what the server said of them once. */
  const [trying, setTrying] = useState(false);
  /** When the question came up. Its answer stands where the button was that asked for it. */
  const askedAt = useRef(0);
  const turn = useRef(0);
  const question = useRef<HTMLDivElement>(null);
  const start = useRef<HTMLButtonElement>(null);
  const page = useRef<HTMLElement>(null);
  const questionId = useId();

  const show = useCallback((found: DriveVersions | null) => {
    setDrive(found);
    setRows(found?.said?.versions ?? []);
    setNext(found?.said?.next ?? null);
  }, []);

  /** Reads the drive and the first of its list; `undefined` once a later reading overtook this one. */
  const read = useCallback(async (): Promise<DriveVersions | null | undefined> => {
    turn.current += 1;
    const mine = turn.current;
    const found = await readDrive(domain, LISTED).catch((raw: unknown) => {
      log(raw);
      return { domain, server: "", setting: null, said: null, failed: VERSIONS_UNREAD };
    });
    if (mine !== turn.current) return undefined;
    show(found);
    return found;
  }, [domain, show]);
  useEffect(() => {
    void read();
    return () => {
      turn.current += 1;
    };
  }, [read]);

  // The button that was pressed is gone: the question is heard, and its answers are next.
  useLayoutEffect(() => {
    if (asked !== null) question.current?.focus();
  }, [asked]);

  const said = drive?.said ?? null;
  const setting = drive?.setting ?? null;

  const going = said?.state === "started" && said.due.count > 0;
  const unsettled = setting?.waits === true;
  const every = unsettled ? SETTLES_EVERY_MS : going ? SWEPT_EVERY_MS : null;
  useEffect(() => {
    if (every === null || drive == null) return;
    const look = async () => {
      const mine = turn.current;
      const found = await readDrive(domain, LISTED).catch((raw: unknown) => {
        log(raw);
        return null;
      });
      if (mine !== turn.current || found === null) return;
      // Nobody asked for it, so what was read stands: where the server is away now, and as far as the
      // list was read where nothing is new.
      if (found.said === null && drive.said !== null) return;
      if (isLike(toldOf(found), toldOf(drive))) return;
      turn.current += 1;
      show(found);
      if (going && found.said !== null) {
        const same = drive.said !== null && isSame(found.said, drive.said);
        if (!same) setNotice(null);
        else if (found.said.due.count === 0) setNotice(SWEPT_SENTENCE);
      }
      void readVersions();
    };
    return polled(null, every, look, () => {});
  }, [every, going, drive, domain, show]);

  const more = async () => {
    if (drive == null || said === null || next === null) return;
    const mine = turn.current;
    setBusy("more");
    try {
      const answer = await oldVersionsPage(drive, { after: next, limit: LISTED });
      if (mine !== turn.current) return;
      if (!isSame(answer, said)) {
        // These are of another list, and so was a question that is still open.
        const now = (await read())?.said;
        setAsked(null);
        if (now != null && !isLike(now.setting, said.setting)) setNotice(MOVED_SENTENCE);
        return;
      }
      setRows((had) => {
        const known = new Set(had.map(keyOf));
        return [...had, ...answer.versions.filter((one) => !known.has(keyOf(one)))];
      });
      setNext(answer.next ?? null);
    } catch (raw) {
      log(raw);
      if (mine === turn.current) setNotice(VERSIONS_UNREAD);
    } finally {
      setBusy(null);
    }
  };

  const keep = async (wanted: OldVersionsKeepVm) => {
    if (drive == null || busy !== null) return;
    setBusy("keep");
    setAsked(null);
    setNotice(null);
    const { refused } = await keepVersions(drive, wanted);
    const now = await read();
    void readVersions();
    setTrying(false);
    // That they may not is said beside the setting then.
    setNotice(refused === now?.setting?.fixed ? null : refused);
    setBusy(null);
  };

  /**
   * What the server says right before a question or a start, held against `before`: the setting the person
   * saw and, once they were asked, how much. `true`: it is so still. Else the reason stands there, and what
   * may be asked about now is asked anew.
   */
  const isStill = (
    found: DriveVersions | null | undefined,
    before: { setting: OldVersionsAnswer["setting"]; due?: OldVersionsAnswer["due"] },
  ): boolean => {
    const now = found?.said;
    const because = (why: string | null): false => {
      setAsked(null);
      setNotice(why);
      // The answer that was pressed is gone.
      if (before.due !== undefined) page.current?.focus();
      return false;
    };
    // Read by nobody any more, or the page says itself why the server was not heard.
    if (now == null) return because(before.due === undefined ? null : NOT_HEARD);
    if (!isLike(now.setting, before.setting)) return because(MOVED_SENTENCE);
    if (now.state !== "listed") return because(STARTED_BEFORE);
    // The page says itself that nothing is due, or that their own change is on its way.
    if (now.setting == null || now.due.count === 0 || found?.setting?.waits === true) {
      return because(null);
    }
    if (isLike(now.due, before.due)) return true;
    setAsked({ due: now.due, setting: now.setting });
    askedAt.current = Date.now();
    if (before.due !== undefined) setNotice(GREW_SENTENCE);
    return false;
  };

  /** The press of the button: what would go is asked of the server anew, and then of the person. */
  const ask = async () => {
    if (said === null || busy !== null) return;
    setBusy("look");
    setNotice(null);
    isStill(await read(), { setting: said.setting });
    setBusy(null);
  };

  const close = () => {
    setAsked(null);
    setNotice(null);
    requestAnimationFrame(() => start.current?.focus());
  };

  /**
   * One question, one command: for the setting that stood in the question, and never again by itself. A
   * question may stand for long, so the server is asked once more whether it is still that much.
   */
  const remove = async () => {
    if (drive == null || asked === null || busy !== null) return;
    // The second of two quick clicks was for the button that stood here before.
    if (meantForAnother(askedAt.current)) return;
    setBusy("start");
    setNotice(null);
    if (!isStill(await read(), asked)) {
      setBusy(null);
      return;
    }
    let outcome: string;
    try {
      const target = { server: drive.server, domain };
      const answer = await coreClient().call("files.start_removal", {
        target,
        setting: asked.setting,
      });
      outcome = answer.outcome === "started" ? STARTED_SENTENCE : MOVED_SENTENCE;
    } catch (raw) {
      log(raw);
      outcome = unstarted(raw);
      if (outcome === START_FORBIDDEN) setNoOwner(true);
    }
    setAsked(null);
    const now = (await read())?.said;
    void readVersions();
    // It arrived, though its answer did not.
    const arrived = now?.state === "started" && isLike(now.setting, asked.setting);
    setNotice(outcome === START_UNANSWERED && arrived ? STARTED_SENTENCE : outcome);
    setBusy(null);
    page.current?.focus();
  };

  if (drive === undefined || drive === null) {
    return (
      <div className="p-4 text-sm">
        <Says>{drive === null ? GONE : "Asking the server what may go…"}</Says>
      </div>
    );
  }

  const fixed = whyFixed(drive);
  const again = setting?.again === true && !noOwner;
  const why = again && trying ? null : (fixed ?? (noOwner ? NOT_OWNER : null));
  const several = new Set(rows.flatMap((one) => one.drive ?? [])).size > 1;
  const theirs = said !== null && said.state === "listed" && why === null;
  const waits = theirs && !unsettled;
  const now = said?.now_ms ?? 0;

  return (
    <div className="flex min-h-0 min-w-0 flex-1 flex-col text-sm">
      {/* Focused, it scrolls by the keys: a list may be all there is in it. */}
      <section
        ref={page}
        aria-label={opened?.title ?? "Old versions"}
        // biome-ignore lint/a11y/noNoninteractiveTabindex: what scrolls has to be reached by the keys.
        tabIndex={0}
        className="min-h-0 flex-1 overflow-auto outline-none focus-visible:ring-2 focus-visible:ring-ring focus-visible:ring-inset"
      >
        <div className="@container mx-auto flex max-w-3xl flex-col gap-6 p-4">
          {said !== null && said.state !== "off" && (
            <dl className="grid gap-3 @md:grid-cols-2">
              <Figure
                of="Due now"
                sum={said.due}
                says="old versions, and what their removal frees"
              />
              <Figure of="Waiting" sum={said.waiting} says="old versions whose days are not over" />
            </dl>
          )}
          {drive.failed !== null && (
            <div role="alert" className="flex flex-wrap items-center gap-2">
              <p>{drive.failed}</p>
              <Button type="button" size="sm" variant="outline" onClick={() => void read()}>
                Try again
              </Button>
            </div>
          )}
          {said?.state === "started" && <p>{GOES_ON}</p>}
          {said?.state === "listed" && <p>{NOT_STARTED}</p>}
          <Setting
            drive={drive}
            why={why}
            busy={busy !== null}
            onKeep={(wanted) => void keep(wanted)}
            onTry={again && !trying ? () => setTrying(true) : undefined}
          />
          {said !== null && said.state !== "off" && (
            <section aria-label="What may go" className="flex min-w-0 flex-col gap-3">
              <h3 className="text-title">What may go</h3>
              {rows.length === 0 && <p>No version of a file waits to go.</p>}
              <VersionRows
                title="Due now, the largest first"
                versions={rows.filter(({ due }) => due)}
                now={now}
                drives={several}
              />
              <VersionRows
                title="Waiting for their days"
                versions={rows.filter(({ due }) => !due)}
                now={now}
                drives={several}
              />
              {next !== null && (
                <Button
                  type="button"
                  size="sm"
                  variant="outline"
                  className="self-start"
                  disabled={busy !== null}
                  onClick={() => void more()}
                >
                  {MORE_LABEL}
                </Button>
              )}
              {NOTES.map((note) => (
                <p key={note} className="text-meta text-muted-foreground">
                  {note}
                </p>
              ))}
            </section>
          )}
        </div>
      </section>
      {/* Always there: a region is heard only when it stood before its words came. */}
      <div className="shrink-0 border-t bg-card">
        <div className="mx-auto flex max-w-3xl flex-col gap-2 px-4 py-3 empty:hidden">
          <div role="status" className="empty:hidden">
            {notice}
          </div>
          {theirs && unsettled && <p>{UNSETTLED}</p>}
          {waits && asked === null && said.due.count === 0 && <p>{NOTHING_DUE}</p>}
          {waits && asked === null && said.due.count > 0 && (
            <Button
              ref={start}
              type="button"
              variant="destructive"
              className="self-end"
              disabled={busy !== null}
              onClick={() => void ask()}
            >
              {busy === "look" ? "Asking the server…" : REMOVE_LABEL}
            </Button>
          )}
          {asked !== null && (
            // biome-ignore lint/a11y/useSemanticElements: a question with two answers, not a set of fields.
            <div
              ref={question}
              role="group"
              tabIndex={-1}
              aria-label={REMOVE_LABEL}
              aria-describedby={questionId}
              className="flex max-h-[45vh] flex-col gap-3 overflow-auto outline-none"
              onKeyDown={(event: KeyboardEvent) => {
                if (event.key !== "Escape" || busy !== null) return;
                // The question goes first, and only then the page.
                event.preventDefault();
                event.stopPropagation();
                close();
              }}
            >
              <div id={questionId} className="flex flex-col gap-1">
                <p className="text-title">{questionOf(asked)}</p>
                <p>
                  {several ? `The setting, for all drives of ${domain}` : "The setting"}:{" "}
                  {settingInWords(asked.setting)}. The server goes on by it, and later removes what
                  becomes due without asking again.
                </p>
              </div>
              <div className="flex flex-wrap justify-end gap-2">
                <Button type="button" variant="outline" disabled={busy !== null} onClick={close}>
                  {KEEP_LABEL}
                </Button>
                <Button
                  type="button"
                  variant="destructive"
                  disabled={busy !== null}
                  onClick={() => void remove()}
                >
                  {busy === "start"
                    ? "Starting…"
                    : `Remove ${countLabel(asked.due.count, { one: "old version", many: "old versions" })}`}
                </Button>
              </div>
            </div>
          )}
        </div>
      </div>
    </div>
  );
}
