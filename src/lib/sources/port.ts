/**
 * keeper's own way out for what stands outside keeper and is no web page (graph-modules E07 S2, D-89): its
 * Rust, which knows the node's address and who wrote it, asks the person first, and has the last word.
 * keeper's page in a browser has no such way.
 */
import type { SourceAgreedVm } from "@/lib/ipc/gen/SourceAgreedVm";
import type { SourceOpenedVm } from "@/lib/ipc/gen/SourceOpenedVm";

/** A node, by its id in its drive. */
export interface SourceAt {
  server: string;
  domain: string;
  node: string;
}

export interface SourcesPort {
  /** Goes on with opening what `at` names; `agreed` is what the person said to the question before. */
  open(at: SourceAt, agreed: SourceAgreedVm | null): Promise<SourceOpenedVm>;
  /** From now on the person is asked about addresses of `scheme` again. */
  askAgain(scheme: string): Promise<unknown>;
}
