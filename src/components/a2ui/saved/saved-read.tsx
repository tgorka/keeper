/**
 * One saved state, opened to read (D-125): how it looked, how it differs from the panel now, and the two ways
 * to bring it back. `Restore beside` comes first; `Restore here` is offered only where Rust says that it may
 * take that place, and Rust keeps the present state before it does.
 *
 * What cannot be drawn (a newer keeper's, a damaged one) is read as a list of values under the sentence why,
 * with no way to restore it. A file changed after it was saved says so and may be restored all the same.
 */
import { ArrowLeft, Clock } from "lucide-react";
import {
  lazy,
  type ReactNode,
  Suspense,
  useCallback,
  useEffect,
  useId,
  useMemo,
  useRef,
  useState,
} from "react";
import { Button } from "@/components/ui/button";
import { coreClient } from "@/lib/core";
import type { SavedPart, StateCheckOutput } from "@/lib/core/gen/modules/a2ui";
import { driveSentence, textOf } from "@/lib/stores/a2ui/saved-files";
import {
  checked,
  logSaved,
  restoredBeside,
  restoredHere,
  type StateSource,
  whyNot,
  whyNotDrawn,
} from "@/lib/stores/a2ui/saved-states";
import { differencesOf, valuesOf } from "@/lib/stores/a2ui/saved-values";
import { a2uiApp, holdBeside, slotOfSurface } from "@/lib/stores/a2ui-app";
import { useA2uiSurfaceEntry } from "@/lib/stores/a2ui-mirror";
import type { Notice } from "./panel-bar";
import { sayBeside } from "./say";
import { fullTime } from "./times";
import { filesOf, type SavedRow } from "./use-panel-states";

const SavedDrawing = lazy(() => import("./saved-drawing"));

/** How long the panel may go on changing before what differs is asked again. */
const ASK_AGAIN_MS = 400;

const LOST: Record<SavedPart, string> = {
  title: "its title",
  definition: "its drawing",
  state: "its values",
  last_changes: "its last changes",
  typed: "what you typed",
};

type Read =
  | { readonly kind: "reading" }
  | { readonly kind: "failed"; readonly why: string }
  | { readonly kind: "read"; readonly source: StateSource; readonly answer: StateCheckOutput };

async function sourceOf(row: SavedRow): Promise<StateSource> {
  if (row.from === "device") return { kept_id: row.id };
  return { text: await textOf(filesOf(coreClient(), row.place), row.id) };
}

/** The state of `row` and what Rust says of it, asked again as the panel `revision`s. */
function useRead(row: SavedRow, revision: number): [Read, () => void] {
  const [read, setRead] = useState<Read>({ kind: "reading" });
  const [round, setRound] = useState(0);
  const source = useRef<StateSource | null>(null);
  // biome-ignore lint/correctness/useExhaustiveDependencies: `revision` and `round` are the asks to look again
  useEffect(() => {
    let live = true;
    const ask = async () => {
      try {
        source.current ??= await sourceOf(row);
      } catch (error: unknown) {
        logSaved("a2ui.saved_read", error);
        if (live) setRead({ kind: "failed", why: driveSentence(error) });
        return;
      }
      try {
        const answer = await checked(source.current);
        if (live) setRead({ kind: "read", source: source.current, answer });
      } catch (error: unknown) {
        logSaved("a2ui.state_check", error);
        const why = whyNot(error, "keeper could not read this state.");
        if (live) setRead({ kind: "failed", why });
      }
    };
    const timer = setTimeout(() => void ask(), source.current === null ? 0 : ASK_AGAIN_MS);
    return () => {
      live = false;
      clearTimeout(timer);
    };
  }, [row, revision, round]);
  return [read, () => setRound((was) => was + 1)];
}

/** Values as a list, where there is no drawing. */
function Values({ state }: { state: Record<string, unknown> }) {
  const { rows, more } = useMemo(() => valuesOf(state), [state]);
  if (rows.length === 0)
    return <p className="text-sm text-muted-foreground">It holds no values.</p>;
  return (
    <>
      <dl className="m-0 flex flex-col gap-2">
        {rows.map(({ path, heading, saved }) => (
          <div key={path} className="flex min-w-0 flex-col">
            <dt className="min-w-0 break-words text-meta text-muted-foreground">{heading}</dt>
            <dd className="m-0 min-w-0 break-words text-sm">{saved ?? "none"}</dd>
          </div>
        ))}
      </dl>
      {more > 0 && <p className="pt-2 text-meta text-muted-foreground">and {more} more</p>}
    </>
  );
}

function Differences({ answer, surfaceId }: { answer: StateCheckOutput; surfaceId: string }) {
  const entry = useA2uiSurfaceEntry(a2uiApp(), surfaceId);
  const now = answer.now.find((one) => one.surface_id === surfaceId);
  if (now === undefined || !answer.saved) return null;
  const rows = differencesOf(now.values, answer.saved.state, entry?.state);
  const { values_differ: count, drawing_differs: drawing, title_differs: title } = now;
  const more = count - rows.length;
  return (
    <>
      <h4 className="text-title">
        {count === 0
          ? "No values differ from now"
          : count === 1
            ? "1 value differs from now"
            : `${count} values differ from now`}
      </h4>
      {(drawing || title) && (
        <p className="text-sm text-muted-foreground">
          {drawing && title
            ? "Its drawing and its title differ too."
            : drawing
              ? "Its drawing differs too."
              : "Its title differs too."}
        </p>
      )}
      {rows.length > 0 && (
        <table className="w-full table-fixed border-collapse text-sm">
          <thead>
            <tr className="border-b border-border text-left text-muted-foreground">
              <th scope="col" className="w-1/2 py-1.5 pr-2 font-normal">
                Value
              </th>
              <th scope="col" className="py-1.5 pr-2 font-normal">
                Saved
              </th>
              <th scope="col" className="py-1.5 font-normal">
                Now
              </th>
            </tr>
          </thead>
          <tbody>
            {rows.map(({ path, heading, saved, now: present, change }) => (
              <tr key={path} className="border-b border-border/60 align-top">
                <th scope="row" className="break-words py-1.5 pr-2 text-left font-normal">
                  {heading}
                </th>
                <td className="break-words py-1.5 pr-2 tabular-nums">
                  {change === "added" ? <Word>Not there</Word> : (saved ?? <Word>none</Word>)}
                </td>
                <td className="break-words py-1.5 tabular-nums">
                  {change === "removed" ? <Word>Removed</Word> : (present ?? <Word>none</Word>)}
                </td>
              </tr>
            ))}
          </tbody>
        </table>
      )}
      {more > 0 && <p className="text-meta text-muted-foreground">and {more} more</p>}
    </>
  );
}

const Word = ({ children }: { children: ReactNode }) => (
  <span className="text-muted-foreground italic">{children}</span>
);

export function SavedRead({
  row,
  surfaceId,
  onBack,
  onDone,
}: {
  row: SavedRow;
  /** The panel it is read at; `null` in the list of every panel. */
  surfaceId: string | null;
  onBack: () => void;
  /** It was restored; what the bar says of it. */
  onDone: (notice: Notice | null) => void;
}) {
  const entry = useA2uiSurfaceEntry(a2uiApp(), surfaceId ?? "");
  const [read, again] = useRead(row, entry?.revision ?? 0);
  const [doing, setDoing] = useState<"beside" | "here" | null>(null);
  const [refused, setRefused] = useState<string | null>(null);
  const back = useRef<HTMLButtonElement>(null);
  const [about, keeps, why] = [useId(), useId(), useId()];
  useEffect(() => back.current?.focus(), []);

  const answer = read.kind === "read" ? read.answer : null;
  const place = row.from === "drive" ? `Saved on ${row.place.label}` : "Kept on this device";
  // In the list of every panel its own place is wherever its panel still is.
  const here =
    answer === null
      ? null
      : surfaceId === null
        ? (answer.here[0] ?? null)
        : answer.here.includes(surfaceId)
          ? surfaceId
          : null;
  const notDrawn = answer === null ? null : whyNotDrawn(answer);

  const act = async (what: "beside" | "here", run: () => Promise<void>) => {
    if (doing !== null) return;
    setDoing(what);
    setRefused(null);
    try {
      await run();
    } catch (error: unknown) {
      logSaved("a2ui.surface_restore", error);
      const fallback =
        what === "here"
          ? "keeper could not restore it. Nothing was replaced."
          : "keeper could not restore it.";
      setRefused(whyNot(error, fallback));
      // What is there now may be another state, or this one may be gone.
      again();
    } finally {
      setDoing(null);
    }
  };
  const beside = () =>
    act("beside", async () => {
      if (read.kind !== "read") return;
      const { surface_id: copy } = await restoredBeside(read.source);
      const slot = surfaceId === null ? null : slotOfSurface(surfaceId);
      if (slot !== null) holdBeside(copy, slot);
      sayBeside(row.name);
      onDone(null);
    });
  const inPlace = useCallback(
    async (source: StateSource, target: string): Promise<Notice> => {
      const { undo } = await restoredHere(source, target);
      if (!undo) return { text: `“${row.name}” is restored.` };
      return {
        text: `“${row.name}” is restored. Your previous state is under Kept on this device.`,
        undo: async () => {
          try {
            await restoredHere({ kept_id: undo }, target);
            onDone({ text: "Your previous state is back." });
          } catch (error: unknown) {
            logSaved("a2ui.surface_restore", error);
            onDone({
              text: whyNot(error, "keeper could not bring it back. Nothing was replaced."),
            });
          }
        },
      };
    },
    [row.name, onDone],
  );

  return (
    <section
      aria-labelledby={about}
      className="@container flex min-h-0 flex-1 flex-col"
      data-saved-state
    >
      <header className="flex shrink-0 flex-wrap items-center gap-x-3 gap-y-1 border-b border-border px-3 py-1.5">
        <Button
          ref={back}
          type="button"
          variant="outline"
          size="sm"
          aria-describedby={about}
          onClick={onBack}
        >
          <ArrowLeft aria-hidden />
          Saved states
        </Button>
        <p
          id={about}
          className="flex min-w-0 flex-1 flex-wrap items-center gap-x-3 gap-y-0.5 text-sm"
        >
          <strong className="min-w-0 break-words font-semibold">{row.name}</strong>
          <span className="inline-flex shrink-0 items-center gap-1 font-medium text-primary">
            <Clock className="size-3.5" aria-hidden />
            Read only
          </span>
          <span className="min-w-0 text-meta text-muted-foreground">
            {place}
            {row.at !== null && (
              <>
                {", "}
                <time dateTime={row.at.toISOString()}>{fullTime(row.at)}</time>
              </>
            )}
          </span>
        </p>
      </header>
      {read.kind === "reading" && (
        <p role="status" className="p-3 text-sm text-muted-foreground">
          Reading…
        </p>
      )}
      {read.kind === "failed" && (
        <div role="alert" className="flex flex-wrap items-center gap-2 p-3 text-sm">
          <span className="min-w-0 flex-1">Couldn’t open this saved state. {read.why}</span>
          <Button type="button" variant="outline" size="sm" onClick={again}>
            Retry
          </Button>
        </div>
      )}
      {read.kind === "read" && answer !== null && (
        <div className="flex min-h-0 flex-1 flex-col overflow-y-auto @min-[640px]:flex-row @min-[640px]:overflow-hidden">
          <section
            aria-label="How it looked"
            // biome-ignore lint/a11y/noNoninteractiveTabindex: what scrolls is reached by the keyboard
            tabIndex={0}
            className="min-w-0 p-3 outline-none focus-visible:ring-2 focus-visible:ring-ring focus-visible:ring-inset @min-[640px]:min-h-0 @min-[640px]:flex-1 @min-[640px]:overflow-y-auto"
          >
            {notDrawn !== null && (
              <p id={why} role="alert" className="pb-3 text-sm font-medium">
                {notDrawn}
              </p>
            )}
            {answer.parts && answer.parts.lost.length > 0 && (
              <p className="pb-3 text-sm text-muted-foreground">
                keeper cannot read {answer.parts.lost.map((part) => LOST[part]).join(", ")}.
              </p>
            )}
            {answer.changed && (
              <p className="pb-3 text-sm text-muted-foreground">
                This file was changed after it was saved.
              </p>
            )}
            <div className="rounded-lg border border-dashed border-border bg-card p-3">
              {notDrawn === null && answer.saved ? (
                <Suspense fallback={<p className="text-sm text-muted-foreground">Reading…</p>}>
                  <SavedDrawing
                    saved={answer.saved}
                    otherwise={<Values state={answer.saved.state} />}
                  />
                </Suspense>
              ) : (
                <Values state={answer.saved?.state ?? answer.parts?.state ?? {}} />
              )}
            </div>
          </section>
          {(notDrawn === null || (surfaceId !== null && answer.saved)) && (
            <div className="flex min-w-0 flex-col @min-[640px]:min-h-0 @min-[640px]:w-[45%] @min-[640px]:border-l @min-[640px]:border-border">
              <div className="flex min-w-0 flex-col gap-2 p-3 @min-[640px]:min-h-0 @min-[640px]:flex-1 @min-[640px]:overflow-y-auto">
                {surfaceId !== null && <Differences answer={answer} surfaceId={surfaceId} />}
              </div>
              {notDrawn === null && (
                <footer className="sticky bottom-0 flex shrink-0 flex-col gap-2 border-t border-border bg-(--pane-ground) p-3 group-data-[layout=slot]/pane:static">
                  {here !== null && (
                    <p id={keeps} className="text-sm text-muted-foreground">
                      <span className="font-medium text-foreground">Restore here</span> keeps the
                      current state on this device first.
                    </p>
                  )}
                  {refused !== null && (
                    <p role="alert" className="text-sm font-medium text-destructive">
                      {refused}
                    </p>
                  )}
                  <div className="flex flex-wrap gap-2">
                    <Button
                      type="button"
                      disabled={doing !== null}
                      aria-busy={doing === "beside"}
                      onClick={() => void beside()}
                    >
                      Restore beside
                    </Button>
                    {here !== null && (
                      <Button
                        type="button"
                        variant="outline"
                        disabled={doing !== null}
                        aria-busy={doing === "here"}
                        aria-describedby={keeps}
                        onClick={() =>
                          void act("here", async () => onDone(await inPlace(read.source, here)))
                        }
                      >
                        Restore here
                      </Button>
                    )}
                  </div>
                </footer>
              )}
            </div>
          )}
        </div>
      )}
    </section>
  );
}
