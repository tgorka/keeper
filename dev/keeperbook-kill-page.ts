/**
 * The page `scripts/trial-keeperbook-kill.ts` opens in a real Chromium: Keeperbook's session with the browser's own
 * IndexedDB and locks, over the fake drive, which begins anew with every start as a drive nobody reaches would.
 */

import { newPageText } from "@/lib/keeperbook/format";
import { createPageModel, newElementId } from "@/lib/keeperbook/page-model";
import { FakeDrive, TARGET } from "@/lib/keeperbook/session/fake-drive";
import type { JournalHead } from "@/lib/keeperbook/session/journal-store";
import { openPageSession } from "@/lib/keeperbook/session/open-page";
import type { OpenedPage } from "@/lib/keeperbook/session/page-session";
import type { PageElement, StrokeElement } from "@/lib/keeperbook/types";
import { HEADS, JOURNAL_NAME } from "@/lib/keeperbook/waits";

const PATH = "wiki/notebooks/Work/One.page.html";
let session: OpenedPage | null = null;

const strokeOf = (band: string, points: number, id = newElementId()): StrokeElement => ({
  type: "stroke",
  id,
  rev: 1,
  band,
  kind: "pen",
  ink: "ink",
  width: 2.4,
  x: 100,
  y: 5,
  points: Array.from({ length: points * 2 }, (_, at) => (at % 2 === 0 ? at * 9 : (at * 37) % 160)),
  pressure: null,
});

/** The same page at every start: its rows have names of their own, not chance ones. */
function pageText(strokes: number): string {
  let next = 0;
  const id = () => {
    next += 1;
    return `k${next.toString(36).padStart(9, "0")}`;
  };
  const model = createPageModel(newPageText({ title: "One", bands: 200 }, id));
  const elements: PageElement[] = Array.from({ length: strokes }, (_, at) =>
    strokeOf(model.doc.bands[at % 200].id, 45, id()),
  );
  if (elements.length > 0) model.apply({ kind: "add", elements });
  return model.text;
}

async function open(principal: string, strokes = 0, offline = true): Promise<string[]> {
  const drive = new FakeDrive();
  drive.file("p1", PATH, pageText(strokes));
  drive.offline = offline;
  drive.liveMax = 16 * 1024 * 1024;
  session = await openPageSession({
    client: drive.client,
    reads: drive.reads,
    target: TARGET,
    entryId: "p1",
    principal,
  });
  await new Promise((resolve) => setTimeout(resolve, 200));
  return ids();
}

const ids = (): string[] => [...(session?.model.doc.elements.keys() ?? [])];

function add(points = 45): string {
  if (session === null) throw new Error("no page");
  const stroke = strokeOf(session.model.doc.bands[3].id, points);
  session.model.apply({ kind: "add", elements: [stroke] });
  return stroke.id;
}

/** Writes a stroke; settles at the moment the lamp says that this device has it. */
async function write(): Promise<string> {
  const id = add();
  if (session?.state.save === "offline") throw new Error("said to be saved before it was");
  await new Promise<void>((resolve) => {
    const stop = session?.subscribe(({ save }) => {
      if (save !== "offline") return;
      stop?.();
      resolve();
    });
  });
  return id;
}

/** How long the page's own code holds the pen up: everything between the lift and the return, in ms. */
async function pen(times: number): Promise<number[]> {
  const took: number[] = [];
  for (let at = 0; at < times; at += 1) {
    // As a hand writes: the page has time for its other work in between.
    await new Promise((resolve) => setTimeout(resolve, 60));
    const from = performance.now();
    add();
    took.push(performance.now() - from);
  }
  return took.sort((a, b) => a - b);
}

/** The same of the page's model alone: what the session and the journal add is the difference. */
async function bare(times: number, strokes: number): Promise<number[]> {
  const model = createPageModel(pageText(strokes));
  const took: number[] = [];
  for (let at = 0; at < times; at += 1) {
    await new Promise((resolve) => setTimeout(resolve, 60));
    const elements = [strokeOf(model.doc.bands[3].id, 45)];
    const from = performance.now();
    model.apply({ kind: "add", elements });
    took.push(performance.now() - from);
  }
  return took.sort((a, b) => a - b);
}

/** The places of all journals on the disk, as the store gave them. */
async function orders(): Promise<(number | undefined)[]> {
  const settled = <T>(request: IDBRequest<T>) =>
    new Promise<T>((resolve, reject) => {
      request.onsuccess = () => resolve(request.result);
      request.onerror = () => reject(request.error);
    });
  const database = await settled(indexedDB.open(JOURNAL_NAME));
  const heads = await settled(database.transaction(HEADS).objectStore(HEADS).getAll());
  database.close();
  return (heads as JournalHead[]).map(({ order }) => order);
}

const state = () => session?.state;
Object.assign(window, { keeperbook: { bare, open, write, pen, ids, orders, state } });
