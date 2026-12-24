/**
 * A conflict under Sync, opened in the frame over the map (graph-modules E12 S4, D-95), over the stream its
 * row follows: from the row to the pair, from the choice to its end.
 */
import { act, cleanup, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { afterEach, beforeAll, beforeEach, describe, expect, it, vi } from "vitest";

const ipc = vi.hoisted(() => ({
  connectionsSubscribe: vi.fn(),
  connectionsUnsubscribe: vi.fn(async () => undefined),
  connectionKeep: vi.fn(),
  connectionOrigin: vi.fn(),
  frontendErrorReport: vi.fn(async () => undefined),
}));
vi.mock("@/lib/ipc/client", async (original) => ({
  ...(await original<typeof import("@/lib/ipc/client")>()),
  ...ipc,
}));
const openUrl = vi.hoisted(() => vi.fn(async () => undefined));
vi.mock("@tauri-apps/plugin-opener", () => ({ openUrl }));

import { KEEP_LABEL, OPEN_ORIGINAL_LABEL } from "@/components/files/outside-conflict";
import type { Opened } from "@/components/graph-journey/places/contract";
import { NODE_OPENERS, NodeOpen } from "@/lib/contributions/node-open";
import { type CoreClient, resetCoreClientForTest } from "@/lib/core";
import type { ConnectionFindVm } from "@/lib/ipc/gen/ConnectionFindVm";
import type { ConnectionsVm } from "@/lib/ipc/gen/ConnectionsVm";
import type { ShellRegistryVm } from "@/lib/ipc/gen/ShellRegistryVm";
import { shellRegistryStore } from "@/lib/stores/shell-registry";
import {
  chosenFixture,
  conflictFixture,
  connectionFixture,
  connectionsFixture,
  documentFixture,
  followingFixture,
  NOON,
  runsFixture,
} from "@/test/connections-fixture";
import { domainFixture, overviewFixture } from "@/test/drives-sync-fixture";
import SHELL_REGISTRY_SNAPSHOT from "../../../catalogue/shell-registry.json";
import { syncVm } from "./sync";
import { followedOf } from "./sync-connections";
import { GONE_SENTENCE, OVER_SENTENCE, UNKNOWN_SENTENCE } from "./sync-open";
import { NOT_READ } from "./sync-state";

const following = (...conflicts: ConnectionFindVm[]): ConnectionsVm =>
  connectionsFixture(
    followingFixture("alpha", [
      connectionFixture({
        name: "papers",
        document: documentFixture({
          provider: "google",
          direction: "both",
          target: "files/papers",
        }),
        runs: runsFixture({
          found: { endedMs: NOON, conflicts, skipped: [], offered: [], more: 0 },
        }),
      }),
    ]),
  );
const stoneOf = (value: ConnectionsVm) =>
  syncVm({ ...NOT_READ, vm: overviewFixture(domainFixture("alpha")) }, [], () => null, {
    followed: followedOf({ value, failed: null }),
  });
const conflictRows = (value: ConnectionsVm) =>
  (stoneOf(value)?.face.rows ?? []).filter(({ id }) => id.startsWith("conflicts:"));

const SHEET = conflictFixture(
  {},
  {
    path: "Money.xlsx",
    entryId: "e-money",
    file: {
      drive: "main",
      folder: "files/papers",
      name: "Money.xlsx",
      entryId: "e-money",
      node: "n-1",
    },
  },
);

let tell: (vm: ConnectionsVm) => void;

beforeAll(async () => {
  await NODE_OPENERS["sync.open"].load();
});
beforeEach(() => {
  shellRegistryStore
    .getState()
    .applyRegistry(SHELL_REGISTRY_SNAPSHOT as unknown as ShellRegistryVm);
  ipc.connectionsSubscribe.mockReset().mockImplementation(async (onVm) => {
    tell = onVm;
    onVm(following(conflictFixture(), SHEET));
    return "s1";
  });
  ipc.connectionKeep.mockReset().mockResolvedValue(null);
  ipc.connectionOrigin
    .mockReset()
    .mockResolvedValue({ url: "https://docs.google.com/document/d/doc/edit" });
  openUrl.mockClear();
  resetCoreClientForTest({
    call: async () => new Promise(() => {}),
    watch: () => ({ started: Promise.resolve(), stop() {} }),
    describe: () => Promise.reject(new Error("not in this test")),
  } as unknown as CoreClient);
});
afterEach(() => {
  cleanup();
  resetCoreClientForTest();
});

/** The conflict's row pressed, as the map does it. */
function press(value: ConnectionsVm, at = 0) {
  const target = conflictRows(value)[at]?.target;
  if (target?.to !== "open") throw new Error("the row opens nothing over the map");
  const opened: Opened = target.what;
  return render(<NodeOpen opened={opened} onClose={() => {}} />);
}

describe("a conflict's row (E12-REQ-12)", () => {
  it("is one a file, of a text and of a sheet, and each opens its two texts", async () => {
    const value = following(conflictFixture(), SHEET);
    expect(conflictRows(value).map(({ title, detail }) => [title, detail])).toEqual([
      ["Plan.md", "Changed here and at the source, in files/papers"],
      ["Money.xlsx", "Changed here and at the source, in files/papers"],
    ]);
    expect(stoneOf(value)?.reading.text).toBe("2 conflicts");
    press(value, 1);
    expect(screen.getByRole("dialog", { name: "Money.xlsx" })).toBeVisible();
    expect(await screen.findByRole("button", { name: KEEP_LABEL.here })).toBeEnabled();
  });

  it("says that a choice was sent and to whom, and asks for nothing meanwhile", () => {
    const value = following(conflictFixture(chosenFixture()), SHEET);
    const [row] = conflictRows(value);
    expect(row).toMatchObject({
      tone: "live",
      detail:
        "You keep the outside one: sent to runner-1, which has not started it, in files/papers",
    });
    expect(row.target?.to).toBe("open");
    expect(stoneOf(value)?.reading.text).toBe("1 conflict");
  });

  it("is there again with the run's sentence once that failed", () => {
    const again = "The run failed. The source did not answer.";
    const [row] = conflictRows(following(conflictFixture({ again })));
    expect(row).toMatchObject({
      tone: "warn",
      detail: "The run failed. The source did not answer, in files/papers",
    });
  });
});

describe("the pair over the map (E12-REQ-13)", () => {
  it("sends the choice for its file, follows it, and says when it is over", async () => {
    press(following(conflictFixture()));
    fireEvent.click(await screen.findByRole("button", { name: KEEP_LABEL.outside }));
    await waitFor(() =>
      expect(ipc.connectionKeep.mock.calls).toEqual([["alpha", "papers", "e-plan", "outside"]]),
    );
    act(() => tell(following(conflictFixture(chosenFixture()))));
    expect(screen.getByText(/sent to runner-1/)).toBeVisible();
    act(() => tell(following(SHEET)));
    expect(screen.getByText(OVER_SENTENCE)).toBeVisible();
    expect(conflictRows(following(SHEET)).map(({ title }) => title)).toEqual(["Money.xlsx"]);
  });

  it("opens the original by the address Rust gives", async () => {
    press(following(conflictFixture()));
    fireEvent.click(await screen.findByRole("button", { name: OPEN_ORIGINAL_LABEL }));
    expect(openUrl).toHaveBeenCalledWith("https://docs.google.com/document/d/doc/edit");
    expect(ipc.connectionOrigin).toHaveBeenCalledWith("alpha", "e-plan", null);
  });

  it("does not call settled what was only let go of", async () => {
    press(following(conflictFixture(chosenFixture())));
    await screen.findByText("Changed here and at the source.");
    act(() => tell(following(conflictFixture(chosenFixture()))));
    act(() => tell(connectionsFixture(followingFixture("alpha", []))));
    expect(screen.getByText(UNKNOWN_SENTENCE)).toBeVisible();
    expect(screen.queryByText(OVER_SENTENCE)).toBeNull();
  });

  it("says so where no run names the file any more", () => {
    const value = following(conflictFixture());
    ipc.connectionsSubscribe.mockImplementation(async (onVm) => {
      onVm(following());
      return "s1";
    });
    press(value);
    return waitFor(() => expect(screen.getByText(GONE_SENTENCE)).toBeVisible());
  });
});
