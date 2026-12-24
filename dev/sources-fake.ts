/**
 * keeper's Rust as the map's outside addresses ask it (`source_open`, D-89), over the nodes of
 * {@link OUTSIDE}: for the browser rig and for tests. What it does is `keeper_core::platform::open_source`'s and proved
 * there; nothing is opened here, `handed` says what would have been.
 */
import type { SourceAgreedVm } from "@/lib/ipc/gen/SourceAgreedVm";
import type { SourceOpenedVm } from "@/lib/ipc/gen/SourceOpenedVm";
import { openingOf } from "@/lib/sources/resolvers";
import { OUTSIDE, type OutsideNode } from "./river-fixture";

export interface SourcesFakeOptions {
  nodes?: readonly OutsideNode[];
  /** Whether a path is on this computer. */
  here?(path: string): boolean;
  /** The schemes this computer has a program for; without them, every one. */
  programs?: readonly string[];
}

export function sourcesFake({
  nodes = OUTSIDE,
  here = () => true,
  programs,
}: SourcesFakeOptions = {}) {
  const allowed = new Set<string>();
  const handed: string[] = [];
  return {
    allowed,
    handed,
    async open({ node }: { node: string }, agreed: SourceAgreedVm | null): Promise<SourceOpenedVm> {
      const named = nodes.find(({ id }) => id === node);
      const { address = "", by = "me" } = named ?? {};
      const { how } = openingOf(named?.kind, address);
      if (how !== "folder" && how !== "program") return { state: "nothing" };
      const scheme = how === "folder" ? "file" : address.split("://")[0].toLowerCase();
      const yes = agreed?.address === address;
      if (!yes && !(by === "me" && allowed.has(scheme))) {
        const question = { address, scheme, writtenBy: by, mayAlways: by === "me" };
        return { state: "asks", question };
      }
      if (yes && agreed.always && by === "me") allowed.add(scheme);
      if (how === "folder" && !here(address)) return { state: "notHere" };
      if (how === "program" && programs?.includes(scheme) === false) {
        return { state: "noProgram", scheme };
      }
      handed.push(address);
      return { state: "opened", scheme, always: by === "me" && allowed.has(scheme) };
    },
    async askAgain(scheme: string) {
      allowed.delete(scheme);
      return null;
    },
  };
}
