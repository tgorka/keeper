/**
 * Where a module's nodes are on the river map (graph-modules E03 S1): in every drive on this device
 * the collection that says `keeper:module`, whatever that drive calls it.
 */
import { useEffect, useState } from "react";
import { useStore } from "zustand";
import { logFailure } from "@/lib/failure";
import { nodeLink } from "@/lib/links/keeper-link";
import type { DriveFolder } from "./drive-folders";
import { drawnStore } from "./published";

/** A module's node in one drive. */
export interface NodeAt {
  domain: string;
  server: string;
  node: string;
}

/** A node that holds settings of a module, by what its drive calls it. */
export interface SettingsNode extends NodeAt {
  title: string;
}

/** By module, its node in each drive that has one, in the drives' order. */
export type ModuleNodes = ReadonlyMap<string, readonly NodeAt[]>;

export const NO_NODES: ModuleNodes = new Map();

/**
 * The nodes of `modules` in every drive, for as long as the map is on screen. What looks for them comes
 * once a map has drawn (`follow-nodes.ts`), and no map waits for it: a feature stands where it would
 * without them until they are known.
 */
export function useModuleNodes(modules: readonly string[]): ModuleNodes {
  const drawn = useStore(drawnStore, (s) => s.drawn);
  const [nodes, setNodes] = useState(NO_NODES);
  const asked = modules.join("\n");
  useEffect(() => {
    setNodes(NO_NODES);
    if (asked === "" || !drawn) return;
    let here = true;
    let stop = () => {};
    import("./follow-nodes").then(({ followNodes }) => {
      if (here) stop = followNodes(asked.split("\n"), setNodes);
    }, logFailure("places.modules"));
    return () => {
      here = false;
      stop();
    };
  }, [asked, drawn]);
  return nodes;
}

const NO_SETTINGS: readonly SettingsNode[] = [];

/** The nodes that hold the settings of the module whose nodes are `at`, asked for as this mounts. */
export function useSettingsNodes(at: readonly NodeAt[]): readonly SettingsNode[] {
  const [nodes, setNodes] = useState(NO_SETTINGS);
  useEffect(() => {
    let here = true;
    import("./follow-nodes")
      .then(({ settingsNodes }) => settingsNodes(at))
      .then((found) => {
        if (here) setNodes(found);
      }, logFailure("places.modules.settings"));
    return () => {
      here = false;
    };
  }, [at]);
  return nodes;
}

/**
 * The stones a feature stands on, by link: its module's node in each drive, and in a drive that has
 * none, because it is not shaped by modules yet, the folder the feature is found by there.
 *
 * Several drives of one domain share its graph, which gives one node. Where that is the folder of one
 * of them, the others have none of their own and keep theirs.
 */
export function stonesOf(at: readonly NodeAt[], folders: readonly DriveFolder[]): string[] {
  const nodes = at.map(({ domain, node }) => nodeLink(domain, node));
  const others = folders.flatMap(({ domain, link }) => {
    if (link === null || nodes.includes(link)) return [];
    const shaped = at.some((one) => one.domain === domain);
    const elsewhere = folders.some(
      (one) => one.domain === domain && nodes.includes(one.link ?? ""),
    );
    return shaped && !elsewhere ? [] : [link];
  });
  return [...nodes, ...others];
}
