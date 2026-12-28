/**
 * What an agent shows, as the river sees it (CV/AD-7, story 3.2). The river runs in a browser too,
 * so nothing here reaches keeper's own commands: `agent-show.ts`, which the app alone loads, says
 * here what is shown and takes from here where the person was.
 */
import { createStore } from "zustand/vanilla";

/** Who asked keeper to show something, as keeper's dispatcher knows it. */
export type WindowShowBy = "mcp" | "cli" | "local";

/** One verified `window.show` event from keeper's core host. */
export type WindowShowEvent =
  | {
      seq: number;
      server: string;
      domain: string;
      by: WindowShowBy;
      bringForward: boolean;
      kind: "node";
      node: string;
    }
  | {
      seq: number;
      server: string;
      domain: string;
      by: WindowShowBy;
      bringForward: boolean;
      kind: "path";
      path: string;
      drive?: string;
      folder?: string;
      entryId?: string;
    }
  | {
      seq: number;
      server: string;
      domain: string;
      by: WindowShowBy;
      bringForward: boolean;
      kind: "search";
      query: string;
    }
  | {
      seq: number;
      server: string;
      domain: string;
      by: WindowShowBy;
      bringForward: boolean;
      kind: "cypher";
      query: string;
    };

/** Opaque river snapshot captured by `river-view.tsx` and handed back verbatim on Back. */
export type RiverShowSnapshot = unknown;

export interface RiverShowHost {
  snapshot(): RiverShowSnapshot;
  /** They write by hand in the file that is open, or it is at work: it is not taken from under them. */
  penDown(): boolean;
  /** `go` once the file that is open lets the person go back to `snapshot`; not at all when it keeps them. */
  leave(snapshot: RiverShowSnapshot, go: () => void): void;
  restore(snapshot: RiverShowSnapshot): void;
}

/** What an agent shows now; stays `null` where no agent can show anything. */
export const agentShown = createStore<{ active: WindowShowEvent | null }>(() => ({
  active: null,
}));

let riverHost: RiverShowHost | null = null;

/** Register the mounted `river-view` snapshot/restore hooks (detached windows never register). */
export function registerRiverShowHost(host: RiverShowHost | null): () => void {
  riverHost = host;
  return () => {
    if (riverHost === host) {
      riverHost = null;
    }
  };
}

/** The mounted river, if any. */
export function mountedRiver(): RiverShowHost | null {
  return riverHost;
}

let takePending: () => RiverShowSnapshot | null = () => null;

/** Give the river the place it is to go back to once it is mounted. */
export function providePendingRiverRestore(take: () => RiverShowSnapshot | null): void {
  takePending = take;
}

/** Take the place the river is to go back to, once. */
export function takePendingRiverRestore(): RiverShowSnapshot | null {
  return takePending();
}
