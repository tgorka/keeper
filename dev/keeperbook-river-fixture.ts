/**
 * Keeperbook's notebooks on the mock shell's river (story 3.4): the folders and pages of `keeperbook-fixture.ts` as nodes of
 * the group's drive, under its wiki, with a few ordinary notes among them. A page that is made gets its node as the drive's
 * graph would give it, a moment later.
 */
import { pageTitle } from "@/lib/keeperbook/page-name";
import type { FakeDrive } from "@/lib/keeperbook/session/fake-drive";
import { growRiver, TEAM_DOMAIN, TEAM_IDS } from "./river-fixture";

type Bag = Record<string, unknown>;
const BOOKS = "wiki/notebooks";
const nodeOfFolder = (name: string) => `kbn-${name.toLowerCase().replace(/\W+/g, "-")}`;
const isBag = (value: unknown): value is Bag => typeof value === "object" && value !== null;

/** An entry of a drive has no slash in its name; the fake's folders are called by their paths. */
const named = (value: string) =>
  value.startsWith("dir:") ? value.replace(/\//g, "~").replace(/ /g, "_") : value;
const deep = (value: unknown, change: (text: string) => string): unknown => {
  if (typeof value === "string") return change(value);
  if (Array.isArray(value)) return value.map((one) => deep(one, change));
  if (!isBag(value)) return value;
  return Object.fromEntries(Object.entries(value).map(([key, one]) => [key, deep(one, change)]));
};

export interface RiverPages {
  /** An operation about what lies here, `undefined` for any other. */
  call(operation: string, input: unknown, go: Call): Promise<unknown> | undefined;
  /** What the map says of a node of these, made right. */
  view(node: string, model: unknown): unknown;
  nodeOf(entry: string): string | null;
}
type Call = (operation: string, input: unknown) => Promise<unknown>;

export function pagesOnTheRiver(drive: FakeDrive, changed: () => void): RiverPages {
  const { folder, file } = growRiver;
  const known = new Map<string, string>();
  folder("kbn", "Notebooks", TEAM_IDS.wiki, { module: "wiki" });
  for (const path of drive.folders) {
    if (!path.startsWith(`${BOOKS}/`) || path.slice(BOOKS.length + 1).includes("/")) continue;
    const name = path.slice(BOOKS.length + 1);
    folder(nodeOfFolder(name), name, "kbn", {
      properties: { "okf:directory": `files:${TEAM_DOMAIN.domain}/${named(`dir:${path}`)}` },
      view: { mode: "records", rows: 4, sort: "date" },
    } as Parameters<typeof folder>[3]);
  }
  const days = [12, 10, 8, 6, 5, 3];
  const put = (id: string, day: string) => {
    const { path = "" } = drive.files.get(id) ?? {};
    const [, book = ""] = path.slice("wiki/".length).split("/");
    const node = drive.nodes.get(id);
    if (node === undefined || known.has(node.id)) return;
    known.set(node.id, id);
    file(nodeOfFolder(book), node.id, node.title, day, { extension: "page" });
  };
  let at = 0;
  for (const { id, path } of drive.files.values()) {
    if (!path.startsWith(`${BOOKS}/`) || !path.endsWith(".page.html")) continue;
    const title = pageTitle(path.slice(path.lastIndexOf("/") + 1));
    drive.nodes.set(id, { id: `kbn-${id}`, title, lifecycle: "active" });
    put(id, `2026-09-${String(days[at % days.length]).padStart(2, "0")}`);
    at += 1;
  }
  if (drive.folders.has(`${BOOKS}/Fieldwork`)) {
    const book = nodeOfFolder("Fieldwork");
    for (const [name, day] of [
      ["Trail conditions", 11],
      ["Route details", 9],
      ["Train times", 7],
    ] as const) {
      file(book, `kbm-${day}`, name, `2026-09-${String(day).padStart(2, "0")}`, {
        extension: "md",
      });
    }
    folder("kbm-sketches", "Sketches", book, { date: "2026-09-04" });
  }
  for (const id of drive.files.keys()) drive.replicate(id);
  const folderOf = (entry: string) =>
    [...drive.folders].find((path) => named(`dir:${path}`) === entry);
  return {
    call(operation, raw, go) {
      const input = isBag(raw) ? raw : {};
      const target = isBag(input.target) ? input.target : {};
      if (target.domain !== TEAM_DOMAIN.domain) return undefined;
      if (operation === "graph.edit") {
        const edit = isBag(input.edit) ? input.edit : {};
        const mine =
          (edit.kind === "add_entry" && drive.files.has(String(edit.entry_id))) ||
          (edit.kind === "set_title" && known.has(String(edit.node_id)));
        if (!mine) return undefined;
        return go(operation, raw).then((answer) => {
          setTimeout(() => {
            for (const id of drive.nodes.keys()) put(id, new Date().toISOString().slice(0, 10));
            changed();
          }, 200);
          return answer;
        });
      }
      const entry = String(input.entry ?? "");
      const path = folderOf(entry);
      if (operation === "files.ls" && path !== undefined) {
        return go(operation, { ...input, entry: undefined, path }).then((answer) => ({
          ...(deep(answer, named) as Bag),
          folder: { id: entry, name: path.split("/").pop(), drive: "main", path, kind: "dir" },
        }));
      }
      return undefined;
    },
    view(node, model) {
      const entry = known.get(node);
      if (entry === undefined || !isBag(model) || !isBag(model.locator)) return model;
      return { ...model, locator: { ...model.locator, entry_id: entry, format: "html" } };
    },
    nodeOf: (entry) => drive.nodes.get(entry)?.id ?? null,
  };
}
export { deep as mapStrings, named as entryName };
