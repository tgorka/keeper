/**
 * A page of Keeperbook that lost the ending of its name, so that the registry took it for HTML: `South ridge.html` whose text
 * says it is a page. It is shown as the page it is, and named again from its own Rename page. The host gave up its row for
 * the text viewer, so the name and the host's controls stand here.
 */
import { useEffect, useState } from "react";
import { PaneHeader } from "@/components/layout/pane-header";
import { logFailure } from "@/lib/failure";
import { KEEPERBOOK_ENTRY } from "@/lib/viewers/registry";
import type { ViewerComponent, ViewerProps } from "@/lib/viewers/types";

export function PageByItsText({ file, frame }: Pick<ViewerProps, "file" | "frame">) {
  const [Page, setPage] = useState<ViewerComponent | null>(null);
  useEffect(() => {
    let gone = false;
    // The table of viewers names the text viewer too: asked for here, not when this loads.
    import("@/lib/viewers").then(({ resolveViewerComponent }) => {
      if (!gone) setPage(() => resolveViewerComponent(KEEPERBOOK_ENTRY));
    }, logFailure("viewers.pageByItsText"));
    return () => {
      gone = true;
    };
  }, []);
  return (
    <div className="flex h-full min-h-0 flex-col">
      {frame != null && (
        <PaneHeader
          className="px-2"
          identity={<span className="truncate text-sm">{file.name}</span>}
          actions={null}
          frame={frame}
        />
      )}
      <div className="flex min-h-0 flex-1 flex-col">
        {Page !== null && <Page file={file} entry={KEEPERBOOK_ENTRY} />}
      </div>
    </div>
  );
}
