/** The viewer of a file on a tablet's map: a page of Keeperbook opens over the map instead, and the file goes. */
import { useCallback, useRef } from "react";
import { LeafViewer, type LeafViewerProps } from "@/components/graph-journey/leaf-viewer";
import { keeperbookStore, type PagePlace } from "@/lib/stores/keeperbook";
import { primaryViewStore, RIVER_VIEW } from "@/lib/stores/primary-view";
import { LeadsToPages } from "@/lib/viewers/leads-to-pages";

export default function TabletLeafViewer(props: LeafViewerProps) {
  const close = useRef(props.onClose);
  close.current = props.onClose;
  const lead = useCallback((page: PagePlace) => {
    close.current();
    // Once the map has given the focus back to the row: that is where the way back leads.
    requestAnimationFrame(() =>
      requestAnimationFrame(() => {
        if (primaryViewStore.getState().view === RIVER_VIEW) {
          keeperbookStore.getState().openOverMap(page);
        }
      }),
    );
  }, []);
  return (
    <LeadsToPages value={lead}>
      <LeafViewer {...props} />
    </LeadsToPages>
  );
}
