/**
 * The real River as the shell's ground draws it, with a shell a test gives. By itself, for a test puts it in the place of
 * `@/lib/contributions/journey-shell`, which the ground imports: what stands here must not import the ground.
 */
import RiverView, { type RiverViewProps } from "@/components/graph-journey/river-view";
import type { JourneyShell } from "@/components/graph-journey/shell-port";

let shell: JourneyShell | undefined;
/** The same with the accounts, one object for as long as the map stands. */
let withAccounts: JourneyShell | undefined;
export const giveShell = (next: JourneyShell): void => {
  shell = next;
  withAccounts = undefined;
};

/** `accounts` is what the ground hands to the shell's own binding, and goes the same way here. */
export function MapInShell({
  accounts,
  ...props
}: Omit<RiverViewProps, "shell"> & { accounts?: JourneyShell["Accounts"] }) {
  if (shell !== undefined) withAccounts ??= { ...shell, Accounts: accounts };
  return <RiverView {...props} shell={withAccounts} />;
}
