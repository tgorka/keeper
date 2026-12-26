/**
 * Both texts of a file that was changed on two sides (graph-modules E12 S4, D-95) against a stand-in for
 * `files.compare`: they are compared by the one comparison there is, a sheet by its facts, and a choice is
 * sent once, said while it waits and offered again with the run's sentence when it settled nothing.
 */
import { act, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { type CoreClient, resetCoreClientForTest } from "@/lib/core";
import type { CompareAnswer, FileVersion } from "@/lib/core/gen/operations";
import { filesReadonlyGet, filesReadonlyText } from "@/lib/ipc/client";
import type { ConnectionFindVm } from "@/lib/ipc/gen/ConnectionFindVm";
import { chosenFixture, conflictFixture } from "@/test/connections-fixture";
import {
  BOTH_UNREACHABLE,
  COMPARE_LABEL,
  KEEP_LABEL,
  NO_OUTSIDE_SENTENCE,
  NOT_SENT,
  OPEN_ORIGINAL_LABEL,
  OutsideConflict,
  type OutsideConflictProps,
  READ_LABEL,
} from "./outside-conflict";

vi.mock("@/lib/ipc/client", async (importOriginal) => ({
  ...(await importOriginal<typeof import("@/lib/ipc/client")>()),
  filesReadonlyGet: vi.fn(async () => undefined),
  filesReadonlyText: vi.fn(),
}));

const TARGET = { server: "https://hq.example", domain: "alpha" };
const version = (revision: string, more: Partial<FileVersion> = {}): FileVersion => ({
  revision,
  event_id: `ev-${revision}`,
  at_ms: Date.UTC(2026, 11, 23, 12),
  by: "ana",
  origin: "human",
  change: "changed",
  size: 2_048,
  content_id: `sha256:${revision.padStart(64, "0")}`,
  ...more,
});
const HERE = version("4");
const OUTSIDE = version("1", { by: "connection-alpha", origin: "tool", size: 4_096 });
const ends = { lines: "lf", last: true } as const;
const TEXTS = {
  from: HERE,
  to: OUTSIDE,
  text: {
    added: 2,
    removed: 1,
    cut: false,
    from_ends: ends,
    to_ends: ends,
    parts: [
      {
        from_line: 3,
        to_line: 3,
        lines: [
          { change: "same", text: "Dig the pond." },
          { change: "removed", text: "Plant tulips." },
          { change: "added", text: "Plant lilies." },
          { change: "added", text: "Rest." },
        ],
      },
    ],
  },
} as unknown as CompareAnswer;

let calls: { operation: string; input: Record<string, unknown> }[];
let answer: () => unknown;
const keep = vi.fn<NonNullable<OutsideConflictProps["keep"]>>();

beforeEach(() => {
  calls = [];
  answer = () => TEXTS;
  keep.mockReset().mockResolvedValue(null);
  vi.mocked(filesReadonlyText).mockReset().mockResolvedValue({ text: "# Whole", truncated: false });
  vi.mocked(filesReadonlyGet).mockClear();
  resetCoreClientForTest({
    async call(operation: string, input: Record<string, unknown>) {
      calls.push({ operation, input });
      return operation === "app.domains" ? { domains: [TARGET] } : answer();
    },
    watch: () => ({ started: Promise.resolve(), stop() {} }),
    describe: () => Promise.reject(new Error("not in this test")),
  } as unknown as CoreClient);
});
afterEach(() => resetCoreClientForTest());

const props = (
  conflict: ConnectionFindVm,
  more: Partial<OutsideConflictProps> = {},
): OutsideConflictProps => ({
  domain: "alpha",
  provider: "google",
  conflict,
  name: "Plan.md",
  kind: "file",
  keep,
  ...more,
});
const button = (name: string) => screen.getByRole("button", { name });

describe("both texts (E12-REQ-12)", () => {
  it("are only read where no choice is to be made", async () => {
    render(<OutsideConflict {...props(conflictFixture())} keep={undefined} />);
    expect(await screen.findByText("Plant tulips.")).toBeVisible();
    expect(screen.queryByRole("button", { name: /^Keep / })).toBeNull();
  });

  it("are compared line by line, each line said to stand here or outside", async () => {
    render(<OutsideConflict {...props(conflictFixture())} />);
    expect(
      await screen.findByText("1 line only here (−), 2 lines only outside (+)."),
    ).toBeVisible();
    expect(screen.getByText("From line 3 here, line 3 outside")).toBeVisible();
    expect(screen.getByText("Plant tulips.").textContent).toBe("Only here: Plant tulips.");
    expect(screen.getByText("Plant lilies.").textContent).toBe("Only outside: Plant lilies.");
    expect(calls.map(({ operation }) => operation)).toEqual(["app.domains", "files.compare"]);
    expect(calls[1].input).toEqual({
      target: TARGET,
      entry: "e-plan",
      from: "4",
      to: "1",
      to_entry: "e-plan-outside",
    });
  });

  it("are read whole, each under its own entry, and compared again", async () => {
    render(<OutsideConflict {...props(conflictFixture(), { server: TARGET.server })} />);
    fireEvent.click(await screen.findByRole("button", { name: READ_LABEL.outside }));
    await waitFor(() =>
      expect(filesReadonlyText).toHaveBeenCalledWith("alpha", "e-plan-outside", OUTSIDE.content_id),
    );
    fireEvent.click(button(READ_LABEL.here));
    await waitFor(() =>
      expect(filesReadonlyText).toHaveBeenLastCalledWith("alpha", "e-plan", HERE.content_id),
    );
    fireEvent.click(button(COMPARE_LABEL));
    expect(screen.getByText("Dig the pond.")).toBeVisible();
    // Nothing is written by reading: the one operation asked is the comparison.
    expect(calls.map(({ operation }) => operation)).toEqual(["files.compare"]);
  });

  it("of a sheet are told by their size and time, with a way to open each", async () => {
    answer = () => ({ from: HERE, to: OUTSIDE, not_compared: "not_text" });
    const sheet = conflictFixture({}, { path: "Money.xlsx" });
    render(<OutsideConflict {...props(sheet, { name: "Money.xlsx" })} />);
    const table = await screen.findByRole("table");
    const heads = within(table).getAllByRole("columnheader");
    expect(heads.map((head) => head.textContent)).toEqual(["What", "Here", "Outside"]);
    expect(within(table).getByRole("row", { name: /Size/ })).toHaveTextContent("2.0 kB4.0 kB");
    expect(within(table).getByRole("row", { name: /Time/ })).toBeVisible();
    expect(button(READ_LABEL.here)).toBeEnabled();
    expect(button(READ_LABEL.outside)).toBeEnabled();
  });

  it("say so where the outside one is not here, or the server is not reached", async () => {
    const original = vi.fn();
    const alone = conflictFixture({ outside: null, keeps: ["outside"] }, { kind: "changed_here" });
    const { unmount } = render(<OutsideConflict {...props(alone, { onOriginal: original })} />);
    expect(screen.getByText(NO_OUTSIDE_SENTENCE)).toBeVisible();
    expect(screen.queryByRole("button", { name: KEEP_LABEL.here })).toBeNull();
    fireEvent.click(button(OPEN_ORIGINAL_LABEL));
    expect(original).toHaveBeenCalledOnce();
    expect(calls).toEqual([]);
    unmount();

    answer = () => {
      throw { code: "UNAVAILABLE", reason: "offline", message: "", retryable: true };
    };
    render(<OutsideConflict {...props(conflictFixture())} />);
    expect(await screen.findByText(BOTH_UNREACHABLE)).toBeVisible();
    // Whether to choose without having read them is the person's to say.
    expect(button(KEEP_LABEL.outside)).toBeEnabled();
  });
});

describe("the choice (E12-REQ-13)", () => {
  it("is sent once, and until its run ends it says to whom", async () => {
    let sent: (why: string | null) => void = () => {};
    keep.mockImplementation(() => new Promise((resolve) => (sent = resolve)));
    const { rerender } = render(<OutsideConflict {...props(conflictFixture())} />);
    await screen.findByText("Dig the pond.");
    fireEvent.click(button(KEEP_LABEL.outside));
    fireEvent.click(button(KEEP_LABEL.outside));
    fireEvent.click(button(KEEP_LABEL.here));
    expect(keep.mock.calls).toEqual([["outside"]]);
    await act(async () => sent(null));

    rerender(<OutsideConflict {...props(conflictFixture(chosenFixture()))} />);
    expect(screen.getByRole("status")).toHaveTextContent(
      "You keep the outside one: sent to runner-1, which has not started it.",
    );
    for (const label of Object.values(KEEP_LABEL)) {
      expect(screen.queryByRole("button", { name: label })).toBeNull();
    }
    // Both can still be read meanwhile.
    expect(screen.getByText("Plant lilies.")).toBeVisible();
  });

  it("is there again with the run's sentence once that failed", async () => {
    const again = "The run failed. The source did not answer.";
    render(<OutsideConflict {...props(conflictFixture({ again }))} />);
    await screen.findByText("Dig the pond.");
    expect(screen.getByRole("alert")).toHaveTextContent(again);
    fireEvent.click(button(KEEP_LABEL.here));
    await waitFor(() => expect(keep).toHaveBeenCalledWith("here"));
  });

  it("says why it was not sent", async () => {
    const why = "Only an editor of this drive can start a run.";
    keep.mockResolvedValueOnce(why).mockRejectedValueOnce("no answer");
    render(<OutsideConflict {...props(conflictFixture())} />);
    await screen.findByText("Dig the pond.");
    fireEvent.click(button(KEEP_LABEL.here));
    expect(await screen.findByRole("alert")).toHaveTextContent(why);
    fireEvent.click(button(KEEP_LABEL.here));
    await waitFor(() => expect(screen.getByRole("alert")).toHaveTextContent(NOT_SENT));
  });

  it("waits while the file has text that was not saved", async () => {
    const off = "Save your changes first.";
    render(<OutsideConflict {...props(conflictFixture(), { off })} />);
    await screen.findByText("Dig the pond.");
    expect(button(KEEP_LABEL.outside)).toBeDisabled();
    expect(button(KEEP_LABEL.outside)).toHaveAccessibleDescription(off);
  });
});
