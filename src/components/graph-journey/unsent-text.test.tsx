/**
 * A file that is opened again while what was last saved of it waits on this device: the viewer says so, and the next
 * save is made from that text, so nothing of either is lost.
 */
import { EditorView } from "@codemirror/view";
import { act, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { type CoreClient, resetCoreClientForTest } from "@/lib/core";
import type { ViewNode } from "@/lib/core/gen/operations";
import { filesReadonlyGet, filesReadonlyText } from "@/lib/ipc/client";
import { resetKeptTextsForTest } from "@/lib/kept-texts";
import { resetLeafDraftsForTest } from "@/lib/stores/leaf-drafts";
import { leafEntryId, RIVER_DOMAIN, riverViewNode } from "../../../dev/river-fixture";
import {
  CHANGED_ON_DISK,
  LeafViewer,
  NOT_OVER_WAITING,
  NOT_SENT_YET,
  NOT_SHOWN_HERE,
} from "./leaf-viewer";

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

const NODE = "f-2026-3";
const ENTRY = leafEntryId(NODE);

type Put = { text: string; madeFrom: unknown };
let puts: Put[] = [];
let asked: string[] = [];
/** What the core answers the next puts, in order. */
let answers: (() => unknown)[] = [];

const holds = (text: string, unsent?: string) => {
  const size_bytes = text.length;
  const file = { name: "jetty.toml", media_type: "application/toml", size_bytes };
  vi.mocked(filesReadonlyGet).mockResolvedValue({
    ...file,
    fetched: false,
    drive_id: null,
    unsent,
  });
  vi.mocked(filesReadonlyText).mockResolvedValue({ text, truncated: false, unsent });
};
const waits = (content_id: string) => () => ({ entry_id: ENTRY, outcome: "queued", content_id });

beforeEach(() => {
  resetLeafDraftsForTest();
  resetKeptTextsForTest();
  vi.stubGlobal("__TAURI_INTERNALS__", {});
  [puts, asked, answers] = [[], [], []];
  const client = {
    async call(operation: string, input: unknown) {
      asked.push(operation);
      if (operation === "graph.view_node") return riverViewNode(input as ViewNode);
      if (operation === "graph.edit") return { ok: true, kept: false };
      if (operation === "files.put") {
        const { content, expected_content } = input as {
          content: string;
          expected_content?: string;
        };
        puts.push({ text: atob(content), madeFrom: expected_content });
        return (answers.shift() ?? (() => ({ entry_id: ENTRY, outcome: "accepted" })))();
      }
      throw { code: "NOT_FOUND", reason: "unknown_operation", message: "no", retryable: false };
    },
    watch: () => ({ started: Promise.resolve(), stop() {} }),
    describe: () => Promise.reject(new Error("not in this test")),
  };
  resetCoreClientForTest(client as unknown as CoreClient);
});
afterEach(() => vi.unstubAllGlobals());

const open = () =>
  render(
    <LeafViewer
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
    />,
  );
const view = () => EditorView.findFromDOM(document.querySelector(".cm-content") as HTMLElement);
const shows = (text: string) => waitFor(() => expect(view()?.state.doc.toString()).toBe(text));
const type = (insert: string) => act(() => view()?.dispatch({ changes: { from: 0, insert } }));
const save = async (n: number) => {
  fireEvent.click(screen.getByRole("button", { name: "Save" }));
  await waitFor(() => expect(puts).toHaveLength(n));
};

describe("a text that waits to be sent", () => {
  it("is said to, and the save after it is made from it", async () => {
    holds("mine\n", "sha256:one");
    answers = [waits("sha256:two"), waits("sha256:three")];
    open();
    await shows("mine\n");
    expect(await screen.findByText(NOT_SENT_YET)).toBeInTheDocument();
    type("and more\n");
    await save(1);
    await screen.findByText("Saved locally — syncing when online.");
    type("and on\n");
    await save(2);
    expect(puts).toEqual([
      { text: "and more\nmine\n", madeFrom: "sha256:one" },
      { text: "and on\nand more\nmine\n", madeFrom: "sha256:two" },
    ]);
  });

  it("is not opened live: the live text is the one from before it", async () => {
    holds("mine\n", "sha256:one");
    open();
    await shows("mine\n");
    expect(asked).not.toContain("files.live_join");
  });

  it("is told of nowhere else, and a save relies on nothing then", async () => {
    holds("theirs\n");
    open();
    await shows("theirs\n");
    expect(screen.queryByText(NOT_SENT_YET)).toBeNull();
    expect(asked).toContain("files.live_join");
    type("mine\n");
    await save(1);
    expect(puts[0].madeFrom).toBeUndefined();
  });

  it("that another window saved over is shown beside what stands here", async () => {
    holds("mine\n", "sha256:one");
    const message = "it changed";
    answers = [
      () => {
        holds("the other window's\n", "sha256:other");
        throw { code: "CONFLICT", reason: "files.changed", message, retryable: false };
      },
    ];
    open();
    await shows("mine\n");
    type("and more\n");
    await save(1);
    await screen.findByText(CHANGED_ON_DISK);
    await shows("and more\nmine\n");
  });

  // The window was open before the other one saved: it names nothing, and is refused all the same.
  it("is never passed in silence by a window that was open before", async () => {
    holds("theirs\n");
    const message = "it changed";
    answers = [
      () => {
        holds("the other window's\n", "sha256:other");
        throw { code: "CONFLICT", reason: "files.changed", message, retryable: false };
      },
      waits("sha256:both"),
    ];
    open();
    await shows("theirs\n");
    type("mine\n");
    await save(1);
    expect(puts[0].madeFrom).toBeUndefined();
    await screen.findByText(CHANGED_ON_DISK);
    fireEvent.click(screen.getByRole("button", { name: "Show both texts" }));
    expect(await screen.findByText(/the other window's/)).toBeInTheDocument();
  });

  it("is said to be there where it cannot be shown, and stays", async () => {
    holds("theirs\n");
    const text = { text: "theirs\n", truncated: false, not_shown: "waits" };
    vi.mocked(filesReadonlyText).mockResolvedValue(text);
    const message = "it changed";
    answers = [
      () => {
        throw { code: "CONFLICT", reason: "files.changed", message, retryable: false };
      },
    ];
    open();
    await shows("theirs\n");
    expect(await screen.findByText(NOT_SHOWN_HERE.waits)).toBeInTheDocument();
    expect(asked).not.toContain("files.live_join");
    type("mine\n");
    await save(1);
    expect(await screen.findByText(NOT_OVER_WAITING)).toBeInTheDocument();
    await shows("mine\ntheirs\n");
  });

  it.each(["lost", "unknown"])("says what to do where it is %s", async (why) => {
    holds("theirs\n");
    const text = { text: "theirs\n", truncated: false, not_shown: why };
    vi.mocked(filesReadonlyText).mockResolvedValue(text);
    open();
    await shows("theirs\n");
    expect(await screen.findByText(NOT_SHOWN_HERE[why])).toBeInTheDocument();
  });

  it("goes to a service that knows no such word as every save did", async () => {
    holds("mine\n", "sha256:one");
    const message = "unknown field `expected_content`";
    answers = [
      () => {
        throw { code: "INVALID_ARGUMENT", reason: "usage", message, retryable: false };
      },
    ];
    open();
    await shows("mine\n");
    type("and more\n");
    await save(2);
    expect(puts[1]).toEqual({ text: "and more\nmine\n", madeFrom: undefined });
  });

  it("is made from what the server refused for now, which waits as well", async () => {
    holds("theirs\n");
    const refused = { outcome: "refused", refused: "not now", content_id: "sha256:one" };
    answers = [() => ({ entry_id: ENTRY, ...refused })];
    open();
    await shows("theirs\n");
    type("mine\n");
    await save(1);
    await screen.findByText(/The server does not take it yet/);
    // It is saved: the next look at the file finds nothing changed under the person.
    expect(screen.queryByText("Unsaved")).toBeNull();
    type("and more\n");
    await save(2);
    expect(puts[1].madeFrom).toBe("sha256:one");
  });
});
