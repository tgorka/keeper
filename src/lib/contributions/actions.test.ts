/**
 * A contributed action reaches its handler through the one dispatch the
 * palette, the cheat sheet and the native menu share (story 124.1-AC9):
 * `dispatchPaletteAction` consults `contributedActionHandlers` after keeper's
 * own map, and an id bound in neither still warns and does nothing.
 */
import { afterEach, describe, expect, it, vi } from "vitest";

// Dispatch must be assertable without a backend: every IPC call is a stub.
vi.mock("@/lib/ipc/client", async (importOriginal) => {
  const actual = await importOriginal<Record<string, unknown>>();
  return Object.fromEntries(
    Object.entries(actual).map(([name, value]) => [
      name,
      typeof value === "function" ? vi.fn() : value,
    ]),
  );
});

import { dispatchPaletteAction, paletteActionHandlers } from "@/components/command-palette/actions";
import { contributedActionHandlers } from "@/lib/contributions/actions";

const CONTRIBUTED = "fixture-module-do-something";
const CHAT = { accountId: "acc", roomId: "!room:x" };

afterEach(() => {
  delete contributedActionHandlers[CONTRIBUTED];
  vi.restoreAllMocks();
});

describe("contributed actions (124.1-AC9)", () => {
  it("holds the modules' own actions and no other", () => {
    expect(Object.keys(contributedActionHandlers)).toEqual([
      "a2ui-save-state",
      "a2ui-saved-states",
    ]);
  });

  it("dispatches a contributed id to the handler bound in contributions/actions.ts", async () => {
    const handler = vi.fn();
    contributedActionHandlers[CONTRIBUTED] = handler;
    expect(paletteActionHandlers[CONTRIBUTED]).toBeUndefined();

    await dispatchPaletteAction(CONTRIBUTED, CHAT);

    expect(handler).toHaveBeenCalledTimes(1);
    expect(handler).toHaveBeenCalledWith(CHAT);
  });

  it("keeps keeper's own handler first when a contributed binding shares its id", async () => {
    const own = vi.spyOn(paletteActionHandlers, "open-inbox");
    const contributed = vi.fn();
    contributedActionHandlers["open-inbox"] = contributed;
    try {
      await dispatchPaletteAction("open-inbox", null);
      expect(own).toHaveBeenCalledTimes(1);
      expect(contributed).not.toHaveBeenCalled();
    } finally {
      delete contributedActionHandlers["open-inbox"];
    }
  });

  it("warns and does nothing for an id bound nowhere", async () => {
    const warn = vi.spyOn(console, "warn").mockImplementation(() => {});

    await dispatchPaletteAction(CONTRIBUTED, null);

    expect(warn).toHaveBeenCalledWith(`command-palette: no handler for action "${CONTRIBUTED}"`);
  });
});
