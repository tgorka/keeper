/** `Compare` on a file in two versions: the file and its copy, line by line, in the frame a conflict of two sources has (D-95). */
import { cleanup, render, screen, waitFor } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { type CoreClient, coreClient, resetCoreClientForTest } from "@/lib/core";
import type { CompareAnswer, FileVersion } from "@/lib/core/gen/operations";
import { filesReadonlyList } from "@/lib/ipc/client";
import type { ReadOnlyEntryVm } from "@/lib/ipc/gen/ReadOnlyEntryVm";
import { versionThere } from "@/test/drives-sync-fixture";
import { SyncOpen } from "./sync-open";
import { PAIR_NOT_READ, PAIR_UNREACHABLE, PAIR_WENT, PAIR_WORDS } from "./two-versions-open";
import { NEWEST_NOT_READ, NOT_HERE_NOT_READ, pairId } from "./version-pair";

vi.mock("@/lib/ipc/client", async (original) => ({
  ...(await original<typeof import("@/lib/ipc/client")>()),
  connectionsSubscribe: vi.fn(async () => "c1"),
  connectionsUnsubscribe: vi.fn(async () => undefined),
  frontendErrorReport: vi.fn(async () => undefined),
  filesReadonlyList: vi.fn(),
}));

const PAIR = {
  domain: "alpha",
  drive: "main",
  kept: { path: "plans/week 1.md", id: "e1" },
  copy: { path: "plans/week 1.sync-conflict-20261221-101500-ana.9f8e7d6c.md", id: "e2" },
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
    <SyncOpen
      module="sync"
      space="viewer"
      settings={[]}
      at={[]}
      opened={{ module: "sync", id: pairId(PAIR), title: "Week 1" }}
    />,
  );

const KEPT = versionThere(PAIR.kept.path, { id: "e1" }).entry;
const COPY = versionThere(PAIR.copy.path, { id: "e2" }).entry;
/** What their folder has as they are opened. */
const lie = (...entries: ReadOnlyEntryVm[]) =>
  vi.mocked(filesReadonlyList).mockResolvedValue({ entries } as never);
const compared = () => calls.some(([operation]) => operation === "files.compare");

beforeEach(() => void lie(KEPT, COPY));
afterEach(() => {
  cleanup();
  calls.length = 0;
  resetCoreClientForTest();
});

describe("a file and its copy", () => {
  it("are compared by the newest content of each, and said to be whose, also of a private note", async () => {
    // What is private reaches no model: the person at their own screen reads it.
    lie({ ...KEPT, tags: ["private"] }, COPY);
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

  it.each<[string, ReadOnlyEntryVm[], string]>([
    ["one of them went since its row was read", [KEPT], PAIR_WENT],
    [
      "one is not on this device",
      [KEPT, { ...COPY, local: { ...COPY.local, state: { kind: "virtual" } } }],
      NOT_HERE_NOT_READ,
    ],
    // The question for the newest revision has just brought word of it.
    ["the newest text of one has not come yet", [KEPT, { ...COPY, behind: "2" }], NEWEST_NOT_READ],
  ])("are not read where %s", async (_, entries, said) => {
    answers(() => ({ newest: "1", versions: [] }));
    lie(...entries);
    opens();
    await waitFor(() => expect(screen.getByRole("alert")).toHaveTextContent(said));
    expect(compared()).toBe(false);
  });

  it("are said to be compared meanwhile, for nothing is brought", async () => {
    answers(() => ({ newest: "1", versions: [] }));
    let compare = (_: unknown) => {};
    const waits = new Promise((done) => {
      compare = done;
    });
    const { call } = coreClient();
    resetCoreClientForTest({
      call: async (operation: string, input: never) => {
        if (operation === "files.compare") await waits;
        return call(operation as never, input);
      },
    } as unknown as CoreClient);
    opens();
    expect(await screen.findByText(PAIR_WORDS.reading)).toHaveRole("status");
    expect(document.body).not.toHaveTextContent(/bringing/i);
    compare(null);
    expect(await screen.findByText(/only in the copy/)).toBeVisible();
  });

  it.each([
    ["the server is away", { code: "UNAVAILABLE", reason: "offline" }, PAIR_UNREACHABLE],
    ["one of them has no history", { code: "NOT_FOUND", reason: "not_found" }, PAIR_NOT_READ],
  ])("say so where %s", async (_, refusal, said) => {
    answers(() => {
      throw { ...refusal, message: "", retryable: false };
    });
    opens();
    await waitFor(() => expect(screen.getByRole("alert")).toHaveTextContent(said));
  });
});
