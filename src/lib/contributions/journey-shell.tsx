/**
 * The River view's desktop binding (journey E02 S4): the same lazy view as `journey-view.tsx`, given
 * what only keeper's shell does — `journey_open_window` and the leaf viewer, whose module reads the
 * files cache through shell commands and loads only when a leaf opens. The Web UI binds
 * `JourneyView` without it (`src/web/views.tsx`), so the extension page holds no shell command.
 */
import { lazy } from "react";
import type { JourneyShell } from "@/components/graph-journey/shell-port";
import { JourneyView, type JourneyViewProps } from "@/lib/contributions/journey-view";
import { journeyOpenWindow } from "@/lib/ipc/client";

const LeafViewer = lazy(() =>
  import("@/components/graph-journey/leaf-viewer").then((module) => ({
    default: module.LeafViewer,
  })),
);

/** keeper's shell, as the River view asks for it. */
export const desktopJourneyShell: JourneyShell = {
  openWindow: journeyOpenWindow,
  LeafViewer,
};

/** The River view in keeper's own windows: the app window and a node's detached window. */
export function DesktopJourneyView(props: Omit<JourneyViewProps, "shell">) {
  return <JourneyView {...props} shell={desktopJourneyShell} />;
}
