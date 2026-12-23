/**
 * A module's settings on its stone (graph-modules E03 S4): an act of the stone opens them, and until
 * they are closed they have the stone to themselves. Nothing of them is loaded or read before that
 * press: it mounts the module's fill of `node/settings/v1` (`feeds.tsx`), which says them as data.
 */
import { useMemo } from "react";
import { useStore } from "zustand";
import { createStore } from "zustand/vanilla";
import type { PlaceAct, PlaceFace, PlaceLink } from "@/components/graph-journey/places/contract";
import { nodeLink } from "@/lib/links/keeper-link";
import type { SettingsNode } from "./module-nodes";

/** What a module's fill says of its settings. */
export type NodeSettings = Pick<PlaceFace, "lead" | "settings" | "links" | "note">;

/** The nodes that hold a module's settings, each a neighbour of its stone. */
export const configuredBy = (nodes: readonly SettingsNode[]): PlaceLink[] =>
  nodes.map(({ domain, server, node, title }) => ({
    id: `settings:${domain}/${node}`,
    verb: "Configures",
    inward: true,
    title,
    icon: "gear",
    drive: { domain, server },
    target: { to: "node", link: nodeLink(domain, node) },
  }));

/**
 * By module: `null` closed, `"asked"` from the press until its fill has said them, `"failed"` closed
 * because its code did not come. A module without such a fill is not in it.
 */
type SettingsNow = NodeSettings | "asked" | "failed" | null;

export const settingsStore = createStore<Readonly<Record<string, SettingsNow>>>(() => ({}));

/** Say which modules have settings here; the ones open stay so. */
export function offerSettings(modules: readonly string[]): void {
  const now = settingsStore.getState();
  settingsStore.setState(Object.fromEntries(modules.map((one) => [one, now[one] ?? null])), true);
}

/** Whether `module`'s fill is to be mounted. */
export const areOpen = (now: SettingsNow | undefined): boolean =>
  now != null && now !== "failed" /* its next press asks again */;

/** Say `module`'s settings; `null` closes them. Closed ones are not opened by an answer that comes late. */
export function giveSettings(module: string, settings: NodeSettings | "failed" | null): void {
  if (areOpen(settingsStore.getState()[module])) settingsStore.setState({ [module]: settings });
}

/** Opens them, and answers once they are said: until then the act is on its way. */
function openSettings(module: string): Promise<string | null> {
  return new Promise((done) => {
    const stop = settingsStore.subscribe(({ [module]: now }) => {
      if (now === "asked") return;
      stop();
      done(now === "failed" ? "These settings could not be loaded. Try again." : null);
    });
    settingsStore.setState({ [module]: "asked" });
  });
}

/** What a view puts on its stone: the act that opens the settings or, opened, the whole face. */
export interface SettingsHere {
  act: PlaceAct;
  face: PlaceFace | null;
}

/** `null` where `module` has no settings. */
export function useSettingsHere(module: string): SettingsHere | null {
  const now = useStore(settingsStore, (s) => s[module]);
  return useMemo(() => {
    if (now === undefined) return null;
    const open = now === null || typeof now === "string" ? null : now;
    return {
      act: {
        id: "settings",
        label: "Settings",
        icon: "gear",
        run: () => openSettings(module),
      },
      face: open && {
        ...open,
        acts: [],
        rows: [],
        empty: "",
        cancel: () => giveSettings(module, null),
        done: true,
      },
    };
  }, [module, now]);
}
