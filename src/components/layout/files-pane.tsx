/**
 * The Files primary view — a browser over keeper-files drive roots.
 */

import { RefreshCw } from "lucide-react";
import { useCallback, useEffect, useState } from "react";
import { ReadOnlyRootsSection, useReadOnlyRoots } from "@/components/files/read-only-root";
import { useSurfaceColumn } from "@/components/layout/surface-column";
import { Alert, AlertDescription } from "@/components/ui/alert";
import { Button } from "@/components/ui/button";
import { IconHint } from "@/components/ui/tooltip";
import { useRoom } from "@/lib/room/room";
import { usePanelsStore } from "@/lib/stores/panels";

export const FILES_PANE_TITLE = "Files";
export const FILES_PANE_SUBTITLE = "Everything in your drives.";

const FILES_COLUMN_CLASS =
  "flex min-w-0 shrink-0 in-data-[pane-box]:shrink flex-col border-border border-r bg-background last:border-r-0";

export const FILES_REFRESH_LABEL = "Refresh";
export const FILES_READING_SENTENCE = "Reading…";
export const FILES_NO_PROFILES_SENTENCE =
  "No folders are set up yet. Add one in Sync and it appears here.";

export { VIEWER_ICON } from "@/lib/viewers";

export function FilesPane() {
  const [rootsReload, setRootsReload] = useState(0);
  const readOnlyRoots = useReadOnlyRoots(rootsReload);
  const { need } = useRoom();
  const openPanels = usePanelsStore((s) => s.panels.filter((panel) => !panel.folded).length);

  // Two or more open panels beside the tree ask the room for 220 + 280 * count px, widening the
  // stone first and opening full screen only when needed; 0–1 panels drop back to the base width.
  useEffect(() => {
    need(openPanels >= 2 ? 220 + 280 * openPanels : 0);
  }, [need, openPanels]);

  const refresh = useCallback(() => {
    setRootsReload((n) => n + 1);
  }, []);

  const tree = useSurfaceColumn("files-tree", {
    rail: [{ id: "refresh", icon: RefreshCw, label: FILES_REFRESH_LABEL, onSelect: refresh }],
  });

  if (tree.folded) {
    return (
      <>
        <section {...tree.rootProps} className={FILES_COLUMN_CLASS}>
          {tree.chrome}
        </section>
        {tree.seam}
      </>
    );
  }

  return (
    <>
      <section {...tree.rootProps} className={FILES_COLUMN_CLASS}>
        {tree.chrome}
        <header className="flex shrink-0 flex-col gap-2 border-border border-b px-6 py-4">
          <div className="flex items-center justify-end gap-2">
            <IconHint label={FILES_REFRESH_LABEL}>
              <Button
                type="button"
                variant="ghost"
                size="icon-sm"
                aria-label={FILES_REFRESH_LABEL}
                className="shrink-0"
                onClick={refresh}
              >
                <RefreshCw aria-hidden="true" />
              </Button>
            </IconHint>
          </div>
          <p className="text-muted-foreground text-sm">{FILES_PANE_SUBTITLE}</p>
        </header>

        <div className="min-h-0 flex-1 overflow-y-auto [contain:layout_paint]">
          <div className="px-4 py-3">
            {readOnlyRoots === null ? (
              <p className="text-muted-foreground text-sm">{FILES_READING_SENTENCE}</p>
            ) : readOnlyRoots.length === 0 ? (
              <Alert>
                <AlertDescription>{FILES_NO_PROFILES_SENTENCE}</AlertDescription>
              </Alert>
            ) : (
              <ReadOnlyRootsSection roots={readOnlyRoots} onDriveDeleted={refresh} />
            )}
          </div>
        </div>
      </section>
      {tree.seam}
    </>
  );
}
