/**
 * The kinds a person can narrow recordings to, on the map's stone and in the archive: what is told of each
 * by a tag `recording/*` on its node, a person's or keeper-hq's.
 */
import type { RecordingFoldersVm } from "@/lib/ipc/gen/RecordingFoldersVm";
import type { RecordingsOf } from "@/lib/ipc/gen/RecordingsOf";
import type { RecordingsSortedVm } from "@/lib/ipc/gen/RecordingsSortedVm";

/** What can be listed, by Rust's words; `all` is every one, sorted or not. */
export const RECORDING_KINDS: readonly { id: string; label: string; of?: RecordingsOf }[] = [
  { id: "all", label: "All" },
  { id: "conversation", label: "Conversations", of: "conversation" },
  { id: "monologue", label: "Monologues", of: "monologue" },
  { id: "self", label: "Self", of: "self" },
  { id: "spoken", label: "Hide silence", of: "spoken" },
];

/**
 * What the drives say of a kind as the archive asks for it. A drive names a folder from its own root, the
 * archive from the folder that drive keeps recordings in, which its profile says.
 */
export function foldersOf(
  { stay, drives }: RecordingsSortedVm,
  profiles: readonly { id: string; subfolder: string }[],
): RecordingFoldersVm {
  const of = drives.flatMap(({ profileId, folders }) => {
    const root = profiles.find(({ id }) => id === profileId)?.subfolder;
    if (root === undefined) return [];
    const under = root === "" ? "" : `${root}/`;
    return folders
      .filter((folder) => folder.startsWith(under))
      .map((folder) => `${profileId}/${folder.slice(under.length)}`);
  });
  return { stay, of };
}
