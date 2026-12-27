/**
 * The kinds a person can narrow recordings to, on the map's stone and in the archive: what is told of each
 * by a tag `recording/*` on its node, a person's or keeper-hq's.
 */
import { spelled } from "@/lib/folder-spelling";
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
 * archive from the folder that drive keeps recordings in, which its profile says, in whatever capitals. One
 * whose document says an id is named by that as well: of two folders the archive may have taken the other.
 */
export function foldersOf(
  { stay, drives }: RecordingsSortedVm,
  profiles: readonly { id: string; subfolder: string }[],
): RecordingFoldersVm {
  const steps = (path: string) => path.split("/").filter(Boolean);
  const of = drives.flatMap(({ profileId, recordings }) => {
    const subfolder = profiles.find(({ id }) => id === profileId)?.subfolder;
    if (subfolder === undefined) return [];
    const deep = steps(subfolder).length;
    return recordings
      .map(({ folder }) => steps(folder))
      .filter((path) => spelled(path.slice(0, deep).join("/")) === spelled(subfolder))
      .map((path) => [profileId, ...path.slice(deep)].join("/"));
  });
  const sessions = drives.flatMap(({ profileId, recordings }) =>
    recordings.flatMap(({ sessionId }) => (sessionId ? [`${profileId}/${sessionId}`] : [])),
  );
  return { stay, of, sessions };
}
