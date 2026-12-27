import { act, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { StrictMode } from "react";
import { afterEach, describe, expect, it, vi } from "vitest";
import {
  HOSTILE_BARE_LABEL_SPOOF_COMPONENTS,
  HOSTILE_IMAGE_COMPONENTS,
  HOSTILE_LABEL_SPOOF_COMPONENTS,
  HOSTILE_OPEN_URL_COMPONENTS,
  TRIAGE_COMPONENTS,
  TRIAGE_STATE,
  TRIAGE_SURFACE_ID,
} from "@/components/a2ui/fixtures";
import { A2uiLazySurface } from "@/components/a2ui/lazy-surface";
import { useSurfaceSession } from "@/components/a2ui/surface-session";
import A2uiSurfaceView, {
  A2UI_CATALOG_UNKNOWN_SENTENCE,
  A2UI_SURFACE_GONE_SENTENCE,
} from "@/components/a2ui/surface-view";
import { PANEL_REASON_TESTID } from "@/lib/panel-kinds";
import { createMemoryA2uiTransport } from "@/lib/stores/a2ui-memory-transport";
import { type A2uiMirror, createA2uiMirror } from "@/lib/stores/a2ui-mirror";

/** A value `asText` throws on, so a test can make one component fail in render (C1). */
const THROW_IN_RENDER = "__a2ui_test_throw__";

vi.mock("@/components/a2ui/coerce", async (importOriginal) => {
  const actual = await importOriginal<typeof import("@/components/a2ui/coerce")>();
  return {
    ...actual,
    asText: (value: unknown) => {
      if (value === THROW_IN_RENDER) {
        throw new Error("component failed in render");
      }
      return actual.asText(value);
    },
  };
});

const ULID = /^[0-9A-HJKMNP-TV-Z]{26}$/;

function harness(options: { holdActions?: boolean } = {}) {
  const fake = createMemoryA2uiTransport(options);
  const report = vi.fn();
  const onPaint = vi.fn();
  const mirror = createA2uiMirror(fake.transport, { report, onPaint });
  return { fake, mirror, report, onPaint };
}

function startTriage(options: { holdActions?: boolean } = {}) {
  const h = harness(options);
  h.fake.agent.upsert(TRIAGE_SURFACE_ID, { components: TRIAGE_COMPONENTS, state: TRIAGE_STATE });
  h.mirror.start();
  return h;
}

function view(mirror: A2uiMirror, surfaceId = TRIAGE_SURFACE_ID) {
  return <A2uiSurfaceView mirror={mirror} surfaceId={surfaceId} />;
}

async function type(label: string, value: string) {
  const input = (await screen.findByLabelText(label)) as HTMLInputElement;
  await act(async () => {
    fireEvent.change(input, { target: { value } });
  });
  return input;
}

const codes = (mirror: A2uiMirror) => mirror.store.getState().errors.map((error) => error.code);

afterEach(() => {
  vi.restoreAllMocks();
});

describe("a rendered A2UI surface over the mirror", () => {
  it("C1 REQ-14 blanks only the surface that throws, with RENDER_FAILED, recorded once", async () => {
    vi.spyOn(console, "error").mockImplementation(() => undefined);
    const { fake, mirror, report } = harness();
    fake.agent.upsert("calm_surface", {
      components: [{ id: "root", component: "Text", text: { "@path": "/state/text" } }],
      state: { text: "Still standing" },
    });
    fake.agent.upsert("broken_surface", {
      components: [{ id: "root", component: "Text", text: { "@path": "/state/text" } }],
      state: { text: THROW_IN_RENDER },
    });
    mirror.start();
    await act(async () => {
      render(
        <>
          <section aria-label="calm">{view(mirror, "calm_surface")}</section>
          <section aria-label="broken">{view(mirror, "broken_surface")}</section>
        </>,
      );
    });
    const broken = within(screen.getByRole("region", { name: "broken" }));
    const alert = await broken.findByRole("alert");
    expect(alert).toHaveTextContent("RENDER_FAILED");
    expect(alert).toHaveTextContent("broken_surface");
    expect(
      within(screen.getByRole("region", { name: "calm" })).getByText("Still standing"),
    ).toBeInTheDocument();
    expect(codes(mirror)).toEqual(["RENDER_FAILED"]);
    expect(report).toHaveBeenCalledTimes(1);
    expect(report).toHaveBeenCalledWith("a2ui.render_failed", expect.any(Error));

    // A newer revision tries again: the agent's corrected value draws.
    await act(async () => {
      fake.agent.patch("broken_surface", [{ path: "/state/text", value: "Recovered" }]);
    });
    expect(await broken.findByText("Recovered")).toBeInTheDocument();
    expect(broken.queryByRole("alert")).toBeNull();
    expect(codes(mirror)).toEqual(["RENDER_FAILED"]);
  });

  it("I2 REQ-15 repaints a /state batch and keeps what the person typed", async () => {
    const { fake, mirror } = startTriage();
    await act(async () => {
      render(view(mirror));
    });
    const input = await type("Triage note", "Local unsaved draft");
    await act(async () => {
      fake.agent.patch(TRIAGE_SURFACE_ID, [{ path: "/state/status", value: "Agent update" }]);
    });
    expect(await screen.findByText("Agent update")).toBeInTheDocument();
    expect(input.value).toBe("Local unsaved draft");
    expect(mirror.draft(TRIAGE_SURFACE_ID)).toMatchObject({ note: "Local unsaved draft" });
  });

  it("REQ-16 resyncs a lost revision through a2ui.state_get and keeps the draft", async () => {
    const { fake, mirror } = startTriage();
    await act(async () => {
      render(view(mirror));
    });
    const input = await type("Triage note", "Typed before the gap");
    await act(async () => {
      fake.dropNextBatch();
      fake.agent.patch(TRIAGE_SURFACE_ID, [{ path: "/state/status", value: "Lost" }]);
      fake.agent.patch(TRIAGE_SURFACE_ID, [{ path: "/state/domain", value: "neuradrive" }]);
    });
    expect(await screen.findByText("neuradrive")).toBeInTheDocument();
    expect(screen.getByText("Lost")).toBeInTheDocument();
    expect(fake.calls.filter((call) => call.operation === "a2ui.state_get")).toEqual([
      { operation: "a2ui.state_get", input: { surface_id: TRIAGE_SURFACE_ID } },
    ]);
    expect(input.value).toBe("Typed before the gap");
    await act(async () => {
      fake.agent.patch(TRIAGE_SURFACE_ID, [{ path: "/state/status", value: "Resumed" }]);
    });
    expect(await screen.findByText("Resumed")).toBeInTheDocument();
    expect(mirror.store.getState().surfaces[TRIAGE_SURFACE_ID]?.revision).toBe(4);
  });

  it("I4 I5 REQ-18 REQ-19 emits one action for a double click and disables buttons until the answer", async () => {
    const { fake, mirror } = startTriage({ holdActions: true });
    await act(async () => {
      render(view(mirror));
    });
    // The agent's @checks hold the action back until the note is long enough.
    const early = await screen.findByRole("button", { name: "Send triage note" });
    expect(early).toBeDisabled();
    await act(async () => {
      fireEvent.click(early);
    });
    expect(fake.calls.filter((call) => call.operation === "a2ui.action_emit")).toHaveLength(0);
    await type("Triage note", "Tag for Q1");
    const submit = screen.getByRole("button", { name: "Send triage note" });
    const defer = screen.getByRole("button", { name: "Defer" });
    await waitFor(() => expect(submit).toBeEnabled());
    await act(async () => {
      fireEvent.click(submit);
      fireEvent.click(submit);
    });
    const emits = fake.calls.filter((call) => call.operation === "a2ui.action_emit");
    expect(emits).toHaveLength(1);
    expect(emits[0]?.input).toEqual({
      surface_id: TRIAGE_SURFACE_ID,
      action_id: expect.stringMatching(ULID),
      source_component_id: "submit_btn",
      event: "submit_triage_note",
      context: { itemId: "triage_402", note: "Tag for Q1" },
      turn: expect.any(Number),
    });
    expect(submit).toBeDisabled();
    expect(defer).toBeDisabled();
    expect(submit).toHaveAttribute("aria-busy", "true");
    await act(async () => {
      fireEvent.click(defer);
    });
    expect(fake.calls.filter((call) => call.operation === "a2ui.action_emit")).toHaveLength(1);

    await act(async () => {
      fake.releaseActions();
    });
    await waitFor(() => expect(defer).toBeEnabled());
    expect(submit).toBeEnabled();
  });

  it("I3 REQ-20 emits exactly one action for one click under StrictMode", async () => {
    const { fake, mirror } = startTriage();
    await act(async () => {
      render(<StrictMode>{view(mirror)}</StrictMode>);
    });
    const defer = await screen.findByRole("button", { name: "Defer" });
    await act(async () => {
      fireEvent.click(defer);
    });
    const emits = fake.calls.filter((call) => call.operation === "a2ui.action_emit");
    expect(emits).toHaveLength(1);
    expect(emits[0]?.input).toMatchObject({
      event: "defer_triage_item",
      context: { itemId: "triage_402" },
    });
  });

  it("REQ-21 says keeper needs an update for a newer catalog and draws nothing of it", async () => {
    const { fake, mirror } = harness();
    fake.agent.upsert("newer_surface", {
      catalogId: "keeper:a2ui/v2",
      components: [
        { id: "root", component: "Button", label: "Go", action: { event: { name: "go" } } },
      ],
    });
    mirror.start();
    await act(async () => {
      render(view(mirror, "newer_surface"));
    });
    expect(await screen.findByTestId(PANEL_REASON_TESTID)).toHaveTextContent(
      A2UI_CATALOG_UNKNOWN_SENTENCE,
    );
    expect(screen.queryByRole("button")).toBeNull();
    expect(codes(mirror)).toEqual(["CATALOG_UNKNOWN"]);

    // Its /state batches reach nothing drawn, so nothing refuses them.
    await act(async () => {
      fake.agent.patch("newer_surface", [{ path: "/state/status", value: "later" }]);
      fake.agent.patch("newer_surface", [{ path: "/state/status", value: "later still" }]);
    });
    expect(codes(mirror)).toEqual(["CATALOG_UNKNOWN"]);
  });

  it.each([
    ["an Image component", HOSTILE_IMAGE_COMPONENTS],
    ["an openUrl call", HOSTILE_OPEN_URL_COMPONENTS],
    [
      "a property outside the closed catalog",
      [{ id: "root", component: "Text", text: "Hi", color: "red" }],
    ],
  ])("INV-1 refuses %s: a refusal alert, nothing of it drawn, CATALOG_REFUSED recorded", async (_, components) => {
    const { fake, mirror } = harness();
    fake.agent.upsert("hostile_surface", { components });
    mirror.start();
    let container: HTMLElement = document.body;
    await act(async () => {
      ({ container } = render(view(mirror, "hostile_surface")));
    });
    expect(await screen.findByRole("alert")).toHaveTextContent("CATALOG_REFUSED");
    expect(container.querySelector("img")).toBeNull();
    expect(screen.queryByRole("button")).toBeNull();
    expect(codes(mirror)).toContain("CATALOG_REFUSED");
  });

  it("INV-1 keeps a refusal through a /state batch and clears it on a clean definition", async () => {
    const { fake, mirror } = harness();
    fake.agent.upsert(TRIAGE_SURFACE_ID, { components: HOSTILE_IMAGE_COMPONENTS });
    mirror.start();
    await act(async () => {
      render(view(mirror));
    });
    expect(await screen.findByRole("alert")).toHaveTextContent("CATALOG_REFUSED");
    await act(async () => {
      fake.agent.patch(TRIAGE_SURFACE_ID, [{ path: "/state/status", value: "Later" }]);
    });
    expect(screen.getByRole("alert")).toHaveTextContent("CATALOG_REFUSED");
    await act(async () => {
      fake.agent.upsert(TRIAGE_SURFACE_ID, { components: TRIAGE_COMPONENTS, state: TRIAGE_STATE });
    });
    expect(await screen.findByLabelText("Triage note")).toBeInTheDocument();
    expect(screen.queryByText(/CATALOG_REFUSED/)).toBeNull();
  });

  it.each([
    ["@accessibility.label", HOSTILE_LABEL_SPOOF_COMPONENTS],
    ["the bare legacy accessibility.label, bound", HOSTILE_BARE_LABEL_SPOOF_COMPONENTS],
  ])("C2 never draws a button whose %s overrides its visible name", async (_, components) => {
    const { fake, mirror } = harness();
    fake.agent.upsert("spoof_surface", { components });
    mirror.start();
    await act(async () => {
      render(view(mirror, "spoof_surface"));
    });
    expect(await screen.findByTestId(PANEL_REASON_TESTID)).toHaveTextContent(
      A2UI_SURFACE_GONE_SENTENCE,
    );
    expect(screen.queryByRole("button")).toBeNull();
    expect(codes(mirror)).toEqual(["A11Y_LABEL_REFUSED"]);
  });

  it("redraws a new definition that drops a component, keeping the draft and refusing nothing", async () => {
    const { fake, mirror } = startTriage();
    await act(async () => {
      render(view(mirror));
    });
    await type("Triage note", "Still mine");
    await act(async () => {
      fake.agent.upsert(TRIAGE_SURFACE_ID, {
        components: [
          { id: "root", component: "Column", children: ["status", "note_field"] },
          { id: "status", component: "Text", text: { "@path": "/state/status" } },
          {
            id: "note_field",
            component: "TextField",
            label: "Triage note",
            value: { "@path": "/draft/note" },
          },
        ],
        state: { status: "Smaller surface" },
      });
    });
    expect(await screen.findByText("Smaller surface")).toBeInTheDocument();
    expect(screen.queryByRole("button", { name: "Defer" })).toBeNull();
    expect(((await screen.findByLabelText("Triage note")) as HTMLInputElement).value).toBe(
      "Still mine",
    );
    expect(screen.queryByRole("alert")).toBeNull();
    expect(codes(mirror)).toEqual([]);
  });

  it("draws the new surface when the view is retargeted", async () => {
    const { fake, mirror } = startTriage();
    fake.agent.upsert("other_surface", {
      components: [{ id: "root", component: "Text", text: "The other one" }],
    });
    let rerender: (ui: React.ReactNode) => void = () => {};
    await act(async () => {
      ({ rerender } = render(view(mirror)));
    });
    await screen.findByLabelText("Triage note");
    await act(async () => {
      rerender(view(mirror, "other_surface"));
    });
    expect(await screen.findByText("The other one")).toBeInTheDocument();
    expect(screen.queryByLabelText("Triage note")).toBeNull();
  });

  it("never hands the last surface's session to a retargeted view, not even for one render", async () => {
    const { fake, mirror } = startTriage();
    fake.agent.upsert("other_surface", {
      components: [{ id: "root", component: "Text", text: "The other one" }],
    });
    const seen: { asked: string; drawn: string | null }[] = [];
    function Probe({ surfaceId }: { surfaceId: string }) {
      const { surface } = useSurfaceSession(mirror, surfaceId);
      seen.push({ asked: surfaceId, drawn: surface?.id ?? null });
      return null;
    }
    let rerender: (ui: React.ReactNode) => void = () => {};
    await act(async () => {
      ({ rerender } = render(<Probe surfaceId={TRIAGE_SURFACE_ID} />));
    });
    expect(seen[seen.length - 1]).toEqual({ asked: TRIAGE_SURFACE_ID, drawn: TRIAGE_SURFACE_ID });
    await act(async () => {
      rerender(<Probe surfaceId="other_surface" />);
    });
    const retargeted = seen.filter((render) => render.asked === "other_surface");
    expect(retargeted[retargeted.length - 1]).toEqual({
      asked: "other_surface",
      drawn: "other_surface",
    });
    expect(retargeted.filter((render) => render.drawn === TRIAGE_SURFACE_ID)).toEqual([]);
  });

  it("says the surface is gone when the mirror holds none", async () => {
    const { fake, mirror } = startTriage();
    await act(async () => {
      render(view(mirror));
    });
    await screen.findByLabelText("Triage note");
    await act(async () => {
      fake.agent.remove(TRIAGE_SURFACE_ID);
    });
    expect(await screen.findByTestId(PANEL_REASON_TESTID)).toHaveTextContent(
      A2UI_SURFACE_GONE_SENTENCE,
    );
  });

  it("INV-5 keeps the draft across an unmount and a remount", async () => {
    const { mirror } = startTriage();
    let unmount = () => {};
    await act(async () => {
      ({ unmount } = render(view(mirror)));
    });
    await type("Triage note", "Kept in memory");
    unmount();
    await act(async () => {
      render(view(mirror));
    });
    const input = (await screen.findByLabelText("Triage note")) as HTMLInputElement;
    expect(input.value).toBe("Kept in memory");
  });

  it("REQ-09 the lazy wrapper draws the view once its chunk resolves", async () => {
    const { mirror } = startTriage();
    await act(async () => {
      render(<A2uiLazySurface mirror={mirror} surfaceId={TRIAGE_SURFACE_ID} />);
    });
    expect(await screen.findByLabelText("Triage note")).toBeInTheDocument();
  });

  it("INV-6 the lazy wrapper's boundary catches a failing session and tries again on a newer revision", async () => {
    vi.spyOn(console, "error").mockImplementation(() => undefined);
    const { fake, mirror } = startTriage();
    // Only the first draw throws: outside the view's own boundary, inside the wrapper's.
    vi.spyOn(mirror, "replay").mockImplementationOnce(() => {
      throw new Error("session failed");
    });
    await act(async () => {
      render(<A2uiLazySurface mirror={mirror} surfaceId={TRIAGE_SURFACE_ID} />);
    });
    expect(await screen.findByRole("alert")).toHaveTextContent("RENDER_FAILED");
    expect(codes(mirror)).toEqual(["RENDER_FAILED"]);
    await act(async () => {
      fake.agent.patch(TRIAGE_SURFACE_ID, [{ path: "/state/status", value: "Recovered" }]);
    });
    expect(await screen.findByText("Recovered")).toBeInTheDocument();
    expect(screen.queryByText(/RENDER_FAILED/)).toBeNull();
  });

  it("REQ-23 records one paint per painted revision", async () => {
    const { fake, mirror, onPaint } = startTriage();
    await act(async () => {
      render(view(mirror));
    });
    await screen.findByLabelText("Triage note");
    expect(onPaint).not.toHaveBeenCalled();
    await act(async () => {
      fake.agent.patch(TRIAGE_SURFACE_ID, [{ path: "/state/status", value: "Painted" }]);
    });
    await waitFor(() => expect(onPaint).toHaveBeenCalledTimes(1));
    expect(onPaint).toHaveBeenCalledWith({
      surfaceId: TRIAGE_SURFACE_ID,
      revision: 2,
      ms: expect.any(Number),
      paintedAtMs: expect.any(Number),
    });
  });

  it("Story 1.4 hydrates persisted typed text into the input on reopen and persists new typing", async () => {
    const { fake, mirror } = harness();
    fake.agent.upsert(TRIAGE_SURFACE_ID, {
      components: TRIAGE_COMPONENTS,
      state: TRIAGE_STATE,
    });
    fake.seedTyped(TRIAGE_SURFACE_ID, { "/draft/note": "Restored after restart" });
    mirror.start();

    await act(async () => {
      render(view(mirror));
    });
    const input = (await screen.findByLabelText("Triage note")) as HTMLInputElement;
    await waitFor(() => expect(input.value).toBe("Restored after restart"));

    await type("Triage note", "Updated note text");
    await mirror.flushTyped(TRIAGE_SURFACE_ID);
    expect(fake.peekTyped(TRIAGE_SURFACE_ID)).toEqual({ "/draft/note": "Updated note text" });
  });

  it("HIGH 6 rendered action binding parent /draft/form clears child fields and keeps /draft/other", async () => {
    const { fake, mirror } = harness();
    const surfaceId = "parent_action_form";
    const components = [
      { id: "root", component: "Column", children: ["a_in", "b_in", "other_in", "send"] },
      { id: "a_in", component: "TextField", label: "Field A", value: { "@path": "/draft/form/a" } },
      { id: "b_in", component: "TextField", label: "Field B", value: { "@path": "/draft/form/b" } },
      {
        id: "other_in",
        component: "TextField",
        label: "Other",
        value: { "@path": "/draft/other" },
      },
      {
        id: "send",
        component: "Button",
        label: "Send",
        action: { event: { name: "send", context: { form: { "@path": "/draft/form" } } } },
      },
    ];
    fake.agent.upsert(surfaceId, { components });
    mirror.start();

    await act(async () => {
      render(view(mirror, surfaceId));
    });
    await type("Field A", "alpha");
    await type("Field B", "beta");
    await type("Other", "unsent");
    await mirror.flushTyped(surfaceId);
    expect(fake.peekTyped(surfaceId)).toEqual({
      "/draft/form/a": "alpha",
      "/draft/form/b": "beta",
      "/draft/other": "unsent",
    });

    await act(async () => {
      fireEvent.click(screen.getByRole("button", { name: "Send" }));
    });
    await mirror.flushTyped(surfaceId);

    const emitted = fake.calls.filter((c) => c.operation === "a2ui.action_emit");
    expect(emitted).toHaveLength(1);
    expect(emitted[0]?.input).toMatchObject({ context: { form: { a: "alpha", b: "beta" } } });
    expect(fake.peekTyped(surfaceId)).toEqual({ "/draft/other": "unsent" });
    mirror.dispose();
  });

  it("HIGH 6 rendered action with userMessage-only or no /draft binding clears zero unrelated /draft fields", async () => {
    const { fake, mirror } = harness();
    const surfaceId = "message_action_form";
    const components = [
      { id: "root", component: "Column", children: ["note_in", "other_in", "send", "defer"] },
      { id: "note_in", component: "TextField", label: "Note", value: { "@path": "/draft/note" } },
      {
        id: "other_in",
        component: "TextField",
        label: "Other",
        value: { "@path": "/draft/other" },
      },
      {
        id: "send",
        component: "Button",
        label: "Send",
        action: {
          event: {
            name: "send",
            context: { note: { "@path": "/draft/note" } },
            userMessage: { "@path": "/draft/other" },
          },
        },
      },
      {
        id: "defer",
        component: "Button",
        label: "Defer",
        action: {
          event: {
            name: "defer",
            context: { item: { "@path": "/state/item" } },
          },
        },
      },
    ];
    fake.agent.upsert(surfaceId, { components, state: { item: "42" } });
    mirror.start();

    await act(async () => {
      render(view(mirror, surfaceId));
    });
    await type("Note", "hello");
    await type("Other", "unsent");
    await mirror.flushTyped(surfaceId);

    // Defer binds only /state/item -> clears ZERO typed fields.
    await act(async () => {
      fireEvent.click(screen.getByRole("button", { name: "Defer" }));
    });
    await mirror.flushTyped(surfaceId);
    expect(fake.peekTyped(surfaceId)).toEqual({
      "/draft/note": "hello",
      "/draft/other": "unsent",
    });

    // Send binds /draft/note in context and /draft/other only in userMessage -> keeps /draft/other.
    await act(async () => {
      fireEvent.click(screen.getByRole("button", { name: "Send" }));
    });
    await mirror.flushTyped(surfaceId);
    expect(fake.peekTyped(surfaceId)).toEqual({ "/draft/other": "unsent" });
    mirror.dispose();
  });

  it("H5 rendered numeric /draft/0, array hydration merge, and array child retirement on send", async () => {
    const flushTick = () => new Promise<void>((resolve) => setTimeout(resolve, 0));

    // 1. Numeric first token /draft/0 survives a flush.
    {
      const { fake, mirror } = harness();
      const surfaceId = "numeric_root";
      fake.agent.upsert(surfaceId, {
        components: [
          { id: "root", component: "TextField", label: "Item", value: { "@path": "/draft/0" } },
        ],
      });
      mirror.start();
      const { unmount } = await act(async () => render(view(mirror, surfaceId)));
      await type("Item", "typed");
      expect(await mirror.flushTyped(surfaceId)).toBe(true);
      expect(fake.peekTyped(surfaceId)).toEqual({ "/draft/0": "typed" });
      unmount();
      mirror.dispose();
    }

    const indexedComponents = [
      { id: "root", component: "Column", children: ["first", "second", "send"] },
      {
        id: "first",
        component: "TextField",
        label: "Row A",
        value: { "@path": "/draft/rows/0/a" },
      },
      {
        id: "second",
        component: "TextField",
        label: "Row B",
        value: { "@path": "/draft/rows/0/b" },
      },
      {
        id: "send",
        component: "Button",
        label: "Send row",
        action: { event: { name: "send", context: { a: { "@path": "/draft/rows/0/a" } } } },
      },
    ];

    // 2. Sibling under array survives hydration when another array child is edited locally.
    {
      const fake = createMemoryA2uiTransport();
      const surfaceId = "array_hydrate";
      fake.agent.upsert(surfaceId, { components: indexedComponents });
      fake.seedTyped(surfaceId, { "/draft/rows": [{ a: "old", b: "saved" }] });
      let release!: () => void;
      const gate = new Promise<void>((resolve) => {
        release = resolve;
      });
      const mirror = createA2uiMirror({
        subscribe: fake.transport.subscribe,
        call: async (op, input) => {
          if (op === "a2ui.typed_get") {
            await gate;
          }
          return fake.transport.call(op, input);
        },
      });
      mirror.start();
      const { unmount } = await act(async () => render(view(mirror, surfaceId)));
      await type("Row A", "fresh");
      await act(async () => {
        release();
        await flushTick();
      });
      expect(await mirror.flushTyped(surfaceId)).toBe(true);
      expect(screen.getByLabelText("Row B")).toHaveValue("saved");
      expect(fake.peekTyped(surfaceId)).toEqual({
        "/draft/rows/0/a": "fresh",
        "/draft/rows/0/b": "saved",
      });
      unmount();
      mirror.dispose();
    }

    // 3. Sent child under array is retired while its sibling survives on disk.
    {
      const { fake, mirror } = harness();
      const surfaceId = "array_retire";
      fake.agent.upsert(surfaceId, { components: indexedComponents });
      mirror.start();
      const { unmount } = await act(async () => render(view(mirror, surfaceId)));
      await type("Row A", "retire");
      await type("Row B", "keep");
      await mirror.flushTyped(surfaceId);
      await act(async () => {
        fireEvent.click(screen.getByRole("button", { name: "Send row" }));
      });
      await mirror.flushTyped(surfaceId);
      expect(fake.actions[0]?.context).toEqual({ a: "retire" });
      expect(fake.peekTyped(surfaceId)).toEqual({ "/draft/rows/0/b": "keep" });
      unmount();
      mirror.dispose();
    }
  });

  it("H7 rendered required() validation call in action context preserves the draft", async () => {
    const { fake, mirror } = harness();
    const surfaceId = "required_call_form";
    const components = [
      { id: "root", component: "Column", children: ["first", "send"] },
      { id: "first", component: "TextField", label: "First", value: { "@path": "/draft/a" } },
      {
        id: "send",
        component: "Button",
        label: "Validate",
        action: {
          event: {
            name: "send",
            context: {
              valid: { "@call": "required", args: { value: { "@path": "/draft/a" } } },
            },
          },
        },
      },
    ];
    fake.agent.upsert(surfaceId, { components });
    mirror.start();
    await act(async () => {
      render(view(mirror, surfaceId));
    });
    await type("First", "unsubmitted text");
    await mirror.flushTyped(surfaceId);
    expect(fake.peekTyped(surfaceId)).toEqual({ "/draft/a": "unsubmitted text" });

    await act(async () => {
      fireEvent.click(screen.getByRole("button", { name: "Validate" }));
    });
    await mirror.flushTyped(surfaceId);
    expect(fake.actions).toHaveLength(1);
    expect(JSON.stringify(fake.actions[0]?.context)).not.toContain("unsubmitted text");
    expect(fake.peekTyped(surfaceId)).toEqual({ "/draft/a": "unsubmitted text" });
    mirror.dispose();
  });

  it("C2 live account switch refreshes draft on updateComponents and blocks sending A's draft even without refresh", async () => {
    const flushTick = () => new Promise<void>((resolve) => setTimeout(resolve, 0));
    const form = [
      { id: "root", component: "Column", children: ["first", "second", "send"] },
      { id: "first", component: "TextField", label: "First", value: { "@path": "/draft/a" } },
      { id: "second", component: "TextField", label: "Second", value: { "@path": "/draft/b" } },
      {
        id: "send",
        component: "Button",
        label: "Send",
        action: { event: { name: "send", context: { a: { "@path": "/draft/a" } } } },
      },
    ];

    // 1. Account switches to B and an incremental updateComponents arrives -> input immediately updates to B's saved text.
    {
      const { fake, mirror } = harness();
      const surfaceId = "review_panel";
      fake.setOwner("alpha");
      fake.agent.upsert(surfaceId, { components: form });
      fake.seedTyped(surfaceId, { "/draft/a": "A only" }, "alpha");
      fake.seedTyped(surfaceId, { "/draft/a": "B saved" }, "beta");
      mirror.start();
      await flushTick();

      const { unmount } = await act(async () => render(view(mirror, surfaceId)));
      expect(await screen.findByLabelText("First")).toHaveValue("A only");

      fake.setOwner("beta");
      await act(async () => {
        fake.agent.upsert(surfaceId, { components: form });
        await flushTick();
      });
      expect(screen.getByLabelText("First")).toHaveValue("B saved");

      await act(async () => {
        fireEvent.click(screen.getByRole("button", { name: "Send" }));
        await flushTick();
      });
      expect(JSON.stringify(fake.actions)).not.toContain("A only");
      expect(fake.actions[0]?.context).toEqual({ a: "B saved" });
      unmount();
      mirror.dispose();
    }

    // 2. Account switches to B with NO updateComponents at all -> clicking Send blocks A's draft and refreshes to B's text.
    {
      const { fake, mirror } = harness();
      const surfaceId = "review_panel_direct";
      fake.setOwner("alpha");
      fake.agent.upsert(surfaceId, { components: form });
      fake.seedTyped(surfaceId, { "/draft/a": "A only" }, "alpha");
      fake.seedTyped(surfaceId, { "/draft/a": "B saved" }, "beta");
      mirror.start();
      await flushTick();

      const { unmount } = await act(async () => render(view(mirror, surfaceId)));
      expect(await screen.findByLabelText("First")).toHaveValue("A only");

      fake.setOwner("beta");
      await act(async () => {
        fireEvent.click(screen.getByRole("button", { name: "Send" }));
        await flushTick();
      });
      expect(fake.actions).toHaveLength(0);
      expect(screen.getByLabelText("First")).toHaveValue("B saved");
      expect(screen.getByRole("button", { name: "Send" })).toBeEnabled();
      unmount();
      mirror.dispose();
    }
  });

  it("H5 sparse array edit during hydration keeps row 0 and mixed numeric/named top-level keys round-trip", async () => {
    const flushTick = () => new Promise<void>((resolve) => setTimeout(resolve, 0));
    const form = [
      { id: "root", component: "Column", children: ["first", "second"] },
      {
        id: "first",
        component: "TextField",
        label: "First",
        value: { "@path": "/draft/rows/0/a" },
      },
      {
        id: "second",
        component: "TextField",
        label: "Second",
        value: { "@path": "/draft/rows/1/b" },
      },
    ];

    // 1. Editing row 1 while loading does not emit a clear tombstone for sparse hole at row 0.
    {
      const fake = createMemoryA2uiTransport();
      const surfaceId = "sparse_rows";
      let releaseGet!: () => void;
      const getGate = new Promise<void>((resolve) => {
        releaseGet = resolve;
      });
      fake.agent.upsert(surfaceId, { components: form });
      fake.seedTyped(surfaceId, { "/draft/rows/0/a": "preserve" });
      const mirror = createA2uiMirror({
        subscribe: fake.transport.subscribe,
        call: async (op, input) => {
          if (op === "a2ui.typed_get") {
            await getGate;
          }
          return fake.transport.call(op, input);
        },
      });
      mirror.start();
      const { unmount } = await act(async () => render(view(mirror, surfaceId)));
      await type("Second", "fresh");
      await act(async () => {
        releaseGet();
        await flushTick();
      });
      expect(await mirror.flushTyped(surfaceId)).toBe(true);
      expect(fake.peekTyped(surfaceId)).toEqual({
        "/draft/rows/0/a": "preserve",
        "/draft/rows/1/b": "fresh",
      });
      expect(screen.getByLabelText("First")).toHaveValue("preserve");
      expect(screen.getByLabelText("Second")).toHaveValue("fresh");
      unmount();
      mirror.dispose();
    }

    // 2. Mixed numeric `/draft/0` and named `/draft/b` top-level keys persist and hydrate cleanly.
    {
      const fake = createMemoryA2uiTransport();
      const surfaceId = "mixed_keys";
      const mixed = [
        { id: "root", component: "Column", children: ["first", "second"] },
        { id: "first", component: "TextField", label: "First", value: { "@path": "/draft/0" } },
        { id: "second", component: "TextField", label: "Second", value: { "@path": "/draft/b" } },
      ];
      fake.agent.upsert(surfaceId, { components: mixed });
      let mirror = createA2uiMirror(fake.transport);
      mirror.start();
      await flushTick();
      const { unmount } = await act(async () => render(view(mirror, surfaceId)));
      await type("Second", "keep");
      await type("First", "zero");
      expect(await mirror.flushTyped(surfaceId)).toBe(true);
      expect(fake.peekTyped(surfaceId)).toEqual({ "/draft/0": "zero", "/draft/b": "keep" });
      unmount();
      mirror.dispose();

      mirror = createA2uiMirror(fake.transport);
      mirror.start();
      await flushTick();
      expect(mirror.draft(surfaceId)).toEqual({ "0": "zero", b: "keep" });
      mirror.dispose();
    }
  });

  it("M9 an action context property named call sends and retires its raw draft field", async () => {
    const flushTick = () => new Promise<void>((resolve) => setTimeout(resolve, 0));
    const { fake, mirror } = harness();
    const surfaceId = "call_prop_form";
    const components = [
      { id: "root", component: "Column", children: ["first", "send"] },
      { id: "first", component: "TextField", label: "First", value: { "@path": "/draft/a" } },
      {
        id: "send",
        component: "Button",
        label: "Send",
        action: { event: { name: "send", context: { call: { "@path": "/draft/a" } } } },
      },
    ];
    fake.agent.upsert(surfaceId, { components });
    fake.seedTyped(surfaceId, { "/draft/a": "sent" });
    mirror.start();
    await flushTick();

    await act(async () => {
      render(view(mirror, surfaceId));
    });
    await act(async () => {
      fireEvent.click(screen.getByRole("button", { name: "Send" }));
      await flushTick();
    });
    await mirror.flushTyped(surfaceId);

    expect(fake.actions[0]?.context).toEqual({ call: "sent" });
    expect(fake.peekTyped(surfaceId)).toBeNull();
    mirror.dispose();
  });

  it("clears previous account text on state-only updates, delayed refreshes, locked refreshes, and atomic action commits", async () => {
    const flushTick = () => new Promise<void>((resolve) => setTimeout(resolve, 0));
    const form = [
      { id: "root", component: "Column", children: ["first", "second", "send"] },
      { id: "first", component: "TextField", label: "First", value: { "@path": "/draft/a" } },
      { id: "second", component: "TextField", label: "Second", value: { "@path": "/draft/b" } },
      {
        id: "send",
        component: "Button",
        label: "Send",
        action: { event: { name: "send", context: { a: { "@path": "/draft/a" } } } },
      },
    ];
    const delayedGet = (
      fake: ReturnType<typeof createMemoryA2uiTransport>,
      targetCall: number,
      before = false,
    ) => {
      let release!: () => void;
      const gate = new Promise<void>((resolve) => {
        release = resolve;
      });
      let count = 0;
      const mirror = createA2uiMirror(
        {
          subscribe: fake.transport.subscribe,
          call: async (op, input) => {
            const stall = op === "a2ui.typed_get" && ++count === targetCall;
            if (stall && before) {
              await gate;
            }
            const answer = await fake.transport.call(op, input);
            if (stall && !before) {
              await gate;
            }
            return answer;
          },
        },
        { report: vi.fn() },
      );
      mirror.start();
      return { mirror, release };
    };

    // 1. State-only patch after account switch does not leave A's field displayed for B.
    {
      const fake = createMemoryA2uiTransport();
      const surfaceId = "state_switch";
      fake.setOwner("alpha");
      fake.agent.upsert(surfaceId, { components: form });
      fake.seedTyped(surfaceId, { "/draft/a": "alpha only" });
      const mirror = createA2uiMirror(fake.transport, { report: vi.fn() });
      mirror.start();
      await flushTick();
      const { unmount } = await act(async () => render(view(mirror, surfaceId)));
      expect(screen.getByLabelText("First")).toHaveValue("alpha only");
      fake.setOwner("beta");
      await act(async () => {
        fake.agent.patch(surfaceId, [{ path: "/state/value", value: 42 }]);
        await flushTick();
      });
      expect((screen.getByLabelText("First") as HTMLInputElement).value).not.toBe("alpha only");
      unmount();
      mirror.dispose();
    }

    // 2. Editing while the live owner check is delayed does not blend A's text into B.
    {
      const fake = createMemoryA2uiTransport();
      const surfaceId = "delayed_check";
      fake.setOwner("alpha");
      fake.agent.upsert(surfaceId, { components: form });
      fake.seedTyped(surfaceId, { "/draft/a": "alpha only" }, "alpha");
      fake.seedTyped(surfaceId, { "/draft/a": "beta saved" }, "beta");
      const { mirror, release } = delayedGet(fake, 2);
      await flushTick();
      const { unmount } = await act(async () => render(view(mirror, surfaceId)));
      fake.setOwner("beta");
      await act(async () => {
        fake.agent.upsert(surfaceId, { components: form });
        await flushTick();
      });
      const visible = (screen.getByLabelText("First") as HTMLInputElement).value;
      await type("First", `${visible}!`);
      await act(async () => {
        release();
        await flushTick();
      });
      await mirror.flushTyped(surfaceId);
      expect(JSON.stringify(fake.peekTyped(surfaceId))).not.toContain("alpha only");
      unmount();
      mirror.dispose();
    }

    // 3. Switching accounts after typed_get preflight snapshot and before action_emit blocks A's text.
    {
      const fake = createMemoryA2uiTransport();
      const surfaceId = "atomic_action";
      fake.setOwner("alpha");
      fake.agent.upsert(surfaceId, { components: form });
      fake.seedTyped(surfaceId, { "/draft/a": "alpha only" }, "alpha");
      const { mirror, release } = delayedGet(fake, 2);
      await flushTick();
      const { unmount } = await act(async () => render(view(mirror, surfaceId)));
      await act(async () => {
        fireEvent.click(screen.getByRole("button", { name: "Send" }));
        await flushTick();
      });
      expect(fake.actions).toHaveLength(0);
      fake.setOwner("beta");
      await act(async () => {
        release();
        await flushTick();
      });
      expect(fake.actions).toHaveLength(0);
      unmount();
      mirror.dispose();
    }

    // 4. Locked authoritative read on owner change does not keep showing A's text to B.
    {
      const fake = createMemoryA2uiTransport();
      const surfaceId = "locked_switch";
      fake.setOwner("alpha");
      fake.agent.upsert(surfaceId, { components: form });
      fake.seedTyped(surfaceId, { "/draft/a": "alpha only" }, "alpha");
      const mirror = createA2uiMirror(fake.transport, { report: vi.fn() });
      mirror.start();
      await flushTick();
      const { unmount } = await act(async () => render(view(mirror, surfaceId)));
      fake.setOwner("beta");
      fake.setLocked(true);
      await act(async () => {
        fake.agent.upsert(surfaceId, { components: form });
        await flushTick();
      });
      expect((screen.getByLabelText("First") as HTMLInputElement).value).not.toBe("alpha only");
      unmount();
      mirror.dispose();
    }

    // 5. Keystroke during delayed initial read is not bound to a later owner.
    {
      const fake = createMemoryA2uiTransport();
      const surfaceId = "initial_keystroke";
      fake.setOwner("alpha");
      fake.agent.upsert(surfaceId, { components: form });
      fake.seedTyped(surfaceId, { "/draft/a": "beta saved" }, "beta");
      const { mirror, release } = delayedGet(fake, 1, true);
      await flushTick();
      const { unmount } = await act(async () => render(view(mirror, surfaceId)));
      await type("First", "alpha only");
      expect(mirror.draft(surfaceId)).toEqual({ a: "alpha only" });
      fake.setOwner("beta");
      await act(async () => {
        release();
        await flushTick();
      });
      await mirror.flushTyped(surfaceId);
      expect(fake.peekTyped(surfaceId)).toEqual({ "/draft/a": "beta saved" });
      unmount();
      mirror.dispose();
    }

    // 6. Confirmed A keystroke while an incremental check starts does not overwrite B's saved text.
    {
      const fake = createMemoryA2uiTransport();
      const surfaceId = "incremental_keystroke";
      fake.setOwner("alpha");
      fake.agent.upsert(surfaceId, { components: form });
      fake.seedTyped(surfaceId, { "/draft/a": "alpha only" }, "alpha");
      fake.seedTyped(surfaceId, { "/draft/a": "beta saved" }, "beta");
      const { mirror, release } = delayedGet(fake, 2, true);
      await flushTick();
      const { unmount } = await act(async () => render(view(mirror, surfaceId)));
      await act(async () => {
        fake.agent.upsert(surfaceId, { components: form });
        await flushTick();
      });
      await type("First", "alpha only!");
      fake.setOwner("beta");
      await act(async () => {
        release();
        await flushTick();
      });
      await mirror.flushTyped(surfaceId);
      expect(fake.peekTyped(surfaceId)).toEqual({ "/draft/a": "beta saved" });
      unmount();
      mirror.dispose();
    }
  });

  it("handles numeric-first edits and numeric-only reopens in mixed numeric/named draft containers without renderer errors", async () => {
    const flushTick = () => new Promise<void>((resolve) => setTimeout(resolve, 0));
    const mixed = [
      { id: "root", component: "Column", children: ["first", "second"] },
      { id: "first", component: "TextField", label: "First", value: { "@path": "/draft/0" } },
      { id: "second", component: "TextField", label: "Second", value: { "@path": "/draft/b" } },
    ];

    // 1. Numeric-first rendered edit followed by named edit keeps both.
    {
      const fake = createMemoryA2uiTransport();
      const surfaceId = "numeric_first";
      fake.agent.upsert(surfaceId, { components: mixed });
      const mirror = createA2uiMirror(fake.transport);
      mirror.start();
      await flushTick();
      const { unmount } = await act(async () => render(view(mirror, surfaceId)));
      await type("First", "zero");
      await type("Second", "named");
      await mirror.flushTyped(surfaceId);
      expect(fake.peekTyped(surfaceId)).toEqual({ "/draft/0": "zero", "/draft/b": "named" });
      unmount();
      mirror.dispose();
    }

    // 2. Numeric-only stored field permits editing its named sibling on reopen.
    {
      const fake = createMemoryA2uiTransport();
      const surfaceId = "numeric_reopen";
      fake.agent.upsert(surfaceId, { components: mixed });
      fake.seedTyped(surfaceId, { "/draft/0": "zero" });
      const mirror = createA2uiMirror(fake.transport);
      mirror.start();
      await flushTick();
      const { unmount } = await act(async () => render(view(mirror, surfaceId)));
      await type("Second", "named");
      await mirror.flushTyped(surfaceId);
      expect(fake.peekTyped(surfaceId)).toEqual({ "/draft/0": "zero", "/draft/b": "named" });
      unmount();
      mirror.dispose();
    }

    // 3. Pure numeric root stays an array when its first child container mixes numeric and named keys.
    {
      const nestedMixed = [
        { id: "root", component: "Column", children: ["first", "second"] },
        { id: "first", component: "TextField", label: "First", value: { "@path": "/draft/0/0" } },
        {
          id: "second",
          component: "TextField",
          label: "Second",
          value: { "@path": "/draft/0/name" },
        },
      ];
      const fake = createMemoryA2uiTransport();
      const surfaceId = "numeric_root_mixed_child";
      fake.agent.upsert(surfaceId, { components: nestedMixed });
      const mirror = createA2uiMirror(fake.transport);
      mirror.start();
      await flushTick();
      const { unmount } = await act(async () => render(view(mirror, surfaceId)));
      await type("First", "zero");
      await type("Second", "named");
      await mirror.flushTyped(surfaceId);
      expect(fake.peekTyped(surfaceId)).toEqual({
        "/draft/0/0": "zero",
        "/draft/0/name": "named",
      });
      expect(mirror.draft(surfaceId)).toEqual([{ "0": "zero", name: "named" }]);
      unmount();
      mirror.dispose();
    }
  });

  it("hides quarantined drafts across remounts, repeated locked redraws, failed resyncs, and locked action preflight, and never sends unscoped edits on B's turn", async () => {
    const flushTick = () => new Promise<void>((resolve) => setTimeout(resolve, 0));
    const form = [
      { id: "root", component: "Column", children: ["first", "second", "send"] },
      { id: "first", component: "TextField", label: "First", value: { "@path": "/draft/a" } },
      { id: "second", component: "TextField", label: "Second", value: { "@path": "/draft/b" } },
      {
        id: "send",
        component: "Button",
        label: "Send",
        action: { event: { name: "send", context: { a: { "@path": "/draft/a" } } } },
      },
    ];

    // 1. Dirty locked revalidation hides A across remounts and repeated locked redraws under B.
    {
      const fake = createMemoryA2uiTransport();
      const surfaceId = "locked_remount_panel";
      fake.setOwner("alpha");
      fake.agent.upsert(surfaceId, { components: form });
      const mirror = createA2uiMirror(fake.transport, { report: vi.fn() });
      mirror.start();
      await flushTick();
      mirror.rememberDraft(surfaceId, { a: "alpha-unsaved" });
      const firstMount = await act(async () => render(view(mirror, surfaceId)));
      expect(screen.getByLabelText("First")).toHaveValue("alpha-unsaved");

      await act(async () => {
        fake.setOwner("beta");
        fake.setLocked(true);
        fake.agent.patch(surfaceId, [{ path: "/state/item", value: 1 }]);
        await flushTick();
      });
      expect(screen.getByLabelText("First")).toHaveValue("");
      firstMount.unmount();

      const remount = await act(async () => render(view(mirror, surfaceId)));
      expect(screen.getByLabelText("First")).toHaveValue("");
      await act(async () => {
        fake.agent.upsert(surfaceId, { components: form });
        await flushTick();
      });
      expect(screen.getByLabelText("First")).toHaveValue("");
      remount.unmount();
      mirror.dispose();
    }

    // 2. Locked action preflight clears A from screen under B and emits no action.
    {
      const fake = createMemoryA2uiTransport();
      const surfaceId = "locked_preflight_panel";
      fake.setOwner("alpha");
      fake.agent.upsert(surfaceId, { components: form });
      fake.seedTyped(surfaceId, { "/draft/a": "alpha-only" });
      const mirror = createA2uiMirror(fake.transport, { report: vi.fn() });
      mirror.start();
      await flushTick();
      const { unmount } = await act(async () => render(view(mirror, surfaceId)));
      fake.setOwner("beta");
      fake.setLocked(true);
      await act(async () => {
        fireEvent.click(screen.getByRole("button", { name: "Send" }));
        await flushTick();
      });
      expect(fake.actions).toHaveLength(0);
      expect(mirror.store.getState().surfaces[surfaceId]?.pendingActionId).toBeNull();
      expect(screen.getByLabelText("First")).not.toHaveValue("alpha-only");
      unmount();
      mirror.dispose();
    }

    // 3. Rejected state_get resync does not leave A visible after a buffered B turn.
    {
      const fake = createMemoryA2uiTransport();
      const surfaceId = "resync_fail_panel";
      fake.setOwner("alpha");
      fake.agent.upsert(surfaceId, { components: form });
      fake.seedTyped(surfaceId, { "/draft/a": "alpha-only" });
      const mirror = createA2uiMirror(
        {
          subscribe: fake.transport.subscribe,
          call: async (op, input) => {
            if (op === "a2ui.state_get") {
              throw new Error("offline");
            }
            return fake.transport.call(op, input);
          },
        },
        { report: vi.fn() },
      );
      mirror.start();
      await flushTick();
      const { unmount } = await act(async () => render(view(mirror, surfaceId)));
      expect(screen.getByLabelText("First")).toHaveValue("alpha-only");
      await act(async () => {
        fake.dropNextBatch();
        fake.agent.patch(surfaceId, [{ path: "/state/item", value: 1 }]);
        fake.setOwner("beta");
        fake.agent.patch(surfaceId, [{ path: "/state/item", value: 2 }]);
        await flushTick();
      });
      expect(screen.getByLabelText("First")).not.toHaveValue("alpha-only");
      unmount();
      mirror.dispose();
    }

    // 4. Unscoped input during a delayed locked opening cannot leak into B's sibling edit or Send click.
    {
      const fake = createMemoryA2uiTransport();
      const surfaceId = "unscoped_send_panel";
      fake.setOwner("alpha");
      fake.agent.upsert(surfaceId, { components: form });
      fake.setLocked(true);
      let release!: () => void;
      const gate = new Promise<void>((resolve) => {
        release = resolve;
      });
      let reads = 0;
      const mirror = createA2uiMirror(
        {
          subscribe: fake.transport.subscribe,
          call: async (op, input) => {
            const n = op === "a2ui.typed_get" ? ++reads : 0;
            try {
              return await fake.transport.call(op, input);
            } finally {
              if (n === 1) {
                await gate;
              }
            }
          },
        },
        { report: vi.fn() },
      );
      mirror.start();
      await flushTick();
      const { unmount } = await act(async () => render(view(mirror, surfaceId)));
      await type("First", "alpha-only");
      await act(async () => {
        fake.setOwner("beta");
        fake.setLocked(false);
        fake.agent.upsert(surfaceId, { components: form });
        await flushTick();
        release();
        await flushTick();
      });
      await act(async () => {
        fireEvent.click(screen.getByRole("button", { name: "Send" }));
        await flushTick();
      });
      expect(fake.actions.some((a) => a.context.a === "alpha-only")).toBe(false);
      await type("Second", "beta-local");
      await mirror.flushTyped(surfaceId);
      expect(fake.peekTyped(surfaceId)).toEqual({ "/draft/b": "beta-local" });
      unmount();
      mirror.dispose();
    }

    // 5. Pure numeric /draft root stays an array after switching to an empty owner, and root-bound actions emit an array.
    {
      const numericComponents = [
        { id: "root", component: "Column", children: ["first", "second", "send"] },
        { id: "first", component: "TextField", label: "First", value: { "@path": "/draft/0" } },
        { id: "second", component: "TextField", label: "Second", value: { "@path": "/draft/1" } },
        {
          id: "send",
          component: "Button",
          label: "Send",
          action: { event: { name: "send", context: { data: { "@path": "/draft" } } } },
        },
      ];
      const fake = createMemoryA2uiTransport();
      const surfaceId = "numeric_root_reset";
      fake.setOwner("alpha");
      fake.agent.upsert(surfaceId, { components: numericComponents });
      fake.seedTyped(surfaceId, { "/draft/0": "old" });
      const mirror = createA2uiMirror(fake.transport, { report: vi.fn() });
      mirror.start();
      await flushTick();
      const { unmount } = await act(async () => render(view(mirror, surfaceId)));
      expect(screen.getByLabelText("First")).toHaveValue("old");
      await act(async () => {
        fake.setOwner("beta");
        fake.agent.patch(surfaceId, [{ path: "/state/item", value: 1 }]);
        await flushTick();
      });
      expect(screen.getByLabelText("First")).toHaveValue("");
      await type("First", "new");
      expect(mirror.draft(surfaceId)).toEqual(["new"]);
      await act(async () => {
        fireEvent.click(screen.getByRole("button", { name: "Send" }));
        await flushTick();
      });
      expect(fake.actions[0]?.context).toEqual({ data: ["new"] });
      unmount();
      mirror.dispose();
    }

    // 6. Idle mounted sibling hides A's text when B's turn arrives on another surface (R707),
    //    and a turnless gap with failed state_get blanks a confirmed A draft (R701).
    {
      const fake = createMemoryA2uiTransport();
      const surfaceId = "idle_sibling_view";
      fake.setOwner("alpha");
      fake.agent.upsert(surfaceId, { components: form });
      fake.seedTyped(surfaceId, { "/draft/a": "alpha-only" });
      fake.agent.upsert("other_live", { components: form });
      const mirror = createA2uiMirror(fake.transport, { report: vi.fn() });
      mirror.start();
      await flushTick();
      const { unmount } = await act(async () => render(view(mirror, surfaceId)));
      expect(screen.getByLabelText("First")).toHaveValue("alpha-only");
      await act(async () => {
        fake.setOwner("beta");
        fake.seedTyped(surfaceId, { "/draft/a": "beta-saved" });
        fake.agent.patch("other_live", [{ path: "/state/n", value: 1 }]);
        await flushTick();
      });
      expect(screen.getByLabelText("First")).toHaveValue("beta-saved");
      unmount();
      mirror.dispose();
    }

    // 7. Identical text typed independently by B after blanking A's unconfirmed input survives B's
    //    opening read and persists (R721).
    {
      const fake = createMemoryA2uiTransport();
      const surfaceId = "same_answer_view";
      fake.setOwner("alpha");
      fake.agent.upsert(surfaceId, { components: form });
      let releaseA!: () => void;
      let releaseB!: () => void;
      const gateA = new Promise<void>((resolve) => {
        releaseA = resolve;
      });
      const gateB = new Promise<void>((resolve) => {
        releaseB = resolve;
      });
      let reads = 0;
      const mirror = createA2uiMirror(
        {
          subscribe: fake.transport.subscribe,
          call: async (op, input) => {
            const n = op === "a2ui.typed_get" ? ++reads : 0;
            const answer = await fake.transport.call(op, input);
            if (n === 1) await gateA;
            if (n === 2) await gateB;
            return answer;
          },
        },
        { report: vi.fn() },
      );
      mirror.start();
      await flushTick();
      const { unmount } = await act(async () => render(view(mirror, surfaceId)));
      await type("First", "yes");
      await act(async () => {
        fake.setOwner("beta");
        fake.agent.patch(surfaceId, [{ path: "/state/item", value: 1 }]);
        await flushTick();
      });
      expect(screen.getByLabelText("First")).toHaveValue("");
      await type("First", "yes");
      expect(screen.getByLabelText("First")).toHaveValue("yes");
      await act(async () => {
        releaseB();
        await flushTick();
        releaseA();
        await flushTick();
      });
      expect(await mirror.flushTyped(surfaceId)).toBe(true);
      expect(mirror.draft(surfaceId)).toEqual({ a: "yes" });
      expect(fake.peekTyped(surfaceId)).toEqual({ "/draft/a": "yes" });
      unmount();
      mirror.dispose();
    }

    // 8. Rebinding from mixed `/draft/0` + `/draft/name` to numeric-only `/draft/0` + `/draft/1`
    //    (both populated and emptied) normalizes the root to an Array on root-bound actions (R718, R729).
    for (const clearBeforeRebind of [false, true]) {
      const mixedRoot = [
        { id: "root", component: "Column", children: ["first", "second", "send"] },
        { id: "first", component: "TextField", label: "First", value: { "@path": "/draft/0" } },
        {
          id: "second",
          component: "TextField",
          label: "Second",
          value: { "@path": "/draft/name" },
        },
        {
          id: "send",
          component: "Button",
          label: "Send",
          action: { event: { name: "send", context: { data: { "@path": "/draft" } } } },
        },
      ];
      const numericOnly = [
        { id: "root", component: "Column", children: ["first", "second", "send"] },
        { id: "first", component: "TextField", label: "First", value: { "@path": "/draft/0" } },
        { id: "second", component: "TextField", label: "Second", value: { "@path": "/draft/1" } },
        {
          id: "send",
          component: "Button",
          label: "Send",
          action: { event: { name: "send", context: { data: { "@path": "/draft" } } } },
        },
      ];
      const fake = createMemoryA2uiTransport();
      const surfaceId = clearBeforeRebind ? "rebind_empty_numeric" : "rebind_numeric_root";
      fake.setOwner("alpha");
      fake.agent.upsert(surfaceId, { components: mixedRoot });
      fake.seedTyped(surfaceId, { "/draft/0": "old" });
      const mirror = createA2uiMirror(fake.transport, { report: vi.fn() });
      mirror.start();
      await flushTick();
      const { unmount } = await act(async () => render(view(mirror, surfaceId)));
      if (clearBeforeRebind) {
        await type("First", "");
      }
      await act(async () => {
        fake.agent.upsert(surfaceId, { components: numericOnly });
        await flushTick();
      });
      await type(clearBeforeRebind ? "First" : "Second", "new");
      await act(async () => {
        fireEvent.click(screen.getByRole("button", { name: "Send" }));
        await flushTick();
      });
      expect(fake.actions[0]?.context).toEqual({
        data: clearBeforeRebind ? ["new"] : ["old", "new"],
      });
      unmount();
      mirror.dispose();
    }
  });

  it("rebinding a former scalar draft path to an array or object container throws no renderer error and sends the new child value (R922)", async () => {
    const flushTick = () => new Promise<void>((resolve) => setTimeout(resolve, 0));
    const rootForm = (firstPath: string, secondPath: string): Record<string, unknown>[] => [
      { id: "root", component: "Column", children: ["first", "second", "send"] },
      { id: "first", component: "TextField", label: "First", value: { "@path": firstPath } },
      { id: "second", component: "TextField", label: "Second", value: { "@path": secondPath } },
      {
        id: "send",
        component: "Button",
        label: "Send",
        action: { event: { name: "send", context: { data: { "@path": "/draft" } } } },
      },
    ];

    for (const target of [
      {
        surfaceId: "scalar_to_array",
        initial: rootForm("/draft/rows", "/draft/b"),
        rebound: rootForm("/draft/rows/0", "/draft/rows/1"),
        disk: { "/draft/rows": "old" },
        expected: { data: { rows: ["fresh"] } },
      },
      {
        surfaceId: "scalar_to_object",
        initial: rootForm("/draft/user", "/draft/b"),
        rebound: rootForm("/draft/user/first", "/draft/user/last"),
        disk: { "/draft/user": "old" },
        expected: { data: { user: { first: "fresh" } } },
      },
    ]) {
      const fake = createMemoryA2uiTransport();
      fake.setOwner("alpha");
      fake.agent.upsert(target.surfaceId, { components: target.initial });
      fake.seedTyped(target.surfaceId, target.disk);
      const mirror = createA2uiMirror(fake.transport, { report: vi.fn() });
      mirror.start();
      await flushTick();
      const { unmount } = await act(async () => render(view(mirror, target.surfaceId)));
      await act(async () => {
        fake.agent.upsert(target.surfaceId, { components: target.rebound });
        await flushTick();
      });
      const errors: string[] = [];
      const onError = (event: ErrorEvent) => {
        errors.push(event.message);
        event.preventDefault();
      };
      window.addEventListener("error", onError);
      try {
        await type("First", "fresh");
        await act(async () => {
          fireEvent.click(screen.getByRole("button", { name: "Send" }));
          await flushTick();
        });
      } finally {
        window.removeEventListener("error", onError);
      }
      expect(errors).toEqual([]);
      expect(fake.actions[0]?.context).toEqual(target.expected);
      expect(fake.peekTyped(target.surfaceId)).toBeNull();
      unmount();
      mirror.dispose();
    }
  });
});
