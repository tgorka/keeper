/**
 * The registry mirror follows the shell (E02-REQ-48): a binding made live after boot adds the graph
 * module's River view, and the page shows it without a reload; a view that leaves the registry
 * falls back to the Inbox, and one that no registry lists stays; a burst of notices is at most two
 * reads, never out of order.
 */
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { ShellRegistryVm } from "@/lib/ipc/client";
import SHELL_REGISTRY_SNAPSHOT from "../../../catalogue/shell-registry.json";
import { COMPANION_VIEW, primaryViewStore, RIVER_VIEW } from "./primary-view";
import { shellRegistryStore } from "./shell-registry";
import {
  DEFAULT_VIEW,
  followShellRegistry,
  refreshShellRegistry,
  resetShellRegistryFollowForTest,
} from "./shell-registry-follow";

const shell = vi.hoisted(() => ({
  answers: [] as unknown[],
  reads: 0,
  gate: null as Promise<void> | null,
  notify: null as ((generation: number) => void) | null,
}));

vi.mock("@/lib/ipc/client", async (importOriginal) => ({
  ...(await importOriginal<typeof import("@/lib/ipc/client")>()),
  shellRegistry: async () => {
    shell.reads += 1;
    if (shell.gate !== null) await shell.gate;
    return shell.answers.shift();
  },
  shellRegistryFollow: async (onChange: (generation: number) => void) => {
    shell.notify = onChange;
  },
}));

const purge = vi.hoisted(() => vi.fn());
vi.mock("@/lib/kept-drafts", () => ({ purgeDrafts: purge }));

const BOUND = SHELL_REGISTRY_SNAPSHOT as ShellRegistryVm;
/** The start's registry: the bound modules' views (the River view) not yet in it. */
const AT_START: ShellRegistryVm = {
  ...BOUND,
  views: BOUND.views.filter((view) => view.module !== "graph"),
};
const ids = () => shellRegistryStore.getState().registry?.views.map((view) => view.id) ?? [];
/** Let pending reads settle. */
const settle = () => new Promise((resolve) => setTimeout(resolve, 0));

beforeEach(() => {
  shell.answers = [];
  shell.reads = 0;
  shell.gate = null;
  shell.notify = null;
  resetShellRegistryFollowForTest();
  shellRegistryStore.setState({ registry: null, failed: false });
  primaryViewStore.getState().setView("inbox");
});

afterEach(() => {
  shellRegistryStore.getState().applyRegistry(BOUND);
});

describe("the registry follows the shell's bindings (E02-REQ-48)", () => {
  it("forgets the unsaved text of drives that may be gone when the domains here change", async () => {
    shell.answers = [AT_START, BOUND];
    followShellRegistry();
    await settle();
    expect(purge).not.toHaveBeenCalled();
    shell.notify?.(1);
    expect(purge).toHaveBeenCalledTimes(1);
    await settle();
  });

  it("shows the River view once the shell says a binding landed, without a reload", async () => {
    shell.answers = [AT_START];
    followShellRegistry();
    await settle();
    expect(ids()).not.toContain("journey");
    expect(shell.notify).not.toBeNull();
    shell.answers = [BOUND];
    shell.notify?.(1);
    await settle();
    expect(ids()).toContain("journey");
    expect(shell.reads).toBe(2);
  });

  it("keeps the view on screen while it stays, and falls back when it leaves the registry", async () => {
    shell.answers = [BOUND];
    await refreshShellRegistry();
    primaryViewStore.getState().setView("journey" as never);
    shell.answers = [BOUND];
    await refreshShellRegistry();
    expect(primaryViewStore.getState().view).toBe("journey");
    shell.answers = [AT_START];
    await refreshShellRegistry();
    expect(primaryViewStore.getState().view).toBe(DEFAULT_VIEW);
  });

  it("leaves somebody in the conversation where they are, however often it is read again", async () => {
    shell.answers = [AT_START];
    followShellRegistry();
    await settle();
    primaryViewStore.getState().setView(COMPANION_VIEW);
    const left = vi.fn();
    const off = primaryViewStore.subscribe(left);
    // The River joins, a drive is paired, and the River goes again.
    for (const [generation, answer] of [BOUND, BOUND, AT_START].entries()) {
      shell.answers = [answer];
      shell.notify?.(generation + 1);
      await settle();
    }
    off();
    expect(shell.reads).toBe(4);
    expect(left).not.toHaveBeenCalled();
    expect(primaryViewStore.getState().view).toBe(COMPANION_VIEW);
  });

  it("waits with whoever was led to the River before that joined it", async () => {
    shell.answers = [AT_START];
    await refreshShellRegistry();
    primaryViewStore.getState().setView(RIVER_VIEW);
    // Read again for something else.
    shell.answers = [AT_START, BOUND];
    await refreshShellRegistry();
    expect(primaryViewStore.getState().view).toBe(RIVER_VIEW);
    await refreshShellRegistry();
    expect(primaryViewStore.getState().view).toBe(RIVER_VIEW);
  });

  it("leaves a view that the first registry of a start does not have", async () => {
    primaryViewStore.getState().setView(RIVER_VIEW);
    shell.answers = [AT_START];
    await refreshShellRegistry();
    expect(primaryViewStore.getState().view).toBe(DEFAULT_VIEW);
  });

  it("reads at most twice for a burst of notices, the last answer last", async () => {
    let open = () => {};
    shell.gate = new Promise<void>((resolve) => {
      open = resolve;
    });
    shell.answers = [AT_START, BOUND];
    followShellRegistry();
    for (let generation = 1; generation <= 5; generation += 1) shell.notify?.(generation);
    shell.gate = null;
    open();
    await settle();
    await settle();
    expect(shell.reads).toBe(2);
    expect(ids()).toContain("journey");
  });

  it("keeps the registry in hand when a later read fails", async () => {
    shell.answers = [BOUND];
    await refreshShellRegistry();
    shell.answers = [];
    const failing = vi.fn(async () => {
      throw new Error("not started");
    });
    const client = await import("@/lib/ipc/client");
    vi.spyOn(client, "shellRegistry").mockImplementation(failing);
    await refreshShellRegistry();
    expect(shellRegistryStore.getState().registry).not.toBeNull();
    expect(shellRegistryStore.getState().failed).toBe(false);
  });
});
