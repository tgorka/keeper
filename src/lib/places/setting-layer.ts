/**
 * Where the value of a setting comes from, in words, as a stone says it beside the setting
 * (graph-modules E03 S4): a file that decides it, the person's devices, this device, or keeper itself.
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
/** Set by the person, and their account carries it to every device they sign in on. */
export const ALL_YOUR_DEVICES = "all your devices";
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

/**
 * The layer of a value the person decides. `set`: it is another than keeper starts with. `everywhere`:
 * the person's account carries it to their other devices, so a change here is a change on all of them.
 */
export const ownLayer = (set: boolean, everywhere = false): SettingLayer => ({
  layer: !set ? KEEPERS_OWN : everywhere ? ALL_YOUR_DEVICES : THIS_DEVICE,
  off: null,
});

/** The layer of the setting `key`, as keeper's list of settings files has it now. */
export function settingLayer(
  files: ConfigLayersState,
  key: string,
  set: boolean,
  everywhere = false,
): SettingLayer {
  if (files.layers === null) return unknownLayer;
  const file = overrideFor(files, key);
  return file === null ? ownLayer(set, everywhere) : decidedBy(file.source);
}

/** Where a drive's shared document says it, by whose document that is (D-97). */
export const THIS_DRIVES_OWN = "this drive's own";
export const THE_ORGANISATIONS = "the organisation's";
/** Of old versions nobody said anything: what that comes to, for keeper has no default of its own. */
export const KEPT_FOR_EVER = "kept for ever";

export const sharedLayer = (layer: "drive" | "general" | null): string =>
  layer === "drive" ? THIS_DRIVES_OWN : layer === "general" ? THE_ORGANISATIONS : KEPT_FOR_EVER;
