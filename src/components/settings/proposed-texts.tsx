/**
 * Settings › Local socket › the texts a model proposed for the folders of the drives (graph-modules
 * E02 S3, D-85): where proposals are read and decided today, and the texts of one folder with one
 * press. A chunk of its own, loaded as somebody opens Settings there (`proposed-texts-later.tsx`).
 *
 * Which texts belong together, their order and every reason is Rust's (`keeper_graph::proposed_texts`);
 * this adds labels, the ticks and what became of each while this window is open. Nothing is folded away:
 * what a person approves stands on the page before they press.
 *
 * What was approved here can be taken back here, each by itself, until keeper's window closes.
 */
import { ChevronRight, FileText, Folder } from "lucide-react";
import { useCallback, useEffect, useId, useRef, useState } from "react";
import { useStore } from "zustand";
import { createStore } from "zustand/vanilla";
import { Button } from "@/components/ui/button";
import { Checkbox } from "@/components/ui/checkbox";
import { countLabel } from "@/lib/count-label";
import { logFailure } from "@/lib/failure";
import {
  type ProposedAt,
  proposedTextFate,
  proposedTextFolders,
  proposedTexts,
  proposedTextsDecide,
  proposedTextUndo,
} from "@/lib/ipc/client";
import type { ProposedFoldersVm } from "@/lib/ipc/gen/ProposedFoldersVm";
import type { ProposedLevel } from "@/lib/ipc/gen/ProposedLevel";
import type { ProposedTextVm } from "@/lib/ipc/gen/ProposedTextVm";
import type { ProposedWordsVm } from "@/lib/ipc/gen/ProposedWordsVm";
import type { TextDecidedVm } from "@/lib/ipc/gen/TextDecidedVm";
import type { TextFate } from "@/lib/ipc/gen/TextFate";
import { isIpcError } from "@/lib/panel-kinds";
import { askedTextsStore, refreshTexts, textsHeadingId } from "@/lib/stores/proposed-texts";
import { syncErrorMessage } from "@/lib/stores/sync";
import { cn } from "@/lib/utils";

export const TEXTS_TITLE = "Texts proposed for your folders";
export const TEXTS_NOTE =
  "A model wrote what each folder, and each thing in it, is. Nothing here counts before you approve it.";
export const TEXTS_ORDER =
  "What is in the folder stands first and the folder last: its own text was written from theirs.";
export const TEXTS_NONE = "No text waits for you.";
export const TEXTS_REFUSING =
  "What you refuse is not proposed again until what it was made from changes.";
const NOT_READ = "The proposed texts could not be read.";

const TEXTS = { one: "text", many: "texts" };

const LEVEL: Record<ProposedLevel, string> = {
  title: "Title",
  sentence: "In a sentence",
  overview: "Overview",
};

/** What became of a text, in a word. */
const FATE: Record<TextFate, string> = {
  approved: "Approved",
  refused: "Refused",
  open: "Still open",
  sent: "Sent",
  undone: "Undone",
};

const reports = {
  folders: logFailure("proposedTexts.folders"),
  read: logFailure("proposedTexts.read"),
  decide: logFailure("proposedTexts.decide"),
  undo: logFailure("proposedTexts.undo"),
  fate: logFailure("proposedTexts.fate"),
};

// ── What was decided while this window is open ─────────────────────────────────────────────────

export interface TextsFolder extends ProposedAt {
  title: string;
}

interface Decided {
  at: TextsFolder;
  text: ProposedTextVm;
  became: TextDecidedVm;
  /** The proposals of the folders whose own text was written from this one's sentence. */
  into: readonly string[];
}

interface Pressing {
  approve: boolean;
  done: number;
  of: number;
}

/**
 * Kept past the section: a press goes on when its folder is folded or Settings is left, what was
 * approved can still be taken back, and what was unticked stays so.
 */
interface TextsState {
  by: Readonly<Record<string, Decided>>;
  /** What a person unticked, by proposal. */
  left: Readonly<Record<string, boolean>>;
  /** The press on its way in each folder, and what the last one came to. */
  pressing: Readonly<Record<string, Pressing | undefined>>;
  said: Readonly<Record<string, { sentence: string; failed: boolean } | undefined>>;
  /** Moves with every press that ended: what waits is another then. */
  ended: number;
  /** Moves with every Approve, Refuse, or Undo so the River refreshes waiting counts and frames. */
  changed: number;
}

const NOTHING: TextsState = { by: {}, left: {}, pressing: {}, said: {}, ended: 0, changed: 0 };
const textsStore = createStore<TextsState>(() => NOTHING);

function notifyChanged(): void {
  textsStore.setState(({ changed }) => ({ changed: changed + 1 }));
  void refreshTexts();
}

const keyOf = ({ server, domain, folder }: ProposedAt) => JSON.stringify([server, domain, folder]);

function became(of: Omit<Decided, "became">, one: TextDecidedVm): void {
  textsStore.setState(({ by }) => {
    const before = by[one.proposalId]?.became;
    // What landed stands until it is undone, whatever a later press hears of it.
    if (before?.eventId != null && one.eventId === null && one.fate !== "undone") return {};
    return { by: { ...by, [one.proposalId]: { ...of, became: one } } };
  });
}

/** Tests only: nothing was decided. */
export function resetTextsForTest(): void {
  textsStore.setState(NOTHING, true);
}

/** Whether the text ended, however long a list read before still has it. */
const over = (one: Decided | undefined) =>
  one !== undefined && ["approved", "refused", "undone"].includes(one.became.fate);

/** What a press came to, in a sentence. */
function outcome(all: readonly TextDecidedVm[]): string {
  const of = (fate: TextFate) => all.filter((one) => one.fate === fate).length;
  const parts = [
    { count: of("approved"), says: "approved" },
    { count: of("refused"), says: "refused" },
    { count: of("sent"), says: "sent, with no answer yet" },
    { count: of("open"), says: "not decided" },
  ].filter(({ count }) => count > 0);
  return `${parts.map(({ count, says }) => `${countLabel(count, TEXTS)} ${says}`).join(", ")}.`;
}

/** One press over `chosen` of the texts `open` in `at`, each as it was read. */
async function press(
  at: TextsFolder,
  open: readonly ProposedTextVm[],
  chosen: readonly ProposedTextVm[],
  approve: boolean,
): Promise<void> {
  const key = keyOf(at);
  const known = new Map(chosen.map((text) => [text.proposalId, text]));
  const hear = (one: TextDecidedVm) => {
    const text = known.get(one.proposalId);
    if (text === undefined) return;
    const into = open.filter(({ madeFrom }) =>
      madeFrom.some((m) => m.proposalId === one.proposalId),
    );
    became({ at, text, into: into.map(({ proposalId }) => proposalId) }, one);
  };
  const pressing = (now: Pressing | undefined) =>
    textsStore.setState((state) => ({ pressing: { ...state.pressing, [key]: now } }));
  const said = (now: TextsState["said"][string]) =>
    textsStore.setState((state) => ({ said: { ...state.said, [key]: now } }));
  let done = 0;
  pressing({ approve, done, of: chosen.length });
  said(undefined);
  try {
    const picks = chosen.map(({ proposalId, revision, digest }) => ({
      proposalId,
      revision,
      digest,
    }));
    const all = await proposedTextsDecide(at, picks, approve, (one) => {
      hear(one);
      done += 1;
      if (textsStore.getState().pressing[key] !== undefined) {
        pressing({ approve, done, of: chosen.length });
      }
    });
    // What the channel brought late, or not at all.
    for (const one of all) hear(one);
    said({ sentence: outcome(all), failed: false });
  } catch (raw: unknown) {
    reports.decide(raw);
    said({ sentence: syncErrorMessage(raw, "Nothing was decided. Try again."), failed: true });
  }
  pressing(undefined);
  textsStore.setState(({ ended }) => ({ ended: ended + 1 }));
  notifyChanged();
}

/** Ask what became of what had no answer, or went from the list by another way than a press here. */
async function learn(at: ProposedAt, listed: ReadonlySet<string>): Promise<void> {
  const key = keyOf(at);
  const unsure = Object.values(textsStore.getState().by).filter(
    (one) => keyOf(one.at) === key && !over(one) && !listed.has(one.text.proposalId),
  );
  await Promise.all(
    unsure.map(async ({ became: _, ...of }) => {
      try {
        const one = await proposedTextFate(at, of.text);
        if (one !== null) became(of, one);
      } catch (raw: unknown) {
        reports.fate(raw);
      }
    }),
  );
}

// ── One text ───────────────────────────────────────────────────────────────────────────────────

/** Text somebody or something else wrote: data, whatever it says and whichever way it runs. */
function Words({ children, className }: { children: string; className?: string }) {
  return (
    <p className={cn("whitespace-pre-wrap [overflow-wrap:anywhere]", className)}>
      <bdi>{children}</bdi>
    </p>
  );
}

/** The new words, beside those they replace where any stand. */
function Change({ words }: { words: ProposedWordsVm }) {
  const { level, old, oldByPerson } = words;
  const beside = old !== null;
  return (
    <div data-level={level} className="space-y-1">
      <h6 className="font-medium text-muted-foreground text-xs">{LEVEL[level]}</h6>
      <dl className={cn("grid gap-x-4 gap-y-1", beside && "pane-sm:grid-cols-2")}>
        <div className="min-w-0">
          <dt className={cn("text-meta text-muted-foreground", !beside && "sr-only")}>New</dt>
          <dd>
            {words.new === null ? (
              <p className="text-held">Taken away, with nothing in its place.</p>
            ) : (
              <Words>{words.new}</Words>
            )}
          </dd>
        </div>
        {beside && (
          <div className="min-w-0">
            <dt className="text-meta text-muted-foreground">
              {level !== "title" && oldByPerson ? "Now, written by a person" : "Now"}
            </dt>
            <dd>
              <Words className="text-muted-foreground">{old}</Words>
            </dd>
          </div>
        )}
      </dl>
    </div>
  );
}

/** The first few by name: a folder may hold very many. */
function named(titles: readonly string[]): string {
  const shown = titles.slice(0, NAMED).map((title) => `“${title}”`);
  const more = titles.length - shown.length;
  if (more > 0) return `${shown.join(", ")} and ${more} more`;
  const last = shown.pop() ?? "";
  return shown.length === 0 ? last : `${shown.join(", ")} and ${last}`;
}
const NAMED = 3;

function TextTitle({ text }: { text: ProposedTextVm }) {
  const Icon = text.folder ? Folder : FileText;
  return (
    <span className="flex min-w-0 flex-wrap items-center gap-x-2 gap-y-0.5">
      <Icon className="size-3.5 shrink-0 text-muted-foreground" aria-hidden />
      <bdi className="min-w-0 font-medium [overflow-wrap:anywhere]">{text.title}</bdi>{" "}
      {text.path.length > 0 && (
        <span className="text-muted-foreground text-xs">in {text.path.join(" › ")}</span>
      )}{" "}
      {text.conversation && (
        <span className="rounded bg-muted px-1.5 py-0.5 text-meta">From a conversation</span>
      )}
    </span>
  );
}

interface TextRowProps {
  text: ProposedTextVm;
  ticked: boolean;
  busy: boolean;
  /** What the last press made of it. */
  said: TextDecidedVm | null;
  /** The titles of what it was written from that does not land, or did not, when this one does. */
  without: readonly string[];
  onTick(ticked: boolean): void;
}

function TextRow({ text, ticked, busy, said, without, onTick }: TextRowProps) {
  const id = useId();
  const reason = text.held ?? said?.sentence ?? null;
  return (
    <li
      data-text={text.proposalId}
      data-fate={said?.fate}
      className="flex min-w-0 gap-3 rounded-md border border-border p-3"
    >
      <Checkbox
        className="mt-0.5"
        checked={ticked}
        disabled={busy}
        aria-labelledby={`${id}-title`}
        aria-describedby={reason === null ? undefined : `${id}-why`}
        onCheckedChange={(next) => onTick(next === true)}
      />
      <div className="min-w-0 flex-1 space-y-2">
        <h5 id={`${id}-title`}>
          <TextTitle text={text} />
        </h5>
        {text.words.length === 0 && (
          <p className="text-muted-foreground">It changes no words that stand there now.</p>
        )}
        {text.words.map((words) => (
          <Change key={words.level} words={words} />
        ))}
        {without.length > 0 && (
          <p className="text-held text-xs">
            It was written from the new words of {named(without)}, which{" "}
            {without.length === 1 ? "does" : "do"} not land with it.
          </p>
        )}
        {reason !== null && (
          <p id={`${id}-why`} className="text-held text-xs">
            {text.held !== null
              ? "It cannot be approved. "
              : said?.fate === "open" && "Still open. "}
            {reason}
          </p>
        )}
        {said !== null && reason === null && <p className="text-xs">{FATE[said.fate]}</p>}
      </div>
    </li>
  );
}

/** One text a press ended, and the way back while it stands. */
function DecidedRow({ decided }: { decided: Decided }) {
  const { became: one, ...of } = decided;
  const { at, text } = of;
  const [busy, setBusy] = useState(false);
  const undo = async (eventId: string) => {
    setBusy(true);
    try {
      const result = await proposedTextUndo(at, text.proposalId, eventId);
      became(of, result);
      if (result.fate === "undone") {
        notifyChanged();
      }
    } catch (raw: unknown) {
      reports.undo(raw);
      const sentence = syncErrorMessage(raw, "It could not be undone. Try again.");
      became(of, { ...one, sentence });
    } finally {
      setBusy(false);
    }
  };
  const { fate, eventId, sentence } = one;
  return (
    <li
      data-text={text.proposalId}
      data-fate={fate}
      className="flex min-w-0 flex-wrap items-center gap-x-3 gap-y-1 rounded-md bg-muted/50 px-3 py-1.5"
    >
      <span className="min-w-0 flex-1 basis-48">
        <TextTitle text={text} />
      </span>
      <span className="text-muted-foreground text-xs">
        {fate === "open" ? "Not approved" : FATE[fate]}
      </span>
      {fate === "approved" && eventId !== null && (
        <Button
          type="button"
          size="xs"
          variant="outline"
          disabled={busy}
          aria-label={`Undo ${text.title}`}
          onClick={() => void undo(eventId)}
        >
          Undo
        </Button>
      )}
      {sentence !== null && (
        <p role="status" className="basis-full text-held text-xs">
          {sentence}
        </p>
      )}
    </li>
  );
}

// ── One folder ─────────────────────────────────────────────────────────────────────────────────

/** The texts of `at`, whole, and the press for all of them. */
export function FolderTexts({ at, onChanged }: { at: TextsFolder; onChanged?: () => void }) {
  const { server, domain, folder } = at;
  const key = keyOf(at);
  const [open, setOpen] = useState<readonly ProposedTextVm[] | null>(null);
  const [failed, setFailed] = useState<string | null>(null);
  const { by, left, ended, changed } = useStore(textsStore);
  const busy = useStore(textsStore, (state) => state.pressing[key]);
  const said = useStore(textsStore, (state) => state.said[key]);
  const summary = useRef<HTMLParagraphElement>(null);
  const turn = useRef(0);
  const seenChanged = useRef(changed);
  const onChangedRef = useRef(onChanged);
  onChangedRef.current = onChanged;

  useEffect(() => {
    if (changed === seenChanged.current) return;
    seenChanged.current = changed;
    onChangedRef.current?.();
  }, [changed]);

  const read = useCallback(async () => {
    turn.current += 1;
    const mine = turn.current;
    const of = { server, domain, folder };
    try {
      const { texts } = await proposedTexts(of);
      if (mine !== turn.current) return;
      setOpen(texts);
      setFailed(null);
      void learn(of, new Set(texts.map(({ proposalId }) => proposalId)));
    } catch (raw: unknown) {
      reports.read(raw);
      if (mine === turn.current) setFailed(syncErrorMessage(raw, NOT_READ));
    }
  }, [server, domain, folder]);
  const lastKey = useRef(key);
  useEffect(() => {
    if (lastKey.current !== key) {
      lastKey.current = key;
      setOpen(null);
      setFailed(null);
    }
  }, [key]);
  // biome-ignore lint/correctness/useExhaustiveDependencies: a press that ended left another list.
  useEffect(() => {
    void read();
    return () => {
      turn.current += 1;
    };
  }, [read, ended]);

  // The button that was pressed is off meanwhile and may be gone with the last text: the focus it lost
  // goes to what the press came to, unless the person is somewhere else by then.
  const pressed = useRef(false);
  useEffect(() => {
    if (pressed.current && busy === undefined && document.activeElement === document.body) {
      summary.current?.focus();
    }
    pressed.current = busy !== undefined;
  }, [busy]);

  if (open === null) {
    return failed === null ? (
      <p role="status" className="text-muted-foreground text-sm">
        Reading the texts…
      </p>
    ) : (
      <NotRead sentence={failed} onAgain={() => void read()} />
    );
  }

  // While a press is on its way each text stays where it is.
  const waiting = open.filter(({ proposalId }) => busy !== undefined || !over(by[proposalId]));
  const ticked = waiting.filter(({ proposalId }) => left[proposalId] !== true);
  const landing = ticked.filter(({ held }) => held === null);
  const lands = new Set(landing.map(({ proposalId }) => proposalId));
  const listed = new Set(waiting.map(({ proposalId }) => proposalId));
  const here = Object.values(by).filter((one) => keyOf(one.at) === key);
  const decided = here.filter(({ text }) => !listed.has(text.proposalId));
  // Refused or taken back it is in no list any more, but the folder's text still speaks for it.
  const without = ({ proposalId, madeFrom }: ProposedTextVm): string[] => [
    ...here.flatMap(({ into, became: { fate }, text }) =>
      (fate === "refused" || fate === "undone") && into.includes(proposalId) ? [text.title] : [],
    ),
    ...madeFrom.flatMap((member) =>
      lands.has(member.proposalId) || over(by[member.proposalId]) ? [] : [member.title],
    ),
  ];
  const leave = (texts: readonly ProposedTextVm[], out: boolean) =>
    textsStore.setState((state) => ({
      left: { ...state.left, ...Object.fromEntries(texts.map((one) => [one.proposalId, out])) },
    }));

  const all = waiting.length;
  return (
    <div className="space-y-3">
      {waiting.some(({ madeFrom }) => madeFrom.length > 0) && (
        <p className="text-muted-foreground text-xs">{TEXTS_ORDER}</p>
      )}
      {all > 1 && (
        // biome-ignore lint/a11y/noLabelWithoutControl: the checkbox in it is one.
        <label className="flex items-center gap-3 px-3 text-sm">
          <Checkbox
            checked={ticked.length === all}
            disabled={busy !== undefined}
            onCheckedChange={(next) => leave(waiting, next !== true)}
          />
          {ticked.length === all ? `All ${all}` : `${ticked.length} of ${all}`}
        </label>
      )}
      {all > 0 && (
        <ul aria-label={`Texts of ${at.title}`} className="space-y-2 text-sm">
          {waiting.map((text) => (
            <TextRow
              key={text.proposalId}
              text={text}
              ticked={left[text.proposalId] !== true}
              busy={busy !== undefined}
              said={by[text.proposalId]?.became ?? null}
              without={busy === undefined && lands.has(text.proposalId) ? without(text) : []}
              onTick={(on) => leave([text], !on)}
            />
          ))}
        </ul>
      )}
      {all > 0 && (
        <div className="space-y-2">
          <div className="flex flex-wrap items-center gap-2">
            <Button
              type="button"
              disabled={busy !== undefined || landing.length === 0}
              onClick={() => void press(at, waiting, landing, true)}
            >
              Approve {countLabel(landing.length, TEXTS)}
            </Button>
            <Button
              type="button"
              variant="outline"
              disabled={busy !== undefined || ticked.length === 0}
              onClick={() => void press(at, waiting, ticked, false)}
            >
              Refuse {countLabel(ticked.length, TEXTS)}
            </Button>
            {busy !== undefined && (
              <span role="status" className="text-muted-foreground text-sm">
                {busy.approve ? "Approving" : "Refusing"}: {busy.done} of {busy.of}
              </span>
            )}
          </div>
          <p className="text-muted-foreground text-xs">{TEXTS_REFUSING}</p>
        </div>
      )}
      {all === 0 && decided.length === 0 && failed === null && said === undefined && (
        <p className="text-muted-foreground text-sm">{TEXTS_NONE}</p>
      )}
      {failed !== null && <NotRead sentence={failed} onAgain={() => void read()} />}
      {said !== undefined && (
        <p
          ref={summary}
          role={said.failed ? "alert" : "status"}
          tabIndex={-1}
          className={cn("text-sm outline-none", said.failed && "text-destructive")}
        >
          {said.sentence}
        </p>
      )}
      {decided.length > 0 && (
        <ul aria-label={`Decided in ${at.title}`} className="space-y-1 text-sm">
          {decided.map((one) => (
            <DecidedRow key={one.text.proposalId} decided={one} />
          ))}
        </ul>
      )}
    </div>
  );
}

function NotRead({ sentence, onAgain }: { sentence: string; onAgain(): void }) {
  return (
    <div className="flex flex-wrap items-center gap-2">
      <p role="alert" className="text-destructive text-sm">
        {sentence}
      </p>
      <Button type="button" size="xs" variant="outline" onClick={onAgain}>
        Try again
      </Button>
    </div>
  );
}

// ── The section ────────────────────────────────────────────────────────────────────────────────

/**
 * The folders with texts waiting, and those of which a text can still be taken back. It renders nothing
 * where there is neither and nobody was led here, and on a device that reads no drive's graph.
 */
export function ProposedTexts() {
  const headingId = useId();
  const [read, setRead] = useState<ProposedFoldersVm | null>(null);
  const [failed, setFailed] = useState<string | null>(null);
  /** What a person folded or unfolded, or was led to. */
  const [folds, setFolds] = useState<Readonly<Record<string, boolean>>>({});
  const asked = useStore(askedTextsStore, (state) => state.folder);
  const [led, setLed] = useState(false);
  const by = useStore(textsStore, (state) => state.by);
  const ended = useStore(textsStore, (state) => state.ended);

  const ask = useCallback(async () => {
    try {
      setRead(await proposedTextFolders());
      setFailed(null);
    } catch (raw: unknown) {
      if (isIpcError(raw) && raw.code === "unsupported") return;
      reports.folders(raw);
      setFailed(syncErrorMessage(raw, NOT_READ));
    }
  }, []);
  // biome-ignore lint/correctness/useExhaustiveDependencies: a press that ended left other numbers.
  useEffect(() => void ask(), [ask, ended]);
  useEffect(() => {
    if (asked === null) return;
    setLed(true);
    setFolds((before) => ({ ...before, [asked]: true }));
    askedTextsStore.setState({ folder: null });
  }, [asked]);

  const folders: { at: TextsFolder; count: number }[] = (read?.folders ?? []).map(
    ({ server, domain, id, title, count }) => ({
      at: { server, domain, folder: id, title },
      count,
    }),
  );
  for (const { at } of Object.values(by)) {
    const known = folders.some((f) => f.at.folder === at.folder && f.at.domain === at.domain);
    if (!known) folders.push({ at, count: 0 });
  }
  const { elsewhere, unread } = read ?? { elsewhere: 0, unread: [] };
  const nothing = folders.length === 0 && elsewhere === 0 && unread.length === 0;
  if (nothing && failed === null && !led) return null;

  return (
    <section aria-labelledby={headingId} data-proposed-texts="" className="mb-6 space-y-3">
      <div className="space-y-1">
        <h3 id={headingId} className="font-semibold text-sm">
          {TEXTS_TITLE}
        </h3>
        <p className="text-muted-foreground text-xs">{TEXTS_NOTE}</p>
      </div>
      {failed !== null && <NotRead sentence={failed} onAgain={() => void ask()} />}
      {nothing && failed === null && read !== null && (
        <p className="text-muted-foreground text-sm">{TEXTS_NONE}</p>
      )}
      {folders.map(({ at, count }) => {
        // The only one there is stands open by itself.
        const shown = folds[at.folder] ?? folders.length === 1;
        return (
          <div key={`${at.domain} ${at.folder}`} data-folder={at.folder} className="space-y-3">
            <h4 className="text-sm">
              <button
                type="button"
                id={textsHeadingId(at.folder)}
                aria-expanded={shown}
                className="flex w-full min-w-0 flex-wrap items-center gap-x-2 gap-y-0.5 rounded-md px-1 py-1 text-left hover:bg-muted"
                onClick={() => setFolds({ ...folds, [at.folder]: !shown })}
              >
                <ChevronRight
                  className={cn("size-4 shrink-0 transition-transform", shown && "rotate-90")}
                  aria-hidden
                />
                <bdi className="min-w-0 font-medium [overflow-wrap:anywhere]">{at.title}</bdi>{" "}
                <span className="text-muted-foreground text-xs">
                  {count === 0 ? "nothing waits" : countLabel(count, TEXTS)} · {at.domain}
                </span>
              </button>
            </h4>
            {shown && <FolderTexts at={at} />}
          </div>
        );
      })}
      {elsewhere > 0 && (
        <p className="text-muted-foreground text-xs">
          {countLabel(elsewhere, TEXTS)} {elsewhere === 1 ? "is" : "are"} for something the map on
          this device does not have yet.
        </p>
      )}
      {unread.length > 0 && (
        <p className="text-held text-xs">Not checked now: {unread.join(", ")}.</p>
      )}
    </section>
  );
}
