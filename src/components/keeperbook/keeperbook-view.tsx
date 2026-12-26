/** Keeperbook's view: the shelf, or the page that is open over it. */
import { useNoServer } from "@/hooks/use-no-server";
import { useShellLayout } from "@/hooks/use-shell-layout";
import { goToRootView } from "@/lib/go-to-view";
import { keeperbookStore, useKeeperbook } from "@/lib/stores/keeperbook";
import { usePaperTheme } from "./page";
import { PageView } from "./page-view";
import { KeeperbookShelf } from "./shelf";
import { chooseDrive, editNote, keeperbookShelf, openShelfPage, setServer } from "./shelf-host";
import { useSystemBack } from "./use-system-back";

export default function KeeperbookView() {
  const page = useKeeperbook((state) => state.page);
  // On a desktop the sidebar beside it is the way out.
  const { phone } = useShellLayout();
  useSystemBack(phone);
  const { toggle } = usePaperTheme();
  const noServer = useNoServer();
  if (page !== null) {
    return (
      <PageView
        key={page.entryId}
        location={page}
        onBack={keeperbookStore.getState().closePage}
        onOpen={keeperbookStore.getState().openPage}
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
      onSetServer={noServer ? setServer : null}
    />
  );
}
