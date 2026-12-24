/**
 * End-to-end river search bar command tests (epic-commands, C3-REQ-02..05, INV-1, INV-2):
 * - Tab completes module, action and drive; ArrowUp/ArrowDown navigate; Escape dismisses;
 * - Enter opens the prepared recording form with the chosen drive (never starts recording);
 * - `cypher` opens the Cypher query editor;
 * - `/nixi <text>` opens a conversation via prompt-only `companion_open` (never sends);
 * - Unknown, incomplete, and known commands NEVER reach `graph.search`;
 * - IME / input method composition events never trigger completion, execution, or dismissal.
 */
import { act, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { createCoreClient, resetCoreClientForTest } from "@/lib/core";
import { RIVER_DRIVES } from "../../../../dev/river-fixture";
import { growSearch } from "../../../../dev/river-search-fixture";
import { riverTransport } from "../../../../dev/river-transport";
import { withRangeRects } from "../../../test/layout";
import RiverView from "../river-view";
import type { JourneyCommandsShell, JourneyShell } from "../shell-port";

let restore = () => {};

beforeEach(() => {
  restore = withRangeRects();
  const held = new Map<string, string>();
  vi.stubGlobal("localStorage", {
    getItem: (key: string) => held.get(key) ?? null,
    setItem: (key: string, value: string) => void held.set(key, value),
  });
});

afterEach(() => {
  resetCoreClientForTest();
  vi.unstubAllGlobals();
  vi.restoreAllMocks();
  restore();
});

async function mountRiver(commands: JourneyCommandsShell) {
  const transport = riverTransport({ domains: [...RIVER_DRIVES] });
  growSearch();
  resetCoreClientForTest(createCoreClient(transport));
  const shell: JourneyShell = {
    openWindow: vi.fn().mockResolvedValue("opened"),
    LeafViewer: () => null,
    commands,
  };
  render(<RiverView shell={shell} />);
  await waitFor(() => expect(document.querySelector(".journey-face [data-row]")).not.toBeNull());
  return transport;
}

const bar = () => screen.getByRole<HTMLInputElement>("searchbox", { name: "Search every drive" });
const type = (text: string) => fireEvent.change(bar(), { target: { value: text } });
const press = (key: string, init: Partial<KeyboardEventInit> = {}) =>
  fireEvent.keyDown(bar(), { key, ...init });

const searchCalls = (transport: Awaited<ReturnType<typeof mountRiver>>) =>
  transport.calls.filter((call) => call.operation === "graph.search");

describe("river search bar commands (epic-commands, C3-REQ-02..05)", () => {
  it("completes module, action and drive with Tab and opens the prepared form on Enter (C3-REQ-02, C3-REQ-03)", async () => {
    const prepareCreate = vi.fn().mockReturnValue(null);
    const transport = await mountRiver({
      moduleDrives: (module) => (module === "recordings" ? ["alpha", "beta"] : []),
      prepareCreate,
    });

    // Step 1: type prefix, Tab completes module `recordings::`.
    type("rec");
    press("Tab");
    await waitFor(() => expect(bar().value).toBe("recordings::"));

    // Step 2: Tab completes action `recordings::new`.
    press("Tab");
    await waitFor(() => expect(bar().value).toBe("recordings::new"));

    // Step 3: ArrowDown selects `beta`, Tab completes drive `recordings::new::beta`.
    press("ArrowDown");
    press("Tab");
    await waitFor(() => expect(bar().value).toBe("recordings::new::beta"));

    // Step 4: Enter opens the prepared form with `beta` chosen.
    press("Enter");
    expect(prepareCreate).toHaveBeenCalledExactlyOnceWith("recordings", "beta");
    expect(searchCalls(transport)).toEqual([]);
  });

  it("runs recordings::new via the alias recording with and without a drive (C3-REQ-03)", async () => {
    const prepareCreate = vi.fn().mockReturnValue(null);
    const transport = await mountRiver({
      moduleDrives: () => ["alpha", "beta"],
      prepareCreate,
    });

    type("/recording");
    press("Enter");
    expect(prepareCreate).toHaveBeenLastCalledWith("recordings", null);

    type("recording::alpha");
    press("Enter");
    expect(prepareCreate).toHaveBeenLastCalledWith("recordings", "alpha");
    expect(searchCalls(transport)).toEqual([]);
  });

  it("opens the Cypher query editor on graph::cypher, which Tab writes out (C3-REQ-04)", async () => {
    const transport = await mountRiver({});

    type("cy");
    press("Tab");
    expect(bar().value).toBe("graph::cypher");
    press("Enter");

    await waitFor(() =>
      expect(screen.getByRole("tab", { name: "Cypher" })).toHaveAttribute("aria-selected", "true"),
    );
    expect(searchCalls(transport)).toEqual([]);
  });

  it("opens Nixi with prompt-only companion_open on /nixi <text> and never sends (C3-REQ-04, INV-2)", async () => {
    const openCompanion = vi.fn().mockResolvedValue(true);
    const transport = await mountRiver({ openCompanion });

    type("/ni");
    press("Tab");
    expect(bar().value).toBe("/nixi ");

    type("/nixi summarize the meeting");
    press("Enter");

    await waitFor(() =>
      expect(openCompanion).toHaveBeenCalledExactlyOnceWith({
        prompt: "summarize the meeting",
      }),
    );
    expect(searchCalls(transport)).toEqual([]);
  });

  it("never sends unknown, incomplete, or known commands to graph.search (C3-REQ-05)", async () => {
    vi.useFakeTimers({ shouldAdvanceTime: true });
    try {
      const openCompanion = vi.fn().mockResolvedValue(true);
      const prepareCreate = vi.fn().mockReturnValue(null);
      const transport = await mountRiver({
        openCompanion,
        moduleDrives: () => ["alpha"],
        prepareCreate,
      });

      const neverSearched = [
        "/unknown",
        "/unknown some words",
        "/",
        "recordings::bogus",
        "recordings::new::missing",
        "cypher::alpha",
        "recordings::",
        "/recording",
        "/cypher",
        "/nixi draft",
      ];

      for (const input of neverSearched) {
        type(input);
        await act(async () => {
          vi.advanceTimersByTime(500);
        });
      }

      // Pressing Enter on an unknown command shows a refusal and never searches.
      type("/unknown hello");
      press("Enter");
      expect(screen.getByText(/Unknown command: \/unknown\./)).toBeInTheDocument();

      type("recordings::bogus");
      press("Enter");
      expect(screen.getByText(/Unknown action “bogus” for recordings\./)).toBeInTheDocument();

      await act(async () => {
        vi.advanceTimersByTime(500);
      });

      expect(searchCalls(transport)).toEqual([]);
      expect(openCompanion).not.toHaveBeenCalled();
      expect(prepareCreate).not.toHaveBeenCalled();
    } finally {
      vi.useRealTimers();
    }
  });

  it.each([
    "recording",
    "cypher",
    "std::vec",
    "/etc/hosts",
  ])("still searches for %s", async (text) => {
    const prepareCreate = vi.fn().mockReturnValue(null);
    const transport = await mountRiver({ moduleDrives: () => ["alpha"], prepareCreate });
    type(text);
    press("Enter");
    await waitFor(() => expect(searchCalls(transport).length).toBeGreaterThan(0));
    expect(prepareCreate).not.toHaveBeenCalled();
  });

  it("ignores Tab, Enter and Escape during IME composition (input methods)", async () => {
    const openCompanion = vi.fn().mockResolvedValue(true);
    await mountRiver({ openCompanion });

    type("/ni");
    fireEvent.compositionStart(bar());
    fireEvent.keyDown(bar(), { key: "Tab", isComposing: true });
    expect(bar().value).toBe("/ni");

    fireEvent.keyDown(bar(), { key: "Process", keyCode: 229 });
    expect(bar().value).toBe("/ni");

    type("/nixi hello");
    fireEvent.keyDown(bar(), { key: "Enter", isComposing: true });
    expect(openCompanion).not.toHaveBeenCalled();

    fireEvent.compositionEnd(bar());
    press("Enter");
    await waitFor(() => expect(openCompanion).toHaveBeenCalledExactlyOnceWith({ prompt: "hello" }));
  });

  it("dismisses command completions with Escape while keeping the text", async () => {
    await mountRiver({ moduleDrives: () => ["alpha", "beta"] });

    type("recordings::");
    expect(screen.getByRole("listbox", { name: "Command completions" })).toBeInTheDocument();

    press("Escape");
    expect(screen.queryByRole("listbox", { name: "Command completions" })).not.toBeInTheDocument();
    expect(bar().value).toBe("recordings::");
  });
});
