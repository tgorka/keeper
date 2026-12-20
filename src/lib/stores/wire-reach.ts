/**
 * The wire's reach as the webview reads it (RJ/AD-6, KD/AD-8): the pairs the person listed in
 * Settings (`wire.domains`), the reach an agent that owns a surface has.
 *
 * - {@link readWireReach} reads it fresh, every call: a node an agent names resolves only while its
 *   domain is listed now, never under a reach read before the person changed it.
 * - {@link wireReachStore} counts the person's changes to the wire's settings
 *   ({@link wireReachChanged}, called once Settings has written one): a host of agent surfaces keys
 *   its node resolver on the generation, so a change drops every node it had read.
 */
import { createStore } from "zustand/vanilla";
import { wireSettingsGet } from "@/lib/ipc/client";
import type { WireReachVm } from "@/lib/ipc/gen/WireReachVm";

export interface WireReachState {
  /** How many times the person changed the wire's settings in this document. */
  generation: number;
}

/** The changes to the wire's settings, created once at module load. */
export const wireReachStore = createStore<WireReachState>()(() => ({ generation: 0 }));

/** Settings wrote the wire's settings: every resolver keyed on the generation is rebuilt. */
export function wireReachChanged(): void {
  wireReachStore.setState((state) => ({ generation: state.generation + 1 }));
}

/** The wire's reach on this device, read now; rejects when it cannot be read. */
export async function readWireReach(): Promise<readonly WireReachVm[]> {
  const settings = await wireSettingsGet();
  return settings.domains;
}
