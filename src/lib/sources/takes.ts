/**
 * Whether a drive takes the address of a place in a program (graph-modules E07 S5, D-93): its server says so,
 * and keeper asks what it was last told. An older keeper's map of a drive stops at such a node. The last word
 * is Rust's, when the address is added.
 */
import type { CoreClient } from "@/lib/core";
import type { DomainVm } from "@/lib/core/gen/operations";
import { logFailure } from "@/lib/failure";

/** Said of a program's address in a drive that takes none, in the words of Rust (`source_edits.rs`). */
export const WEB_ALONE = "This drive takes web addresses alone.";

const logTakes = logFailure("sources.takes");

/** `null`: it could not be read, which is no answer to tell a person. */
export async function takesPrograms(
  client: Pick<CoreClient, "call">,
  { server, domain }: DomainVm,
): Promise<boolean | null> {
  try {
    const { domains } = await client.call("accounts.domains", { target: { server, domain } });
    return domains.some(({ name, programLocators }) => name === domain && programLocators === true);
  } catch (raw) {
    logTakes(raw);
    return null;
  }
}

/** Whether any of `drives` does. */
export const oneTakesPrograms = async (
  client: Pick<CoreClient, "call">,
  drives: readonly DomainVm[],
): Promise<boolean> =>
  (await Promise.all(drives.map((drive) => takesPrograms(client, drive)))).includes(true);
