/**
 * Open the note the shell just created (Story 44.6, FR-160, FR-102).
 *
 * The tray's **New Note** and **Today's Journal** create a note in Rust, raise
 * the main window, and emit `keeper://notes-open-note` carrying the new
 * {@link NoteRefVm}. Until this hook existed **nothing in the webview listened
 * to that event**: `listenNotesOpenNote` was declared in the IPC client and
 * never called from anywhere. So the tray created the note, the window came to
 * the front, and the user was shown whatever had been on screen before — with
 * the note they had just asked for sitting in the vault, unopened and unnamed.
 *
 * Nothing failed, which is why it survived two epics. That is the shape worth
 * naming: a dead value is not always an armed hazard, it is sometimes a promise
 * the app has been making and cannot keep, and the second kind is harder to see
 * because there is no error to find.
 *
 * Mounted at the app root rather than inside the notes view, and that is the
 * whole point of the feature: the tray exists so the app window is optional for
 * a whole day (FR-102), so the event routinely arrives while some other view is
 * on screen. A listener living in `NotesPane` would only work once the user had
 * already navigated to the place the tray was supposed to take them.
 *
 * What it leads to is `src/lib/open-note.ts`'s, the one way to a note: over the map
 * where there is one, else the Notes view with the note's own vault active, since
 * the tray acts on the active vault in Rust, which can differ from the one the
 * webview last showed.
 *
 * Registering is best-effort and graceful outside a Tauri webview (jsdom in
 * tests, or a future non-desktop port), mirroring {@link useNotifyNavigate}: a
 * failure means the bridge is inert, never that the shell crashes.
 */
import { useEffect } from "react";
import { logFailure, sayFailure } from "@/lib/failure";
import { listenNotesOpenNote } from "@/lib/ipc/client";
import { openNote } from "@/lib/open-note";

export function useNotesOpenNote(): void {
  useEffect(() => {
    let unlisten: (() => void) | undefined;
    let cancelled = false;
    try {
      void listenNotesOpenNote((ref) => {
        void openNote(ref).catch(sayFailure("notes.openNote", "keeper couldn't open the note."));
      })
        .then((fn) => {
          if (cancelled) {
            fn();
          } else {
            unlisten = fn;
          }
        })
        // No Tauri host — the open-note bridge is inert in this environment.
        .catch(logFailure("notes.listenOpenNote"));
    } catch {
      // `listen` can throw synchronously when the Tauri IPC internals are absent.
    }
    return () => {
      cancelled = true;
      unlisten?.();
    };
  }, []);
}
