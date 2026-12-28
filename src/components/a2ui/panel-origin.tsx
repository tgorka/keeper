/**
 * Who drew an agent's panel, in the words of whoever told it (A2UI/AD-19).
 *
 * Nobody can know it: an agent says of itself what it likes, and may start a program with any
 * environment. So the line says who told it, T3 or the agent, and never that it is so; and where
 * nobody told, it says that. It is keeper's line, outside the surface, and nothing hangs on it: it
 * is no link and no button.
 *
 * What the agent calls itself is an agent's text. Rust made one bounded line of it and took out what
 * hides or turns the words beside it (`keeper-a2ui`, `origin.rs`); here it is isolated and in quotes
 * it cannot close.
 *
 * The title of a conversation is shown where this window has read it already, and only beside T3's
 * word: next to an agent's own claim it would look as if keeper had looked it up. It is asked for
 * nowhere, and it goes nowhere from here.
 *
 * Loaded through `lazy-surface.tsx`, with the first panel a person sees.
 */
import { useStore } from "zustand";
import { isNamed } from "@/lib/conversation-key";
import type { A2uiPanelOrigin } from "@/lib/ipc/gen/A2uiPanelOrigin";
import { a2uiApp } from "@/lib/stores/a2ui-app";
import { useCompanion } from "@/lib/stores/companion";

/** What stands at a panel nobody told of. */
export const ORIGIN_UNKNOWN = "Not known who drew it";
const A_CONVERSATION = "a conversation in T3";
/** The most letters of a conversation's title shown; an agent's name is bounded in Rust. */
const TITLE_LETTERS = 80;

/** The title this window holds of the conversation T3 named, if it does. */
function useTitle(origin: A2uiPanelOrigin | null): string | null {
  const threadId = origin?.told_by === "t3" ? origin.t3_thread : undefined;
  const environmentId = origin?.t3_environment ?? null;
  return useCompanion(({ active, other }) => {
    if (threadId === undefined) {
      return null;
    }
    const named = { threadId, environmentId };
    const rows = [...(active?.rows ?? []), ...(other?.page?.rows ?? [])];
    const letters = [...(rows.find((row) => isNamed(row, named))?.title.trim() ?? "")];
    if (letters.length > TITLE_LETTERS) {
      return `${letters.slice(0, TITLE_LETTERS).join("").trimEnd()}…`;
    }
    return letters.length > 0 ? letters.join("") : null;
  });
}

/** Every mark that would close the quotation, so that no name goes on in keeper's own voice. */
const QUOTES = /["“”„‟«»〝〞〟＂]/g;

function Quoted({ children }: { children: string }) {
  return (
    <>
      “<bdi>{children.replace(QUOTES, "'")}</bdi>”
    </>
  );
}

export default function PanelOrigin({ surfaceId }: { surfaceId: string }) {
  // `undefined`: there is no such panel. The rest of the panel changes without this line.
  const origin = useStore(a2uiApp().store, (state) => state.surfaces[surfaceId]?.origin);
  const title = useTitle(origin ?? null);
  if (origin === undefined) {
    return null;
  }
  const name = origin?.agent;
  const byT3 = origin?.told_by === "t3";
  return (
    <p
      data-panel-origin={origin?.told_by ?? "unknown"}
      className="mx-3 my-1 shrink-0 text-muted-foreground text-xs [overflow-wrap:anywhere]"
    >
      {origin === null ? (
        ORIGIN_UNKNOWN
      ) : (
        <>
          {byT3 && (
            <>
              T3 says it is from{" "}
              {title === null ? (
                A_CONVERSATION
              ) : (
                <>
                  the conversation <Quoted>{title}</Quoted>
                </>
              )}
              {name !== undefined && ". "}
            </>
          )}
          {(!byT3 || name !== undefined) && "The agent says it is "}
          {name !== undefined && <Quoted>{name}</Quoted>}
          {!byT3 && origin.t3_thread !== undefined && (
            <>
              {name !== undefined && ", "}from {A_CONVERSATION}
            </>
          )}
        </>
      )}
    </p>
  );
}
