/**
 * The wire's reach as the webview reads it (RJ/AD-6, KD/AD-8): the pairs the person listed in
 * Settings (`wire.domains`), the reach an agent that owns a surface has.
 *
 * - {@link readWireReach} reads it fresh: a node an agent names resolves only while its domain is
 *   listed now, never under a reach read before the person changed it. Reads that overlap share one
 *   `wire_settings_get` (each builds a runtime in the shell); none is kept once it settles, and a
 *   change of the settings starts a new one, so no read after it joins one begun before.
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

/** The read in flight, shared by every caller until it settles or the settings change. */
let inFlight: Promise<readonly WireReachVm[]> | null = null;

/** Settings wrote the wire's settings: every resolver keyed on the generation is rebuilt. */
export function wireReachChanged(): void {
  inFlight = null;
  wireReachStore.setState((state) => ({ generation: state.generation + 1 }));
}

/** The wire's reach on this device, read now; rejects when it cannot be read. */
export function readWireReach(): Promise<readonly WireReachVm[]> {
  if (inFlight !== null) {
    return inFlight;
  }
  const read: Promise<readonly WireReachVm[]> = wireSettingsGet()
    .then((settings) => settings.domains)
    .finally(() => {
      // Nothing settled is kept: the next read asks again.
      if (inFlight === read) {
        inFlight = null;
      }
    });
  inFlight = read;
  return read;
}
