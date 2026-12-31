/**
 * Who drew an agent's panel, in the words of whoever told it (A2UI/AD-19).
 *
 * Nobody can know it: an agent says of itself what it likes, and may start a program with any
 * environment. So the line says who told it, and never that it is so: T3, the agent, or the saved
 * state the panel came from. A saved state is a file, and whoever can write one writes what it says,
 * so nothing in it is T3's word. Where nobody told, the line says that. It is keeper's line, outside
 * the surface, and nothing hangs on it: it is no link and no button.
 *
 * What the agent calls itself, and a conversation's title, are others' words. Rust made one bounded
 * line of a name (`keeper-a2ui`, `origin.rs`); here {@link inside} takes out what could end the
 * quotation, for the eye and for the ear, and {@link Theirs} sets it apart by its look too, which no
 * character can put on or take off.
 *
 * The title of a conversation is shown where this window has read it already, and only beside T3's
 * word: next to the claim of an agent or a file it would look as if keeper had looked it up. It is
 * asked for nowhere, and it goes nowhere from here.
 *
 * Loaded through `lazy-surface.tsx`, with the first panel a person sees.
 */
import { useMemo } from "react";
import { useStore } from "zustand";
import { isNamed } from "@/lib/conversation-key";
import type { SavedPanel } from "@/lib/core/gen/modules/a2ui";
import type { A2uiPanelOrigin } from "@/lib/ipc/gen/A2uiPanelOrigin";
import { a2uiApp } from "@/lib/stores/a2ui-app";
import { useCompanion } from "@/lib/stores/companion";

/** What stands at a panel nobody told of. */
export const ORIGIN_UNKNOWN = "Not known who drew it";
const A_CONVERSATION = "from a conversation in T3";
/** The most letters of a conversation's title shown; an agent's name is bounded in Rust. */
const TITLE_LETTERS = 80;

/** The most of a text that is looked at: a title has no bound, and an expression takes its time. */
const LOOKED_AT = 4 * TITLE_LETTERS;

/** What shows nothing. It goes before anything else is looked at, and leaves nothing behind. */
const HIDDEN = /\p{Default_Ignorable_Code_Point}+/gu;
/** Every run of what looks like a quotation mark, the ditto, voicing and modifier marks among them. */
const QUOTES =
  /[\p{Quotation_Mark}`\u00b4\u02b9-\u02bd\u02ca\u02cb\u02dd\u02ee\u02f4-\u02f6\u055a\u05f3\u05f4\u2032-\u2037\u2057\u275b-\u2760\u3003\u309b\ua78b\ua78c\uff40\uff9e\u{1f676}-\u{1f678}]+/gu;
/** What ends a sentence, or opens one, before a space: a voice that speaks no quotes pauses there. */
const STOPS = /[\p{Sentence_Terminal}:;\u2024-\u2026\uff1a\uff1b]+(?='*[\s\u2800])/gu;

/** `text` as it may stand inside keeper's sentence; `null` where nothing of it is left. */
export function inside(text: string): string | null {
  const plain = text
    .slice(0, LOOKED_AT)
    // Half a letter, where the cut went through one.
    .replace(/[\ud800-\udbff]$/, "")
    .replace(HIDDEN, "")
    .replace(QUOTES, "'")
    .replace(STOPS, "")
    .replace(/^[\s']+|[\s']+$/g, "");
  return plain === "" ? null : plain;
}

/** The title this window holds of the conversation T3 named, if it does. */
function useTitle(origin: A2uiPanelOrigin | null, fromSaved: boolean): string | null {
  const threadId = origin?.told_by === "t3" && !fromSaved ? origin.t3_thread : undefined;
  const environmentId = origin?.t3_environment ?? null;
  // Runs at every change of the companion's store: it only finds the title, and touches none of it.
  const whole = useCompanion(({ active, other }) => {
    if (threadId === undefined) {
      return null;
    }
    const named = { threadId, environmentId };
    return (
      active?.rows.find((row) => isNamed(row, named))?.title ??
      other?.page?.rows.find((row) => isNamed(row, named))?.title ??
      null
    );
  });
  return useMemo(() => {
    const title = whole === null ? null : inside(whole);
    const letters = [...(title ?? "")];
    return letters.length > TITLE_LETTERS
      ? `${letters.slice(0, TITLE_LETTERS).join("").trimEnd()}…`
      : title;
  }, [whole]);
}

/** Others' words: in quotes, and slanted and lighter than keeper's around them. */
function Theirs({ children }: { children: string }) {
  return (
    <>
      “<bdi className="font-normal italic">{children}</bdi>”
    </>
  );
}

/** What was told of a panel; `null` where there is no such panel. The rest of the panel changes without it. */
function useOrigin(surfaceId: string): Told | null {
  const { store } = a2uiApp();
  const origin = useStore(store, (state) => state.surfaces[surfaceId]?.origin);
  const fromSaved = useStore(store, (state) => state.surfaces[surfaceId]?.fromSaved === true);
  const title = useTitle(origin ?? null, fromSaved);
  return origin === undefined ? null : { origin, fromSaved, title };
}

/** The line at a panel. */
export default function PanelOrigin({ surfaceId }: { surfaceId: string }) {
  const told = useOrigin(surfaceId);
  return told === null ? null : <OriginLine {...told} />;
}

/** The same words without a line of their own, for a row that names the panel. */
export function SurfaceOriginWords({ surfaceId }: { surfaceId: string }) {
  const told = useOrigin(surfaceId);
  return told === null ? null : <OriginWords {...told} />;
}

/** The line at a saved state that is open to be read: whoever told it, it is that state's word now. */
export function SavedOrigin({ saved }: { saved: SavedPanel }) {
  return <OriginLine origin={saved.origin ?? null} fromSaved title={null} />;
}

interface Told {
  origin: A2uiPanelOrigin | NonNullable<SavedPanel["origin"]> | null;
  fromSaved: boolean;
  title: string | null;
}

/** Whose word it is, what the agent calls itself, and whether a conversation was named. */
function wordOf({ origin, fromSaved }: Told) {
  const name = inside(origin?.agent ?? "");
  const placed = origin?.t3_thread != null;
  const who =
    origin === null || (name === null && !placed)
      ? "unknown"
      : fromSaved
        ? "saved"
        : origin.told_by;
  return { who, name, placed };
}

function OriginLine(told: Told) {
  return (
    <p
      data-panel-origin={wordOf(told).who}
      // A letter may carry marks that paint far above and below it: they end with the line's box.
      className="mx-3 my-1 shrink-0 overflow-hidden font-medium text-muted-foreground text-xs [overflow-wrap:anywhere]"
    >
      <OriginWords {...told} />
    </p>
  );
}

function OriginWords(told: Told) {
  const { title } = told;
  const { who, name, placed } = wordOf(told);
  const named = name !== null && <Theirs>{name}</Theirs>;
  return (
    <>
      {who === "unknown" && ORIGIN_UNKNOWN}
      {who === "saved" && (
        <>
          The saved state says it is {placed && A_CONVERSATION}
          {placed && named && ", "}
          {named && <>by {named}</>}
        </>
      )}
      {who === "t3" && (
        <>
          T3 says it is{" "}
          {title === null ? (
            A_CONVERSATION
          ) : (
            <>
              from the conversation <Theirs>{title}</Theirs>
            </>
          )}
          {named && <>. The agent says it is {named}</>}
        </>
      )}
      {who === "agent" && (
        <>
          The agent says it is {named}
          {named && placed && ", "}
          {placed && A_CONVERSATION}
        </>
      )}
    </>
  );
}
