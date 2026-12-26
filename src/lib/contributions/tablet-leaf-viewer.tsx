/** The viewer of a file on a tablet's map: a page of Keeperbook opens over the map instead, and the file goes. */
import { useCallback, useRef } from "react";
import { LeafViewer, type LeafViewerProps } from "@/components/graph-journey/leaf-viewer";
import { keeperbookStore, type PagePlace, pageOverMap } from "@/lib/stores/keeperbook";
import { primaryViewStore, RIVER_VIEW } from "@/lib/stores/primary-view";
import { LeadsToPages } from "@/lib/viewers/leads-to-pages";

/** How long the map may take to give the focus back to the row. */
const FOCUS_MS = 400;

export default function TabletLeafViewer(props: LeafViewerProps) {
  const close = useRef(props.onClose);
  close.current = props.onClose;
  const lead = useCallback((page: PagePlace) => {
    close.current();
    // Once the map has given the focus back to the row, which is where the way back leads: under a page it cannot.
    // What was opened by something else than a row waits no longer than this.
    const since = performance.now();
    const go = () => {
      // They have left, or opened another page meanwhile.
      if (primaryViewStore.getState().view !== RIVER_VIEW) return;
      if (pageOverMap(keeperbookStore.getState())) return;
      const back = document.activeElement?.closest("[data-row]") != null;
      if (back || performance.now() - since > FOCUS_MS)
        keeperbookStore.getState().openOverMap(page);
      else requestAnimationFrame(go);
    };
    requestAnimationFrame(() => requestAnimationFrame(go));
  }, []);
  return (
    <LeadsToPages value={lead}>
      <LeafViewer {...props} />
    </LeadsToPages>
  );
}
