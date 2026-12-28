import { act, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

const logged = vi.hoisted(() => [] as { source: string; raw: unknown }[]);

vi.mock("@/lib/ipc/client", async (importOriginal) => ({
  ...(await importOriginal<typeof import("@/lib/ipc/client")>()),
  hqStatusSubscribe: vi.fn(async () => "hq-status"),
  hqStatusUnsubscribe: vi.fn(async () => {}),
  wireSettingsGet: vi.fn(async () => ({
    domains: [
      { server: "https://hq.example", domain: "tgdrive", listed: true, group: false, reason: null },
      {
        server: "https://hq.example",
        domain: "secrets",
        listed: false,
        group: false,
        reason: "not listed",
      },
    ],
  })),
}));

vi.mock("@/lib/failure", () => ({
  logFailure: (source: string) => (raw: unknown) => {
    logged.push({ source, raw });
  },
  sayFailure: () => () => undefined,
}));

import {
  A2UI_DISMISS_NAME,
  A2UI_PANEL,
  A2UI_SOURCE_BADGE,
  A2UI_UNAVAILABLE_SENTENCE,
} from "@/components/a2ui/a2ui-panel";
import { TRIAGE_COMPONENTS, TRIAGE_STATE, TRIAGE_TITLE } from "@/components/a2ui/fixtures";
import { A2UI_CATALOG_UNKNOWN_SENTENCE } from "@/components/a2ui/lazy-surface";
import { NODE_NOT_AVAILABLE } from "@/components/a2ui/node-ref-context";
import { PANE_HEADER_ACTIONS_SLOT, PANE_HEADER_FRAME_SLOT } from "@/components/layout/pane-header";
import { PANEL_CLOSE_LABEL, PANEL_FOLD_LABEL, PanelStrip } from "@/components/layout/panel-strip";
import { PANEL_KINDS } from "@/lib/contributions/panels";
import { type CoreClient, resetCoreClientForTest } from "@/lib/core";
import type { PanelTargetVm } from "@/lib/ipc/client";
import { wireSettingsGet } from "@/lib/ipc/client";
import { PANEL_RESOLVING_SENTENCE } from "@/lib/panel-kinds";
import { a2uiApp, resetA2uiAppForTest, startA2uiSurfaces } from "@/lib/stores/a2ui-app";
import {
  createMemoryA2uiTransport,
  type MemoryA2uiTransport,
} from "@/lib/stores/a2ui-memory-transport";
import {
  A2UI_CATALOG_ID,
  type A2uiCalls,
  type A2uiSurfaceInput,
  type A2uiTransport,
} from "@/lib/stores/a2ui-transport";
import { panelsStore, resetPanelsStoreForTest } from "@/lib/stores/panels";
import { wireReachChanged } from "@/lib/stores/wire-reach";

const ID = "triage_1";
const TARGET: PanelTargetVm = { kind: "a2ui", surfaceId: ID };
const FILE: PanelTargetVm = { kind: "file", profileId: "p1", relativePath: "a.md" };

let fake: MemoryA2uiTransport;

/** The fake store, with `a2ui.surface_delete` held until the test settles it. */
function holdingDeletes(): {
  transport: A2uiTransport;
  settle: (outcome: "answer" | "fail") => void;
} {
  let settle: (outcome: "answer" | "fail") => void = () => undefined;
  const transport: A2uiTransport = {
    subscribe: (onBatch, onOpened, onFailed) =>
      fake.transport.subscribe(onBatch, onOpened, onFailed),
    call: ((operation: keyof A2uiCalls, input: A2uiSurfaceInput) => {
      if (operation !== "a2ui.surface_delete") {
        return fake.transport.call(operation, input as never);
      }
      return new Promise((resolve, reject) => {
        settle = (outcome) => {
          if (outcome === "answer") {
            resolve(fake.transport.call("a2ui.surface_delete", input));
          } else {
            reject({ code: "INTERNAL", reason: "a2ui_internal", message: "x", retryable: false });
          }
        };
      });
    }) as A2uiTransport["call"],
  };
  return { transport, settle: (outcome) => settle(outcome) };
}

/** Two panels (so the a2ui one is closable): a file, then the surface. */
async function mount(title: string | null = TRIAGE_TITLE, transport?: A2uiTransport) {
  fake.agent.upsert(ID, {
    components: TRIAGE_COMPONENTS,
    state: TRIAGE_STATE,
    ...(title === null ? {} : { title }),
  });
  resetA2uiAppForTest(transport ?? fake.transport);
  startA2uiSurfaces();
  panelsStore.getState().openPanel(FILE);
  panelsStore.getState().presentPanel(TARGET);
  render(<PanelStrip />);
  await act(async () => {
    await Promise.resolve();
  });
}

function panel(name: string): HTMLElement {
  return screen.getByRole("region", { name });
}

beforeEach(() => {
  resetPanelsStoreForTest();
  fake = createMemoryA2uiTransport();
  logged.length = 0;
});

afterEach(() => {
  resetA2uiAppForTest();
  resetCoreClientForTest();
});

describe("the a2ui panel kind (E03-REQ-06, E03-REQ-09)", () => {
  it("is bound in PANEL_KINDS, after the app's own kinds", () => {
    expect(PANEL_KINDS.a2ui).toBe(A2UI_PANEL);
    expect(Object.keys(PANEL_KINDS)).toEqual(["note", "a2ui"]);
  });

  it("names the panel by the surface's title and draws keeper's chrome outside the surface", async () => {
    await mount();
    const section = panel(TRIAGE_TITLE);
    const badge = within(section).getByText(A2UI_SOURCE_BADGE);
    const dismiss = within(section).getByRole("button", { name: A2UI_DISMISS_NAME });
    const fold = within(section).getByRole("button", { name: PANEL_FOLD_LABEL });
    const close = within(section).getByRole("button", { name: PANEL_CLOSE_LABEL });
    expect(within(section).getAllByText(TRIAGE_TITLE).length).toBeGreaterThan(0);
    // The surface draws below the row, through the lazy renderer.
    const field = await within(section).findByRole("textbox");
    const content = field.closest(".min-h-0.flex-1.overflow-auto");
    expect(content).not.toBeNull();
    for (const chrome of [badge, dismiss, fold, close]) {
      expect(content?.contains(chrome)).toBe(false);
    }
  });

  it("says beneath its row who drew the surface, outside what the agent draws (A2UI/AD-19)", async () => {
    fake.agent.upsert(ID, {
      components: TRIAGE_COMPONENTS,
      state: TRIAGE_STATE,
      origin: { told_by: "agent", agent: "Sedge" },
    });
    await mount();
    const section = panel(TRIAGE_TITLE);
    const line = await within(section).findByText(/The agent says it is/);
    expect(line.textContent).toBe("The agent says it is “Sedge”");
    const field = await within(section).findByRole("textbox");
    const content = field.closest(".min-h-0.flex-1.overflow-auto");
    expect(content?.contains(line)).toBe(false);
    // The name of the panel stays the surface's: the line is no part of it.
    expect(within(section).getByRole("heading", { level: 2 }).textContent).toBe(TRIAGE_TITLE);
  });

  it("puts fold and close in the row's frame group, Dismiss in the bar under it, and the title in an h2 (review (Neon) 3)", async () => {
    await mount();
    const section = panel(TRIAGE_TITLE);
    const heading = within(section).getByRole("heading", { level: 2, name: TRIAGE_TITLE });
    expect(heading).toHaveAttribute("title", TRIAGE_TITLE);
    expect(heading.className).not.toMatch(/(^|\s)flex-1(\s|$)/);
    const frame = section.querySelector(`[data-slot="${PANE_HEADER_FRAME_SLOT}"]`);
    const actions = section.querySelector(`[data-slot="${PANE_HEADER_ACTIONS_SLOT}"]`);
    expect(frame).not.toBeNull();
    for (const name of [PANEL_FOLD_LABEL, PANEL_CLOSE_LABEL]) {
      const button = within(section).getByRole("button", { name });
      expect(frame?.contains(button)).toBe(true);
      expect(actions?.contains(button)).toBe(false);
    }
    const dismiss = within(section).getByRole("button", { name: A2UI_DISMISS_NAME });
    expect(actions?.contains(dismiss) || frame?.contains(dismiss)).toBe(false);
    const bar = await within(section).findByRole("group", { name: "This panel’s state" });
    expect(
      within(bar)
        .getAllByRole("button")
        .map((button) => button.textContent?.replace(/\d+/, "").trim()),
    ).toEqual(["Save state", "Saved states", "Dismiss"]);
  });

  it("says agent surfaces are unavailable when the subscription failed, not Reading… (review (Neon) minor 2)", async () => {
    const failing = createMemoryA2uiTransport({ startAsync: true });
    failing.failNextStart("UNAVAILABLE");
    resetA2uiAppForTest(failing.transport);
    panelsStore.getState().openPanel(FILE);
    panelsStore.getState().presentPanel(TARGET);
    render(<PanelStrip />);
    await act(async () => {
      startA2uiSurfaces();
      await new Promise((resolve) => setTimeout(resolve, 0));
    });
    const section = panel(ID);
    expect(within(section).getByText(A2UI_UNAVAILABLE_SENTENCE)).toBeInTheDocument();
    expect(within(section).queryByText(PANEL_RESOLVING_SENTENCE)).toBeNull();
  });

  it("falls back to the surface id when the surface has no title", async () => {
    await mount(null);
    expect(panel(ID)).toBeInTheDocument();
  });

  it("offers no close on the only panel, and keeps Dismiss", async () => {
    fake.agent.upsert(ID, { components: TRIAGE_COMPONENTS, title: TRIAGE_TITLE });
    resetA2uiAppForTest(fake.transport);
    startA2uiSurfaces();
    panelsStore.getState().presentPanel(TARGET);
    render(<PanelStrip />);
    const section = panel(TRIAGE_TITLE);
    expect(within(section).queryByRole("button", { name: PANEL_CLOSE_LABEL })).toBeNull();
    expect(within(section).getByRole("button", { name: A2UI_DISMISS_NAME })).toBeEnabled();
  });

  it("keeps the row and says the surface is gone when the mirror holds none", async () => {
    resetA2uiAppForTest(fake.transport);
    startA2uiSurfaces();
    panelsStore.getState().openPanel(FILE);
    panelsStore.getState().presentPanel(TARGET);
    render(<PanelStrip />);
    const section = panel(ID);
    expect(within(section).getByText(A2UI_SOURCE_BADGE)).toBeInTheDocument();
    expect(await within(section).findByText("This surface is gone.")).toBeInTheDocument();
  });

  it("says Reading… for a restored panel until the mirror's opening arrives, then draws the surface", async () => {
    const late = createMemoryA2uiTransport({ startAsync: true });
    late.agent.upsert(ID, {
      components: TRIAGE_COMPONENTS,
      state: TRIAGE_STATE,
      title: TRIAGE_TITLE,
    });
    resetA2uiAppForTest(late.transport);
    panelsStore.getState().openPanel(FILE);
    panelsStore.getState().presentPanel(TARGET);
    render(<PanelStrip />);
    // Never started: no opening, so never "gone".
    const before = panel(ID);
    expect(within(before).getByText(A2UI_SOURCE_BADGE)).toBeInTheDocument();
    expect(within(before).getByText(PANEL_RESOLVING_SENTENCE)).toBeInTheDocument();
    expect(within(before).queryByText("This surface is gone.")).toBeNull();
    await act(async () => {
      startA2uiSurfaces();
      await new Promise((resolve) => setTimeout(resolve, 0));
    });
    const after = panel(TRIAGE_TITLE);
    expect(await within(after).findByRole("textbox")).toBeInTheDocument();
    expect(within(after).queryByText(PANEL_RESOLVING_SENTENCE)).toBeNull();
  });

  it("E03-REQ-35 says keeper needs an update for a surface of a newer catalog, inside keeper's chrome", async () => {
    resetA2uiAppForTest(fake.transport);
    startA2uiSurfaces();
    fake.deliver({
      surfaceId: ID,
      revision: 1,
      title: TRIAGE_TITLE,
      newerCatalog: true,
      messages: [
        { version: "1.0", createSurface: { surfaceId: ID, catalogId: A2UI_CATALOG_ID } },
        { version: "1.0", updateDataModel: { surfaceId: ID, path: "/state", value: {} } },
      ],
    });
    panelsStore.getState().openPanel(FILE);
    panelsStore.getState().presentPanel(TARGET);
    await act(async () => {
      render(<PanelStrip />);
    });
    const section = panel(TRIAGE_TITLE);
    expect(within(section).getByText(A2UI_CATALOG_UNKNOWN_SENTENCE)).toBeInTheDocument();
    expect(within(section).getByText(A2UI_SOURCE_BADGE)).toBeInTheDocument();
    expect(within(section).getByRole("button", { name: A2UI_DISMISS_NAME })).toBeEnabled();
    expect(within(section).queryByRole("textbox")).toBeNull();
  });

  it("treats an empty title as none: the panel is named by its surface id", async () => {
    await mount("");
    const section = panel(ID);
    expect(within(section).getAllByText(ID).length).toBeGreaterThan(0);
    expect(A2UI_PANEL.name(TARGET, { surfaceId: ID, title: "" })).toBe(ID);
  });
});

describe("Dismiss (E03-REQ-07)", () => {
  it("sends one a2ui.surface_delete, is disabled while it is pending, and closes the panel on the answer", async () => {
    const held = holdingDeletes();
    await mount(TRIAGE_TITLE, held.transport);
    const dismiss = within(panel(TRIAGE_TITLE)).getByRole("button", { name: A2UI_DISMISS_NAME });
    fireEvent.click(dismiss);
    fireEvent.click(dismiss);
    expect(dismiss).toBeDisabled();
    await act(async () => {
      held.settle("answer");
      await Promise.resolve();
    });
    await waitFor(() => {
      expect(screen.queryByRole("region", { name: TRIAGE_TITLE })).toBeNull();
    });
    expect(fake.calls.filter((call) => call.operation === "a2ui.surface_delete")).toEqual([
      { operation: "a2ui.surface_delete", input: { surface_id: ID } },
    ]);
    expect(panelsStore.getState().panels.map((p) => p.target)).toEqual([FILE]);
    expect(a2uiApp().store.getState().surfaces[ID]).toBeUndefined();
  });

  it("keeps the panel, enables Dismiss again and logs on a failure", async () => {
    const held = holdingDeletes();
    await mount(TRIAGE_TITLE, held.transport);
    const dismiss = within(panel(TRIAGE_TITLE)).getByRole("button", { name: A2UI_DISMISS_NAME });
    fireEvent.click(dismiss);
    await act(async () => {
      held.settle("fail");
      await Promise.resolve();
    });
    await waitFor(() => expect(dismiss).toBeEnabled());
    expect(panel(TRIAGE_TITLE)).toBeInTheDocument();
    // The file panel beside it logs its own unmocked read; only the a2ui lines are this test's.
    expect(
      logged.map((entry) => entry.source).filter((source) => source.startsWith("a2ui.")),
    ).toEqual(["a2ui.dismiss"]);
  });

  it("close (×) only closes the panel: the mirror keeps the surface", async () => {
    await mount();
    fireEvent.click(within(panel(TRIAGE_TITLE)).getByRole("button", { name: PANEL_CLOSE_LABEL }));
    expect(screen.queryByRole("region", { name: TRIAGE_TITLE })).toBeNull();
    expect(a2uiApp().store.getState().surfaces[ID]).toBeDefined();
    // The bar lists what is kept, and nothing is asked to change.
    const reads = ["a2ui.typed_get", "a2ui.kept_list"];
    expect(fake.calls.filter((call) => !reads.includes(call.operation))).toEqual([]);
  });
});

describe("a keeper:graph/v1 surface in the Panel Strip (E03-REQ-03)", () => {
  it("shows a reachable node's keeper facts as text, and an unlisted one as Not available", async () => {
    const call = vi.fn(async (operation: string, input: Record<string, unknown>) => {
      if (operation === "link.resolve") {
        const [, domain, node] = /^keeper:\/\/d\/([^/]+)\/node\/(.+)$/.exec(
          input.link as string,
        ) ?? ["", "", ""];
        return { kind: "node", server: "https://hq.example", domain, node };
      }
      return {
        ok: true,
        path: [{ id: "root", kind: "Collection", title: "tgdrive", link: "x", priority: "normal" }],
        focus: "root",
        selected: {
          id: "harbor_walk",
          kind: "Note",
          title: "Harbor walk",
          link: "y",
          priority: "normal",
        },
      };
    });
    resetCoreClientForTest({ call } as unknown as CoreClient);
    fake.agent.upsert(ID, {
      components: [
        { id: "root", component: "Column", children: ["walk", "hidden"] },
        { id: "walk", component: "NodeRef", node: "keeper://d/tgdrive/node/harbor_walk" },
        { id: "hidden", component: "NodeRef", node: "keeper://d/secrets/node/harbor_walk" },
      ],
      catalogId: "keeper:graph/v1",
      title: "Look here",
    });
    resetA2uiAppForTest(fake.transport);
    startA2uiSurfaces();
    panelsStore.getState().openPanel(FILE);
    panelsStore.getState().presentPanel(TARGET);
    render(<PanelStrip />);
    const section = await screen.findByRole("region", { name: "Look here" });
    expect(await within(section).findByText("Harbor walk")).toBeInTheDocument();
    expect(within(section).getByText("tgdrive")).toBeInTheDocument();
    await waitFor(() => {
      expect(within(section).getByText(NODE_NOT_AVAILABLE)).toBeInTheDocument();
    });
    // Text, never a button: nothing here moves a journey.
    expect(section.querySelector('[data-node-ref="button"]')).toBeNull();
    expect(section.querySelector("a, [href]")).toBeNull();
    expect(call.mock.calls.filter(([operation]) => operation === "graph.river")).toHaveLength(1);
  });

  it("stops showing a node once the person unlists its domain (Neon review: reach read fresh)", async () => {
    const call = vi.fn(async (operation: string, input: Record<string, unknown>) => {
      if (operation === "link.resolve") {
        const [, domain, node] = /^keeper:\/\/d\/([^/]+)\/node\/(.+)$/.exec(
          input.link as string,
        ) ?? ["", "", ""];
        return { kind: "node", server: "https://hq.example", domain, node };
      }
      return {
        ok: true,
        path: [{ id: "root", kind: "Collection", title: "tgdrive", link: "x", priority: "normal" }],
        focus: "root",
        selected: {
          id: "harbor_walk",
          kind: "Note",
          title: "Harbor walk",
          link: "y",
          priority: "normal",
        },
      };
    });
    resetCoreClientForTest({ call } as unknown as CoreClient);
    fake.agent.upsert(ID, {
      components: [
        { id: "root", component: "NodeRef", node: "keeper://d/tgdrive/node/harbor_walk" },
      ],
      catalogId: "keeper:graph/v1",
      title: "Look here",
    });
    resetA2uiAppForTest(fake.transport);
    startA2uiSurfaces();
    panelsStore.getState().openPanel(FILE);
    panelsStore.getState().presentPanel(TARGET);
    render(<PanelStrip />);
    const section = await screen.findByRole("region", { name: "Look here" });
    expect(await within(section).findByText("Harbor walk")).toBeInTheDocument();
    vi.mocked(wireSettingsGet).mockResolvedValue({
      domains: [
        {
          server: "https://hq.example",
          domain: "tgdrive",
          listed: false,
          group: false,
          reason: "not listed",
        },
      ],
    } as Awaited<ReturnType<typeof wireSettingsGet>>);
    act(() => {
      wireReachChanged();
    });
    await waitFor(() => {
      expect(within(section).getByText(NODE_NOT_AVAILABLE)).toBeInTheDocument();
    });
    expect(within(section).queryByText("Harbor walk")).toBeNull();
  });
});
