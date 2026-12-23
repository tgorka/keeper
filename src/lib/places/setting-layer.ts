/**
 * Where the value of a setting comes from, in words, as a stone says it beside the setting
 * (graph-modules E03 S4): a file that decides it, this device, or keeper itself.
 *
 * A layer is words and nothing else. One that keeper's list of settings files does not have, as a
 * drive's shared document, says its own with {@link decidedBy}.
 */
import { type ConfigLayersState, overrideFor } from "@/lib/stores/config-layers";

export interface SettingLayer {
  layer: string;
  /** Why the value cannot be changed here; `null` when it can. */
  off: string | null;
}

export const THIS_DEVICE = "this device";
export const KEEPERS_OWN = "keeper's own";
/** Neither "no file" nor "a file": the list of files could not be read. */
export const NOT_KNOWN = "not known";

/** A layer over this device's own, by its words: a change made here would not count. */
export const decidedBy = (words: string): SettingLayer => ({
  layer: words,
  off: "It is set there, so it cannot be changed here.",
});

/** The layer of what could not be read. */
export const unknownLayer: SettingLayer = { layer: NOT_KNOWN, off: null };

/** The layer of a value this device decides. `set`: it is another than keeper starts with. */
export const ownLayer = (set: boolean): SettingLayer => ({
  layer: set ? THIS_DEVICE : KEEPERS_OWN,
  off: null,
});

/** The layer of the setting `key`, as keeper's list of settings files has it now. */
export function settingLayer(files: ConfigLayersState, key: string, set: boolean): SettingLayer {
  if (files.layers === null) return unknownLayer;
  const file = overrideFor(files, key);
  return file === null ? ownLayer(set) : decidedBy(file.source);
}
