/**
 * The Recordings primary view (Story 42.3, Epic 42): its title over
 * {@link RecordingsBrowser}, which is all the rest of it.
 */
import { RecordingsBrowser } from "@/components/recordings/recordings-browser";

/** The pane's heading, and the accessible name of the surface itself. */
export const RECORDINGS_PANE_TITLE = "Recordings";

/** The one honest sentence under the heading: what this searches, and where. */
export const RECORDINGS_PANE_SUBTITLE =
  "Every session you have recorded on this device, searchable offline.";

export function RecordingsPane() {
  return (
    <section
      aria-label={RECORDINGS_PANE_TITLE}
      // Last child of the shell row, so the trailing edge cancels; see
      // DESIGN.md → Elevation & Depth.
      className="flex min-w-0 flex-1 flex-col border-border border-r bg-background last:border-r-0"
    >
      <RecordingsBrowser
        heading={
          <>
            <h1 className="font-heading text-title">{RECORDINGS_PANE_TITLE}</h1>
            <p className="text-muted-foreground text-sm">{RECORDINGS_PANE_SUBTITLE}</p>
          </>
        }
      />
    </section>
  );
}
