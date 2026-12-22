/**
 * The River view's desktop binding (journey E02 S4): the same lazy view as `journey-view.tsx`, given
 * what only keeper's shell does — `journey_open_window` and the leaf viewer, whose module reads the
 * files cache through shell commands and loads only when a leaf opens. The Web UI binds
 * `JourneyView` without it (`src/web/views.tsx`), so the extension page holds no shell command.
 */
import { lazy, type ReactNode, Suspense } from "react";
import type { JourneyShell } from "@/components/graph-journey/shell-port";
import type { StandaloneFileWindowProps } from "@/components/graph-journey/standalone-file-window";
import { JourneyView, type JourneyViewProps } from "@/lib/contributions/journey-view";
import {
  filesDelete,
  filesDeletePlan,
  filesReadonlyGet,
  filesReadonlyText,
  filesRename,
  journeyOpenWindow,
} from "@/lib/ipc/client";
import { platformStore } from "@/lib/stores/platform";

const LeafViewer = lazy(() =>
  import("@/components/graph-journey/leaf-viewer").then((module) => ({
    default: module.LeafViewer,
  })),
);

const LazyStandaloneFileWindow = lazy(
  () => import("@/components/graph-journey/standalone-file-window"),
);

/** keeper's shell, as the River view asks for it. */
export const desktopJourneyShell: JourneyShell = {
  openWindow: journeyOpenWindow,
  // Standalone OS file windows exist on desktop builds only (`disclosure === null`; iOS and
  // Android reduced builds carry a device disclosure and keep the in-app `LeafViewer` dialog;
  // 0.14.2 review H1).
  canOpenFileWindow: () => platformStore.getState().disclosure === null,
  files: {
    rename: filesRename,
    deletePlan: filesDeletePlan,
    delete: filesDelete,
  },
  readFile: async (domain, entryId) => {
    await filesReadonlyGet(domain, entryId);
    return (await filesReadonlyText(domain, entryId)).text;
  },
  LeafViewer,
};

/** A node's detached window's: `window_gate.rs` keeps the organise commands to the app window. */
const detachedJourneyShell: JourneyShell = { ...desktopJourneyShell, files: undefined };

/** The River view in keeper's own windows: the app window and a node's detached window. */
export function DesktopJourneyView(props: Omit<JourneyViewProps, "shell">) {
  return (
    <JourneyView {...props} shell={props.detached ? detachedJourneyShell : desktopJourneyShell} />
  );
}

/** A standalone OS file viewer window (`journey.html?link=…&mode=file`, 0.14.2 E04-REQ-01). */
export function DesktopJourneyFileWindow({
  crumb,
  ...props
}: StandaloneFileWindowProps & { crumb: ReactNode }) {
  return (
    <Suspense fallback={crumb}>
      <LazyStandaloneFileWindow {...props} />
    </Suspense>
  );
}
