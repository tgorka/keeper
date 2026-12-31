/**
 * What a stop by the system left of a file, as the person meets it again: beside the file, and in its
 * editor only on their word; never in a file that others write in live, and never another person's.
 */
import { EditorView } from "@codemirror/view";
import { act, fireEvent, render, screen, waitFor } from "@testing-library/react";
import type { ComponentProps } from "react";
import { beforeEach, expect, it, vi } from "vitest";
import { useEditorsKey } from "@/hooks/use-turn";
import { countNow } from "@/lib/close-edits";
import { claimText, unclaimText } from "@/lib/close-report";
import { type CoreClient, resetCoreClientForTest } from "@/lib/core";
import type { ViewNode } from "@/lib/core/gen/operations";
import { filesReadonlyGet, filesReadonlyText } from "@/lib/ipc/client";
import type { KeptTextVm } from "@/lib/ipc/gen/KeptTextVm";
import { heard, lookAtTexts, resetKeptTextsForTest, setOffers, untold } from "@/lib/kept-texts";
import { leafDraftsStore, resetLeafDraftsForTest } from "@/lib/stores/leaf-drafts";
import {
  leafEntryId,
  RIVER_DOMAIN,
  RIVER_IDS,
  riverLeafText,
  riverViewNode,
} from "../../../dev/river-fixture";
import { ELSEWHERE_SENTENCE } from "./kept-offer";
import { LeafViewer } from "./leaf-viewer";

const toast = vi.hoisted(() => ({ info: vi.fn(), error: vi.fn(), dismiss: vi.fn() }));
vi.mock("sonner", () => ({ toast }));
// Rust's word on whose a text is: this window's, unless a test says otherwise.
vi.mock("@/lib/close-report", () => ({
  claimText: vi.fn(async (offer: KeptTextVm) => ({ claimToken: 1, text: offer })),
  unclaimText: vi.fn(async () => {}),
}));
vi.mock("@/lib/ipc/client", async (real) => ({
  ...(await real<typeof import("@/lib/ipc/client")>()),
  connectionKeep: vi.fn(async () => null),
  connectionOrigin: vi.fn(async () => null),
  filesReadonlyGet: vi.fn(),
  filesReadonlyText: vi.fn(),
  settingsPublication: vi.fn(async () => null),
  settingsPublish: vi.fn(async () => null),
  journeyHoldClose: vi.fn(async () => {}),
}));

const [ANA, BO] = [3, 4];
const answer = (turn: number, texts: KeptTextVm[] = []) => setOffers({ turn, texts });
/** What is to be told of one turn. */
const of = (turn: number) =>
  untold().find((told) => told.turn === turn) ?? { turn, texts: [], ended: [], refused: [] };
// A TOML file: it opens in the text editor at once.
const NODE = "f-2026-3";
const ENTRY = leafEntryId(NODE);
const FILE = riverLeafText(ENTRY) ?? "";
const MINE = `${FILE}\n# typed before the stop\n`;
let joined: unknown[] = [];

function core(live: boolean, message: string | null = null) {
  joined = [];
  const client = {
    async call(operation: string, input: unknown) {
      if (operation === "graph.view_node") return riverViewNode(input as ViewNode);
      if (operation === "files.live_join" && live) {
        joined.push(input);
        return {
          status: "live",
          role: "editor",
          live_key: `alpha/${ENTRY}`,
          text: FILE,
          base_revision: "1",
          dirty: false,
          can_undo: false,
          can_redo: false,
          no_eligible_writer: false,
          link_state: "connected",
          peers: [],
          doc_version: 1,
          message,
        };
      }
      throw { code: "NOT_FOUND", reason: "unknown_operation", message: "no", retryable: false };
    },
    watch: () => ({ started: Promise.resolve(), stop() {} }),
    describe: () => Promise.reject(new Error("not in this test")),
  };
  resetCoreClientForTest(client as unknown as CoreClient);
}

const text = (more: Partial<KeptTextVm> = {}): KeptTextVm => ({
  id: "t",
  version: 3,
  domain: RIVER_DOMAIN.domain,
  entryId: ENTRY,
  nodeId: NODE,
  name: "jetty.toml",
  text: MINE,
  baseText: FILE,
  at: 0,
  ...more,
});

/** As a window has it: under the key of what a person writes in. */
const Window = (props: ComponentProps<typeof LeafViewer>) => (
  <LeafViewer key={useEditorsKey()} {...props} />
);

async function open(standalone = false) {
  render(
    <Window
      domain={RIVER_DOMAIN}
      node={{
        id: NODE,
        kind: "Resource",
        title: "Jetty repairs",
        priority: "normal",
        link: `keeper://d/alpha/node/${NODE}`,
      }}
      path={[]}
      onClose={() => {}}
      onJump={() => {}}
      standalone={standalone}
      embedded={!standalone}
    />,
  );
  await waitFor(() => expect(document.querySelector(".cm-content")).not.toBeNull());
}
const editor = () =>
  EditorView.findFromDOM(
    document.querySelector(".cm-content") as HTMLElement,
  )?.state.doc.toString();
const type = (insert: string) =>
  EditorView.findFromDOM(document.querySelector(".cm-content") as HTMLElement)?.dispatch({
    changes: { from: 0, insert },
  });
const settled = () => act(async () => void (await new Promise((done) => setTimeout(done))));
const offer = () => screen.queryByRole("region", { name: "Unsaved text of this file" });
const button = (name: string) => screen.queryByRole("button", { name });

beforeEach(() => {
  resetLeafDraftsForTest();
  resetKeptTextsForTest();
  core(false);
  vi.mocked(filesReadonlyGet).mockResolvedValue({
    name: "jetty.toml",
    media_type: "application/toml",
    size_bytes: 9,
    fetched: false,
    drive_id: null,
  });
  vi.mocked(filesReadonlyText).mockResolvedValue({ text: FILE, truncated: false });
  expect(RIVER_IDS.y2026).toBeDefined();
});

it.each([
  ["on the map", false],
  ["in a window of its own", true],
])("goes on with the text on the person's word alone, %s", async (_, standalone) => {
  answer(ANA, [text()]);
  await open(standalone);
  await waitFor(() => expect(offer()).not.toBeNull());
  expect(editor()).toBe(FILE);
  expect(leafDraftsStore.getState().listDrafts()).toEqual([]);
  await waitFor(() => expect(button("Go on with the unsaved text")).toBeEnabled());
  fireEvent.click(button("Go on with the unsaved text") as HTMLElement);
  await waitFor(() => expect(editor()).toBe(MINE));
  expect(offer()).toBeNull();
  lookAtTexts();
  // It is the same text under the same name, and the disk has it: there is nothing to tell.
  expect(claimText).toHaveBeenCalledWith(expect.objectContaining({ id: "t", version: 3 }), ANA);
  expect(untold()).toEqual([]);
  act(() => type("# more\n"));
  await waitFor(() => {
    lookAtTexts();
    expect(of(ANA).texts).toMatchObject([{ id: "t", version: 4, text: `# more\n${MINE}` }]);
  });
});

it("never puts a text into a file that others write in live", async () => {
  core(true);
  answer(ANA, [text()]);
  await open();
  await waitFor(() => expect(joined).toHaveLength(1));
  await waitFor(() => expect(offer()).toHaveTextContent("copy what you need"));
  expect(JSON.stringify(joined)).not.toContain("typed before the stop");
  expect(button("Go on with the unsaved text")).toBeNull();
  expect(editor()).toBe(FILE);
  fireEvent.click(button("Show the unsaved text") as HTMLElement);
  expect(offer()).toHaveTextContent("typed before the stop");
  expect(untold()).toEqual([]);
});

it("counts the first word that is composed in a live file from its first letter", async () => {
  core(true, "Two people are here.");
  answer(ANA);
  await open();
  // It is drawn once the file is live: the editor before that one is another.
  await screen.findByTestId("live-status-bar");
  await waitFor(() => expect(document.querySelector(".cm-content")).not.toBeNull());
  await settled();
  const view = EditorView.findFromDOM(document.querySelector(".cm-content") as HTMLElement);
  let isComposing = true;
  Object.defineProperty(view, "composing", { configurable: true, get: () => isComposing });
  // The live file hears of the word once it is whole, and here its edits never leave the page.
  act(() => type("za"));
  expect(countNow()).toEqual({ files: 1, drafts: 0 });
  isComposing = false;
  fireEvent.compositionEnd(view?.contentDOM as HTMLElement);
  await settled();
  expect(countNow()).toEqual({ files: 1, drafts: 0 });
  lookAtTexts();
  expect(of(ANA).texts).toMatchObject([{ text: `za${FILE}` }]);
});

it("counts a word no more that was given up while it was composed in a live file", async () => {
  core(true, "Two people are here.");
  answer(ANA);
  await open();
  await screen.findByTestId("live-status-bar");
  await waitFor(() => expect(document.querySelector(".cm-content")).not.toBeNull());
  await settled();
  const view = EditorView.findFromDOM(document.querySelector(".cm-content") as HTMLElement);
  Object.defineProperty(view, "composing", { configurable: true, get: () => true });
  act(() => type("za"));
  expect(countNow()).toEqual({ files: 1, drafts: 0 });
  act(() => view?.dispatch({ changes: { from: 0, to: 2 } }));
  expect(countNow()).toEqual({ files: 0, drafts: 0 });
  lookAtTexts();
  expect(of(ANA).texts).toEqual([]);
});

it("shows a text beside a file that changed since, and lets it go in two steps", async () => {
  answer(ANA, [text({ baseText: "an older file" })]);
  await open(true);
  await waitFor(() => expect(offer()).toHaveTextContent("The file has changed since"));
  expect(button("Go on with the unsaved text")).toBeNull();
  fireEvent.click(button("Discard the unsaved text") as HTMLElement);
  expect(untold()).toEqual([]);
  fireEvent.click(button("Keep it") as HTMLElement);
  fireEvent.click(button("Discard the unsaved text") as HTMLElement);
  fireEvent.click(button("Discard for good") as HTMLElement);
  expect(of(ANA).refused).toEqual([{ id: "t", version: 3 }]);
  expect(offer()).toBeNull();
});

it("says of a text of nobody known no more than that, and not that it is yours", async () => {
  setOffers({ turn: ANA, texts: [text()], ofNobody: true });
  await open();
  await waitFor(() => expect(offer()).toHaveTextContent("typed before anybody was signed in"));
  expect(offer()).toHaveTextContent("keeper does not know whose it is");
  expect(offer()?.textContent).not.toMatch(/you typed|\byour\b|\bmy\b/i);
  // To whoever wrote it, it is theirs.
  act(() => answer(ANA, [text()]));
  expect(offer()).toHaveTextContent("What you typed is kept.");
});

it("offers nothing where the file has every word of it", async () => {
  answer(ANA, [text({ text: FILE })]);
  await open(true);
  await waitFor(() => expect(of(ANA).refused).toEqual([{ id: "t", version: 3 }]));
  expect(offer()).toBeNull();
});

it.each([
  ["on the map", false],
  ["in a window of its own", true],
])("shows the next person neither the text nor what was typed here, %s", async (_, standalone) => {
  answer(ANA, [text()]);
  await open(standalone);
  await waitFor(() => expect(button("Go on with the unsaved text")).toBeEnabled());
  fireEvent.click(button("Go on with the unsaved text") as HTMLElement);
  await waitFor(() => expect(editor()).toBe(MINE));
  act(() => type("# hers\n"));
  await waitFor(() => expect(leafDraftsStore.getState().listDrafts()).toHaveLength(1));
  lookAtTexts();
  untold().map(heard);
  act(() => type("# her last word\n"));

  act(() => answer(BO));
  // His viewer begins with the file as it is.
  await waitFor(() => expect(editor()).toBe(FILE));
  expect(offer()).toBeNull();
  expect(leafDraftsStore.getState().listDrafts()).toEqual([]);
  // Her last word is told as hers, and nothing said that it was saved or discarded.
  lookAtTexts();
  const mine = { id: "t", text: `# her last word\n# hers\n${MINE}` };
  expect(of(ANA)).toMatchObject({ texts: [mine], ended: [] });

  // What he types is his, under a name of its own.
  act(() => type("# his\n"));
  await waitFor(() => {
    lookAtTexts();
    expect(of(ANA).texts).toMatchObject([mine]);
    expect(of(BO).texts).toMatchObject([{ text: `# his\n${FILE}` }]);
  });
  expect(of(BO).texts[0].id).not.toBe("t");
  // She is back, in another turn: her text waits for her, and her viewer has none of his.
  act(() => answer(ANA + 9, [text({ version: 5, text: mine.text })]));
  await waitFor(() => expect(editor()).toBe(FILE));
  await waitFor(() => expect(offer()).not.toBeNull());
});

it("leaves the file as it is where another window has the text", async () => {
  answer(ANA, [text()]);
  await open(true);
  await waitFor(() => expect(button("Go on with the unsaved text")).toBeEnabled());
  vi.mocked(claimText).mockResolvedValueOnce(null);
  fireEvent.click(button("Go on with the unsaved text") as HTMLElement);
  await waitFor(() => expect(toast.info).toHaveBeenCalledWith(ELSEWHERE_SENTENCE));
  expect(editor()).toBe(FILE);
  expect(leafDraftsStore.getState().listDrafts()).toEqual([]);
});

it("keeps what is typed while the text is asked for, and offers the text again", async () => {
  answer(ANA, [text()]);
  await open(true);
  await waitFor(() => expect(button("Go on with the unsaved text")).toBeEnabled());
  let claimed = (_: { claimToken: number; text: KeptTextVm }) => {};
  vi.mocked(claimText).mockReturnValueOnce(new Promise((done) => (claimed = done)));
  fireEvent.click(button("Go on with the unsaved text") as HTMLElement);
  act(() => type("# typed meanwhile\n"));
  await act(async () => claimed({ claimToken: 7, text: text() }));
  await waitFor(() => expect(unclaimText).toHaveBeenCalledWith(text(), ANA, 7));
  expect(editor()).toBe(`# typed meanwhile\n${FILE}`);
});

it("puts a text that was claimed in one turn into no editor of the next", async () => {
  answer(ANA, [text()]);
  await open();
  await waitFor(() => expect(button("Go on with the unsaved text")).toBeEnabled());
  let claimed = (_: { claimToken: number; text: KeptTextVm }) => {};
  vi.mocked(claimText).mockReturnValueOnce(new Promise((done) => (claimed = done)));
  fireEvent.click(button("Go on with the unsaved text") as HTMLElement);
  act(() => answer(BO));
  await act(async () => claimed({ claimToken: 8, text: text() }));
  // It goes back to where it was asked from, or nobody would be offered it again.
  await waitFor(() => expect(unclaimText).toHaveBeenCalledWith(text(), ANA, 8));
  await waitFor(() => expect(editor()).toBe(FILE));
  lookAtTexts();
  expect(leafDraftsStore.getState().listDrafts()).toEqual([]);
  expect(of(BO).texts).toEqual([]);
});

it("shows recovered passage comments and comment drafts beside the reopened file without altering the file (Q5=A, E01-REQ-23)", async () => {
  const commentOffer = text({
    id: "c-1",
    version: 2,
    domain: `comments:${RIVER_DOMAIN.domain}`,
    entryId: ENTRY,
    name: "Comments on jetty.toml",
    text: 'Line 1: "jetty"\nCheck timber bolts',
    baseText: "",
  });
  const commentDraftOffer = text({
    id: "c-draft",
    version: 1,
    domain: "comments:draft",
    entryId: `keeper://d/alpha/node/${NODE}`,
    name: "Comment draft on jetty.toml",
    text: 'Line 2: "bolts"\nHalf-typed follow-up',
    baseText: "",
  });
  answer(ANA, [commentOffer, commentDraftOffer]);
  await open(true);

  const regions = await screen.findAllByRole("region", { name: "Unsaved comments on this file" });
  expect(regions).toHaveLength(2);
  // The drive file's editor text is untouched.
  expect(editor()).toBe(FILE);

  const showButtons = screen.getAllByRole("button", { name: "Show the unsaved comments" });
  fireEvent.click(showButtons[0]);
  fireEvent.click(showButtons[1]);
  expect(screen.getByText(/Check timber bolts/)).toBeVisible();
  expect(screen.getByText(/Half-typed follow-up/)).toBeVisible();

  // Two-step discard removes the comment offer cleanly.
  const discardButtons = screen.getAllByRole("button", { name: "Discard the unsaved comments" });
  fireEvent.click(discardButtons[0]);
  expect(of(ANA).refused).toEqual([]);
  fireEvent.click(screen.getByRole("button", { name: "Discard for good" }));
  expect(of(ANA).refused).toEqual([{ id: "c-1", version: 2 }]);
});

it("ignores double-clicks on Go on while a claim is in flight (B3)", async () => {
  vi.mocked(claimText).mockClear();
  vi.mocked(unclaimText).mockClear();
  answer(ANA, [text()]);
  await open(true);
  await waitFor(() => expect(button("Go on with the unsaved text")).toBeEnabled());
  let resolveClaim = (_: { claimToken: number; text: KeptTextVm }) => {};
  vi.mocked(claimText).mockReturnValueOnce(new Promise((done) => (resolveClaim = done)));
  const goOn = button("Go on with the unsaved text") as HTMLElement;
  fireEvent.click(goOn);
  fireEvent.click(goOn);
  expect(claimText).toHaveBeenCalledTimes(1);
  await act(async () => resolveClaim({ claimToken: 9, text: text() }));
  await waitFor(() => expect(editor()).toBe(MINE));
  expect(unclaimText).not.toHaveBeenCalled();
});

it("rejects a late same-turn claim after leaving and reopening with newer words, and preserves newer text on re-entry (Blocker 3)", async () => {
  answer(ANA, [text()]);
  const first = render(
    <Window
      domain={RIVER_DOMAIN}
      node={{
        id: NODE,
        kind: "Resource",
        title: "Jetty repairs",
        priority: "normal",
        link: `keeper://d/alpha/node/${NODE}`,
      }}
      path={[]}
      onClose={() => {}}
      onJump={() => {}}
      standalone={false}
      embedded
    />,
  );
  await waitFor(() => expect(button("Go on with the unsaved text")).toBeEnabled());
  let resolveClaim = (_: { claimToken: number; text: KeptTextVm }) => {};
  vi.mocked(claimText).mockReturnValueOnce(new Promise((done) => (resolveClaim = done)));
  fireEvent.click(button("Go on with the unsaved text") as HTMLElement);

  // Leave the clean viewer before claimText returns.
  first.unmount();

  // Reopen the same file in a new viewer and type newer words.
  const second = render(
    <Window
      domain={RIVER_DOMAIN}
      node={{
        id: NODE,
        kind: "Resource",
        title: "Jetty repairs",
        priority: "normal",
        link: `keeper://d/alpha/node/${NODE}`,
      }}
      path={[]}
      onClose={() => {}}
      onJump={() => {}}
      standalone={false}
      embedded
    />,
  );
  await waitFor(() => expect(document.querySelector(".cm-content")).not.toBeNull());
  act(() => type("# newer words\n"));
  const newerText = `# newer words\n${FILE}`;
  await waitFor(() =>
    expect(leafDraftsStore.getState().getDraft(RIVER_DOMAIN.domain, ENTRY)?.draft).toBe(newerText),
  );
  const [newerEntry] = of(ANA).texts;
  expect(newerEntry).toMatchObject({ text: newerText, version: 1 });

  // Now the old unmounted viewer's claim resolves late!
  await act(async () => resolveClaim({ claimToken: 10, text: text() }));
  await waitFor(() => expect(unclaimText).toHaveBeenCalledWith(text(), ANA, 10));
  // Newer leaf draft must NOT have been overwritten by the stale claimed text!
  expect(leafDraftsStore.getState().getDraft(RIVER_DOMAIN.domain, ENTRY)?.draft).toBe(newerText);

  // Leave via primary view switch (unmount while dirty) and reopen: newer text id + newer words survive!
  second.unmount();
  await open(false);
  expect(editor()).toBe(newerText);
  act(() => type("# even newer\n"));
  await waitFor(() => {
    lookAtTexts();
    expect(of(ANA).texts).toContainEqual(
      expect.objectContaining({
        id: newerEntry.id,
        version: 2,
        text: `# even newer\n${newerText}`,
      }),
    );
  });
});
