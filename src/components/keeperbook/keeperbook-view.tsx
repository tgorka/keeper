/** Keeperbook's view: the shelf, or the page that is open over it. */
import { useShellLayout } from "@/hooks/use-shell-layout";
import { goToRootView } from "@/lib/go-to-view";
import { keeperbookStore, useKeeperbook } from "@/lib/stores/keeperbook";
import { RIVER_VIEW, usePrimaryView } from "@/lib/stores/primary-view";
import { usePaperTheme } from "./page";
import { PageView } from "./page-view";
import { KeeperbookShelf } from "./shelf";
import { chooseDrive, editNote, keeperbookShelf, openShelfPage } from "./shelf-host";
import { useSystemBack } from "./use-system-back";

export default function KeeperbookView() {
  const open = useKeeperbook((state) => state.page);
  const overMap = useKeeperbook((state) => state.overMap);
  const onMap = usePrimaryView() === RIVER_VIEW;
  // One left over the map is not this view's: whoever comes here by another way finds the shelf.
  const page = overMap && !onMap ? null : open;
  // On a desktop the sidebar beside it is the way out.
  const { phone } = useShellLayout();
  useSystemBack(phone);
  const { toggle } = usePaperTheme();
  if (page !== null) {
    return (
      <PageView
        key={page.entryId}
        location={page}
        onBack={keeperbookStore.getState().closePage}
        fromRiver={overMap}
        onOpen={
          overMap ? keeperbookStore.getState().openOverMap : keeperbookStore.getState().openPage
        }
      />
    );
  }
  return (
    <KeeperbookShelf
      shelf={keeperbookShelf()}
      onOpenPage={openShelfPage}
      onLeave={phone ? goToRootView : null}
      onTheme={toggle}
      onEditNote={editNote}
      onChooseDrive={chooseDrive}
    />
  );
}
