/**
 * What comes late to a file's text: a save that lands after the person typed on, or after somebody else has
 * begun to work here and writes in the same file. It says nothing of any words but those it was given.
 */
import { EditorView } from "@codemirror/view";
import { act, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { type ComponentProps, useState } from "react";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { KeptText } from "@/components/kept-text";
import { RecordingNoteStub } from "@/components/recording/recording-note-stub";
import { useEditorsKey } from "@/hooks/use-turn";
import { type CoreClient, resetCoreClientForTest } from "@/lib/core";
import type { ViewNode } from "@/lib/core/gen/operations";
import { filesReadonlyGet, filesReadonlyText, journeyHoldClose } from "@/lib/ipc/client";
import { lookAtTexts, resetKeptTextsForTest, setOffers, untold } from "@/lib/kept-texts";
import { leafDraftsStore, resetLeafDraftsForTest } from "@/lib/stores/leaf-drafts";
import {
  leafEntryId,
  RIVER_DOMAIN,
  riverLeafText,
  riverViewNode,
} from "../../../dev/river-fixture";
import { LeafViewer } from "./leaf-viewer";

vi.mock("@/lib/ipc/client", async (real) => ({
  ...(await real<typeof import("@/lib/ipc/client")>()),
  connectionKeep: vi.fn(async () => null),
  connectionOrigin: vi.fn(async () => null),
  filesReadonlyGet: vi.fn(),
  filesReadonlyText: vi.fn(),
  settingsPublication: vi.fn(async () => null),
  settingsPublish: vi.fn(async () => null),
  journeyHoldClose: vi.fn(async () => {}),
  recordingNoteStub: vi.fn(async () => ({
    path: "/x/note.md",
    contents: "",
    bodyOffset: 0,
    sessionId: "s1",
    relativePath: "note.md",
  })),
}));

const [ANA, BO] = [3, 4];
const NODE = "f-2026-3";
const ENTRY = leafEntryId(NODE);
const FILE = riverLeafText(ENTRY) ?? "";
const answer = (turn: number) => setOffers({ turn, texts: [] });
/** What is to be told of one turn. */
const of = (turn: number) => {
  lookAtTexts();
  return untold().find((told) => told.turn === turn) ?? { texts: [], ended: [] };
};
const draft = () => leafDraftsStore.getState().getDraft(RIVER_DOMAIN.domain, ENTRY)?.draft;

let puts: { text: string; land: () => void }[] = [];
const onClose = vi.fn();

beforeEach(() => {
  resetLeafDraftsForTest();
  resetKeptTextsForTest();
  vi.stubGlobal("__TAURI_INTERNALS__", {});
  puts = [];
  onClose.mockClear();
  const client = {
    async call(operation: string, input: unknown) {
      if (operation === "graph.view_node") return riverViewNode(input as ViewNode);
      if (operation === "files.put") {
        const { content } = input as { content: string };
        const text = new TextDecoder().decode(
          Uint8Array.from(atob(content), (letter) => letter.charCodeAt(0)),
        );
        await new Promise<void>((land) => puts.push({ text, land }));
        return { entry_id: ENTRY, outcome: "accepted" };
      }
      throw { code: "NOT_FOUND", reason: "unknown_operation", message: "no", retryable: false };
    },
    watch: () => ({ started: Promise.resolve(), stop() {} }),
    describe: () => Promise.reject(new Error("not in this test")),
  };
  resetCoreClientForTest(client as unknown as CoreClient);
  vi.mocked(filesReadonlyGet).mockResolvedValue({
    name: "jetty.toml",
    media_type: "application/toml",
    size_bytes: 9,
    fetched: false,
    drive_id: null,
  });
  vi.mocked(filesReadonlyText).mockResolvedValue({ text: FILE, truncated: false });
  answer(ANA);
});
afterEach(() => vi.unstubAllGlobals());

const Window = (props: Partial<ComponentProps<typeof LeafViewer>>) => (
  <LeafViewer
    key={useEditorsKey()}
    domain={RIVER_DOMAIN}
    node={{
      id: NODE,
      kind: "Resource",
      title: "Jetty repairs",
      priority: "normal",
      link: `keeper://d/alpha/node/${NODE}`,
    }}
    path={[]}
    onClose={onClose}
    onJump={() => {}}
    {...props}
  />
);
const view = () => EditorView.findFromDOM(document.querySelector(".cm-content") as HTMLElement);
const shows = (text: string) => waitFor(() => expect(view()?.state.doc.toString()).toBe(text));
const type = (insert: string) => act(() => view()?.dispatch({ changes: { from: 0, insert } }));
const press = (name: string) => fireEvent.click(screen.getByRole("button", { name }));
const lands = async (n: number) => {
  await waitFor(() => expect(puts.length).toBeGreaterThan(n));
  await act(async () => puts[n].land());
};

it.each([
  ["a window of its own that is closed", true],
  ["the map, and back to the river", false],
])("goes on after a save only when nothing was typed meanwhile: %s", async (_, standalone) => {
  render(<Window standalone={standalone} />);
  await shows(FILE);
  type("one ");
  const leave = async () => {
    if (standalone) await act(async () => vi.mocked(journeyHoldClose).mock.lastCall?.[0]?.());
    else press("Back to river");
    await screen.findByRole("button", { name: "Save & continue" });
  };
  await leave();
  press("Save & continue");
  await waitFor(() => expect(puts).toHaveLength(1));
  type("two ");
  await lands(0);
  // The file has the first words. The others stand here, and are kept as they are.
  expect(puts[0].text).toBe(`one ${FILE}`);
  await screen.findByText(/typed more meanwhile/);
  expect(onClose).not.toHaveBeenCalled();
  expect(view()?.state.doc.toString()).toBe(`two one ${FILE}`);
  expect(draft()).toBe(`two one ${FILE}`);
  expect(of(ANA)).toMatchObject({ ended: [], texts: [{ text: `two one ${FILE}` }] });

  press("Save & continue");
  await lands(1);
  await waitFor(() => expect(onClose).toHaveBeenCalledTimes(1));
  expect(draft()).toBeUndefined();
  expect(of(ANA)).toMatchObject({ texts: [] });
});

it.each([
  ["a window of its own", true],
  ["the map", false],
])("lets a late save of hers touch nothing of what he writes in the same file: %s", async (_, standalone) => {
  render(<Window standalone={standalone} />);
  await shows(FILE);
  type("hers ");
  fireEvent.keyDown(screen.getByTestId("journey-viewer"), { key: "s", ctrlKey: true });
  await waitFor(() => expect(puts).toHaveLength(1));
  act(() => answer(BO));
  await shows(FILE);
  type("his ");
  expect(of(BO).texts).toMatchObject([{ text: `his ${FILE}` }]);
  await lands(0);
  expect(draft()).toBe(`his ${FILE}`);
  expect(of(BO)).toMatchObject({ ended: [], texts: [{ text: `his ${FILE}` }] });
  // Hers is in the file, and nothing of it waits for her.
  await waitFor(() => expect(of(ANA).texts).toEqual([]));
  expect(of(ANA).ended).toHaveLength(1);
});

it("shows the next person nothing of what was typed beside a recording", async () => {
  const Page = () => <Views key={useEditorsKey()} />;
  const Views = () => {
    const [shown, setShown] = useState(true);
    return (
      <div>
        {shown && <RecordingNoteStub folder="/x" />}
        <button type="button" onClick={() => setShown(false)}>
          Leave
        </button>
        <KeptText />
      </div>
    );
  };
  render(<Page />);
  fireEvent.change(await screen.findByTestId("recording-note-stub-body"), {
    target: { value: "hers, of the meeting" },
  });
  press("Leave");
  // While she is here it waits for her.
  await screen.findByRole("button", { name: "Unsaved text (1)" });
  act(() => answer(BO));
  expect(screen.queryByRole("button", { name: /Unsaved text/ })).toBeNull();
  expect(document.body).not.toHaveTextContent("hers");
  expect(of(ANA).texts).toMatchObject([{ text: "hers, of the meeting" }]);
  // One that is still open as he comes goes the same way.
  fireEvent.change(await screen.findByTestId("recording-note-stub-body"), {
    target: { value: "his" },
  });
  act(() => answer(ANA + 9));
  expect(screen.queryByRole("button", { name: /Unsaved text/ })).toBeNull();
  expect(of(BO).texts).toMatchObject([{ text: "his" }]);
});
