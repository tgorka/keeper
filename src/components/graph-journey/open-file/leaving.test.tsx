/** What a text answers when its frame asks whether it may be left: nothing lost, nobody asked needlessly. */

import { EditorView } from "@codemirror/view";
import { act, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { editCounts } from "@/lib/close-edits";
import { type CoreClient, resetCoreClientForTest } from "@/lib/core";
import type { ViewNode } from "@/lib/core/gen/operations";
import { filesReadonlyGet, filesReadonlyText } from "@/lib/ipc/client";
import { leafDraftsStore, resetLeafDraftsForTest } from "@/lib/stores/leaf-drafts";
import { leafEntryId, RIVER_DOMAIN, riverViewNode } from "../../../../dev/river-fixture";
import { saveFileText } from "../drive-save";
import { LeafViewer } from "../leaf-viewer";
import { FileBar } from "./file-bar";
import { createFrameStore } from "./frame-store";

vi.mock("@/lib/ipc/client", async (importOriginal) => ({
  ...(await importOriginal<typeof import("@/lib/ipc/client")>()),
  connectionOrigin: vi.fn(async () => null),
  filesReadonlyGet: vi.fn(),
  filesReadonlyText: vi.fn(),
  settingsPublication: vi.fn(async () => null),
}));
vi.mock("../drive-save", async (importOriginal) => ({
  ...(await importOriginal<typeof import("../drive-save")>()),
  saveFileText: vi.fn(),
}));

const ENTRY = leafEntryId("f-2026-0");
const TEXT = "At first light.\n";
const HERS = `${TEXT}Fog hung over the water.\n`;
const marta = {
  actor_id: "marta",
  client_id: "m",
  display_name: "Marta",
  anchor: null,
  head: null,
};
const liveNow = (text: string, dirty: boolean) => ({
  text,
  dirty,
  role: "editor",
  base_revision: "1",
  can_undo: false,
  can_redo: false,
  no_eligible_writer: false,
  link_state: "connected",
  peers: [marta],
  message: null,
});

/** Its parts come by themselves, one after another. */
const SLOW = { timeout: 8_000 };

let tell: ((event: unknown) => void) | null = null;
/** The core of one file, `live` with Marta in it or not known to be. */
function core(live: boolean) {
  tell = null;
  resetCoreClientForTest({
    async call(op: string, input: unknown) {
      if (op === "graph.view_node") return riverViewNode(input as ViewNode);
      if (op === "files.live_join" && live)
        return { status: "live", live_key: "k", doc_version: 1, ...liveNow(TEXT, false) };
      if (op === "files.live_leave")
        return { text: HERS, saved_text: TEXT, dirty: true, closed: true, message: null };
      if (op === "files.live_edit")
        return {
          doc_version: 3,
          last_applied_edit_id: 1,
          accepted: true,
          dirty: true,
          flushed: true,
        };
      if (op === "files.live_presence") return { published: true };
      throw { code: "NOT_FOUND", reason: "unknown_operation", message: "no", retryable: false };
    },
    watch(op: string, _input: unknown, { onEvent }: { onEvent(event: unknown): void }) {
      if (op === "files.live_follow") tell = onEvent;
      return { started: Promise.resolve(), stop() {} };
    },
    describe: () => Promise.reject(new Error("unused")),
  } as unknown as CoreClient);
}

async function opened(live = false) {
  core(live);
  const store = createFrameStore({ requestRoom() {}, openFile() {}, ask: (go) => go() });
  store.put({ room: "stone", rooms: ["stone", "full"], bar: true });
  const { node } = riverViewNode({
    target: { server: RIVER_DOMAIN.server, domain: RIVER_DOMAIN.domain },
    node: "f-2026-0",
  });
  const view = render(
    <LeafViewer
      domain={RIVER_DOMAIN}
      node={node}
      path={[]}
      embedded
      frame={store.host}
      onClose={() => {}}
      onJump={() => {}}
    />,
  );
  // The editor is made anew once the file is joined.
  if (live) await waitFor(() => expect(store.said().people).toHaveLength(1), SLOW);
  await waitFor(() => expect(document.querySelector(".cm-content")).not.toBeNull(), SLOW);
  return { store, view };
}
function write(text: string) {
  const view = EditorView.findFromDOM(document.querySelector(".cm-editor") as HTMLElement);
  act(() => view?.dispatch({ changes: { from: 0, insert: text }, userEvent: "input.type" }));
}
const question = () => screen.queryByRole("alertdialog", { name: "Unsaved changes" });
const draft = () => leafDraftsStore.getState().getDraft(RIVER_DOMAIN.domain, ENTRY);

beforeEach(() => {
  vi.mocked(filesReadonlyGet).mockReset().mockResolvedValue(undefined);
  vi.mocked(filesReadonlyText).mockReset().mockResolvedValue({ text: TEXT, truncated: false });
  vi.mocked(saveFileText).mockReset();
});
afterEach(() => {
  resetLeafDraftsForTest();
  resetCoreClientForTest();
});

describe("whether a text may be left", () => {
  it("may at once with nothing unsaved, and asks over what the person wrote", async () => {
    const { store } = await opened();
    expect(await store.mayLeave()).toBe(true);
    write("Mine. ");
    let answer: boolean | null = null;
    act(() => void store.mayLeave().then((may) => (answer = may)));
    await waitFor(() => expect(question()).not.toBeNull());
    expect(answer).toBeNull();
    // Escape keeps on editing, as ever, and the frame hears no.
    fireEvent.keyDown(question() as Element, { key: "Escape" });
    await waitFor(() => expect(answer).toBe(false));
    expect(question()).toBeNull();
    expect(draft()?.draft).toBe(`Mine. ${TEXT}`);
  });

  it("waits for a save that is under way instead of asking", async () => {
    let saved: () => void = () => {};
    vi.mocked(saveFileText).mockImplementation(
      () =>
        new Promise((done) => {
          saved = () => done({ outcome: "written", sentence: "Saved.", entryId: ENTRY });
        }) as ReturnType<typeof saveFileText>,
    );
    const { store } = await opened();
    write("Mine. ");
    act(() =>
      store
        .said()
        .host.find(({ id }) => id === "save")
        ?.run(document.body),
    );
    await waitFor(() => expect(store.said().state?.words).toBe("Saving…"));
    let answer: boolean | null = null;
    act(() => void store.mayLeave().then((may) => (answer = may)));
    // Long enough for a question to stand there, if it were asked.
    await act(async () => {
      await new Promise((done) => setTimeout(done, 40));
    });
    expect(answer).toBeNull();
    expect(question()).toBeNull();
    await act(async () => saved());
    await waitFor(() => expect(answer).toBe(true));
    expect(question()).toBeNull();
    expect(store.said().state).toEqual({ words: "Saved", lamp: "live" });
  });

  it("is saved by its key from the frame's bar as well", async () => {
    vi.mocked(saveFileText).mockResolvedValue({
      outcome: "written",
      sentence: "Saved.",
      entryId: ENTRY,
    } as never);
    const { store } = await opened();
    render(
      <FileBar
        store={store}
        room="stone"
        rooms={["stone", "full"]}
        width={532}
        title="Harbor walk"
        back="Back to list"
        isDown={() => false}
        onBack={() => {}}
        onRoom={() => {}}
        onViews={() => {}}
      />,
    );
    write("Mine. ");
    await waitFor(() => expect(screen.getByRole("button", { name: "Save" })).toBeEnabled());
    fireEvent.keyDown(screen.getByRole("button", { name: "Back to list" }), {
      key: "s",
      ctrlKey: true,
    });
    await waitFor(() => expect(saveFileText).toHaveBeenCalledOnce());
    await waitFor(() => expect(store.said().state?.words).toBe("Saved"));
  });

  it("asks after all when that save fails", async () => {
    let fail: () => void = () => {};
    vi.mocked(saveFileText).mockImplementation(
      () => new Promise((_done, refuse) => (fail = () => refuse(new Error("disk full")))),
    );
    const { store } = await opened();
    write("Mine. ");
    act(() =>
      store
        .said()
        .host.find(({ id }) => id === "save")
        ?.run(document.body),
    );
    await waitFor(() => expect(store.said().state?.words).toBe("Saving…"));
    let answer: boolean | null = null;
    act(() => void store.mayLeave().then((may) => (answer = may)));
    await act(async () => fail());
    await waitFor(() => expect(question()).not.toBeNull());
    expect(answer).toBeNull();
    expect(store.said().state).toEqual({ words: "Not saved", lamp: "fault" });
  });

  it("asks nobody about what others wrote live, and still keeps it", async () => {
    const { store, view } = await opened(true);
    await waitFor(() => expect(tell).not.toBeNull());
    const hers = { ...liveNow(HERS, true), kind: "sync", entry_id: ENTRY, doc_version: 2 };
    await act(async () =>
      tell?.({ ...hers, last_applied_edit_id: 0, outbox_pending: 0, refused_code: null }),
    );
    await waitFor(() => expect(store.said().state?.words).toBe("Unsaved"));
    let answer: boolean | null = null;
    act(() => void store.mayLeave().then((may) => (answer = may)));
    await waitFor(() => expect(answer).toBe(true));
    expect(question()).toBeNull();
    view.unmount();
    await waitFor(() => expect(draft()?.draft).toBe(HERS));
    expect(draft()?.others).toBe(true);
    expect(editCounts().files).toBe(0);

    // Opened again, her words are there and are still not this person's to save.
    const again = await opened();
    await waitFor(() => expect(again.store.said().state?.words).toBe("Unsaved"));
    expect(editCounts().files).toBe(0);
  });

  it("asks once the person wrote there too", async () => {
    const { store } = await opened(true);
    write("Mine. ");
    expect(editCounts().files).toBe(1);
    act(() => void store.mayLeave());
    await waitFor(() => expect(question()).not.toBeNull());
  });

  it("shows Ask about this file once in unbarred non-standalone LeafViewer footer and hides it when barred or standalone", async () => {
    core(false);
    const { node } = riverViewNode({
      target: { server: RIVER_DOMAIN.server, domain: RIVER_DOMAIN.domain },
      node: "f-2026-0",
    });
    const onAskAboutFile = vi.fn();

    // 1. Unbarred, non-standalone -> Ask button shown once beside Back to river.
    const unbarred = createFrameStore({ requestRoom() {}, openFile() {}, ask: (go) => go() });
    unbarred.put({ room: "full", rooms: ["full"], bar: false });
    const view1 = render(
      <LeafViewer
        domain={RIVER_DOMAIN}
        node={node}
        path={[]}
        embedded
        frame={unbarred.host}
        onAskAboutFile={onAskAboutFile}
        askHint="Begins a new conversation about this."
        linuxAskShortcuts
        onClose={() => {}}
        onJump={() => {}}
      />,
    );
    const askBtn = await screen.findByTestId("leaf-ask-about");
    expect(askBtn).toHaveTextContent("Ask about this file");
    expect(askBtn).toHaveAttribute("aria-keyshortcuts", "Alt+A");
    expect(screen.getAllByRole("button", { name: /Ask about this file/ })).toHaveLength(1);
    fireEvent.click(askBtn);
    expect(onAskAboutFile).toHaveBeenCalledTimes(1);
    view1.unmount();

    // 2. Barred (FileBar or bare chrome-owning viewer) -> footer Ask is omitted.
    const barred = createFrameStore({ requestRoom() {}, openFile() {}, ask: (go) => go() });
    barred.put({ room: "stone", rooms: ["stone", "full"], bar: true });
    const view2 = render(
      <LeafViewer
        domain={RIVER_DOMAIN}
        node={node}
        path={[]}
        embedded
        frame={barred.host}
        onAskAboutFile={onAskAboutFile}
        onClose={() => {}}
        onJump={() => {}}
      />,
    );
    await waitFor(() => expect(document.querySelector(".cm-content")).not.toBeNull(), SLOW);
    expect(screen.queryByTestId("leaf-ask-about")).toBeNull();
    view2.unmount();

    // 3. Standalone detached window -> footer Ask is omitted.
    const view3 = render(
      <LeafViewer
        domain={RIVER_DOMAIN}
        node={node}
        path={[]}
        embedded
        standalone
        onAskAboutFile={onAskAboutFile}
        onClose={() => {}}
        onJump={() => {}}
      />,
    );
    await waitFor(() => expect(document.querySelector(".cm-content")).not.toBeNull(), SLOW);
    expect(screen.queryByTestId("leaf-ask-about")).toBeNull();
    view3.unmount();
  });
});
