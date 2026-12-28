/** `Compare` on a file in two versions: the file and its copy, line by line, in the frame a conflict of two sources has (D-95). */
import { cleanup, render, screen, waitFor } from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";
import { type CoreClient, resetCoreClientForTest } from "@/lib/core";
import type { CompareAnswer, FileVersion } from "@/lib/core/gen/operations";
import { SyncOpen } from "./sync-open";
import { PAIR_NOT_READ, PAIR_UNREACHABLE } from "./two-versions-open";
import { pairId } from "./version-pair";

vi.mock("@/lib/ipc/client", async (original) => ({
  ...(await original<typeof import("@/lib/ipc/client")>()),
  connectionsSubscribe: vi.fn(async () => "c1"),
  connectionsUnsubscribe: vi.fn(async () => undefined),
  frontendErrorReport: vi.fn(async () => undefined),
}));

const PAIR = {
  domain: "alpha",
  kept: { path: "plans/week 1.md", entryId: "e1" },
  copy: { path: "plans/week 1.sync-conflict-20261221-101500-ana.9f8e7d6c.md", entryId: "e2" },
  from: "The version from Ana's Mac",
};
const version = (revision: string, by: string): FileVersion => ({
  revision,
  event_id: `ev-${revision}`,
  at_ms: Date.UTC(2026, 11, 21, 12),
  by,
  origin: "human",
  change: "changed",
  size: 40,
  content_id: `sha256:${revision.padStart(64, "0")}`,
});
const ends = { lines: "lf", last: true } as const;
const ANSWER = {
  from: version("7", "ana"),
  to: version("3", "bea"),
  text: {
    added: 1,
    removed: 2,
    cut: false,
    from_ends: ends,
    to_ends: ends,
    parts: [
      {
        from_line: 5,
        to_line: 5,
        lines: [
          { change: "removed", text: "Paint the boat." },
          { change: "added", text: "Paint the boat house." },
        ],
      },
    ],
  },
} as unknown as CompareAnswer;

const calls: [string, unknown][] = [];
const answers = (versions: (entry: string) => unknown) =>
  resetCoreClientForTest({
    call: async (operation: string, input: { entry?: string }) => {
      calls.push([operation, input]);
      if (operation === "app.domains")
        return { domains: [{ domain: "alpha", server: "https://hq.example" }] };
      if (operation === "files.versions") return versions(input.entry ?? "");
      return ANSWER;
    },
  } as unknown as CoreClient);
const opens = () =>
  render(
    <SyncOpen opened={{ module: "sync", id: pairId(PAIR), title: "Week 1" }} {...({} as never)} />,
  );

afterEach(() => {
  cleanup();
  calls.length = 0;
  resetCoreClientForTest();
});

describe("a file and its copy", () => {
  it("are compared by the newest content of each, and said to be whose", async () => {
    answers((entry) => ({ newest: entry === "e1" ? "7" : "3", versions: [] }));
    opens();
    expect(
      await screen.findByText("2 lines only in the file (−), 1 line only in the copy (+)."),
    ).toBeVisible();
    expect(calls[calls.length - 1]).toEqual([
      "files.compare",
      {
        target: { server: "https://hq.example", domain: "alpha" },
        entry: "e1",
        from: "7",
        to: "3",
        to_entry: "e2",
      },
    ]);
    expect(screen.getByText(/^Kept its name\. Changed .* by ana$/)).toBeVisible();
    expect(screen.getByText(/^The version from Ana's Mac\. Changed .* by bea$/)).toBeVisible();
    expect(screen.getByText("Only in the copy:")).toBeInTheDocument();
    // Each is read whole as well, and nothing is chosen here.
    expect(screen.getAllByRole("button").map((one) => one.textContent)).toEqual([
      "Read the file",
      "Read the copy",
    ]);
  });

  it.each([
    ["the server is away", { code: "UNAVAILABLE", reason: "offline" }, PAIR_UNREACHABLE],
    ["one of them is gone", { code: "NOT_FOUND", reason: "not_found" }, PAIR_NOT_READ],
  ])("say so where %s", async (_, refusal, said) => {
    answers(() => {
      throw { ...refusal, message: "", retryable: false };
    });
    opens();
    await waitFor(() => expect(screen.getByRole("alert")).toHaveTextContent(said));
  });
});
