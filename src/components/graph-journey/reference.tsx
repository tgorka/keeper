/**
 * What a node stands for (D-109): a file or a folder of the drive, a setting, a node of the graph alone,
 * what is so now, or something outside keeper. This is the one place that knows the icons and the words.
 * It stands on every row, so it comes with the map and is light: its icons are ones keeper has loaded by
 * then. Where a node leads is said in `reference-line.tsx`, which comes with the inspector.
 *
 * What the node's `source` says comes first, then a module that keeper reads as it is now, then what the
 * drive says (`stands_for`). An older keeper says none of it: then nothing is drawn, for nothing is known.
 */
import {
  Activity,
  AppWindow,
  Cloud,
  Database,
  File,
  Folder,
  GitBranch,
  Globe,
  Link,
  type LucideIcon,
  Monitor,
  Server,
  Settings,
  Waypoints,
} from "lucide-react";
import type { GraphRiverNodeVm, GraphStandsFor } from "@/lib/core/gen/operations";

interface Look {
  Icon: LucideIcon;
  words: string;
}

/** The one table: what lies in keeper by its value, what lies outside by its locator's kind. */
export const REFERENCES: {
  inside: Readonly<Record<GraphStandsFor | "live", Look>>;
  outside: Readonly<Record<string, Look>>;
  /** Outside, of a kind that is not in the list. */
  other: Look;
} = {
  inside: {
    file: { Icon: File, words: "File in the drive" },
    folder: { Icon: Folder, words: "Folder in the drive" },
    setting: { Icon: Settings, words: "Setting in the drive" },
    graph: { Icon: Waypoints, words: "Only in the graph" },
    live: { Icon: Activity, words: "What is so now" },
  },
  outside: {
    https: { Icon: Globe, words: "Web page" },
    git: { Icon: GitBranch, words: "Repository" },
    s3: { Icon: Cloud, words: "File in another store" },
    relational: { Icon: Database, words: "Database" },
    ssh_fs: { Icon: Server, words: "File on another computer" },
    local_fs: { Icon: Monitor, words: "File on this computer" },
    program: { Icon: AppWindow, words: "Place in a program" },
  },
  other: { Icon: Link, words: "Outside keeper" },
};

/** The modules that keeper reads as they are now, whatever their folders hold. */
const LIVE = /^(activity|sync|devices|tokens|logs|jobs|notifications|versions)$/;

/** A drive names its kinds itself: `constructor` is no row of the table. */
const has = (table: object, key: string): boolean => Object.keys(table).includes(key);

/** All of a node that decides it. */
export type Referring = Pick<GraphRiverNodeVm, "kind" | "module" | "source" | "stands_for">;

export interface Reference extends Look {
  /** Its row of the table: a value, or a locator's kind as the graph has it. */
  is: string;
}

/** What `node` stands for; `null` where an older keeper says nothing, or a newer one an unknown word. */
export function referenceOf(node: Referring): Reference | null {
  const { source, stands_for: stands } = node;
  const { inside, outside, other } = REFERENCES;
  if (source !== undefined) {
    return { is: source, ...(has(outside, source) ? outside[source] : other) };
  }
  if (stands === undefined || !has(inside, stands)) return null;
  const live = node.kind === "Collection" && node.module != null && LIVE.test(node.module);
  const is = live ? "live" : stands;
  return { is, ...inside[is] };
}

/** The words as they follow a node's name in what a screen reader says; empty where nothing is known. */
export function referenceWords(node: Referring | undefined): string {
  const reference = node === undefined ? null : referenceOf(node);
  return reference === null ? "" : `, ${reference.words}`;
}

/** After the name for speech. Only repeat a drive file or folder visually if this is its sole icon. */
export function ReferenceMark({ node, sole }: { node: Referring; sole?: boolean }) {
  const reference = referenceOf(node);
  if (reference === null) return null;
  const { Icon, is, words } = reference;
  const spoken = <span className="sr-only">, {words}</span>;
  if (!sole && node.source === undefined && (is === "file" || is === "folder")) return spoken;
  return (
    <span className="journey-reference" data-reference={is} title={words}>
      <Icon aria-hidden />
      {spoken}
    </span>
  );
}
