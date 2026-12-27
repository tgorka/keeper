/**
 * What the Companion place says on the map, with the real toast (companion E01 S6): why a
 * conversation was not opened, in keeper's own sentence, and what was done with one, with a way back.
 */
import { act, cleanup, fireEvent, render, screen } from "@testing-library/react";
import { toast } from "sonner";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

vi.mock("@/lib/ipc/client", async (original) => ({
  ...(await original<typeof import("@/lib/ipc/client")>()),
  companionOpen: vi.fn(async () => true),
  filesReadonlyRoots: vi.fn(async () => []),
  frontendErrorReport: vi.fn(async () => undefined),
  wireSettingsGet: vi.fn(async () => ({ companion: true, lockHolder: null })),
}));

import { Toaster } from "@/components/ui/sonner";
import { UNDO_MS } from "@/lib/companion-rows";
import { type CoreClient, resetCoreClientForTest } from "@/lib/core";
import { companionOpen, frontendErrorReport } from "@/lib/ipc/client";
import type { OrganizeInput } from "@/lib/ipc/gen/OrganizeInput";
import { resetCompanionForTest } from "@/lib/stores/companion";
import { companionFake } from "../../../dev/companion-fixture";
import { CompanionPlace } from "./companion";
import { publishedStore, showPlaces } from "./published";

const later = (ms = 0) => act(() => vi.advanceTimersByTimeAsync(ms));
const rowOf = (title: string) =>
  publishedStore
    .getState()
    .places.find(({ id }) => id === "companion")
    ?.face.rows.find((row) => row.title === title);

let organized: OrganizeInput[] = [];
let refuse: Partial<Record<OrganizeInput["change"], unknown>> = {};

/** Press `id` on the row called `title`, and hear what it answers. */
const press = async (title: string, id: string) => {
  await act(async () => {
    await rowOf(title)
      ?.acts?.find((one) => one.id === id)
      ?.run();
  });
  await later(50);
};
const undo = async () => {
  fireEvent.click(screen.getByRole("button", { name: "Undo" }));
  await later(500);
};

beforeEach(async () => {
  vi.useFakeTimers();
  organized = [];
  refuse = {};
  resetCompanionForTest();
  const companion = companionFake("on", Date.now());
  resetCoreClientForTest({
    call: async (operation: string, input: unknown) => {
      if (operation === "app.domains") return { domains: [] };
      if (operation === "companion.organize") {
        const asked = input as OrganizeInput;
        organized.push(asked);
        if (refuse[asked.change] !== undefined) throw refuse[asked.change];
      }
      return await companion.call(operation, input);
    },
    watch: () => ({ started: Promise.resolve(), stop() {} }),
  } as unknown as CoreClient);
  render(
    <>
      <Toaster />
      <CompanionPlace />
    </>,
  );
  act(() => showPlaces(["companion"]));
  await later();
});
afterEach(async () => {
  // What one test was told is gone before the next.
  act(() => void toast.dismiss());
  await later(1_000);
  cleanup();
  act(() => showPlaces([]));
  resetCompanionForTest();
  resetCoreClientForTest();
  vi.mocked(frontendErrorReport).mockClear();
  vi.useRealTimers();
});

describe("a conversation that was not opened", () => {
  it("says keeper's own sentence, and the log says which refusal it was", async () => {
    const sentence = "The companion server holds no such conversation.";
    vi.mocked(companionOpen).mockRejectedValueOnce({
      code: "NOT_FOUND",
      reason: "unknown_thread",
      message: sentence,
      retryable: false,
    });
    const target = rowOf("Move the opening dates")?.target;
    if (target?.to === "elsewhere") target.run();
    await later(50);
    expect(screen.getByText(sentence)).toBeVisible();
    expect(vi.mocked(frontendErrorReport).mock.calls[0].slice(0, 2)).toEqual([
      "places.companion.open",
      "CoreError NOT_FOUND unknown_thread",
    ]);
  });
});

describe("what was done with a conversation", () => {
  it("is said for eight seconds with a way back", async () => {
    await press("Move the opening dates", "archive");
    expect(rowOf("Move the opening dates")).toBeUndefined();
    expect(screen.getByText("Archived “Move the opening dates”.")).toBeVisible();
    await later(UNDO_MS - 500);
    expect(screen.getByRole("button", { name: "Undo" })).toBeVisible();
    await undo();
    expect(rowOf("Move the opening dates")).toBeDefined();
    expect(screen.queryByText(/^Archived/)).toBeNull();
    expect(organized.map(({ change }) => change)).toEqual(["archive", "unarchive"]);

    await press("Move the opening dates", "settle");
    expect(screen.getByText("Settled “Move the opening dates”.")).toBeVisible();
    await later(UNDO_MS + 1_000);
    expect(screen.queryByRole("button", { name: "Undo" })).toBeNull();
    expect(rowOf("Move the opening dates")).toBeUndefined();
  });

  it("gives back the pin and the snooze that settling takes away", async () => {
    await press("Import last year's sailings", "pin");
    expect(screen.queryByRole("button", { name: "Undo" })).toBeNull();
    await press("Import last year's sailings", "settle");
    await undo();
    expect(rowOf("Import last year's sailings")?.detail).toMatch(/Pinned$/);

    const snoozed = rowOf("Winter timetable")?.detail;
    expect(snoozed).toMatch(/^Snoozed until/);
    await press("Winter timetable", "settle");
    await undo();
    expect(rowOf("Winter timetable")?.detail).toBe(snoozed);
  });

  it("says why it could not be taken back, and offers no way back from what is no longer so", async () => {
    refuse = {
      unarchive: {
        code: "REFUSED",
        reason: "companion_refused",
        message: "It is not archived.",
        retryable: false,
      },
    };
    await press("Move the opening dates", "archive");
    await undo();
    expect(screen.getByText("It is not archived.")).toBeVisible();

    await press("Signs for the north pier", "settle");
    act(() =>
      publishedStore
        .getState()
        .places.find(({ id }) => id === "companion")
        ?.face.choices?.[0].choose("settled"),
    );
    await later();
    await press("Signs for the north pier", "unsettle");
    await later(500);
    expect(screen.queryByRole("button", { name: "Undo" })).toBeNull();
  });
});
