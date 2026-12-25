/** From a file in the main window to Keeperbook itself. */
import { coreClient } from "@/lib/core";
import { logFailure } from "@/lib/failure";
import { goToView } from "@/lib/go-to-view";
import { phoneSurfaceFor } from "@/lib/phone-surfaces";
import { capabilitiesStore } from "@/lib/stores/capabilities";
import { keeperbookStore } from "@/lib/stores/keeperbook";
import { serverOf } from "./open-place";
import { pageTitle } from "./page-name";

/**
 * On a phone or a tablet: the page `entryId` in Keeperbook itself, which gives it the whole screen.
 * `false` where Keeperbook is not shown there, and nothing happened.
 */
export async function openInKeeperbook(
  domain: string,
  entryId: string,
  name: string,
): Promise<boolean> {
  const { capabilities } = capabilitiesStore.getState();
  if (phoneSurfaceFor("keeperbook", capabilities) === null) return false;
  try {
    const server = await serverOf(coreClient(), domain);
    if (server === null) return false;
    keeperbookStore.getState().openPage({ server, domain, entryId, title: pageTitle(name) });
    return goToView("keeperbook");
  } catch (error: unknown) {
    logFailure("keeperbook.open")(error);
    return false;
  }
}
