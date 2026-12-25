/**
 * The commands of what the person saved (MW/AD-4): pins and kept searches, each under the name that
 * Rust made and keeps. Pure, and no part of keeper's own commands, which `parser.ts` reads: a saved one
 * takes no text and no drive, and only goes there.
 */

import { parseKeeperLink } from "@/lib/links/keeper-link";
import { folded } from "@/lib/places/command-name";
import { domainOf } from "../atlas";
import type { Pin, PlaceIcon } from "../places/contract";
import { pinKey } from "../places/pins";
import type { Places } from "../places/use-places";

export interface SavedCommand {
  /** As `pinKey` writes it. */
  key: string;
  /** Without its slash. */
  name: string;
  title: string;
  icon: PlaceIcon;
  /** Where it is, or what it says now. */
  detail: string;
  pin: Pin;
}

export interface SavedSources extends Pick<Places, "doc" | "byId"> {
  links: Pick<Places["links"], "get">;
}

/** What the bar needs of the map: what is saved, and a way there. */
export interface SavedInBar {
  places: SavedSources;
  /** As a press on its flag; `false` where this window cannot show it. */
  go(pin: Pin): boolean;
}

/** What `pin` is, in a word: what its icon says. */
export const kindOf = (pin: Pin): string => {
  if (pin.kind === "node") return pin.folder ? "Folder" : "File";
  return pin.kind === "search" ? "Kept search" : "Feature";
};

type Shown = Pick<SavedCommand, "title" | "icon" | "detail">;

function shownOf(pin: Pin, { doc, byId, links }: SavedSources): Shown | null {
  if (pin.kind === "node") {
    const state = links.get(pin.link);
    return {
      title: typeof state === "object" ? state.hit.node.title : pin.title,
      icon: pin.folder ? "folder" : "file",
      detail: parseKeeperLink(pin.link)?.domain ?? "",
    };
  }
  if (pin.kind === "search") {
    const search = doc?.searches.find(({ id }) => id === pin.id);
    if (search === undefined) return null;
    const { drives } = search.question;
    const detail = drives === null ? "Every drive" : drives.map(domainOf).join(" and ");
    return { title: search.name, icon: "bookmark", detail };
  }
  const place = byId.get(pin.id);
  if (place !== undefined) {
    return { title: place.title, icon: place.icon, detail: place.reading.text };
  }
  // A feature's id is its name, in small letters.
  const title = pin.id.charAt(0).toUpperCase() + pin.id.slice(1);
  return { title, icon: "pin", detail: "Not in this window" };
}

/** Everything saved that has a command, by name. */
export function savedCommands(sources: SavedSources): SavedCommand[] {
  const { doc } = sources;
  if (doc === null) return [];
  const pins = [...doc.pins, ...(doc.more ?? [])].filter((pin) => pin !== null);
  const searches = doc.searches.map(({ id }): Pin => ({ kind: "search", id }));
  return [...pins.filter(({ kind }) => kind !== "search"), ...searches]
    .flatMap((pin): SavedCommand[] => {
      const key = pinKey(pin);
      const name = doc.commands?.[key];
      const shown = name === undefined ? null : shownOf(pin, sources);
      return name === undefined || shown === null ? [] : [{ key, name, ...shown, pin }];
    })
    .sort((a, b) => (a.name < b.name ? -1 : 1));
}

/** Those that begin as `text` is typed so far; none once a space begins what no saved one takes. */
export function startingAs(text: string, saved: readonly SavedCommand[]): SavedCommand[] {
  const typed = text.trimStart();
  if (!typed.startsWith("/") || /\s/.test(typed)) return [];
  const word = folded(typed.slice(1));
  return saved.filter(({ name }) => name.startsWith(word));
}

export type ParsedSaved =
  | { kind: "go"; saved: SavedCommand }
  | { kind: "incomplete"; reason: string }
  | { kind: "error"; code: "ill-formed"; message: string };

/** What `/word …` is among the saved commands; `null` when it is none of them, nor the start of one. */
export function parseSaved(text: string, saved: readonly SavedCommand[]): ParsedSaved | null {
  const [, word = "", drive, words = ""] =
    /^\/(.*?)(::\S*)?(?:\s+(.*))?$/su.exec(text.trim()) ?? [];
  const typed = folded(word);
  const one = saved.find(({ name }) => name === typed);
  if (one !== undefined) {
    const refused = drive !== undefined ? "drive" : words !== "" ? "text" : null;
    if (refused === null) return { kind: "go", saved: one };
    return { kind: "error", code: "ill-formed", message: `/${one.name} takes no ${refused}.` };
  }
  if (typed === "" || startingAs(text.trim(), saved).length === 0) return null;
  return {
    kind: "incomplete",
    reason: `Incomplete command “/${typed}”. Press Tab to complete.`,
  };
}
