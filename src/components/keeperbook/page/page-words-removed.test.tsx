/**
 * Composing words (as Android keyboards do on every word) while another person removes the text box
 * on a live page: the real session, live merge, and TextEditor together.
 */
import { act, fireEvent, render, screen } from "@testing-library/react";
import { ThemeProvider } from "next-themes";
import { StrictMode } from "react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { plainWords } from "@/lib/keeperbook/sanitize";
import { FakeDrive, TARGET } from "@/lib/keeperbook/session/fake-drive";
import { MemoryDisk, MemoryLocks } from "@/lib/keeperbook/session/memory-store";
import { LINGER_MS, openPageSession } from "@/lib/keeperbook/session/open-page";
import { band, page, pid, stroke, words } from "@/lib/keeperbook/session/page-fixture";
import type { OpenedPage } from "@/lib/keeperbook/session/page-session";
import type { TextElement } from "@/lib/keeperbook/types";
import { KeeperbookPage } from "./index";
import { topOf } from "./page-geometry";
import { UNREAD_NOTICE } from "./save-state";
import { surface } from "./test/fake-surface";
import { freshDevice, key, type } from "./test/open-page";

vi.mock("../canvas/page-surface", async () => await import("./test/fake-surface"));
vi.mock("@/lib/crash-report", () => ({ reportFrontendError: vi.fn() }));

const FOLDER = "wiki/notebooks/Work";
const PATH = `${FOLDER}/One.page.html`;
const BOX_ID = pid("t");

interface Pair {
  readonly tabletDrive: FakeDrive;
  readonly peerDrive: FakeDrive;
  readonly tablet: OpenedPage;
  readonly peer: OpenedPage;
}

const opened: OpenedPage[] = [];

const pass = async (ms: number) => {
  await act(async () => {
    await vi.advanceTimersByTimeAsync(ms);
  });
};

const openPair = async (initial = "Buy milk"): Promise<Pair> => {
  const tabletDrive = new FakeDrive();
  for (const at of ["wiki", "wiki/notebooks", FOLDER]) tabletDrive.folders.add(at);
  tabletDrive.file(
    "p1",
    PATH,
    page([band("b1", words("t", initial), stroke("s1")), band("b2"), band("b3")]),
  );
  const peerDrive = tabletDrive.twin();

  const openOn = async (drive: FakeDrive, principal: string) => {
    const session = await openPageSession({
      client: drive.client,
      target: TARGET,
      entryId: "p1",
      principal,
      store: new MemoryDisk(),
      locks: new MemoryLocks(),
      reads: drive.reads,
      follow: () => () => {},
    });
    opened.push(session);
    return session;
  };

  const tablet = await openOn(tabletDrive, "tablet");
  const peer = await openOn(peerDrive, "peer");
  await pass(1_000);
  expect(tablet.state.live).toBe(true);
  expect(peer.state.live).toBe(true);

  render(
    <StrictMode>
      <ThemeProvider attribute="class" defaultTheme="light" enableSystem={false}>
        <KeeperbookPage session={tablet} notebookName="Work" />
      </ThemeProvider>
    </StrictMode>,
  );
  act(() => surface.props?.onView?.({ scale: 1, x: 0, y: 0, fit: 1 }));
  return { tabletDrive, peerDrive, tablet, peer };
};

const textBoxes = (session: OpenedPage): TextElement[] =>
  [...session.model.doc.elements.values()].filter(
    (element): element is TextElement => element.type === "text",
  );

const boxWords = (session: OpenedPage): string[] =>
  textBoxes(session).map((box) => plainWords(box.html));

const editBox = (text: string): HTMLElement => {
  key("t");
  fireEvent.click(screen.getByText(text));
  return screen.getByRole("textbox", { name: "Text box" });
};

beforeEach(async () => {
  freshDevice();
  vi.useFakeTimers();
  await import("@/components/viewers/live/live-file");
});

afterEach(async () => {
  await act(async () => {
    for (const one of opened.splice(0)) void one.close();
    await vi.advanceTimersByTimeAsync(LINGER_MS + 5_000);
  });
  vi.useRealTimers();
  vi.restoreAllMocks();
});

describe("composing while another person removes the text box", () => {
  it("shows only the typed letters in one box when the composed word is accepted as it stands", async () => {
    const { peerDrive, tablet, peer } = await openPair();
    const box = editBox("Buy milk");

    fireEvent.compositionStart(box);
    peerDrive.offline = true;
    for (const ch of " fre") type(box, ch);
    await pass(200);

    peer.model.apply({ kind: "remove", ids: [BOX_ID] });
    await pass(200);
    await act(async () => {
      peerDrive.back();
    });
    await pass(200);

    fireEvent.compositionEnd(box);
    fireEvent.keyDown(box, { key: "Escape" });
    await pass(200);

    expect(boxWords(tablet)).toEqual(["fre"]);
    expect(boxWords(peer)).toEqual(["fre"]);
    expect(tablet.model.doc.unread.size).toBe(0);
    expect(peer.model.doc.unread.size).toBe(0);
    expect(screen.queryByText(UNREAD_NOTICE.words)).toBeNull();
  });

  it("finishes the composed word and the next word in that one box without breaking the keyboard", async () => {
    const { peerDrive, tablet, peer } = await openPair();
    const box = editBox("Buy milk");

    fireEvent.compositionStart(box);
    peerDrive.offline = true;
    for (const ch of " fre") type(box, ch);
    const composingNode = box.firstChild;
    await pass(200);

    peer.model.apply({ kind: "remove", ids: [BOX_ID] });
    await pass(200);
    await act(async () => {
      peerDrive.back();
    });
    await pass(200);

    // The editable DOM stays untouched while the keyboard composes.
    expect(box.firstChild).toBe(composingNode);
    for (const ch of "sh") type(box, ch);
    expect(box.firstChild).toBe(composingNode);
    fireEvent.compositionEnd(box);
    await pass(200);

    expect(boxWords(tablet)).toEqual(["fresh"]);
    expect(box).toHaveFocus();

    // Typing another word right after goes into the same single box.
    type(box, " ");
    fireEvent.compositionStart(box);
    for (const ch of "bread") type(box, ch);
    fireEvent.compositionEnd(box);
    fireEvent.keyDown(box, { key: "Escape" });
    await pass(200);

    expect(boxWords(tablet)).toEqual(["fresh bread"]);
    expect(boxWords(peer)).toEqual(["fresh bread"]);
    expect(tablet.model.doc.unread.size).toBe(0);
    expect(screen.queryByText(UNREAD_NOTICE.words)).toBeNull();
  });

  it("keeps the word in one box even when the removal arrives before the first letters were sent", async () => {
    const { tablet, peer } = await openPair();
    const box = editBox("Buy milk");

    fireEvent.compositionStart(box);
    // Still inside TIMES.together (100 ms), so not sent to the server yet.
    for (const ch of " fre") type(box, ch);

    peer.model.apply({ kind: "remove", ids: [BOX_ID] });
    await pass(200);

    for (const ch of "sh") type(box, ch);
    fireEvent.compositionEnd(box);
    fireEvent.keyDown(box, { key: "Escape" });
    await pass(200);

    expect(boxWords(tablet)).toEqual(["fresh"]);
    expect(boxWords(peer)).toEqual(["fresh"]);
    expect(tablet.model.doc.unread.size).toBe(0);
    expect(screen.queryByText(UNREAD_NOTICE.words)).toBeNull();
  });

  it("replaces the composed letters cleanly when the keyboard converts them after the removal", async () => {
    const { peerDrive, tablet, peer } = await openPair("Buy milk ");
    const box = editBox("Buy milk");

    fireEvent.compositionStart(box);
    peerDrive.offline = true;
    for (const ch of "kanji") type(box, ch);
    await pass(200);

    peer.model.apply({ kind: "remove", ids: [BOX_ID] });
    await pass(200);
    await act(async () => {
      peerDrive.back();
    });
    await pass(200);

    // IME converts "kanji" to "漢字" in place.
    const node = box.firstChild as Text;
    node.nodeValue = "Buy milk 漢字";
    document.getSelection()?.collapse(node, node.nodeValue.length);
    fireEvent.input(box);
    fireEvent.compositionEnd(box);
    fireEvent.keyDown(box, { key: "Escape" });
    await pass(200);

    expect(boxWords(tablet)).toEqual(["漢字"]);
    expect(boxWords(peer)).toEqual(["漢字"]);
    expect(tablet.model.doc.unread.size).toBe(0);
  });

  it("leaves no box behind when the composed word is cancelled after the removal", async () => {
    const { peerDrive, tablet, peer } = await openPair();
    const box = editBox("Buy milk");

    fireEvent.compositionStart(box);
    peerDrive.offline = true;
    for (const ch of " fre") type(box, ch);
    await pass(200);

    peer.model.apply({ kind: "remove", ids: [BOX_ID] });
    await pass(200);
    await act(async () => {
      peerDrive.back();
    });
    await pass(200);

    box.textContent = "Buy milk";
    fireEvent.input(box);
    fireEvent.compositionEnd(box);
    fireEvent.keyDown(box, { key: "Escape" });
    await pass(200);

    expect(boxWords(tablet)).toEqual([]);
    expect(boxWords(peer)).toEqual([]);
    expect(tablet.model.doc.unread.size).toBe(0);
  });

  it("keeps the old box whole and the composed words below it when the removal is undone", async () => {
    const { peerDrive, tablet, peer } = await openPair();
    const box = editBox("Buy milk");

    fireEvent.compositionStart(box);
    peerDrive.offline = true;
    for (const ch of " fre") type(box, ch);
    await pass(200);

    peer.model.apply({ kind: "remove", ids: [BOX_ID] });
    await pass(200);
    await act(async () => {
      peerDrive.back();
    });
    await pass(200);

    for (const ch of "sh") type(box, ch);
    fireEvent.compositionEnd(box);
    fireEvent.keyDown(box, { key: "Escape" });
    await pass(200);

    peer.model.undo();
    await pass(200);

    const boxes = textBoxes(tablet);
    expect(boxes).toHaveLength(2);
    const oldBox = boxes.find((one) => one.id === BOX_ID);
    const newBox = boxes.find((one) => one.id !== BOX_ID);
    expect(oldBox).toBeDefined();
    expect(newBox).toBeDefined();
    expect(plainWords(oldBox?.html ?? "")).toBe("Buy milk");
    expect(plainWords(newBox?.html ?? "")).toBe("fresh");
    expect(oldBox && newBox && topOf(tablet.model.doc, newBox)).toBeGreaterThan(
      oldBox ? topOf(tablet.model.doc, oldBox) : 0,
    );
    expect(tablet.model.doc.unread.size).toBe(0);
    expect(peer.model.doc.unread.size).toBe(0);
  });

  it("keeps composed words in one box when the user taps Done while still composing", async () => {
    const { peerDrive, tablet, peer } = await openPair();
    const box = editBox("Buy milk");

    fireEvent.compositionStart(box);
    peerDrive.offline = true;
    for (const ch of " fre") type(box, ch);
    await pass(200);

    peer.model.apply({ kind: "remove", ids: [BOX_ID] });
    await pass(200);
    await act(async () => {
      peerDrive.back();
    });
    await pass(200);

    for (const ch of "sh") type(box, ch);
    fireEvent.click(screen.getByRole("button", { name: "Done" }));
    await pass(200);

    expect(boxWords(tablet)).toEqual(["fresh"]);
    expect(boxWords(peer)).toEqual(["fresh"]);
    expect(tablet.model.doc.unread.size).toBe(0);
  });

  it("keeps composed words in one box when typed into a bold box that is removed", async () => {
    const { peerDrive, tablet, peer } = await openPair("<b>Buy milk</b>");
    const box = editBox("Buy milk");

    fireEvent.compositionStart(box);
    peerDrive.offline = true;
    for (const ch of " fre") type(box, ch);
    await pass(200);

    peer.model.apply({ kind: "remove", ids: [BOX_ID] });
    await pass(200);
    await act(async () => {
      peerDrive.back();
    });
    await pass(200);

    for (const ch of "sh") type(box, ch);
    fireEvent.compositionEnd(box);
    fireEvent.keyDown(box, { key: "Escape" });
    await pass(200);

    expect(boxWords(tablet)).toEqual(["fresh"]);
    expect(boxWords(peer)).toEqual(["fresh"]);
    expect(tablet.model.doc.unread.size).toBe(0);
  });

  it("keeps composed words inserted in the middle of a removed box without resurrecting the rest", async () => {
    const { peerDrive, tablet, peer } = await openPair("Buy milk");
    const box = editBox("Buy milk");
    // Place caret between "Buy " and "milk".
    document.getSelection()?.collapse(box.firstChild, 4);

    fireEvent.compositionStart(box);
    peerDrive.offline = true;
    for (const ch of "fre") type(box, ch);
    await pass(200);

    peer.model.apply({ kind: "remove", ids: [BOX_ID] });
    await pass(200);
    await act(async () => {
      peerDrive.back();
    });
    await pass(200);

    for (const ch of "sh ") type(box, ch);
    fireEvent.compositionEnd(box);
    fireEvent.keyDown(box, { key: "Escape" });
    await pass(200);

    expect(boxWords(tablet)).toEqual(["fresh"]);
    expect(boxWords(peer)).toEqual(["fresh"]);
    expect(tablet.model.doc.unread.size).toBe(0);
  });

  it("keeps an earlier word and a newly started word in one box when the removal arrives between them", async () => {
    const { peerDrive, tablet, peer } = await openPair();
    const box = editBox("Buy milk");

    peerDrive.offline = true;
    fireEvent.compositionStart(box);
    for (const ch of " fresh") type(box, ch);
    fireEvent.compositionEnd(box);
    await pass(200);

    // Next word composition begins before the removal arrives.
    fireEvent.compositionStart(box);
    peer.model.apply({ kind: "remove", ids: [BOX_ID] });
    await pass(200);
    await act(async () => {
      peerDrive.back();
    });
    await pass(200);

    for (const ch of " bread") type(box, ch);
    fireEvent.compositionEnd(box);
    fireEvent.keyDown(box, { key: "Escape" });
    await pass(200);

    expect(boxWords(tablet)).toEqual(["fresh bread"]);
    expect(boxWords(peer)).toEqual(["fresh bread"]);
    expect(tablet.model.doc.unread.size).toBe(0);
  });

  it("clears the unread notice once plain-typed words move into their own box", async () => {
    const { peerDrive, tablet, peer } = await openPair();
    const box = editBox("Buy milk");

    peerDrive.offline = true;
    for (const ch of " fresh") type(box, ch);
    await pass(200);

    peer.model.apply({ kind: "remove", ids: [BOX_ID] });
    await pass(200);
    await act(async () => {
      peerDrive.back();
    });
    await pass(200);

    expect(boxWords(tablet)).toEqual(["fresh"]);
    expect(boxWords(peer)).toEqual(["fresh"]);
    expect(tablet.model.doc.unread.size).toBe(0);
    expect(screen.queryByText(UNREAD_NOTICE.words)).toBeNull();
  });

  it("converts composed letters cleanly when the composed prefix already appeared earlier in the removed box", async () => {
    const { peerDrive, tablet, peer } = await openPair("kanji is hard ");
    const box = editBox("kanji is hard");

    fireEvent.compositionStart(box);
    peerDrive.offline = true;
    for (const ch of "kan") type(box, ch);
    await pass(200);

    peer.model.apply({ kind: "remove", ids: [BOX_ID] });
    await pass(200);
    await act(async () => {
      peerDrive.back();
    });
    await pass(200);

    const node = box.firstChild as Text;
    node.nodeValue = "kanji is hard 漢";
    document.getSelection()?.collapse(node, node.nodeValue.length);
    fireEvent.input(box);
    fireEvent.compositionEnd(box);
    fireEvent.keyDown(box, { key: "Escape" });
    await pass(200);

    expect(boxWords(tablet)).toEqual(["漢"]);
    expect(boxWords(peer)).toEqual(["漢"]);
    expect(tablet.model.doc.unread.size).toBe(0);
  });

  it("cancels composed letters cleanly when the composed prefix already appeared earlier in the removed box", async () => {
    const { peerDrive, tablet, peer } = await openPair("The cat sat ");
    const box = editBox("The cat sat");

    fireEvent.compositionStart(box);
    peerDrive.offline = true;
    for (const ch of "Th") type(box, ch);
    await pass(200);

    peer.model.apply({ kind: "remove", ids: [BOX_ID] });
    await pass(200);
    await act(async () => {
      peerDrive.back();
    });
    await pass(200);

    box.textContent = "The cat sat ";
    fireEvent.input(box);
    fireEvent.compositionEnd(box);
    fireEvent.keyDown(box, { key: "Escape" });
    await pass(200);

    expect(boxWords(tablet)).toEqual([]);
    expect(boxWords(peer)).toEqual([]);
    expect(tablet.model.doc.unread.size).toBe(0);
  });

  it("autocorrects composed letters cleanly when the composed prefix already appeared earlier in the removed box", async () => {
    const { peerDrive, tablet, peer } = await openPair("test the app ");
    const box = editBox("test the app");

    fireEvent.compositionStart(box);
    peerDrive.offline = true;
    for (const ch of "te") type(box, ch);
    await pass(200);

    peer.model.apply({ kind: "remove", ids: [BOX_ID] });
    await pass(200);
    await act(async () => {
      peerDrive.back();
    });
    await pass(200);

    const node = box.firstChild as Text;
    node.nodeValue = "test the app the";
    document.getSelection()?.collapse(node, node.nodeValue.length);
    fireEvent.input(box);
    fireEvent.compositionEnd(box);
    fireEvent.keyDown(box, { key: "Escape" });
    await pass(200);

    expect(boxWords(tablet)).toEqual(["the"]);
    expect(boxWords(peer)).toEqual(["the"]);
    expect(tablet.model.doc.unread.size).toBe(0);
  });

  it("does not resurrect the original removed box if the replacement box is also removed before composition ends", async () => {
    const { peerDrive, tablet, peer } = await openPair("Buy milk");
    const box = editBox("Buy milk");

    fireEvent.compositionStart(box);
    peerDrive.offline = true;
    for (const ch of " fre") type(box, ch);
    await pass(200);

    peer.model.apply({ kind: "remove", ids: [BOX_ID] });
    await pass(200);
    await act(async () => {
      peerDrive.back();
    });
    await pass(200);

    // Peer now sees the rescued box and removes it too before composition ends.
    const moved = textBoxes(peer).find((one) => one.id !== BOX_ID);
    expect(moved).toBeDefined();
    if (moved !== undefined) peer.model.apply({ kind: "remove", ids: [moved.id] });
    await pass(200);

    for (const ch of "sh") type(box, ch);
    fireEvent.compositionEnd(box);
    fireEvent.keyDown(box, { key: "Escape" });
    await pass(200);

    expect(boxWords(tablet)).toEqual(["sh"]);
    expect(boxWords(peer)).toEqual(["sh"]);
    expect(tablet.model.text).not.toContain("Buy milk");
    expect(tablet.model.doc.unread.size).toBe(0);
  });

  it("commits only the composed letters when switching tools mid-composition after the box was removed", async () => {
    const { peerDrive, tablet, peer } = await openPair("kanji is hard ");
    const box = editBox("kanji is hard");

    fireEvent.compositionStart(box);
    peerDrive.offline = true;
    for (const ch of "kan") type(box, ch);
    await pass(200);

    peer.model.apply({ kind: "remove", ids: [BOX_ID] });
    await pass(200);
    await act(async () => {
      peerDrive.back();
    });
    await pass(200);

    const node = box.firstChild as Text;
    node.nodeValue = "kanji is hard 漢";
    document.getSelection()?.collapse(node, node.nodeValue.length);
    fireEvent.input(box);
    // Switch away to the Pen tool before compositionend fires.
    fireEvent.click(screen.getByRole("button", { name: "Pen" }));
    await pass(200);

    expect(screen.queryByRole("textbox")).toBeNull();
    expect(boxWords(tablet)).toEqual(["漢"]);
    expect(boxWords(peer)).toEqual(["漢"]);
    expect(tablet.model.doc.unread.size).toBe(0);
  });

  it("leaves no box behind if the replacement box is removed and composition is cancelled or accepted unchanged", async () => {
    const { peerDrive, tablet, peer } = await openPair("Buy milk");
    const box = editBox("Buy milk");

    fireEvent.compositionStart(box);
    peerDrive.offline = true;
    for (const ch of " fre") type(box, ch);
    await pass(200);

    peer.model.apply({ kind: "remove", ids: [BOX_ID] });
    await pass(200);
    await act(async () => {
      peerDrive.back();
    });
    await pass(200);

    const moved = textBoxes(peer).find((one) => one.id !== BOX_ID);
    expect(moved).toBeDefined();
    if (moved !== undefined) peer.model.apply({ kind: "remove", ids: [moved.id] });
    await pass(200);

    // Composition ends with no new letters since the replacement box was removed.
    fireEvent.compositionEnd(box);
    await pass(200);

    expect(screen.queryByRole("textbox")).toBeNull();
    expect(boxWords(tablet)).toEqual([]);
    expect(boxWords(peer)).toEqual([]);
    expect(tablet.model.text).not.toContain("Buy milk");
  });

  it("preserves redo and does not make Ctrl+Z delete a rescued box in PageHistory", async () => {
    const { peerDrive, tablet, peer } = await openPair("Buy milk");
    const box = editBox("Buy milk");

    peerDrive.offline = true;
    for (const ch of " fresh") type(box, ch);
    fireEvent.keyDown(box, { key: "Escape" });
    await pass(200);

    // Add a stroke via model (counted by PageHistory), then undo it so redo is available.
    const strokeId = pid("s2");
    act(() => {
      tablet.model.apply({
        kind: "add",
        elements: [
          {
            type: "stroke",
            id: strokeId,
            rev: 1,
            band: pid("b1"),
            kind: "pen",
            ink: "blue",
            width: 2.4,
            x: 10,
            y: 2,
            points: [0, 0, 12, 8],
            pressure: null,
          },
        ],
      });
    });
    key("z", { ctrlKey: true });
    expect(tablet.model.doc.elements.has(strokeId)).toBe(false);

    // Peer removes the original box, triggering takeIn() on the tablet.
    peer.model.apply({ kind: "remove", ids: [BOX_ID] });
    await pass(200);
    await act(async () => {
      peerDrive.back();
    });
    await pass(200);

    expect(boxWords(tablet)).toEqual(["fresh"]);
    // Redo still restores the undone stroke, and undo does not delete the rescued box.
    key("y", { ctrlKey: true });
    expect(tablet.model.doc.elements.has(strokeId)).toBe(true);
    expect(boxWords(tablet)).toEqual(["fresh"]);

    key("z", { ctrlKey: true });
    expect(tablet.model.doc.elements.has(strokeId)).toBe(false);
    expect(boxWords(tablet)).toEqual(["fresh"]);
  });

  it("preserves surrogate pairs when composing an emoji before another emoji in a removed box", async () => {
    const { peerDrive, tablet, peer } = await openPair("hi 😀");
    const box = editBox("hi 😀");
    // Place caret right before "😀" (after "hi ").
    document.getSelection()?.collapse(box.firstChild, 3);

    fireEvent.compositionStart(box);
    peerDrive.offline = true;
    type(box, "😃");
    await pass(200);

    peer.model.apply({ kind: "remove", ids: [BOX_ID] });
    await pass(200);
    await act(async () => {
      peerDrive.back();
    });
    await pass(200);

    // IME replaces "😃" with "😄" before the original "😀".
    const node = box.firstChild as Text;
    node.nodeValue = "hi 😄😀";
    document.getSelection()?.collapse(node, 5);
    fireEvent.input(box);
    fireEvent.compositionEnd(box);
    fireEvent.keyDown(box, { key: "Escape" });
    await pass(200);

    expect(boxWords(tablet)).toEqual(["😄"]);
    expect(boxWords(peer)).toEqual(["😄"]);
    expect(tablet.model.text).not.toContain("\uFFFD");
    expect(tablet.model.doc.unread.size).toBe(0);
  });

  it("preserves HTML entities when composing before an ampersand in a removed box", async () => {
    const { peerDrive, tablet, peer } = await openPair("a &amp; b");
    const box = editBox("a & b");
    // Place caret right before "&" (after "a ").
    document.getSelection()?.collapse(box.firstChild, 2);

    fireEvent.compositionStart(box);
    peerDrive.offline = true;
    type(box, "<");
    await pass(200);

    peer.model.apply({ kind: "remove", ids: [BOX_ID] });
    await pass(200);
    await act(async () => {
      peerDrive.back();
    });
    await pass(200);

    type(box, "x");
    fireEvent.compositionEnd(box);
    fireEvent.keyDown(box, { key: "Escape" });
    await pass(200);

    expect(boxWords(tablet)).toEqual(["<x"]);
    expect(boxWords(peer)).toEqual(["<x"]);
    expect(tablet.model.doc.unread.size).toBe(0);
  });

  it("anchors mid-box composition to the caret when the new word starts with the next word's letter", async () => {
    const { peerDrive, tablet, peer } = await openPair("the table");
    const box = editBox("the table");
    // Place caret between "the " and "table".
    document.getSelection()?.collapse(box.firstChild, 4);

    fireEvent.compositionStart(box);
    peerDrive.offline = true;
    type(box, "t");
    await pass(200);

    peer.model.apply({ kind: "remove", ids: [BOX_ID] });
    await pass(200);
    await act(async () => {
      peerDrive.back();
    });
    await pass(200);

    for (const ch of "all ") type(box, ch);
    fireEvent.compositionEnd(box);
    fireEvent.keyDown(box, { key: "Escape" });
    await pass(200);

    expect(boxWords(tablet)).toEqual(["tall"]);
    expect(boxWords(peer)).toEqual(["tall"]);
    expect(tablet.model.doc.unread.size).toBe(0);
  });

  it("resets gone when the peer undoes removing the box before composition ends", async () => {
    const { tablet, peer } = await openPair("Buy milk");
    const box = editBox("Buy milk");

    fireEvent.compositionStart(box);
    // Peer removes the box cleanly while composition is open, then undoes the removal before compositionend.
    peer.model.apply({ kind: "remove", ids: [BOX_ID] });
    await pass(200);
    peer.model.undo();
    await pass(200);

    for (const ch of " fresh") type(box, ch);
    fireEvent.compositionEnd(box);
    fireEvent.keyDown(box, { key: "Escape" });
    await pass(200);

    expect(textBoxes(tablet)).toHaveLength(1);
    expect(textBoxes(tablet)[0].id).toBe(BOX_ID);
    expect(boxWords(tablet)).toEqual(["Buy milk fresh"]);
    expect(boxWords(peer)).toEqual(["Buy milk fresh"]);
    expect(tablet.model.doc.unread.size).toBe(0);
  });
});
