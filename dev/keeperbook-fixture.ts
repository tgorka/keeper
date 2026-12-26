/**
 * Keeperbook in the mock shell: notebooks and pages with ink on the open drive, and a second person who
 * writes on a page that is open (KB/AD-1). Everything the drive answers is `FakeDrive`'s, which the
 * tests of the session use too; it never stands for what a real device or server does.
 *
 * `?keeperbook=alone` knows no live files, `offline` has no connection, `empty` has no notebook and
 * `none` holds no such drive.
 */
import { newElementId, newPageText, parsePage } from "@/lib/keeperbook/format";
import { createPageModel } from "@/lib/keeperbook/page-model";
import { FakeDrive } from "@/lib/keeperbook/session/fake-drive";
import { lineOfElement } from "@/lib/keeperbook/session/page-lines";
import type { InkName, PageDoc, PageTemplate, StrokeElement } from "@/lib/keeperbook/types";
import { lakeAtNoon, northRidge } from "./keeperbook-handwriting";
import {
  entryName,
  mapStrings,
  pagesOnTheRiver,
  type RiverPages,
} from "./keeperbook-river-fixture";
import { MOCK_OWN_NAME } from "./recording-fixture";

const how = new URLSearchParams(window.location.search).get("keeperbook");
/** The open drive, as the mock shell's Files view names it. */
const KEEPERBOOK_AT = { domain: "neuradrive", server: "https://hq.example" };
const BOOKS = "wiki/notebooks";

const drive = new FakeDrive(MOCK_OWN_NAME);
drive.knowsLive = how !== "alone";
drive.held = how !== "none";

/** Ids that are the same at every load, as a page's are on a real drive: what waits on the device finds its rows again. */
function idsOf(entryId: string): () => string {
  const name = entryId.replace("kb-", "");
  let last = 0;
  return () => {
    last += 1;
    return name + String(last).padStart(10 - name.length, "0");
  };
}

/** A line of made-up writing: loops of a steady hand, no letters. */
function scribble(
  id: string,
  band: string,
  x: number,
  y: number,
  ink: InkName,
  loops: number,
): StrokeElement {
  const points: number[] = [];
  const pressure: number[] = [];
  for (let at = 0; at <= loops * 12; at += 1) {
    const turn = (at / 12) * 2 * Math.PI;
    points.push(Math.round(at * 14 + 30 * Math.sin(turn)), Math.round(70 * (1 - Math.cos(turn))));
    pressure.push(0.35 + 0.4 * Math.abs(Math.sin(turn / 2)));
  }
  return { type: "stroke", id, rev: 1, band, kind: "pen", ink, width: 2.4, x, y, points, pressure };
}

function written(
  entryId: string,
  title: string,
  template: PageTemplate,
  words: string,
  lines: number | ((bands: PageDoc["bands"], newId: () => string) => StrokeElement[]),
): string {
  const newId = idsOf(entryId);
  const model = createPageModel(newPageText({ title, template }, newId));
  const { bands } = model.doc;
  if (typeof lines === "function") {
    model.apply({ kind: "add", elements: lines(bands, newId) });
    return model.text;
  }
  model.apply({
    kind: "add",
    elements: [
      {
        type: "text",
        id: newId(),
        rev: 1,
        band: bands[1].id,
        x: 80,
        y: 0,
        w: 700,
        ink: "ink",
        size: "large",
        html: words,
      },
      ...Array.from({ length: lines }, (_, at) =>
        scribble(
          newId(),
          bands[3 + at].id,
          80 + (at % 3) * 20,
          10,
          at % 4 === 3 ? "blue" : "ink",
          9 + (at % 5),
        ),
      ),
    ],
  });
  return model.text;
}

function seed(): void {
  for (const folder of ["wiki", BOOKS]) drive.folders.add(folder);
  if (how === "empty") return;
  for (const book of ["Fieldwork", "Meetings"]) drive.folders.add(`${BOOKS}/${book}`);
  const pages: [string, string, PageTemplate, string, Parameters<typeof written>[4]][] = [
    ["kb-north", "Fieldwork/North ridge", "dots", "", northRidge],
    ["kb-lake", "Fieldwork/Lake at noon", "ruled", "", lakeAtNoon],
    ["kb-week", "Meetings/Week 52", "meeting", "Week 52", 4],
    ["kb-plan", "Meetings/Plan on the board", "board", "The plan", 12],
  ];
  pages.forEach(([id, path, template, words, lines], at) => {
    const title = path.slice(path.lastIndexOf("/") + 1);
    const file = drive.file(
      id,
      `${BOOKS}/${path}.page.html`,
      written(id, title, template, words, lines),
    );
    file.revision = pages.length - at;
    drive.replicate(id);
  });
  drive.file("kb-note", "wiki/Harbor walks.md", "# Harbor walks\n\nAlong the pier, then north.\n");
  drive.file("kb-note-2", "wiki/Tide tables.md", "# Tide tables\n\nHigh water at six.\n");
}
seed();
// After the seed: what is on the device stays there.
drive.offline = how === "offline";

const ADA = { actor_id: "person-ada", client_id: "dev-ada", display_name: "Ada" };
const writers = new Map<string, ReturnType<typeof setInterval>>();

/** Ada writes a line on the page every few seconds, each as one whole line of the file, twelve in all. */
function adaWrites(id: string): void {
  if (writers.has(id)) return;
  let written = 0;
  const timer = setInterval(() => {
    const row = drive.live.get(id);
    if (row === undefined || !drive.watched(id)) {
      clearInterval(timer);
      writers.delete(id);
      return;
    }
    if (written >= 12) return;
    written += 1;
    const doc: PageDoc = parsePage(row.text);
    const band = doc.bands[Math.min(doc.bands.length - 1, 14 + written)];
    const model = createPageModel(row.text);
    const stroke = scribble(newElementId(), band.id, 420, 8, "green", 6);
    model.apply({ kind: "add", elements: [stroke] });
    const at = lineOfElement(model.text, stroke.id);
    const place = { anchor: at?.from, head: at?.to, updated_at_ms: Date.now() };
    drive.liveEdit(id, model.text, { peers: [{ ...ADA, ...place }] });
  }, 2_500);
  writers.set(id, timer);
}

/** Whether a call of `files.*` on the open drive is about what lies here. */
function ours(input: Record<string, unknown>): boolean {
  const id = String(input.entry ?? input.entry_id ?? "");
  if (id !== "") return /^(kb-|dir:|queued-|made-)/.test(id) || drive.files.has(id);
  const path = String(input.path ?? "");
  return path === "wiki" || path.startsWith("wiki/");
}

const ask = (operation: string, input: unknown) =>
  (drive.client.call as (id: string, input: unknown) => Promise<unknown>)(operation, input);

/** The notebooks on the river, where Keeperbook is asked for; what changes there is told by the function set last. */
let riverChanged = () => {};
let river: RiverPages | null = null;
export function keeperbookOnRiver(changed: () => void): void {
  riverChanged = changed;
  drive.graph = true;
  river = pagesOnTheRiver(drive, () => riverChanged());
}
export const keeperbookNode = (entry: string): string | null => river?.nodeOf(entry) ?? null;
export const keeperbookView = (node: string, model: unknown): unknown =>
  river?.view(node, model) ?? model;

/** The drive's answer to a `files.*` operation, `undefined` for what is not Keeperbook's. */
export function keeperbookCall(operation: string, raw: unknown): Promise<unknown> | undefined {
  const onRiver = river?.call(operation, raw, ask);
  if (onRiver !== undefined) return onRiver;
  const input = (raw ?? {}) as Record<string, unknown>;
  const { domain } = (input.target ?? {}) as { domain?: string };
  const mine = domain === KEEPERBOOK_AT.domain && ours(input);
  if (!operation.startsWith("files.") || !mine) return undefined;
  const answer = ask(operation, input);
  return river === null || operation !== "files.ls"
    ? answer
    : answer.then((listed) => mapStrings(listed, entryName));
}

/** Follows a live page; `undefined` for any other file. */
export function keeperbookWatch(
  raw: unknown,
  emit: (event: unknown) => void,
): (() => void) | undefined {
  const input = (raw ?? {}) as Record<string, unknown>;
  const id = String(input.entry_id ?? "");
  if (!drive.files.has(id)) return undefined;
  adaWrites(id);
  const watch = drive.client.watch as unknown as (
    id: string,
    input: unknown,
    handlers: { onEvent(event: unknown): void },
  ) => { stop(): void };
  return watch("files.live_follow", input, { onEvent: emit }).stop;
}

/** What the Files view lists below `wiki`; `null` for any other folder. */
export function keeperbookEntries(path: string) {
  if (!ours({ path })) return null;
  const inside = (at: string) =>
    at.startsWith(`${path}/`) && !at.slice(path.length + 1).includes("/");
  const nameOf = (at: string) => at.slice(at.lastIndexOf("/") + 1);
  return [
    ...[...drive.folders].filter(inside).map((at) => ({
      id: `dir:${at}`,
      name: nameOf(at),
      path: at,
      kind: "folder" as const,
      size: null,
      mediaType: null,
      mtimeMs: null,
    })),
    ...[...drive.files.values()]
      .filter((file) => inside(file.path))
      .map((file) => ({
        id: file.id,
        name: nameOf(file.path),
        path: file.path,
        kind: "file" as const,
        size: file.text.length,
        mediaType: file.path.endsWith(".md") ? "text/markdown" : "text/html",
        mtimeMs: file.revision,
      })),
  ];
}

/** The shell's reads of the cache, for the entries that lie here. */
export const keeperbookHas = (entryId: unknown): boolean => drive.files.has(String(entryId ?? ""));

export async function keeperbookGet(domain: string, entryId: string): Promise<unknown> {
  await drive.reads.get(domain, entryId);
  const path = drive.files.get(entryId)?.path ?? "";
  const name = path.slice(path.lastIndexOf("/") + 1);
  const media_type = name.endsWith(".md") ? "text/markdown" : "text/html";
  return {
    name,
    media_type,
    size_bytes: drive.files.get(entryId)?.text.length ?? 0,
    fetched: false,
  };
}

export const keeperbookText = (domain: string, entryId: string): Promise<{ text: string }> =>
  drive.reads.text(domain, entryId);

export const keeperbookBytes = (domain: string, entryId: string): Promise<ArrayBuffer> =>
  drive.reads.bytes(domain, entryId);

/**
 * A plain browser knows no `keeper-hq-file://`: a picture that lies here is shown from its bytes. The
 * shell's own handler stands behind that address in the app.
 */
const setAttribute = HTMLImageElement.prototype.setAttribute;
HTMLImageElement.prototype.setAttribute = function (name: string, value: string) {
  // Both spellings of the address: Android has the second.
  const address =
    /^(?:keeper-hq-file:\/\/|http:\/\/keeper-hq-file\.localhost\/)file\/[^/]+\/([^/?]+)/;
  const id = name === "src" ? address.exec(value)?.[1] : undefined;
  if (id === undefined || !drive.files.has(id)) {
    setAttribute.call(this, name, value);
    return;
  }
  void drive.reads
    .bytes(KEEPERBOOK_AT.domain, id)
    .then((bytes) => setAttribute.call(this, name, URL.createObjectURL(new Blob([bytes]))));
};
