/**
 * Story 3.3 walk in the window (D-125, `E03-REQ-04`): parity with Rust's diff count, T3 origin
 * wording, keyboard-only & IME handling, ARIA list/description hygiene, and principal-switch
 * focus retention across the real panel bar, pane, river stone, and every-panel dialog.
 */
import { act, cleanup, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

const shell = vi.hoisted(() => ({
  drive: null as null | import("@/lib/stores/a2ui/memory-drive").MemoryDrive["shell"],
  reported: [] as string[],
}));
vi.mock("@/lib/ipc/client", async (importOriginal) => ({
  ...(await importOriginal<typeof import("@/lib/ipc/client")>()),
  filesReadonlyRoots: async () => shell.drive?.filesReadonlyRoots() ?? [],
  filesReadonlyGet: async (domain: string, id: string) => shell.drive?.filesReadonlyGet(domain, id),
  filesReadonlyText: async (domain: string, id: string) =>
    shell.drive?.filesReadonlyText(domain, id),
}));
vi.mock("@/lib/crash-report", async (importOriginal) => ({
  ...(await importOriginal<typeof import("@/lib/crash-report")>()),
  reportFrontendError: (source: string, error: unknown) => {
    shell.reported.push(`${source} ${error instanceof Error ? error.message : String(error)}`);
  },
}));
vi.mock("@/lib/stores/wire-reach", async (importOriginal) => ({
  ...(await importOriginal<typeof import("@/lib/stores/wire-reach")>()),
  readWireReach: async () =>
    ["harbor", "marshwatch"].map((domain) => ({
      server: "https://hq.example.org",
      domain,
      listed: true,
    })),
}));

import PanelOrigin from "@/components/a2ui/panel-origin";
import { SurfacesFace } from "@/components/a2ui/stone-body";
import { PanelStrip } from "@/components/layout/panel-strip";
import { writeCookie } from "@/components/ui/cookie-writer";
import { Toaster } from "@/components/ui/sonner";
import { resetCoreClientForTest } from "@/lib/core";
import type { A2uiPanelOrigin } from "@/lib/ipc/gen/A2uiPanelOrigin";
import type { ThreadRowVm } from "@/lib/ipc/gen/ThreadRowVm";
import type { ThreadsPageVm } from "@/lib/ipc/gen/ThreadsPageVm";
import {
  createMemoryDrive,
  type MemoryDomain,
  type MemoryDrive,
} from "@/lib/stores/a2ui/memory-drive";
import { createMemoryGraph, setPrincipalForTest } from "@/lib/stores/a2ui/memory-graph";
import { forgetFoldersForTest } from "@/lib/stores/a2ui/saved-files";
import { originSentence } from "@/lib/stores/a2ui/saved-places";
import { forgetSavesForTest } from "@/lib/stores/a2ui/saves-on-their-way";
import { changeBetween, forgetMarksForTest, marksOf } from "@/lib/stores/a2ui/state-marks";
import { dismissA2uiSurface, resetA2uiAppForTest, startA2uiSurfaces } from "@/lib/stores/a2ui-app";
import {
  createMemoryA2uiTransport,
  type MemoryA2uiTransport,
} from "@/lib/stores/a2ui-memory-transport";
import { resetA2uiStoneForTest } from "@/lib/stores/a2ui-stone";
import { A2UI_GRAPH_CATALOG_ID } from "@/lib/stores/a2ui-transport";
import { companionStore, resetCompanionForTest } from "@/lib/stores/companion";
import { panelsStore, resetPanelsStoreForTest } from "@/lib/stores/panels";
import { primaryViewStore, RIVER_VIEW } from "@/lib/stores/primary-view";
import {
  BIRDS_COMPONENTS,
  BIRDS_ID,
  BIRDS_TITLE,
  birds,
  HARBOR as FIXTURE_HARBOR,
  MARSH as FIXTURE_MARSH,
} from "../../../../dev/a2ui-saved-fixture";
import { savedStatesCommand } from "./commands";
import { SAVE_ASK_SENTENCE } from "./panel-bar";

const HARBOR: MemoryDomain = { ...FIXTURE_HARBOR, hasGraph: false };
const MARSH: MemoryDomain = { ...FIXTURE_MARSH, hasGraph: false };

let store: MemoryA2uiTransport;
let drive: MemoryDrive;
let nowMs = 1_700_000_000_000;

function drives(...domains: MemoryDomain[]) {
  drive = createMemoryDrive(domains);
  shell.drive = drive.shell;
  resetCoreClientForTest(drive.client);
}

function drawBirds(origin?: A2uiPanelOrigin) {
  store.agent.upsert(BIRDS_ID, {
    title: BIRDS_TITLE,
    components: BIRDS_COMPONENTS,
    state: birds(2, 1, 8),
    ...(origin === undefined ? {} : { origin }),
  });
}

async function mountStrip(extra?: React.ReactNode) {
  resetA2uiAppForTest(store.transport);
  startA2uiSurfaces();
  panelsStore.getState().presentPanel({ kind: "a2ui", surfaceId: BIRDS_ID });
  render(
    <>
      {extra}
      <PanelStrip />
      <Toaster />
    </>,
  );
  await screen.findByText("North hide");
  await screen.findByRole("button", { name: /^Saved states \d/ });
}

function choosePlace(select: HTMLSelectElement, label: string) {
  const option = [...select.options].find((one) => one.textContent === label);
  if (option === undefined) throw new Error(`no option ${label}`);
  fireEvent.change(select, { target: { value: option.value } });
}

function pressEscape(target: EventTarget, composing = false) {
  const event = new KeyboardEvent("keydown", {
    key: "Escape",
    bubbles: true,
    cancelable: true,
    isComposing: composing,
  });
  act(() => {
    target.dispatchEvent(event);
  });
}

function assertDescribedByMatchesMounted(
  element: HTMLElement,
  expectedSuffixes: readonly string[] = [],
) {
  const raw = element.getAttribute("aria-describedby") ?? "";
  const ids = raw.split(/\s+/).filter((one) => one.length > 0);
  expect(ids.length).toBeGreaterThan(0);
  for (const id of ids) {
    expect(document.getElementById(id), `dangling aria-describedby id: ${id}`).not.toBeNull();
  }
  for (const suffix of expectedSuffixes) {
    expect(
      ids.some((id) => id.endsWith(suffix)),
      `missing expected aria-describedby suffix ${suffix} in [${ids.join(", ")}]`,
    ).toBe(true);
  }
}

beforeEach(() => {
  nowMs = 1_700_000_000_000;
  vi.spyOn(Date, "now").mockImplementation(() => nowMs);
  setPrincipalForTest("ana@harbor.test");
  resetPanelsStoreForTest();
  resetA2uiStoneForTest();
  resetCompanionForTest(true);
  forgetFoldersForTest();
  forgetSavesForTest();
  forgetMarksForTest();
  writeCookie("keeper_a2ui_save_place=; path=/; max-age=0");
  shell.reported.length = 0;
  store = createMemoryA2uiTransport();
  drives(HARBOR, MARSH);
});

afterEach(async () => {
  const close = screen.queryByRole("button", { name: "Close" });
  if (close !== null) await act(async () => fireEvent.click(close));
  await waitFor(() => expect(screen.queryByRole("dialog")).toBeNull());
  cleanup();
  resetA2uiAppForTest();
  resetA2uiStoneForTest();
  resetCoreClientForTest();
  resetCompanionForTest();
  resetPanelsStoreForTest();
  setPrincipalForTest(null);
  vi.restoreAllMocks();
});

describe("Story 3.3 walk — parity, origin, keyboard, ARIA, IME and focus", () => {
  it("step 2: matches Rust kept-state diff count (6 values, drawing change, typed ignored)", async () => {
    const beforeComponents = [
      { id: "root", component: "Column", children: ["heading", "note", "send"] },
      { id: "heading", component: "Text", text: { "@path": "/state/title" } },
      {
        id: "note",
        component: "TextField",
        label: "Field note",
        value: { "@path": "/draft/note" },
      },
      { id: "send", component: "Button", label: "Send", action: { event: { name: "send" } } },
    ];
    const afterComponents = [
      { id: "root", component: "Column", children: ["heading", "note"] },
      { id: "heading", component: "Text", text: { "@path": "/state/title" } },
      {
        id: "note",
        component: "TextField",
        label: "Field note",
        value: { "@path": "/draft/note" },
      },
    ];
    const wasState = {
      title: "Ferry",
      seats: { "a/b": 2, free: [1, 2, 3] },
      gone: { x: 1, y: {} },
    };
    const nowState = {
      title: "Ferry",
      seats: { "a/b": "two", free: [1, 2] },
      come: [true, {}],
    };
    const k1 = await marksOf({
      format: 1,
      catalog_id: "keeper:a2ui/v1",
      components: beforeComponents,
      state: wasState,
      typed: { "/draft/note": "Bring binoculars" },
    });
    const k1Plain = await marksOf({
      format: 1,
      catalog_id: "keeper:a2ui/v1",
      components: beforeComponents,
      state: wasState,
    });
    const k2 = await marksOf({
      format: 1,
      catalog_id: "keeper:a2ui/v1",
      components: afterComponents,
      state: nowState,
    });
    if (k1 === null || k1Plain === null || k2 === null) throw new Error("missing marks");
    expect(await changeBetween(k1, k1Plain)).toEqual({ values: 0, drawing: false });
    expect(await changeBetween(k1, k2)).toEqual({ values: 6, drawing: true });
  });

  it("step 6: renders T3 conversation wording and personal-vs-shared origin notice", () => {
    const t3Origin: A2uiPanelOrigin = {
      told_by: "t3",
      t3_environment: "env-local",
      t3_thread: "thread-harbour",
      agent: "Sedge",
    };
    drawBirds(t3Origin);
    resetA2uiAppForTest(store.transport);
    startA2uiSurfaces();

    const { rerender } = render(<PanelOrigin surfaceId={BIRDS_ID} />);
    expect(document.querySelector("[data-panel-origin]")?.textContent).toBe(
      "T3 says it is from a conversation in T3. The agent says it is “Sedge”",
    );

    const row = {
      id: "thread-harbour",
      title: "Morning harbour",
      machine: { environmentId: "env-local", label: "", here: true, oldMs: null },
    };
    const page = { rows: [row as unknown as ThreadRowVm] } as unknown as ThreadsPageVm;
    act(() => {
      companionStore.setState({ on: true, active: page });
    });
    rerender(<PanelOrigin surfaceId={BIRDS_ID} />);
    expect(document.querySelector("[data-panel-origin]")?.textContent).toBe(
      "T3 says it is from the conversation “Morning harbour”. The agent says it is “Sedge”",
    );

    expect(originSentence(t3Origin, { own: true })).toBe(
      "The file also says who drew this panel, and names the T3 conversation by its id.",
    );
    expect(originSentence(t3Origin, { own: false })).toBe(
      "The file also says which agent drew this panel.",
    );
  });

  it("step 8 (LeftPanels fix): Escape unwinds AskFirst inside EveryPanelDialog from inside AskFirst or elsewhere in the list without closing the dialog", async () => {
    drawBirds();
    store.saved.leave({
      surface_id: "oversized",
      title: "Too big panel",
      bytes: 9_000_000,
      why: "too_large",
    });
    resetA2uiAppForTest(store.transport);
    startA2uiSurfaces();
    expect(await dismissA2uiSurface(BIRDS_ID)).toBe(true);
    render(<Toaster />);

    await act(async () => savedStatesCommand());
    const dialog = await screen.findByRole("dialog", { name: "Saved states of agent surfaces" });
    const deleteBtn = await within(dialog).findByRole("button", { name: "Delete Too big panel…" });

    // 1) Open BOTH a kept row's More menu AND LeftPanels' AskFirst: Escape from Cancel must
    // close LeftPanels' AskFirst first (via LeftPanels' own handler, even though Radix already
    // prevented Escape in capture phase), keep the kept row's More open, and return focus to Delete….
    const keptMore = await within(dialog).findByRole("button", {
      name: /^More for When you dismissed it/,
    });
    await act(async () => fireEvent.click(keptMore));
    expect(await within(dialog).findByRole("button", { name: "Delete local copy…" })).toBeVisible();

    await act(async () => fireEvent.click(deleteBtn));
    const cancelBtn = await within(dialog).findByRole("button", { name: "Cancel" });
    await waitFor(() => expect(cancelBtn).toHaveFocus());
    pressEscape(cancelBtn);
    await waitFor(() =>
      expect(within(dialog).queryByRole("button", { name: "Cancel" })).toBeNull(),
    );
    expect(
      screen.getByRole("dialog", { name: "Saved states of agent surfaces" }),
    ).toBeInTheDocument();
    expect(deleteBtn).toHaveFocus();
    expect(within(dialog).getByRole("button", { name: "Delete local copy…" })).toBeVisible();

    // Next Escape unwinds the kept row's More menu and returns focus to its More button.
    pressEscape(deleteBtn);
    await waitFor(() =>
      expect(within(dialog).queryByRole("button", { name: "Delete local copy…" })).toBeNull(),
    );
    expect(keptMore).toHaveFocus();

    // 2) Open AskFirst again, move focus onto a saved row above LeftPanels, Escape STILL closes AskFirst (no trap) and keeps the dialog open.
    await act(async () => fireEvent.click(deleteBtn));
    await within(dialog).findByRole("button", { name: "Cancel" });
    const keptRow = await within(dialog).findByRole("button", { name: /^When you dismissed it/ });
    keptRow.focus();
    expect(keptRow).toHaveFocus();
    pressEscape(keptRow);
    await waitFor(() =>
      expect(within(dialog).queryByRole("button", { name: "Cancel" })).toBeNull(),
    );
    expect(
      screen.getByRole("dialog", { name: "Saved states of agent surfaces" }),
    ).toBeInTheDocument();
    expect(deleteBtn).toHaveFocus();

    // 3) IME composing Escape does NOT close the dialog; plain Escape does.
    pressEscape(deleteBtn, true);
    expect(
      screen.getByRole("dialog", { name: "Saved states of agent surfaces" }),
    ).toBeInTheDocument();
    pressEscape(deleteBtn, false);
    await waitFor(() => expect(screen.queryByRole("dialog")).toBeNull());
  });

  it("step 8 (IME fix): Escape during IME composition leaves SaveForm and RenameForm open", async () => {
    drawBirds();
    await mountStrip();

    // SaveForm: composing Escape keeps form open, plain Escape closes it.
    await act(async () => fireEvent.click(screen.getByRole("button", { name: "Save state" })));
    const form = await screen.findByRole("form", { name: "Where should keeper save this state?" });
    const nameInput = await within(form).findByLabelText<HTMLInputElement>("State name");
    nameInput.focus();
    pressEscape(nameInput, true);
    expect(
      screen.getByRole("form", { name: "Where should keeper save this state?" }),
    ).toBeInTheDocument();

    // Save to HARBOR so we can test RenameForm in SavedList.
    fireEvent.change(nameInput, { target: { value: "Dawn" } });
    await act(async () =>
      fireEvent.click(within(form).getByRole("button", { name: "Save state" })),
    );
    const more = await screen.findByRole("button", { name: /^More for Dawn/ });
    await act(async () => fireEvent.click(more));
    await act(async () => fireEvent.click(await screen.findByRole("button", { name: "Rename…" })));
    const renameInput = await screen.findByLabelText<HTMLInputElement>("New name");
    renameInput.focus();
    pressEscape(renameInput, true);
    expect(screen.getByRole("form", { name: "Rename this state" })).toBeInTheDocument();
    pressEscape(renameInput, false);
    await waitFor(() =>
      expect(screen.queryByRole("form", { name: "Rename this state" })).toBeNull(),
    );
    expect(more).toHaveFocus();
  });

  it("step 8 (SaveForm ARIA fix): Place select aria-describedby never contains dangling IDREFs", async () => {
    // 1) Shared drive alone -> opens with blank "Choose a place" option.
    drives(MARSH);
    drawBirds({ told_by: "t3", t3_thread: "thread-1" });
    await mountStrip();

    await act(async () => fireEvent.click(screen.getByRole("button", { name: "Save state" })));
    const sharedForm = await screen.findByRole("form", {
      name: "Where should keeper save this state?",
    });
    const sharedSelect = within(sharedForm).getByLabelText<HTMLSelectElement>("Place");
    expect(sharedSelect.value).toBe("");
    assertDescribedByMatchesMounted(sharedSelect, ["-question", "-readers"]);

    choosePlace(sharedSelect, "This device only");
    assertDescribedByMatchesMounted(sharedSelect, ["-question", "-readers"]);

    choosePlace(sharedSelect, "Marsh watch");
    assertDescribedByMatchesMounted(sharedSelect, ["-question", "-readers", "-graph"]);

    // 2) Own drive with graph + resolved named node -> origin, graph, and nodes descriptions all exist.
    cleanup();
    resetA2uiAppForTest();
    resetPanelsStoreForTest();
    store = createMemoryA2uiTransport();
    const harborGraph: MemoryDomain = { ...FIXTURE_HARBOR, hasGraph: true };
    const memDrive = createMemoryDrive([harborGraph, MARSH]);
    const graph = createMemoryGraph(memDrive, harborGraph.name);
    const nodeId = "01JQ0KF0000000000000000001";
    graph.add({ id: nodeId, title: "Harbor walk", kind: "Resource", active: true });
    shell.drive = memDrive.shell;
    resetCoreClientForTest(graph.client);
    const rootWithRef = {
      ...BIRDS_COMPONENTS[0],
      children: [...((BIRDS_COMPONENTS[0]?.children as string[]) ?? []), "ref"],
    };
    store.agent.upsert(BIRDS_ID, {
      title: BIRDS_TITLE,
      catalogId: A2UI_GRAPH_CATALOG_ID,
      origin: { told_by: "t3", t3_thread: "thread-1", agent: "Sedge" },
      components: [
        rootWithRef,
        ...BIRDS_COMPONENTS.slice(1),
        {
          id: "ref",
          component: "NodeRef",
          node: `keeper://d/${harborGraph.name}/node/${nodeId}`,
        },
      ],
      state: birds(2, 1, 8),
    });
    await mountStrip();

    await act(async () => fireEvent.click(screen.getByRole("button", { name: "Save state" })));
    const ownForm = await screen.findByRole("form", {
      name: "Where should keeper save this state?",
    });
    const ownSelect = within(ownForm).getByLabelText<HTMLSelectElement>("Place");
    await within(ownForm).findByText("Harbor walk");
    assertDescribedByMatchesMounted(ownSelect, [
      "-question",
      "-readers",
      "-origin",
      "-graph",
      "-nodes",
    ]);

    choosePlace(ownSelect, "Marsh watch");
    assertDescribedByMatchesMounted(ownSelect, ["-question", "-readers", "-origin", "-graph"]);
  });

  it("step 8 (stone-body fix): River open-surfaces list sets explicit role=list", async () => {
    primaryViewStore.setState({ view: RIVER_VIEW });
    store.agent.upsert("panel_a", {
      title: "First surface",
      components: BIRDS_COMPONENTS,
      state: birds(1, 0, 1),
    });
    store.agent.upsert("panel_b", {
      title: "Second surface",
      components: BIRDS_COMPONENTS,
      state: birds(2, 0, 2),
    });
    resetA2uiAppForTest(store.transport);
    startA2uiSurfaces();

    render(
      <SurfacesFace
        title="Agent surfaces"
        links={[]}
        Glyph={() => null}
        onTarget={() => undefined}
        kept={null}
        onKept={() => {}}
      />,
    );
    const list = await screen.findByRole("list", { name: "Agent surfaces" });
    expect(list.tagName).toBe("UL");
    expect(list.getAttribute("role")).toBe("list");
    expect(within(list).getAllByRole("listitem")).toHaveLength(2);
  });

  it("step 8 (PanelBar focus fix): principal switch keeps focus on the bar when focus was inside the bar or pane, never steals external focus", async () => {
    drawBirds();
    await mountStrip(<button type="button">Outside control</button>);

    // 1) Focus inside the bar -> switch principal -> focus lands on the new bar fieldset.
    const saveBtn = screen.getByRole("button", { name: "Save state" });
    saveBtn.focus();
    expect(saveBtn).toHaveFocus();
    act(() => setPrincipalForTest("ben@harbor.test"));
    await waitFor(() => {
      const bar = document.querySelector<HTMLElement>(`[data-panel-bar="${BIRDS_ID}"]`);
      expect(bar).not.toBeNull();
      expect(bar).toHaveFocus();
    });

    // 2) Focus inside SaveForm (in the portal stage) -> switch principal -> focus lands on the new bar fieldset.
    await act(async () => fireEvent.click(screen.getByRole("button", { name: "Save state" })));
    const form = await screen.findByRole("form", { name: "Where should keeper save this state?" });
    const placeSelect = within(form).getByLabelText("Place");
    await waitFor(() => expect(placeSelect).toHaveFocus());
    act(() => setPrincipalForTest("cara@harbor.test"));
    await waitFor(() => {
      const bar = document.querySelector<HTMLElement>(`[data-panel-bar="${BIRDS_ID}"]`);
      expect(bar).not.toBeNull();
      expect(bar).toHaveFocus();
    });

    // 3) Focus on NoticeLine's Undo button -> switch principal -> focus lands on the new bar fieldset.
    await act(async () => fireEvent.click(screen.getByRole("button", { name: "Save state" })));
    const saveForm = await screen.findByRole("form", {
      name: "Where should keeper save this state?",
    });
    fireEvent.change(within(saveForm).getByLabelText("State name"), { target: { value: "Noon" } });
    await act(async () =>
      fireEvent.click(within(saveForm).getByRole("button", { name: "Save state" })),
    );
    const moreNoon = await screen.findByRole("button", { name: /^More for Noon/ });
    await act(async () => fireEvent.click(moreNoon));
    const deleteNoon = await screen.findByRole("button", { name: "Delete" });
    await act(async () => fireEvent.click(deleteNoon));
    const undoBtn = await screen.findByRole("button", { name: "Undo" });
    undoBtn.focus();
    expect(undoBtn).toHaveFocus();
    act(() => setPrincipalForTest("dan@harbor.test"));
    await waitFor(() => {
      const bar = document.querySelector<HTMLElement>(`[data-panel-bar="${BIRDS_ID}"]`);
      expect(bar).not.toBeNull();
      expect(bar).toHaveFocus();
    });

    // 4) Focus outside the bar/pane -> switch principal -> outside control keeps focus.
    const outside = screen.getByRole("button", { name: "Outside control" });
    outside.focus();
    expect(outside).toHaveFocus();
    act(() => setPrincipalForTest("eli@harbor.test"));
    await waitFor(() => expect(outside).toHaveFocus());
  });

  it("step 9: Use this name places caret at end of State name and Not now returns keyboard focus to the bar", async () => {
    drawBirds();
    await mountStrip();

    act(() => {
      store.agent.saveAsk(BIRDS_ID, "Morning tide");
    });
    const ask = await waitFor(() => {
      const box = document.querySelector<HTMLElement>("[data-save-ask]");
      if (box === null) throw new Error("no ask");
      return box;
    });
    await waitFor(() =>
      expect(document.querySelector('[role="status"].sr-only')?.textContent).toBe(
        SAVE_ASK_SENTENCE,
      ),
    );

    // Advance past the half-second press guard.
    nowMs += 600;
    await act(async () => fireEvent.click(within(ask).getByRole("button", { name: "Save…" })));
    const form = await screen.findByRole("form", { name: "Where should keeper save this state?" });
    const useBtn = await within(form).findByRole("button", { name: "Use this name" });
    const nameInput = within(form).getByLabelText<HTMLInputElement>("State name");
    await act(async () => fireEvent.click(useBtn));
    await waitFor(() => {
      expect(nameInput).toHaveFocus();
      expect(nameInput.value).toBe("Morning tide");
      expect(nameInput.selectionStart).toBe("Morning tide".length);
      expect(nameInput.selectionEnd).toBe("Morning tide".length);
    });

    // Cancel save form and press Not now BEFORE close()'s queued animation frame runs:
    // Not now must cancel that pending focus frame so flushing frames never steals focus from the bar.
    const frames = new Map<number, FrameRequestCallback>();
    let nextFrame = 1;
    const rafSpy = vi.spyOn(window, "requestAnimationFrame").mockImplementation((cb) => {
      const id = nextFrame;
      nextFrame += 1;
      frames.set(id, cb);
      return id;
    });
    const cafSpy = vi.spyOn(window, "cancelAnimationFrame").mockImplementation((id) => {
      frames.delete(id);
    });
    try {
      await act(async () => fireEvent.click(within(form).getByRole("button", { name: "Cancel" })));
      expect(frames.size).toBeGreaterThan(0);
      const notNow = await screen.findByRole("button", { name: "Not now" });
      notNow.focus();
      await act(async () => fireEvent.click(notNow, { detail: 0 }));
      await waitFor(() => expect(document.querySelector("[data-save-ask]")).toBeNull());
      // Flush any frame that was NOT cancelled: if clearAsk forgot cancelAnimationFrame,
      // close()'s frame would steal focus onto the Save state button.
      act(() => {
        for (const cb of [...frames.values()]) cb(performance.now());
        frames.clear();
      });
      expect(document.querySelector(`[data-panel-bar="${BIRDS_ID}"]`)).toHaveFocus();
    } finally {
      rafSpy.mockRestore();
      cafSpy.mockRestore();
    }
  });
});
