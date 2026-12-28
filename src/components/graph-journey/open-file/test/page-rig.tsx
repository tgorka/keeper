/**
 * Test-only: Keeperbook on the real map (story 3.4). A notebook of two pages on a fake drive, the river with keeper's own parts
 * on it, and the hands of a person. Whoever uses it mocks what `page-mocks.ts` stands in for.
 */
import { act, cleanup, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { afterEach, beforeAll, beforeEach, expect, vi } from "vitest";
import * as riverParts from "@/components/keeperbook/river/river-parts";
import { type CoreClient, coreClient, resetCoreClientForTest } from "@/lib/core";
import { filesReadonlyGet } from "@/lib/ipc/client";
import { FakeDrive, FakeServer } from "@/lib/keeperbook/session/fake-drive";
import { journalStore } from "@/lib/keeperbook/session/journal-store";
import type { MemoryDisk } from "@/lib/keeperbook/session/memory-store";
import { band, page, words } from "@/lib/keeperbook/session/page-fixture";
import { accountStore, NO_ACCOUNT } from "@/lib/stores/account";
import { hqHolderStore } from "@/lib/stores/hq-holder";
import { keeperbookStore } from "@/lib/stores/keeperbook";
import { resetLeafDraftsForTest } from "@/lib/stores/leaf-drafts";
import { pageViewerLoaded } from "@/test/page-viewer-loaded";
import { rig, settle, shellWith } from "@/test/river-map-rig";
import {
  entryName,
  mapStrings,
  pagesOnTheRiver,
} from "../../../../../dev/keeperbook-river-fixture";
import { docFixture, placesFixture, placesPort } from "../../../../../dev/river-places-fixture";
import { LeafViewer } from "../../leaf-viewer";
import RiverView from "../../river-view";
import type { JourneyShell } from "../../shell-port";
import { at } from "./page-mocks";

export let drive: FakeDrive;
export const disk = () => journalStore() as MemoryDisk;
/** The window has one shelf for all tests, and it asks whoever answers now. */
let answers: CoreClient;
const client = {
  call: (...asked: Parameters<CoreClient["call"]>) => answers.call(...asked),
  watch: (...asked: Parameters<CoreClient["watch"]>) => answers.watch(...asked),
} as CoreClient;

// What the first page asks for is loaded here: on a busy machine that alone takes longer than a test waits for a page.
beforeAll(pageViewerLoaded, 60_000);

beforeEach(() => {
  accountStore.setState({
    vm: NO_ACCOUNT,
    mirrorStatus: "pending",
    awaitingSubscription: true,
    mirrorRetryNonce: 0,
  });
  accountStore.getState().setSubscribedVm({
    ...NO_ACCOUNT,
    configured: false,
    state: "none",
    revision: 1,
  });
  hqHolderStore.getState().setHolder({
    kind: "person",
    server: "https://hq.example",
    actorId: "me",
    clientId: "c1",
  });
  at.writable = true;
  vi.stubGlobal("localStorage", undefined);
  vi.spyOn(Element.prototype, "clientWidth", "get").mockImplementation(function (this: Element) {
    return this.classList.contains("journey-plane") ? 1260 : 532;
  });
  vi.spyOn(Element.prototype, "clientHeight", "get").mockImplementation(function (this: Element) {
    return this.classList.contains("journey-plane") ? 910 : 392;
  });
  // biome-ignore lint/suspicious/noDocumentCookie: forgets what the test before chose
  document.cookie = "keeper_keeperbook_shelves=; max-age=0; path=/";
  keeperbookStore.getState().closePage();
});
afterEach(async () => {
  cleanup();
  const kept = disk();
  kept.broken = false;
  await settle(400);
  for (const all of [kept.headsKept, kept.texts, kept.acts, kept.picturesKept]) all.clear();
  resetLeafDraftsForTest();
  accountStore.setState({
    vm: NO_ACCOUNT,
    mirrorStatus: "pending",
    awaitingSubscription: true,
    mirrorRetryNonce: 0,
  });
  hqHolderStore.setState({ holder: undefined, status: "pending", retryNonce: 0 });
  vi.unstubAllGlobals();
  vi.restoreAllMocks();
});

/** A drive of its own for each test: the window's shelf and its open pages know files by their ids. */
export let tests = 0;
export const book = () => `Fieldwork ${tests}`;
export const bookNode = () => `kbn-fieldwork-${tests}`;
export const idOf = (name: string) => `${name}-${tests}`;
export const file = () => drive.files.get(idOf("north"));
export const strokes = () =>
  (drive.live.get(idOf("north"))?.text ?? file()?.text ?? "").match(/<svg /g) ?? [];

/** `also` lays more into the notebook before the map is opened; `own`: the map stands in a window of its own. */
export async function atBook(
  more: Partial<JourneyShell> = {},
  fresh = true,
  also = () => {},
  own = false,
) {
  if (fresh) {
    tests += 1;
    // The files it makes are called as in no other test: what this window told the map of a file holds for a while.
    const server = new FakeServer();
    server.made = tests * 100;
    drive = new FakeDrive("main", server);
    at.drive = drive;
    drive.graph = true;
    for (const folder of ["wiki", "wiki/notebooks", `wiki/notebooks/${book()}`])
      drive.folders.add(folder);
    for (const [id, title] of [
      ["north", "North ridge"],
      ["lake", "Lake at noon"],
    ]) {
      drive.file(
        idOf(id),
        `wiki/notebooks/${book()}/${title}.page.html`,
        page([band("b1", words("w1", `About ${title}`)), band("b2"), band("b3")], title),
      );
    }
  }
  if (fresh) also();
  const ask = drive.client.call as (operation: string, input: unknown) => Promise<unknown>;
  let pages: ReturnType<typeof pagesOnTheRiver> | null = null;
  const transport = rig({
    answer: (operation, input) => {
      const { node, target } = (input ?? {}) as { node?: string; target?: { domain?: string } };
      const mine = pages?.call(operation, input, ask);
      if (mine !== undefined) return mine;
      if (target?.domain !== "neuradrive") return undefined;
      if (operation.startsWith("files."))
        return ask(operation, input).then((answer) =>
          operation === "files.ls" ? mapStrings(answer, entryName) : answer,
        );
      // The page's node, also of one that was made here: the graph calls it as it likes.
      const ofPage = [...drive.nodes.values()].some(({ id }) => id === node);
      if (operation === "graph.view_node" && node !== undefined && ofPage)
        return pages?.view(node, viewed(node));
      return undefined;
    },
  });
  answers = coreClient();
  resetCoreClientForTest(client);
  pages = pagesOnTheRiver(drive, () => transport.emit());
  const viewed = (node: string) => ({
    ok: true,
    node: { id: node, title: "", kind: "Resource" },
    parent: { id: bookNode(), title: book(), kind: "Collection" },
    locator: { kind: "internal", management: "drive", locator: null, entry_id: null, format: null },
    properties: [],
    tags: [],
    incoming: [],
    incoming_total: 0,
  });
  vi.mocked(filesReadonlyGet).mockImplementation(async (_domain, id) => ({
    name: drive.files.get(id)?.path.split("/").pop() ?? "",
    media_type: "text/html",
    size_bytes: 10,
    fetched: false,
    drive_id: null,
  }));
  const shell: JourneyShell = {
    ...shellWith(placesPort(placesFixture(0), docFixture(0))),
    LeafViewer,
    keeperbook: riverParts,
    nodeOfEntry: async (_domain, entry) => pages?.nodeOf(entry) ?? null,
    ...more,
  };
  const view = render(
    <RiverView
      shell={shell}
      detached={own}
      focus={{ domain: "neuradrive", node: bookNode(), server: "https://hq.example" }}
    />,
  );
  await screen.findByRole("list", { name: `${book()} entries` });
  await waitFor(() => expect(row(idOf("north"))).not.toBeNull());
  return { ...view, transport };
}
export const box = () => document.querySelector<HTMLElement>(".journey-file-box");
export const room = () => box()?.dataset.room ?? null;
export const bar = () => box()?.querySelector<HTMLElement>(".journey-file-bar") ?? null;
export const row = (entry: string) =>
  document.querySelector<HTMLElement>(`.journey-face [data-row="kbn-${entry}"]`);
export const paper = () => screen.getByRole("region", { name: "Writing area" });
export const inBar = (name: string | RegExp) =>
  within(bar() as HTMLElement).getByRole("button", { name });
export const zoom = () => inBar(/^Fit width/).getAttribute("aria-label");
export const river = () =>
  document.querySelector<HTMLElement>('[data-place="river"]')?.dataset.stone;

export async function openPage(entry = idOf("north")) {
  const one = row(entry) as HTMLElement;
  fireEvent.click(one);
  fireEvent.doubleClick(row(entry) as HTMLElement);
  await waitFor(() => expect(room()).toBe("stone"));
  await screen.findByRole("region", { name: "Writing area" }, { timeout: 8000 });
  await screen.findByRole("button", { name: "Undo" });
  await knowsItsView();
}
/**
 * A page says that it fits before it knows how much of it is seen, and until then it takes a zoom and does nothing: the
 * first key of a test was lost now and then. So it is asked for one until it answers, and then fits again.
 */
async function knowsItsView() {
  const fits = "Fit width, 100%";
  await waitFor(() => {
    if (zoom() === fits) fireEvent.keyDown(paper(), { key: "-" });
    expect(zoom()).not.toBe(fits);
  });
  fireEvent.keyDown(paper(), { key: "0" });
  await waitFor(() => expect(zoom()).toBe(fits));
}
/** Somebody with a pen, as far as the page's own surface is concerned. */
export function pen(name: string, x: number, buttons: number, id = 9) {
  const event = new MouseEvent(name, { bubbles: true, cancelable: true });
  const facts = {
    pointerType: "pen",
    pointerId: id,
    clientX: x,
    clientY: 60,
    pressure: 0.5,
    buttons,
    button: 0,
  };
  for (const [key, value] of Object.entries(facts)) Object.defineProperty(event, key, { value });
  act(() => void paper().dispatchEvent(event));
}
export function draw(id: number) {
  pen("pointerdown", 100, 1, id);
  pen("pointermove", 140, 1, id);
  pen("pointermove", 180, 1, id);
  pen("pointerup", 180, 0, id);
}

/** The focus is nowhere, and the pointer on the map or in the file. */
export function nowhere(where: "map" | "file") {
  const file = box() as HTMLElement;
  if (where === "file") fireEvent.pointerMove(file);
  else fireEvent.pointerLeave(file, { pointerType: "mouse" });
  act(() => (document.activeElement as HTMLElement | null)?.blur());
  expect(document.activeElement).toBe(document.body);
}
/** Whether anybody but the page hears a picture that is pasted. */
export function pasted(): boolean {
  const event = new Event("paste", { bubbles: true, cancelable: true });
  const files = [new File([new Uint8Array([1, 2, 3])], "map.png", { type: "image/png" })];
  Object.assign(event, { clipboardData: { files, getData: () => "" } });
  const heard = vi.fn();
  window.addEventListener("paste", heard);
  act(() => void document.body.dispatchEvent(event));
  window.removeEventListener("paste", heard);
  return heard.mock.calls.length > 0;
}
/** An answer of the search stands over the page. */
export async function hide() {
  const search = screen.getByRole("searchbox");
  fireEvent.focus(search);
  fireEvent.change(search, { target: { value: "Winter" } });
  await waitFor(() => expect(box()).toHaveAttribute("inert"));
}
export const more = async (name: string | RegExp) => {
  fireEvent.click(inBar("More"));
  fireEvent.click(await screen.findByRole("menuitem", { name }));
};
/** No server takes the ink, and this device refuses to keep it. */
export const lose = () => {
  drive.offline = true;
  disk().broken = true;
};
export const find = () => {
  disk().broken = false;
  drive.back();
};
