/**
 * The extension has no native agent store or wire settings. Leave the River slots empty and
 * grant the node resolver no domains, without bundling the desktop transport.
 */
import { createStore } from "zustand/vanilla";
import type { WireReachState } from "@/lib/stores/wire-reach";

export function AgentSlot() {
  return null;
}

export const wireReachStore = createStore<WireReachState>()(() => ({ generation: 0 }));

export async function readWireReach(): Promise<readonly never[]> {
  return [];
}
