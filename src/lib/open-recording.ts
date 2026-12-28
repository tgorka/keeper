/**
 * The one way to record from anywhere in keeper (all-in-river Epic 3, Story 3.3, E03-REQ-07), by the
 * rules of `open-setting.ts`: a hidden view is said and nothing else happens, the room and the open file a
 * person is in are asked first, and nothing is stored or started before they let go.
 *
 * - `"room"`: the Recording view, where the screen, the app and the camera are chosen. It starts nothing.
 * - `"new"`: a recording, with exactly the choices of the moment it was asked for. On a healthy desktop
 *   River the person lands on the Recordings stone, which shows it and stops it; wherever that place does
 *   not stand, in the Recording view as before. Where they land changes nothing of what is recorded.
 *
 * Only a person's own command calls for `"new"`: no flag, notice or agent's surface does. What quick
 * capture draws too, as a note's properties, goes to the room by `goToView` itself: that window may not
 * read the shell registry (A-15), which the way to the stone does.
 */
import { toast } from "sonner";
import { clearRecordingSessionMove } from "@/hooks/use-recording-session";
import { goToView, viewIsThere } from "@/lib/go-to-view";
import { recordingsHere, sentence } from "@/lib/places/recordings-here";
import { landOnRiverNow } from "@/lib/places/requested-place";
import { type RecordingChoices, recordingChoices } from "@/lib/recording-choices";
import { startRecordingWithCurrentSelections } from "@/lib/recording-control";
import { primaryViewStore, RIVER_VIEW } from "@/lib/stores/primary-view";
import { syncErrorMessage } from "@/lib/stores/sync";

const RECORDINGS_PLACE_ID = "recordings";

/**
 * Why none began, in Rust's words, or the person believes that it records: on the stone they landed on, as a
 * start of its own says it, and wherever they are by now where that stone is not before them.
 */
function sayRefused(raw: unknown): void {
  const text = sentence(syncErrorMessage(raw, "keeper could not start the recording"));
  const stands =
    primaryViewStore.getState().view === RIVER_VIEW &&
    document.querySelector(`[data-place-stone="${RECORDINGS_PLACE_ID}"]`) !== null;
  if (stands) recordingsHere.setState({ refused: { text } });
  else toast.message(text);
}

/** Start it before the eyes of whoever asked: the stone looks for the session while Rust still begins it. */
async function startOnTheStone(choices: RecordingChoices): Promise<void> {
  recordingsHere.setState(({ awaited }) => ({ awaited: awaited + 1, refused: null }));
  const started = await startRecordingWithCurrentSelections(choices, sayRefused);
  if (started === undefined) return;
  // The session before this one may have been renamed: that has nothing to say of this one.
  clearRecordingSessionMove();
  recordingsHere.setState({ started });
}

/** `false`: Recording is hidden here, which was said. `onCommit` runs as the room opens, and not before. */
export function openRecording(what: "room" | "new", onCommit?: () => void): boolean {
  if (what === "room") return goToView("recording", onCommit);
  if (!viewIsThere("recording")) return false;
  const choices = recordingChoices();
  const onTheStone =
    recordingsHere.getState().stands &&
    landOnRiverNow(RECORDINGS_PLACE_ID, {
      own: true,
      onArrive: () => void startOnTheStone(choices),
    });
  return (
    onTheStone ||
    goToView("recording", () => void startRecordingWithCurrentSelections(choices, sayRefused))
  );
}
