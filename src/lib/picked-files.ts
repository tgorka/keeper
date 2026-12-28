/**
 * What the system's file chooser answered, ready to be read later.
 *
 * On an iPhone the chooser hands keeper a copy of each file, by its `file://` address, and the next
 * file of the same name takes its place. Rust moves each into keeper's own folder at once and lets it
 * go when keeper has its bytes (`keeper_files::picked`). A computer's chooser answers the person's own
 * paths, which stay as they are.
 */
import { pickedTake } from "@/lib/ipc/client";

export async function pickedFiles(picked: string | string[] | null): Promise<string[] | null> {
  const paths = picked === null ? [] : Array.isArray(picked) ? picked : [picked];
  if (paths.length === 0) return null;
  return paths.some((path) => path.startsWith("file://")) ? await pickedTake(paths) : paths;
}
