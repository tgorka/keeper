/**
 * A node of the river map in its own keeper window (journey E02 S4; E02-REQ-32, INV-14, RJ/AD-8).
 *
 * `journey_window.rs` builds the window at `journey.html?link=<keeper://view/journey?focus=…>`. This
 * entry asks `link.resolve` (through `CoreClient`, as the person: the window is admitted to the Core
 * API by its label) what that link addresses, and mounts the River view's lazy wrapper — the same
 * chunk keeper's window loads — at the node it focuses, detached: no Settings or primary-view links,
 * no opened-link following. The grammar is `link.resolve`'s; nothing here parses a link.
 *
 * Deliberately thin, like `capture-main.tsx`: no sync, no hotkeys, no deep-link listener, no tray
 * chrome — those are keeper's window's, and a second copy would double their listeners. No module
 * of `src/components/graph-journey/` is in this entry's initial chunk (`check:journey-chunks`).
 *
 * The breadcrumb is on screen in every state (INV-14): while the link resolves, and when it does not
 * open a node, a crumb says so; then the map's own breadcrumb runs from the domain's root. The
 * document's title follows the focus: `keeper · <title>`.
 */
import { Database } from "lucide-react";
import { useCallback, useEffect, useState } from "react";
import ReactDOM from "react-dom/client";
import { KeptTextView } from "@/components/kept-text-view";
import { SystemTheme } from "@/components/system-theme";
import { Toaster } from "@/components/ui/sonner";
import { useCloseReport } from "@/hooks/use-close-report";
import { usePrincipalMirrors } from "@/hooks/use-hq-holder-mirror";
import { useEditorsKey } from "@/hooks/use-turn";
import { closeThisWindow } from "@/lib/close-report";
import { DesktopJourneyFileWindow, DesktopJourneyView } from "@/lib/contributions/journey-shell";
import { coreClient } from "@/lib/core";
import { logFailure } from "@/lib/failure";
import { holdsCloseForWords } from "@/lib/hold-close";
import "./index.css";

/** What a window whose link opens no node says. */
export const NOT_A_NODE_SENTENCE = "This window's link does not open a node of the river map.";
/** The crumb while the link resolves. */
export const RESOLVING_CRUMB = "Opening the node…";

/** The node a journey window shows: `link.resolve`'s target's focus. */
export interface JourneyFocus {
  domain: string;
  server: string | null;
  node: string;
}

type Resolved =
  | { kind: "resolving" }
  | { kind: "ready"; focus: JourneyFocus }
  | { kind: "refused" };

/** The `?link=` of this window's URL, or `null`. */
export function linkOf(search: string): string | null {
  const link = new URLSearchParams(search).get("link");
  return link === null || link === "" ? null : link;
}

/** Whether this window was opened in standalone file viewer mode (`?mode=file`, 0.14.2). */
export function isFileWindowMode(search: string): boolean {
  return new URLSearchParams(search).get("mode") === "file";
}

/** The most characters of a node's title a window's title keeps (Rust's `TITLE_MAX`). */
export const TITLE_MAX = 120;

/**
 * The document title for a focus titled `title`, as `journey_window::window_title` makes the
 * window's: control characters and byte-order marks removed, trimmed, at most {@link TITLE_MAX}
 * characters, `keeper · <title>`; `keeper` when nothing is left.
 */
export function journeyTitle(title: string): string {
  let clean = "";
  for (const char of title) {
    const point = char.codePointAt(0) ?? 0;
    const control = point < 0x20 || (point >= 0x7f && point <= 0x9f) || point === 0xfeff;
    if (!control) clean += char;
  }
  const capped = Array.from(clean.trim()).slice(0, TITLE_MAX).join("").trimEnd();
  return capped === "" ? "keeper" : `keeper · ${capped}`;
}

/** Resolve `link` as the person: the journey view's node focus, else `null`. */
export async function resolveJourneyLink(link: string): Promise<JourneyFocus | null> {
  const target = await coreClient().call("link.resolve", { link });
  if (target.kind !== "view" || target.view !== "journey") return null;
  const focus = target.focus;
  if (focus === undefined || focus.kind !== "node") return null;
  if (focus.domain === undefined || focus.node === undefined) return null;
  return { domain: focus.domain, server: focus.server ?? null, node: focus.node };
}

/**
 * A breadcrumb with one crumb, before the map has a path: while the link resolves, when it opens no
 * node, and (the focus's domain) while the map's chunk loads or after it failed.
 */
export function Crumb({ text }: { text: string }) {
  return (
    <header className="flex min-h-12 items-center border-border border-b px-4 py-2">
      <nav aria-label="Breadcrumb" className="min-w-0">
        <ol className="flex min-w-0 items-center gap-1 text-sm">
          <li className="flex items-center gap-1.5 text-muted-foreground">
            <Database className="size-4 shrink-0" aria-hidden />
            <span aria-current="page">{text}</span>
          </li>
        </ol>
      </nav>
    </header>
  );
}

export function JourneyWindow({ search }: { search: string }) {
  usePrincipalMirrors();
  useCloseReport();
  const editors = useEditorsKey();
  const [resolved, setResolved] = useState<Resolved>({ kind: "resolving" });

  useEffect(() => {
    const link = linkOf(search);
    if (link === null) {
      setResolved({ kind: "refused" });
      return;
    }
    let live = true;
    resolveJourneyLink(link).then(
      (focus) => {
        if (live) setResolved(focus === null ? { kind: "refused" } : { kind: "ready", focus });
      },
      (error: unknown) => {
        logFailure("journey.window")(error);
        if (live) setResolved({ kind: "refused" });
      },
    );
    return () => {
      live = false;
    };
  }, [search]);

  // A dialog of the map has words too, and the system would close the window over them.
  useEffect(() => {
    if (!("__TAURI_INTERNALS__" in window)) return;
    return holdsCloseForWords(() => {
      closeThisWindow().catch(logFailure("journey.close"));
    });
  }, []);

  const onFocusTitle = useCallback((title: string) => {
    document.title = journeyTitle(title);
  }, []);

  const fileMode = isFileWindowMode(search);

  return (
    <main className="flex h-dvh min-h-0 flex-col bg-background text-foreground">
      {resolved.kind === "ready" ? (
        fileMode ? (
          <DesktopJourneyFileWindow
            key={editors}
            focus={resolved.focus}
            onTitle={onFocusTitle}
            crumb={<Crumb text={resolved.focus.domain} />}
          />
        ) : (
          <DesktopJourneyView
            key={editors}
            focus={resolved.focus}
            detached
            onFocusTitle={onFocusTitle}
            crumb={<Crumb text={resolved.focus.domain} />}
          />
        )
      ) : (
        <>
          <Crumb text={resolved.kind === "resolving" ? RESOLVING_CRUMB : "No node"} />
          {resolved.kind === "refused" && (
            <p role="alert" className="p-4 text-sm">
              {NOT_A_NODE_SENTENCE}
            </p>
          )}
        </>
      )}
      {/* A file or a node is written in here: what the disk does not take is said here too. */}
      <KeptTextView />
      <Toaster />
    </main>
  );
}

// Guarded so the module can be imported by a test without mounting a root.
const container = document.getElementById("root");
if (container) {
  ReactDOM.createRoot(container).render(
    <SystemTheme>
      <JourneyWindow search={window.location.search} />
    </SystemTheme>,
  );
}
