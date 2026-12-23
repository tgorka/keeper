/** A drive and who reads it, in the words a person is asked with before anything is written there (CO/AD-13). */
import type { CompanionDriveVm } from "@/lib/ipc/gen/CompanionDriveVm";
import type { CompanionReaderVm } from "@/lib/ipc/gen/CompanionReaderVm";

/** `Ana`, `Ana and Bo`, `Ana, Bo and Nixi`. */
const listed = (names: readonly string[]): string =>
  names.length < 2
    ? names.join("")
    : `${names.slice(0, -1).join(", ")} and ${names[names.length - 1]}`;

/** The drive by its name, and by its domain where that says more. */
export const driveName = ({ name, domain }: Pick<CompanionDriveVm, "name" | "domain">): string =>
  name === domain ? name : `${name} (${domain})`;

/** Everyone who reads a drive, people first, the agents called so. */
export function readerNames(readers: readonly CompanionReaderVm[]): string {
  const people = readers.filter(({ agent }) => !agent).map(({ name }) => name);
  const agents = readers.filter(({ agent }) => agent).map(({ name }) => `${name} (agent)`);
  return listed([...people, ...agents]);
}
