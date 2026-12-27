/**
 * The quick-capture window's entry point (AD-60, AD-93, NFR-27, UX-DR35).
 *
 * This file used to say that the panel was "deliberately the smallest React
 * application in the repo… no editor", because a textarea was the whole surface
 * and every kilobyte of editor was a kilobyte parsed before the first keystroke
 * could land. Story 45.14 overturns that, deliberately and by the owner
 * (AD-93): quick capture mounts the **real** `NoteEditor`, because "quick
 * capture takes text and refuses a tag" and "quick capture cannot do markdown"
 * and four sibling complaints are one complaint — there were two editors.
 *
 * # NFR-27 is not paid for at the hotkey, and never was
 *
 * The 300 ms budget belongs to the *show*, not to the mount. `notes_window`
 * creates this window hidden at startup and never destroys it, so the hotkey
 * path is `set_position` → `show` → `set_focus` and nothing else. Everything
 * expensive happens once, at app start, with nobody waiting:
 *
 *   - the editor's chunk, which `NoteEditor` fetches behind one `import()` in
 *     its boot effect;
 *   - the page itself, which `useCaptureDraft` resolves at mount and re-arms
 *     after each dismissal, while the window is hidden.
 *
 * By the time the chord is pressed the window holds a live, focused editor on a
 * live note. That is the same trick the window itself has always used, applied
 * to the document — and it is the reason the resolve is on mount and on hide
 * rather than on show.
 *
 * # One entry point, several windows (Story 45.15)
 *
 * There is no longer one capture window. The prewarmed one is still declared in
 * `tauri.conf.json`, created hidden at startup and never destroyed; every other
 * one is created on demand, holds a note that already exists, and is destroyed
 * when it is closed. They are all this document — a window learns which it is
 * from its own URL, because reading a query string costs nothing and an IPC
 * round trip in front of the first keystroke is the one thing NFR-27 forbids.
 *
 * Both branches get the same chrome: a close button, because Escape being the
 * only way out is a way out nobody discovers, and a lock, because an
 * undecorated window that keeper always places is a window you cannot put where
 * you need it. Since Story 75.3 both branches also put that chrome in the same
 * PLACE — the editor's own header, as its frame group (AD-260) — so a capture
 * window draws one 40px row where it used to draw two totalling 72.
 *
 * What is still deliberately absent, and must stay absent: a title field, a
 * folder picker, a save button, a discard affordance. Escape files the thought;
 * nothing anywhere on this window discards text.
 */
import { listen } from "@tauri-apps/api/event";
import { useEffect, useState } from "react";
import ReactDOM from "react-dom/client";
import { CaptureDraftDocument } from "@/components/capture/capture-document";
import {
  CaptureNoteWindow,
  CaptureWindowChrome,
  useCaptureWindowTitleBar,
} from "@/components/capture/capture-window";
import { SystemTheme } from "@/components/system-theme";
import { Toaster } from "@/components/ui/sonner";
import { useCloseReport } from "@/hooks/use-close-report";
import { useEditorsKey } from "@/hooks/use-turn";
import { captureTargetFromSearch, DRAFT_CAPTURE_KEY } from "@/lib/capture-target";
import { logFailure } from "@/lib/failure";
import "./index.css";

/**
 * How long the hidden prewarmed window lets the main window's cold start settle
 * before loading CodeMirror and resolving a draft note in the background.
 */
const CAPTURE_PREWARM_DELAY_MS = 1_500;
const CAPTURE_SHOWN_EVENT = "keeper://notes-capture-shown";

/**
 * The prewarmed window. Its chrome is handed the document's OWN dismissal, so
 * the close button and Escape are one act rather than two spellings of one —
 * filing the thought, hiding, and arming a fresh page for next time.
 *
 * A component of its own and not a branch inside {@link CapturePanel}, because
 * it now has to call a hook: the note branch returns early, and a hook after an
 * early return is a hook that is called on some renders and not others.
 */
function CaptureDraftWindow() {
  const titleBar = useCaptureWindowTitleBar(DRAFT_CAPTURE_KEY);
  return (
    <CaptureDraftDocument
      captureKey={DRAFT_CAPTURE_KEY}
      titleBar={titleBar}
      chrome={(dismiss) => <CaptureWindowChrome captureKey={DRAFT_CAPTURE_KEY} onClose={dismiss} />}
    />
  );
}

function DeferredCaptureDraftWindow() {
  const [ready, setReady] = useState(() => document.visibilityState !== "hidden");

  useEffect(() => {
    if (ready) {
      return;
    }
    let cancelled = false;
    let stopShown: (() => void) | null = null;
    const activate = () => {
      if (!cancelled) {
        setReady(true);
      }
    };
    const timer = window.setTimeout(activate, CAPTURE_PREWARM_DELAY_MS);
    const onVisibilityChange = () => {
      if (document.visibilityState !== "hidden") {
        activate();
      }
    };
    document.addEventListener("visibilitychange", onVisibilityChange);
    void listen<null>(CAPTURE_SHOWN_EVENT, activate)
      .then((unlisten) => {
        if (cancelled) {
          unlisten();
          return;
        }
        stopShown = unlisten;
      })
      .catch(logFailure("capture.prewarm"));
    return () => {
      cancelled = true;
      window.clearTimeout(timer);
      document.removeEventListener("visibilitychange", onVisibilityChange);
      stopShown?.();
    };
  }, [ready]);

  return ready ? <CaptureDraftWindow /> : null;
}

export function CapturePanel({ search }: { search: string }) {
  // The note it holds is written before keeper ends.
  useCloseReport();
  const editors = useEditorsKey();
  const target = captureTargetFromSearch(search);
  return (
    <SystemTheme key={editors}>
      {target.kind === "note" ? (
        <CaptureNoteWindow vaultId={target.vaultId} noteId={target.noteId} />
      ) : (
        <DeferredCaptureDraftWindow />
      )}
      <Toaster />
    </SystemTheme>
  );
}

// Guarded so the module can be imported by a test without mounting a root.
const container = document.getElementById("root");
if (container) {
  ReactDOM.createRoot(container).render(<CapturePanel search={window.location.search} />);
}
