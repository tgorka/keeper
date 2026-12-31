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
  useLayoutEffect,
  useMemo,
  useRef,
  useState,
} from "react";
import { useStore } from "zustand";
import { SavedOrigin } from "@/components/a2ui/panel-origin";
import { Button } from "@/components/ui/button";
import { coreClient } from "@/lib/core";
import type { SavedPart, StateCheckOutput } from "@/lib/core/gen/modules/a2ui";
import { FileRefusal } from "@/lib/keeperbook/session/page-files";
import { type Owner, ownerNow, principalNow } from "@/lib/keeperbook/session/principal";
import { isTooLarge, textOf, whyNotRead } from "@/lib/stores/a2ui/saved-files";
import { apart } from "@/lib/stores/a2ui/saved-names";
import {
  checked,
  deviceStates,
  logSaved,
  noLongerKept,
  restoredBeside,
  restoredHere,
  type StateSource,
  savedIn,
  whyNot,
  whyNotDrawn,
  whyNotReplaced,
} from "@/lib/stores/a2ui/saved-states";
import { differencesOf, valuesOf } from "@/lib/stores/a2ui/saved-values";
import { a2uiApp, holdBeside, slotOfSurface } from "@/lib/stores/a2ui-app";
import { useA2uiSurfaceEntry } from "@/lib/stores/a2ui-mirror";
import { AskAboutThis } from "./ask-about-this";
import type { Gate } from "./gate";
import type { Notice } from "./panel-bar";
import { sayBeside, sayOver } from "./say";
import { fullTime } from "./times";
import { filesOf, type SavedRow } from "./use-panel-states";

const SavedDrawing = lazy(() => import("./saved-drawing"));

/** How long after a change of the panel what differs is asked again. */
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
  // The listing knows it before anything is fetched.
  if (isTooLarge(row)) throw new FileRefusal("too_large", "larger than a saved state");
  return { text: await textOf(filesOf(coreClient(), row.place), row.id) };
}

/**
 * The state of `row` and what Rust says of it, asked again as the panel `revision`s. While one answer is on its
 * way the next is not asked for, and a panel that changes all the time is asked about all the same.
 */
function useRead(row: SavedRow, revision: number): [Read, () => void] {
  const [read, setRead] = useState<Read>({ kind: "reading" });
  const look = useRef<(wait: number) => void>(() => undefined);
  useEffect(() => {
    let live = true;
    let asking = false;
    let wanted = false;
    let timer: ReturnType<typeof setTimeout> | null = null;
    let source: StateSource | null = null;
    const ask = async (): Promise<Read> => {
      try {
        source ??= await sourceOf(row);
      } catch (error: unknown) {
        logSaved("a2ui.saved_read", error);
        return { kind: "failed", why: whyNotRead(error) };
      }
      try {
        return { kind: "read", source, answer: await checked(source) };
      } catch (error: unknown) {
        logSaved("a2ui.state_check", error);
        return { kind: "failed", why: whyNot(error, "keeper could not read this state.") };
      }
    };
    const run = async () => {
      timer = null;
      asking = true;
      wanted = false;
      const next = await ask();
      asking = false;
      if (!live) return;
      setRead((was) => {
        const saved = was.kind === "read" ? was.answer.saved : undefined;
        // A saved state never changes, so its drawing is not made anew.
        if (next.kind !== "read" || !next.answer.saved || !saved) return next;
        return { ...next, answer: { ...next.answer, saved } };
      });
      if (wanted) later(ASK_AGAIN_MS);
    };
    const later = (wait: number) => {
      if (asking) wanted = true;
      else timer ??= setTimeout(() => void run(), wait);
    };
    look.current = later;
    later(0);
    return () => {
      live = false;
      if (timer !== null) clearTimeout(timer);
    };
  }, [row]);
  const seen = useRef(revision);
  useEffect(() => {
    if (seen.current === revision) return;
    seen.current = revision;
    look.current(ASK_AGAIN_MS);
  }, [revision]);
  return [read, useCallback(() => look.current(0), [])];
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
            <dt className="min-w-0 break-words text-meta text-muted-foreground">
              <bdi>{heading}</bdi>
            </dt>
            <dd className="m-0 min-w-0 break-words text-sm">
              {saved === null ? "none" : <bdi>{saved}</bdi>}
            </dd>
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
            ? "Its drawing and its title differ"
            : drawing
              ? "Its drawing differs"
              : "Its title differs"}
          {count > 0 && " too"}.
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
                  <bdi>{heading}</bdi>
                </th>
                <td className="break-words py-1.5 pr-2 tabular-nums">
                  {change === "added" ? <Word>Not there</Word> : <Side value={saved} />}
                </td>
                <td className="break-words py-1.5 tabular-nums">
                  {change === "removed" ? <Word>Removed</Word> : <Side value={present} />}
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

const Side = ({ value }: { value: string | null }) =>
  value === null ? <Word>none</Word> : <bdi>{value}</bdi>;

export function SavedRead({
  gate,
  row,
  link,
  surfaceId,
  onBack,
  onDone,
}: {
  /** A restore is an act as a deletion is: one at a time. */
  gate: Gate;
  row: SavedRow;
  /** Live node link from the latest listing so an open read gains Ask about this… once the node settles. */
  link?: string | null;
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
  const [notAsked, setNotAsked] = useState<string | null>(null);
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
  /** The panel is still there, and has a state that has to be kept. */
  const there = useStore(a2uiApp().store, ({ surfaces }) => surfaces[here ?? ""] !== undefined);
  const notDrawn = answer === null ? null : whyNotDrawn(answer);

  const alive = useRef(false);
  useLayoutEffect(() => {
    alive.current = true;
    return () => {
      alive.current = false;
    };
  }, []);
  const act = async (what: "beside" | "here", run: (owner: Owner) => Promise<void>) => {
    if (doing !== null) return;
    const owner = ownerNow();
    setDoing(what);
    setRefused(null);
    try {
      await gate.alone(() => run(owner));
    } catch (error: unknown) {
      if (!owner.still()) return;
      logSaved("a2ui.surface_restore", error);
      const why = (what === "here" ? whyNotReplaced : whyNot)(
        error,
        "keeper could not restore it.",
      );
      // Where this state is closed by now, it is said over the window.
      if (!alive.current) {
        void sayOver({ text: `“${apart(row.name)}” was not restored. ${why}` });
        return;
      }
      setRefused(why);
      // What is there now may be another state, or this one may be gone.
      again();
    } finally {
      setDoing(null);
    }
  };
  const beside = () =>
    act("beside", async (owner) => {
      if (read.kind !== "read") return;
      // Asked before: the panel may go while its copy is drawn.
      const slot = surfaceId === null ? null : slotOfSurface(surfaceId);
      const { surface_id: copy } = await restoredBeside(read.source);
      if (!owner.still()) return;
      if (slot !== null) holdBeside(copy, slot);
      void sayBeside(row.name, copy);
      onDone(null);
    });
  const inPlace = useCallback(
    async (source: StateSource, target: string, owner: Owner): Promise<Notice | null> => {
      // What is not known to be gone is not said to be.
      const saved = async (otherwise: readonly string[]) => {
        try {
          return savedIn(await deviceStates(target));
        } catch (error: unknown) {
          logSaved("a2ui.kept_list", error);
          return otherwise;
        }
      };
      const before = await saved([]);
      if (!owner.still()) return null;
      const { undo } = await restoredHere(source, target);
      const after = await saved(before);
      if (!owner.still()) return null;
      const room = noLongerKept(before.filter((one) => !after.includes(one)).length);
      const done = `“${apart(row.name)}” is restored.`;
      if (!undo) return { text: done, surfaceId: target };
      const kept = "Your previous state is under Kept on this device.";
      const by = owner.principal;
      return {
        text: [done, kept, room].filter((part) => part !== null).join(" "),
        surfaceId: target,
        undo: async () => {
          if (principalNow() !== by) return;
          try {
            await restoredHere({ kept_id: undo }, target);
            if (principalNow() !== by) return;
            onDone({ text: "Your previous state is back.", surfaceId: target });
          } catch (error: unknown) {
            if (principalNow() !== by) return;
            logSaved("a2ui.surface_restore", error);
            onDone({ text: whyNotReplaced(error, "keeper could not bring it back.") });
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
          <strong className="min-w-0 break-words font-semibold">
            <bdi>{row.name}</bdi>
          </strong>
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
        {/* Neither a state on this device alone nor a file the map does not know yet has a link. */}
        {(() => {
          const activeLink = link !== undefined ? link : row.from === "drive" ? row.link : null;
          return (
            row.from === "drive" &&
            activeLink !== null && (
              <AskAboutThis
                subject={{ title: row.name, link: activeLink }}
                onRefused={setNotAsked}
              />
            )
          );
        })()}
        {notAsked !== null && (
          <p role="alert" className="w-full text-sm font-medium text-destructive">
            {notAsked}
          </p>
        )}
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
      {answer?.saved && <SavedOrigin saved={answer.saved} />}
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
                This file is not as keeper saved it.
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
                      <span className="font-medium text-foreground">Restore here</span>{" "}
                      {there
                        ? "keeps the current state on this device first."
                        : "brings the panel back that is gone."}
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
                      disabled={doing !== null || gate.busy}
                      aria-busy={doing === "beside"}
                      onClick={() => void beside()}
                    >
                      Restore beside
                    </Button>
                    {here !== null && (
                      <Button
                        type="button"
                        variant="outline"
                        disabled={doing !== null || gate.busy}
                        aria-busy={doing === "here"}
                        aria-describedby={keeps}
                        onClick={() =>
                          void act("here", async (owner) => {
                            const notice = await inPlace(read.source, here, owner);
                            if (owner.still() && notice !== null) onDone(notice);
                          })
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
