/** From a file somewhere in keeper to the page it is. Small: every surface that opens files has it. */
import { type CoreClient, coreClient } from "@/lib/core";
import type { FilesLsAnswer } from "@/lib/core/gen/modules/files";
import { logFailure } from "@/lib/failure";
import { goToView } from "@/lib/go-to-view";
import { filesDriveOf } from "@/lib/ipc/client";
import { phoneSurfaceFor } from "@/lib/phone-surfaces";
import { capabilitiesStore } from "@/lib/stores/capabilities";
import { keeperbookStore, type PagePlace } from "@/lib/stores/keeperbook";
import type { ViewerFile } from "@/lib/viewers/types";
import { foldName, pageTitle } from "./page-name";

/** The server of a domain this device holds; `null` for one it does not. */
export async function serverOf(client: CoreClient, domain: string): Promise<string | null> {
  const { domains } = await client.call("app.domains", {});
  return domains.find((one) => one.domain === domain)?.server ?? null;
}

/** Where the page `file` lies, by its entry or by its folder on this device; `null` for nowhere. */
export async function placeOfFile(client: CoreClient, file: ViewerFile): Promise<PagePlace | null> {
  const title = pageTitle(file.name);
  if (file.drive != null) {
    const { domain, entryId } = file.drive;
    const server = file.drive.server ?? (await serverOf(client, domain));
    return server === null ? null : { server, domain, entryId, title };
  }
  if (file.profileId === null) return null;
  const at = await filesDriveOf(file.profileId);
  if (at === null) return null;
  const server = await serverOf(client, at.domain);
  if (server === null) return null;
  const target = { server, domain: at.domain };
  const folder = file.relativePath.slice(0, Math.max(0, file.relativePath.lastIndexOf("/")));
  let after: string | null = null;
  do {
    const answer: FilesLsAnswer = await client.call("files.ls", {
      target,
      drive: at.drive,
      path: folder,
      limit: 2000,
      ...(after === null ? {} : { after }),
    });
    if (!("entries" in answer)) return null;
    for (const raw of answer.entries) {
      const { id, name } = raw as { id?: unknown; name?: unknown };
      if (typeof id !== "string" || typeof name !== "string") continue;
      if (foldName(name) === foldName(file.name)) return { ...target, entryId: id, title };
    }
    after = answer.next ?? null;
  } while (after !== null);
  return null;
}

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
