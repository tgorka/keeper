/**
 * Where a feature's own folders stand on the river map: the `recordings` or `sessions` role's folder
 * of every drive, and `settings` at the top of the home domain's drive (epic-journey-places, JP/AD-1).
 *
 * Read from the replicas on this device when River opens, and again when a drive's graph says it
 * moved: a folder made, renamed or bound to its node on another device is found without leaving the
 * map. A drive that cannot be read leaves the others theirs, and is asked again, ever more rarely:
 * just after keeper starts, its domain may not be here yet.
 */
import { useEffect, useRef, useState } from "react";
import { type CoreWatch, coreClient } from "@/lib/core";
import { logFailure } from "@/lib/failure";
import { filesReadonlyListAll } from "@/lib/files-list-all";
import { filesReadonlyRoots, filesRoles, type ReadOnlyRootVm } from "@/lib/ipc/client";
import type { WriteVerdict } from "@/lib/ipc/gen/WriteVerdict";
import { nodeLink } from "@/lib/links/keeper-link";
import { afterQuiet } from "@/lib/quiet";
import type { DriveHere } from "./drive-name";

/** One feature's folder in one drive. */
export interface DriveFolder extends DriveHere {
  /** Drive-relative, as the drive lists it. */
  path: string;
  /** Its stone on the map; `null` while the graph holds no node for it. */
  link: string | null;
  /** The id keeper keys this drive by where it keeps recordings; `null` where nothing is written. */
  profileId: string | null;
}

/**
 * A drive that was asked, and whether its domain lets anything be written into it, in Rust's words. It
 * may have no folder on this device.
 */
export interface DriveAsked extends DriveHere {
  write: WriteVerdict;
  /** It could not be read this time: whether it has such a folder is not known. */
  unread?: boolean;
}

/** What one read found, and whether a drive kept it from finding all. */
export interface FoldersFound {
  folders: DriveFolder[];
  /** Every drive asked, whether it has such a folder or not. */
  drives: DriveAsked[];
  /** The domains read, for whose changes to listen. */
  domains: string[];
  whole: boolean;
}

/** A role's name in `files_roles`. */
const RECORDINGS_ROLE = "recordings";
const SESSIONS_ROLE = "sessions";
const SETTINGS_FOLDER = "settings";

/** The folder of `parent` that `is` names, with its node. */
async function folderIn(
  { domain, drive }: ReadOnlyRootVm,
  parent: string,
  is: (entry: { name: string; path: string }) => boolean,
): Promise<DriveFolder | null> {
  const { entries, editId } = await filesReadonlyListAll(domain, drive, parent);
  const found = entries.find((entry) => entry.kind === "folder" && is(entry));
  if (found === undefined) return null;
  return {
    domain,
    drive,
    path: found.path,
    link: found.node === null ? null : nodeLink(domain, found.node.id),
    profileId: editId,
  };
}

async function inEvery(
  roots: readonly ReadOnlyRootVm[],
  find: (root: ReadOnlyRootVm) => Promise<DriveFolder | null>,
): Promise<FoldersFound> {
  const found = await Promise.allSettled(roots.map(find));
  const folders: DriveFolder[] = [];
  for (const one of found) {
    if (one.status === "rejected") logFailure("places.folders")(one.reason);
    else if (one.value !== null) folders.push(one.value);
  }
  return {
    folders,
    drives: roots.map(({ domain, drive, write }, at) => ({
      domain,
      drive,
      write,
      ...(found[at].status === "rejected" && { unread: true }),
    })),
    domains: [...new Set(roots.map(({ domain }) => domain))],
    whole: found.every(({ status }) => status === "fulfilled"),
  };
}

/**
 * Each drive's folder of `role`. A drive that keeps it at its top is not here: that stone is the
 * drive's own, and a feature on it would hide what else the drive is.
 */
async function findRoleFolders(role: string): Promise<FoldersFound> {
  return await inEvery(await filesReadonlyRoots(), async (root) => {
    const path = (await filesRoles(root.domain, root.drive))[role];
    if (path === undefined || path === "") return null;
    const parent = path.slice(0, Math.max(0, path.lastIndexOf("/")));
    return await folderIn(root, parent, (entry) => entry.path === path);
  });
}

/** Each drive's recordings folder. */
export const findRecordingsFolders = () => findRoleFolders(RECORDINGS_ROLE);
/** Each drive's sessions folder, where the companion's conversations are kept. */
export const findSessionsFolders = () => findRoleFolders(SESSIONS_ROLE);

/** `settings` at the top of the drives of `domain`, the organisation's own. */
export async function findSettingsFolder(domain: string): Promise<FoldersFound> {
  const roots = (await filesReadonlyRoots()).filter((root) => root.domain === domain);
  const found = await inEvery(roots, (root) =>
    folderIn(root, "", ({ name }) => name.toLowerCase() === SETTINGS_FOLDER),
  );
  // The domain is this person's and none of its drives is here: they are still on their way.
  return { ...found, domains: [domain], whole: found.whole && roots.length > 0 };
}

/** A burst of changes is one read, this long after its first. */
export const CHANGED_WAIT_MS = 3_000;
/** What could not be read, or has no node yet, is asked for again after these. */
export const AGAIN_MS = [3_000, 10_000, 30_000, 60_000];

const NONE: Pick<FoldersFound, "folders" | "drives"> = { folders: [], drives: [] };

/**
 * What `find` finds, for as long as the map is on screen. `find` is read again when it is another
 * function: keep it stable. `null` finds nothing.
 */
export function useDriveFolders(
  find: (() => Promise<FoldersFound>) | null,
): Pick<FoldersFound, "folders" | "drives"> {
  const [found, setFound] = useState<FoldersFound | null>(null);
  const again = useRef(0);
  // biome-ignore lint/correctness/useExhaustiveDependencies: another `find` starts from nothing.
  useEffect(() => {
    setFound(null);
    again.current = 0;
  }, [find]);

  const domains = found?.domains.join("\n") ?? "";
  const [asked, ask] = useState(0);

  // biome-ignore lint/correctness/useExhaustiveDependencies: `asked` is the ask to read again.
  useEffect(() => {
    if (find === null) return;
    let live = true;
    let timer: ReturnType<typeof setTimeout> | null = null;
    const later = () => {
      const wait = AGAIN_MS[Math.min(again.current, AGAIN_MS.length - 1)];
      again.current += 1;
      timer = setTimeout(() => ask((n) => n + 1), wait);
    };
    find().then(
      (next) => {
        if (!live) return;
        setFound((now) => (JSON.stringify(now) === JSON.stringify(next) ? now : next));
        if (!next.whole || next.folders.some(({ link }) => link === null)) later();
        else again.current = 0;
      },
      (raw: unknown) => {
        if (!live) return;
        logFailure("places.folders")(raw);
        later();
      },
    );
    return () => {
      live = false;
      if (timer !== null) clearTimeout(timer);
    };
  }, [find, asked]);

  useEffect(() => {
    if (domains === "") return;
    const read = new Set(domains.split("\n"));
    const client = coreClient();
    const watches: CoreWatch[] = [];
    let live = true;
    let timer: ReturnType<typeof setTimeout> | null = null;
    let held = () => {};
    const onEvent = () => {
      timer ??= setTimeout(() => {
        // While it is quiet it is only known that something changed: one read, after it.
        held = afterQuiet(() => {
          timer = null;
          ask((n) => n + 1);
        });
      }, CHANGED_WAIT_MS);
    };
    // Without a watch the folders stand as they were read; the map itself says a drive is not here.
    client.call("app.domains", {}).then(({ domains: held }) => {
      if (!live) return;
      for (const { server, domain } of held) {
        if (!read.has(domain)) continue;
        const watch = client.watch("graph.watch", { target: { server, domain } }, { onEvent });
        watch.started.catch(logFailure("places.watch"));
        watches.push(watch);
      }
    }, logFailure("places.watch"));
    return () => {
      live = false;
      if (timer !== null) clearTimeout(timer);
      held();
      for (const watch of watches) watch.stop();
    };
  }, [domains]);

  return found ?? NONE;
}
