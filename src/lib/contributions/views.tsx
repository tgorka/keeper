/**
 * View component id → the pane it renders (story 124.2, MA/AD-9).
 *
 * The composition root of the shell's primary views, outside `src/components/`
 * like `src/lib/viewers/components.tsx`: the shell host (`app-shell.tsx`)
 * renders the present view whose id is the primary view through this table and
 * imports no view pane itself. The chat-list windows (Chats, Archive) name no
 * component; the host draws them.
 *
 * Explicit tables, not `React.lazy`: a lazy view suspends on its first render,
 * which would put a fallback frame where today's first frame is (NFR-E124-1).
 * One exception is the graph module's River view (`journey`): its code and
 * art must stay out of every initial chunk (INV-15), so `journey-view.tsx`
 * binds it through `React.lazy` with a one-sentence fallback. Keeperbook (`keeperbook-view.tsx`) is
 * the second: its canvas and its session are for the person who writes.
 *
 * `src/test/contribution-bindings.test.ts` fails on a view the registry names
 * that this table does not bind, and on a binding no view names.
 */
import { type ComponentType, useEffect } from "react";
import { AgentsWindow } from "@/components/agents/agents-window";
import { ApprovalPane } from "@/components/approval/approval-pane";
import { GraphPane } from "@/components/graph/graph-pane";
import { HomePane } from "@/components/home/home-pane";
import { BridgesPane } from "@/components/layout/bridges-pane";
import { FilesPane } from "@/components/layout/files-pane";
import { RecordingPane } from "@/components/layout/recording-pane";
import { SettingsPane } from "@/components/layout/settings-pane";
import { NotesPane } from "@/components/notes/notes-pane";
import { RecordingsPane } from "@/components/recordings/recordings-pane";
import { DrivesSyncPane } from "@/components/sync/drives-sync-panel";
import { DesktopJourneyView } from "@/lib/contributions/journey-shell";
import { LazyKeeperbookView } from "@/lib/contributions/keeperbook-view";
import { logFailure } from "@/lib/failure";

/** View component id → its pane. */
export const VIEWS: Readonly<Record<string, ComponentType>> = {
  home: HomePane,
  agents: AgentsWindow,
  approval: ApprovalPane,
  bridges: BridgesPane,
  recording: RecordingPane,
  recordings: RecordingsPane,
  sync: DrivesSyncPane,
  files: FilesPane,
  notes: NotesPane,
  keeperbook: LazyKeeperbookView,
  graph: GraphPane,
  journey: DesktopJourneyView,
  settings: SettingsPane,
};

/**
 * What an empty panel strip says beside a view, where the view has its own
 * words for it. No view has any since the Tasks view left with git sync (121.4).
 */
export const VIEW_PANEL_EMPTY_SENTENCES: Readonly<Record<string, string>> = {};

/** What an unbound view says in place of its pane. */
export const UNBOUND_VIEW_SENTENCE = "This view is not available in this build of keeper.";

const reported = new Set<string>();

/** A view whose component id has no binding: one sentence on screen, one log line per document. */
export function UnboundView({ component }: { component: string }) {
  useEffect(() => {
    if (!reported.has(component)) {
      reported.add(component);
      logFailure("shell.unboundView")(new Error(`no pane is bound to the view "${component}"`));
    }
  }, [component]);
  return (
    <section className="flex min-w-0 flex-1 items-center justify-center p-4 text-muted-foreground text-sm">
      {UNBOUND_VIEW_SENTENCE}
    </section>
  );
}
