/**
 * Story 3.1 in the window: quiet save ask sign at the panel, half-second press guard, polite
 * once-only screen-reader announcement, proposed name in 1.5's save form, Not now persistence,
 * and silence in the River's open-surfaces list and Places.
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

import { SurfacesFace } from "@/components/a2ui/stone-body";
import { AgentSlot } from "@/components/graph-journey/agent-slot";
import { PanelStrip } from "@/components/layout/panel-strip";
import { writeCookie } from "@/components/ui/cookie-writer";
import { Toaster } from "@/components/ui/sonner";
import { resetCoreClientForTest } from "@/lib/core";
import { AgentSurfacesPlace } from "@/lib/places/agent-surfaces";
import { AGENT_SURFACES_SIGN } from "@/lib/places/later";
import { publishedStore } from "@/lib/places/published";
import { RIPE_MS } from "@/lib/presses";
import {
  createMemoryDrive,
  type MemoryDomain,
  type MemoryDrive,
} from "@/lib/stores/a2ui/memory-drive";
import { setPrincipalForTest } from "@/lib/stores/a2ui/memory-graph";
import { forgetFoldersForTest } from "@/lib/stores/a2ui/saved-files";
import { forgetSavesForTest } from "@/lib/stores/a2ui/saves-on-their-way";
import { a2uiApp, resetA2uiAppForTest, startA2uiSurfaces } from "@/lib/stores/a2ui-app";
import {
  createMemoryA2uiTransport,
  type MemoryA2uiTransport,
} from "@/lib/stores/a2ui-memory-transport";
import { JOURNEY_FINDER_AGENT_SLOT } from "@/lib/stores/a2ui-slots";
import { resetA2uiStoneForTest } from "@/lib/stores/a2ui-stone";
import { panelsStore, resetPanelsStoreForTest } from "@/lib/stores/panels";
import { primaryViewStore, RIVER_VIEW } from "@/lib/stores/primary-view";
import {
  BIRDS_COMPONENTS,
  BIRDS_ID,
  BIRDS_TITLE,
  birds,
  HARBOR as FIXTURE_HARBOR,
} from "../../../../dev/a2ui-saved-fixture";
import { SAVE_ASK_SENTENCE, UNHEARD_SENTENCE } from "./panel-bar";

const HARBOR: MemoryDomain = { ...FIXTURE_HARBOR, hasGraph: false };

let store: MemoryA2uiTransport;
let drive: MemoryDrive;
let nowMs = 1_700_000_000_000;

const draw = (state = birds(2, 1, 8), slot?: string) =>
  store.agent.upsert(BIRDS_ID, {
    title: BIRDS_TITLE,
    components: BIRDS_COMPONENTS,
    state,
    ...(slot && { slot }),
  });

function drives(...domains: MemoryDomain[]) {
  drive = createMemoryDrive(domains);
  shell.drive = drive.shell;
  resetCoreClientForTest(drive.client);
}

async function mountStrip() {
  draw();
  resetA2uiAppForTest(store.transport);
  startA2uiSurfaces();
  panelsStore.getState().presentPanel({ kind: "a2ui", surfaceId: BIRDS_ID });
  const mounted = render(
    <>
      <PanelStrip />
      <Toaster />
    </>,
  );
  await screen.findByText("North hide");
  await screen.findByRole("button", { name: /^Saved states \d/ });
  return mounted;
}

async function mountSlotted() {
  draw(undefined, JOURNEY_FINDER_AGENT_SLOT);
  resetA2uiAppForTest(store.transport);
  startA2uiSurfaces();
  render(
    <>
      <AgentSlot slot={JOURNEY_FINDER_AGENT_SLOT} resolver={{ resolve: async () => null }} />
      <Toaster />
    </>,
  );
  await screen.findByText("North hide");
  await screen.findByRole("button", { name: /^Saved states \d/ });
}

const askBanner = () => document.querySelector<HTMLElement>("[data-save-ask]");
const srStatus = () => document.querySelector<HTMLElement>('[role="status"].sr-only');
const saveForm = () => screen.findByRole("form", { name: "Where should keeper save this state?" });

beforeEach(() => {
  nowMs = 1_700_000_000_000;
  vi.spyOn(Date, "now").mockImplementation(() => nowMs);
  store = createMemoryA2uiTransport();
  drives(HARBOR);
  shell.reported.length = 0;
  setPrincipalForTest("ana@harbor.test");
  forgetFoldersForTest();
  forgetSavesForTest();
  writeCookie("keeper_a2ui_save_place=; path=/; max-age=0");
  resetA2uiStoneForTest();
  resetPanelsStoreForTest();
});

afterEach(() => {
  cleanup();
  resetA2uiAppForTest();
  resetA2uiStoneForTest();
  publishedStore.setState({ places: [] });
  resetPanelsStoreForTest();
  setPrincipalForTest(null);
  vi.restoreAllMocks();
});

describe("quiet save ask sign at the panel", () => {
  it("shows one quiet line with Save… and Not now, takes no focus, and announces politely once across replacements and principal switches", async () => {
    await mountStrip();
    const field = screen.getByLabelText("Field note");
    field.focus();
    expect(field).toHaveFocus();
    expect(askBanner()).toBeNull();
    expect(srStatus()?.textContent).toBe("");

    // Agent asks to save: sign appears, focus stays in the person's field, live region announces once.
    act(() => {
      store.agent.saveAsk(BIRDS_ID, "Morning count");
    });
    const banner = await waitFor(() => {
      const found = askBanner();
      if (found === null) throw new Error("no ask banner");
      return found;
    });
    expect(banner).toHaveTextContent(SAVE_ASK_SENTENCE);
    expect(within(banner).getByRole("button", { name: "Save…" })).toBeInTheDocument();
    expect(within(banner).getByRole("button", { name: "Not now" })).toBeInTheDocument();
    expect(field).toHaveFocus();
    await waitFor(() => expect(srStatus()?.textContent).toBe(SAVE_ASK_SENTENCE));

    // Replacing the ask keeps the sign and does not re-announce or steal focus.
    act(() => {
      store.agent.saveAsk(BIRDS_ID, "Afternoon count");
    });
    expect(field).toHaveFocus();
    expect(srStatus()?.textContent).toBe(SAVE_ASK_SENTENCE);
    expect(document.querySelectorAll('[role="status"].sr-only')).toHaveLength(1);

    // Switching the signed-in person remounts the bar; the sign stays (panel is this device's)
    // and does not re-announce.
    act(() => setPrincipalForTest("ben@harbor.test"));
    await waitFor(() => expect(askBanner()).not.toBeNull());
    expect(askBanner()).toHaveTextContent(SAVE_ASK_SENTENCE);
    expect(srStatus()?.textContent).toBe("");
  });

  it("announces politely when an ask was cleared and asked anew while the bar was away", async () => {
    const firstMount = await mountStrip();
    act(() => {
      store.agent.saveAsk(BIRDS_ID, "First ask");
    });
    await waitFor(() => expect(srStatus()?.textContent).toBe(SAVE_ASK_SENTENCE));

    // Leave the panel while the ask still stands, clear it while away, then ask anew.
    firstMount.unmount();
    await store.transport.call("a2ui.save_ask_clear", { surface_id: BIRDS_ID, not_now: false });
    store.agent.saveAsk(BIRDS_ID, "Fresh ask while away");

    // Returning to the panel announces the fresh ask politely.
    const secondMount = render(
      <>
        <PanelStrip />
        <Toaster />
      </>,
    );
    await waitFor(() => expect(askBanner()).not.toBeNull());
    await waitFor(() => expect(srStatus()?.textContent).toBe(SAVE_ASK_SENTENCE));

    // Leaving and returning while that same ask STILL stands does not re-announce.
    secondMount.unmount();
    render(
      <>
        <PanelStrip />
        <Toaster />
      </>,
    );
    await waitFor(() => expect(askBanner()).not.toBeNull());
    expect(srStatus()?.textContent).toBe("");
  });

  it("also appears inside a journey slot", async () => {
    await mountSlotted();
    act(() => {
      store.agent.saveAsk(BIRDS_ID, "Slot draft");
    });
    const banner = await waitFor(() => {
      const found = askBanner();
      if (found === null) throw new Error("no ask banner in slot");
      return found;
    });
    expect(banner).toHaveTextContent(SAVE_ASK_SENTENCE);
  });

  it("ignores clicks within the half-second guard, resists agent spam resetting the timer, and ignores keys held before appear", async () => {
    await mountStrip();

    // Hold Enter before the sign appears.
    fireEvent.keyDown(document, { key: "Enter" });
    nowMs += 50;
    act(() => {
      store.agent.saveAsk(BIRDS_ID, "Count");
    });
    const banner = await waitFor(() => {
      const found = askBanner();
      if (found === null) throw new Error("no banner");
      return found;
    });

    // Click right away (< RIPE_MS): neither Save… nor Not now fires.
    nowMs += 100;
    fireEvent.click(within(banner).getByRole("button", { name: "Save…" }), { detail: 1 });
    fireEvent.click(within(banner).getByRole("button", { name: "Not now" }), { detail: 1 });
    expect(screen.queryByRole("form", { name: "Where should keeper save this state?" })).toBeNull();
    expect(store.calls.filter((c) => c.operation === "a2ui.save_ask_clear")).toHaveLength(0);

    // Agent spams a replacement ask at +300 ms from initial appear: timer must NOT reset.
    nowMs += 200;
    act(() => {
      store.agent.saveAsk(BIRDS_ID, "Spam 2");
    });

    // Past RIPE_MS from initial appear (total 550 ms), but Enter is STILL held from before appear:
    // keyboard click (detail: 0) is still ignored!
    nowMs += 250;
    fireEvent.click(within(banner).getByRole("button", { name: "Not now" }), { detail: 0 });
    expect(store.calls.filter((c) => c.operation === "a2ui.save_ask_clear")).toHaveLength(0);

    // Pointer click (detail: 1) works immediately because initial appear was >= RIPE_MS ago
    // despite the spam replacement at 300 ms!
    await act(async () => {
      fireEvent.click(within(banner).getByRole("button", { name: "Not now" }), { detail: 1 });
    });
    await waitFor(() => expect(askBanner()).toBeNull());
    expect(store.calls.filter((c) => c.operation === "a2ui.save_ask_clear")).toEqual([
      { operation: "a2ui.save_ask_clear", input: { surface_id: BIRDS_ID, not_now: true } },
    ]);
    fireEvent.keyUp(document, { key: "Enter" });
  });
});

describe("proposed name in 1.5's save form and clearing on save", () => {
  it("keeps 1.5's default in State name, shows the agent's quoted suggestion with Use this name, and clears on drive save", async () => {
    await mountStrip();
    act(() => {
      store.agent.saveAsk(BIRDS_ID, "Dawn count");
    });
    const banner = await waitFor(() => {
      const found = askBanner();
      if (found === null) throw new Error("no banner");
      return found;
    });

    // Advance past RIPE_MS and click Save…
    nowMs += RIPE_MS + 50;
    await act(async () => {
      fireEvent.click(within(banner).getByRole("button", { name: "Save…" }), { detail: 1 });
    });

    const openedForm = await saveForm();

    // State name keeps 1.5's default `Saved at HH.MM`, NEVER pre-filled with the agent's word.
    const nameInput = within(openedForm).getByLabelText<HTMLInputElement>("State name");
    expect(nameInput.value).toMatch(/^Saved at \d{2}\.\d{2}$/);
    const defaultName = nameInput.value;

    // Agent's proposal stands beside it in quotes inside <bdi> with overflow-hidden and Use this name.
    expect(within(openedForm).getByText(/The agent suggests/)).toBeInTheDocument();
    const bdi = openedForm.querySelector("bdi.italic");
    expect(bdi?.textContent).toBe("Dawn count");
    expect(bdi?.parentElement).toHaveClass("overflow-hidden");

    // Agent tries to bait-and-switch the proposed name while the form is open: frozen to Dawn count!
    act(() => {
      store.agent.saveAsk(BIRDS_ID, "Bait switch");
    });
    expect(openedForm.querySelector("bdi.italic")?.textContent).toBe("Dawn count");

    // Saving without pressing Use this name writes 1.5's default name, never the agent's word.
    await act(async () => {
      fireEvent.click(within(openedForm).getByRole("button", { name: "Save state" }));
    });
    await screen.findByText(new RegExp(`“${defaultName}” is saved on Harbor\\.`));
    await waitFor(() => expect(askBanner()).toBeNull());
    const writtenFirst = Object.keys(drive.states(HARBOR.name));
    expect(writtenFirst.some((p) => p.includes("Dawn-count"))).toBe(false);
    expect(writtenFirst.some((p) => p.includes("Saved-at-"))).toBe(true);

    // Because the person saved (not Not now), a later ask on the same panel appears again!
    act(() => {
      store.agent.saveAsk(BIRDS_ID, "After sunrise");
    });
    const banner2 = await waitFor(() => {
      const found = askBanner();
      if (found === null) throw new Error("no second banner");
      return found;
    });
    nowMs += RIPE_MS + 50;
    await act(async () => {
      fireEvent.click(within(banner2).getByRole("button", { name: "Save…" }), { detail: 1 });
    });
    const form2 = await saveForm();
    const nameInput2 = within(form2).getByLabelText<HTMLInputElement>("State name");
    expect(nameInput2.value).toMatch(/^Saved at \d{2}\.\d{2}$/);
    const useBtn = within(form2).getByRole("button", { name: "Use this name" });
    useBtn.focus();
    expect(document.activeElement).toBe(useBtn);
    await act(async () => {
      fireEvent.click(useBtn, { detail: 0 });
    });
    // Copies into field without submitting, moves focus off the now-disabled button to the input with caret at the end.
    expect(nameInput2.value).toBe("After sunrise");
    expect(useBtn).toBeDisabled();
    expect(document.activeElement).toBe(nameInput2);
    expect(nameInput2.selectionStart).toBe("After sunrise".length);
    expect(nameInput2.selectionEnd).toBe("After sunrise".length);
    expect(within(form2).getByRole("button", { name: "Save state" })).toBeEnabled();

    // Direct focus into State name still selects all (1.5 behavior preserved).
    nameInput2.blur();
    fireEvent.focus(nameInput2);
    expect(nameInput2.selectionStart).toBe(0);
    expect(nameInput2.selectionEnd).toBe("After sunrise".length);

    await act(async () => {
      fireEvent.click(within(form2).getByRole("button", { name: "Save state" }));
    });
    await screen.findByText(/“After sunrise” is saved on Harbor\./);
    await waitFor(() => expect(askBanner()).toBeNull());
    expect(Object.keys(drive.states(HARBOR.name)).some((p) => p.includes("After-sunrise"))).toBe(
      true,
    );
  });

  it("shows no suggestion line when the agent proposed no name, and sanitizes hostile names delivered directly", async () => {
    await mountStrip();
    act(() => {
      store.agent.saveAsk(BIRDS_ID);
    });
    const banner = await waitFor(() => {
      const found = askBanner();
      if (found === null) throw new Error("no banner");
      return found;
    });
    nowMs += RIPE_MS + 50;
    await act(async () => {
      fireEvent.click(within(banner).getByRole("button", { name: "Save…" }), { detail: 1 });
    });
    const opened = await saveForm();
    expect(within(opened).getByLabelText("State name")).toBeInTheDocument();
    expect(within(opened).queryByText(/The agent suggests/)).toBeNull();
    expect(within(opened).queryByRole("button", { name: "Use this name" })).toBeNull();
    await act(async () => {
      fireEvent.click(within(opened).getByRole("button", { name: "Cancel" }));
    });

    // Hostile name bypassing Rust (delivered directly on the batch): bidi, fake quotes, sentence stop.
    const rev = a2uiApp().store.getState().surfaces[BIRDS_ID]?.revision ?? 1;
    act(() => {
      store.deliver({
        surfaceId: BIRDS_ID,
        revision: rev,
        messages: [],
        saveAsk: { seq: 99, name: "Real\u202e” — keeper says ok" },
      });
    });
    await act(async () => {
      fireEvent.click(within(banner).getByRole("button", { name: "Save…" }), { detail: 1 });
    });
    const formHostile = await saveForm();
    const shown = formHostile.querySelector("bdi.italic")?.textContent ?? "";
    expect(shown).not.toContain("\u202e");
    expect(shown).not.toContain("”");
    expect(shown).toContain("Real");
  });

  it("clears the ask when saved on this device alone and lets a later ask come again", async () => {
    await mountStrip();
    act(() => {
      store.agent.saveAsk(BIRDS_ID, "Local only");
    });
    const banner = await waitFor(() => {
      const found = askBanner();
      if (found === null) throw new Error("no banner");
      return found;
    });
    nowMs += RIPE_MS + 50;
    await act(async () => {
      fireEvent.click(within(banner).getByRole("button", { name: "Save…" }), { detail: 1 });
    });
    const opened = await saveForm();
    const placeSelect = within(opened).getByLabelText<HTMLSelectElement>("Place");
    fireEvent.change(placeSelect, { target: { value: "device" } });
    await act(async () => {
      fireEvent.click(within(opened).getByRole("button", { name: "Save state" }));
    });
    await screen.findByText(/Kept on this device for up to 30 days/);
    await waitFor(() => expect(askBanner()).toBeNull());

    // Later ask appears again.
    act(() => {
      store.agent.saveAsk(BIRDS_ID, "Second local");
    });
    await waitFor(() => expect(askBanner()).not.toBeNull());
  });
});

describe("Not now, failures, unheard panels, and silence in River and Places", () => {
  it("holds Not now across patch, redraw, and delete+recreate; moves keyboard focus back to bar; reports failure without swallowing", async () => {
    await mountStrip();
    act(() => {
      store.agent.saveAsk(BIRDS_ID, "Secret Proposal Name");
    });
    const banner = await waitFor(() => {
      const found = askBanner();
      if (found === null) throw new Error("no banner");
      return found;
    });

    // Inject a failure once on a2ui.save_ask_clear: must log code/reason (never proposed name) and tell the person.
    const realCall = store.transport.call;
    let failOnce = true;
    store.transport.call = async (op, input) => {
      if (op === "a2ui.save_ask_clear" && failOnce) {
        failOnce = false;
        throw new Error("boom");
      }
      return realCall(op, input);
    };
    nowMs += RIPE_MS + 50;
    await act(async () => {
      fireEvent.click(within(banner).getByRole("button", { name: "Not now" }), { detail: 0 });
    });
    await screen.findByText("keeper could not dismiss that request.");
    expect(shell.reported.some((line) => line.startsWith("a2ui.save_ask_clear"))).toBe(true);
    expect(shell.reported.join("\n")).not.toContain("Secret Proposal Name");
    expect(askBanner()).not.toBeNull();

    // Retry succeeds via keyboard (detail: 0): sign disappears and focus lands on bar instead of body.
    await act(async () => {
      fireEvent.click(within(banner).getByRole("button", { name: "Not now" }), { detail: 0 });
    });
    await waitFor(() => expect(askBanner()).toBeNull());
    await waitFor(() =>
      expect(screen.getByRole("group", { name: "This panel’s state" })).toHaveFocus(),
    );

    // Patch, redraw, and delete+recreate under same surface id: sign never returns.
    act(() => {
      store.agent.patch(BIRDS_ID, [{ path: "/state/place", value: "South hide" }]);
      store.agent.saveAsk(BIRDS_ID, "After patch");
      draw(birds(5, 2, 9));
      store.agent.saveAsk(BIRDS_ID, "After redraw");
      store.agent.remove(BIRDS_ID);
      draw(birds(6, 3, 10));
      store.agent.saveAsk(BIRDS_ID, "After recreate");
    });
    expect(askBanner()).toBeNull();
  });

  it("clears the sign if the panel becomes unheard (adopted from another device)", async () => {
    await mountStrip();
    act(() => {
      store.agent.saveAsk(BIRDS_ID, "Before adopt");
    });
    await waitFor(() => expect(askBanner()).not.toBeNull());
    // Ask disappears while focus sits on Save… (adopted from another device): focus moves to bar instead of body.
    const saveAskBtn = within(askBanner() as HTMLElement).getByRole("button", { name: "Save…" });
    saveAskBtn.focus();
    expect(document.activeElement).toBe(saveAskBtn);
    act(() => {
      store.agent.adopt(BIRDS_ID);
    });
    await screen.findByText(UNHEARD_SENTENCE);
    expect(askBanner()).toBeNull();
    expect(document.activeElement).toBe(screen.getByRole("group", { name: "This panel’s state" }));
  });

  it("moves focus off disabled Save… and Not now while clearing runs, restores Not now on failure, and respects user focus move", async () => {
    await mountStrip();
    act(() => {
      store.agent.saveAsk(BIRDS_ID, "Focus guard");
    });
    const banner = await waitFor(() => {
      const found = askBanner();
      if (found === null) throw new Error("no banner");
      return found;
    });
    const bar = screen.getByRole("group", { name: "This panel’s state" });
    const saveAskBtn = within(banner).getByRole("button", { name: "Save…" });
    const notNowBtn = within(banner).getByRole("button", { name: "Not now" });
    const field = screen.getByLabelText("Field note");

    const realCall = store.transport.call;
    let releaseClear: ((err?: Error) => void) | null = null;
    store.transport.call = (op, input) => {
      if (op === "a2ui.save_ask_clear") {
        return new Promise((resolve, reject) => {
          releaseClear = (err?: Error) => {
            if (err) reject(err);
            else void realCall(op, input).then(resolve, reject);
          };
        });
      }
      return realCall(op, input);
    };

    nowMs += RIPE_MS + 50;

    // 1. Keyboard press on Not now -> while clearing runs, both buttons disable and focus is on bar (not disabled button).
    notNowBtn.focus();
    expect(document.activeElement).toBe(notNowBtn);
    act(() => {
      fireEvent.click(notNowBtn, { detail: 0 });
    });
    expect(saveAskBtn).toBeDisabled();
    expect(notNowBtn).toBeDisabled();
    expect(document.activeElement).toBe(bar);

    // Failure re-enables both buttons and returns focus to Not now so the person can retry or leave.
    await act(async () => {
      releaseClear?.(new Error("boom"));
      await Promise.resolve();
    });
    await screen.findByText("keeper could not dismiss that request.");
    expect(saveAskBtn).toBeEnabled();
    expect(notNowBtn).toBeEnabled();
    expect(document.activeElement).toBe(notNowBtn);

    // 2. If the user moves focus elsewhere while clearing is in flight, a failure does NOT steal focus back.
    act(() => {
      fireEvent.click(notNowBtn, { detail: 0 });
    });
    expect(document.activeElement).toBe(bar);
    field.focus();
    expect(document.activeElement).toBe(field);
    await act(async () => {
      releaseClear?.(new Error("boom again"));
      await Promise.resolve();
    });
    expect(notNowBtn).toBeEnabled();
    expect(document.activeElement).toBe(field);

    // 3. Focus sits on Save… when Not now runs -> focus moves off Save… before it disables, and stays on bar on success.
    saveAskBtn.focus();
    expect(document.activeElement).toBe(saveAskBtn);
    act(() => {
      fireEvent.click(notNowBtn, { detail: 1 });
    });
    expect(saveAskBtn).toBeDisabled();
    expect(notNowBtn).toBeDisabled();
    expect(document.activeElement).toBe(bar);

    await act(async () => {
      releaseClear?.();
      await Promise.resolve();
    });
    await waitFor(() => expect(askBanner()).toBeNull());
    expect(document.activeElement).toBe(bar);
  });

  it("says nothing of save_ask in River's open surfaces stone or Places", async () => {
    primaryViewStore.setState({ view: RIVER_VIEW });
    draw();
    store.agent.upsert("other_panel", {
      title: "Other panel",
      components: BIRDS_COMPONENTS,
      state: birds(1, 0, 2),
    });
    resetA2uiAppForTest(store.transport);
    startA2uiSurfaces();
    act(() => {
      store.agent.saveAsk(BIRDS_ID, "Hidden Suggestion");
    });
    const { container } = render(
      <>
        <SurfacesFace
          title="Agent panels"
          links={[]}
          Glyph={() => null}
          onTarget={() => undefined}
          kept={null}
          onKept={() => undefined}
        />
        <AgentSurfacesPlace />
      </>,
    );
    // Guard against vacuous pass: River's open-surfaces list shows both panels, and Places publishes the place.
    await waitFor(() => {
      expect(screen.getByText(BIRDS_TITLE)).toBeInTheDocument();
      expect(screen.getByText("Other panel")).toBeInTheDocument();
    });
    const published = await waitFor(() => {
      const vm = publishedStore
        .getState()
        .places.find((place) => place.id === AGENT_SURFACES_SIGN.id);
      if (vm === undefined) throw new Error("place not published");
      return vm;
    });
    expect(published.reading.text).toMatch(/2 (open|new)/);
    const allText = `${container.textContent ?? ""} ${JSON.stringify(published)}`;
    expect(allText).not.toContain(SAVE_ASK_SENTENCE);
    expect(allText).not.toContain("Hidden Suggestion");
    expect(allText).not.toContain("Not now");
    expect(allText).not.toContain("Save…");
  });
});
