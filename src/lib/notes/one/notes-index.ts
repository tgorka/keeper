/**
 * What a list that is not the one of Notes asks the notes index of this device. Not by `notes_list`: that keeps the question it was
 * asked last of each vault, and tells the open list of Notes its changes by it.
 */
import type { CoreClient } from "@/lib/core";
import { filesDriveOf, notesVaults, notesWidget } from "@/lib/ipc/client";
import type { OrdinaryNote, ShelfPlace } from "@/lib/keeperbook/shelf";
import { notePathForFile } from "@/lib/vault-link/rule";
import { sameDrive, type VaultAt } from "./note";

export interface IndexedVault extends VaultAt {
  /** It has read all of the vault once. */
  readonly indexed: boolean;
}

export interface NotesIndex {
  /** The vaults of this device; none where it keeps no notes. */
  vaults(): Promise<readonly IndexedVault[]>;
  /** The notes tagged `private` or below, on the map or in their own text, by their paths in the vault. */
  privatePaths(vaultId: string): Promise<ReadonlySet<string>>;
}

const isUnsupported = (error: unknown): boolean =>
  (error as { code?: unknown } | null)?.code === "unsupported";

export function notesIndex(client: Pick<CoreClient, "call">): NotesIndex {
  return {
    async vaults() {
      const vaults = await notesVaults().catch((error: unknown) => {
        if (isUnsupported(error)) return [];
        throw error;
      });
      if (vaults.length === 0) return [];
      const { domains } = await client.call("app.domains", {});
      const serverOf = new Map(domains.map(({ domain, server }) => [domain, server]));
      return await Promise.all(
        vaults.map(async ({ id, profileId, subfolder, indexed }) => {
          const drive = await filesDriveOf(profileId);
          const server = drive === null ? undefined : serverOf.get(drive.domain);
          return {
            vault: { id, profileId, subfolder },
            place: drive === null || server === undefined ? null : { server, ...drive },
            indexed,
          };
        }),
      );
    },
    async privatePaths(vaultId) {
      return new Set((await notesWidget(vaultId, "refs", "tag:private")).map(({ path }) => path));
    },
  };
}

/**
 * `files` of the drive `place`, those that the index knows to be private tagged so: the map says it only of a note whose node has
 * the tag, not of one that has it in its text. A file of a vault that is still being read is left out until that is known.
 */
export async function withPrivacy(
  files: readonly OrdinaryNote[],
  place: ShelfPlace,
  index: NotesIndex,
): Promise<OrdinaryNote[]> {
  const here = (await index.vaults()).filter(
    (one) => one.place !== null && sameDrive(one.place, place),
  );
  if (here.length === 0) return [...files];
  const kept = new Map(
    await Promise.all(
      here.map(
        async ({ vault, indexed }) =>
          [vault.id, indexed ? await index.privatePaths(vault.id) : null] as const,
      ),
    ),
  );
  const vaults = here.map(({ vault }) => vault);
  return files.flatMap((file) => {
    // One drive is one profile, however many vaults lie in it.
    const at = notePathForFile(vaults, vaults[0].profileId, file.path);
    if (at === null) return [file];
    const known = kept.get(at.vaultId) ?? null;
    if (known === null) return [];
    return known.has(at.vaultPath)
      ? [{ ...file, tags: [...(file.tags ?? []), "private"] }]
      : [file];
  });
}
