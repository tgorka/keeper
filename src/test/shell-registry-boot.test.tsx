/**
 * The shell waits for the registry, reads it once, and follows the live
 * capabilities without asking again (story 124.2-AC4, AC7).
 */
import { act, render, screen, waitFor, within } from "@testing-library/react";
import { beforeEach, describe, expect, it, vi } from "vitest";
import type { AccountVm, CapabilitiesVm, ShellRegistryVm } from "@/lib/ipc/client";
import SHELL_REGISTRY_SNAPSHOT from "../../catalogue/shell-registry.json";

const mockShellRegistry = vi.hoisted(() => vi.fn<() => Promise<ShellRegistryVm>>());
const mockCapabilities = vi.hoisted(() => vi.fn<() => Promise<CapabilitiesVm>>());
const mockReportFrontendError = vi.hoisted(() => vi.fn());

vi.mock("@/lib/ipc/client", async (importOriginal) => {
  const actual = await importOriginal<typeof import("@/lib/ipc/client")>();
  const pending = () => new Promise(() => {});
  return {
    ...actual,
    // The boot's other IPC: never answering, so only the registry and the
    // capabilities move the boot (as in `App.test.tsx`).
    sessionRestore: pending,
    subscribeInbox: pending,
    unsubscribeInbox: () => Promise.resolve(),
    subscribeConnectionStatus: pending,
    unsubscribeConnectionStatus: () => Promise.resolve(),
    encryptionPosture: vi.fn(async () => false),
    telemetryStudyStop: vi.fn(async () => {}),
    firstRunSetupSkippedGet: vi.fn(async () => false),
    listenCapabilitiesChanged: vi.fn(async () => () => {}),
    capabilities: mockCapabilities,
    shellRegistry: mockShellRegistry,
  };
});

vi.mock("@/lib/crash-report", async (importOriginal) => ({
  ...(await importOriginal<typeof import("@/lib/crash-report")>()),
  reportFrontendError: mockReportFrontendError,
}));

import App, { SHELL_REGISTRY_FAILED_SENTENCE } from "@/App";
import { accountsStore } from "@/lib/stores/accounts";
import { capabilitiesStore, DEFAULT_CAPABILITIES } from "@/lib/stores/capabilities";
import { primaryViewStore } from "@/lib/stores/primary-view";
import { shellRegistryStore } from "@/lib/stores/shell-registry";

const account: AccountVm = {
  accountId: "01ARZ3NDEKTSV4RRFFQ69G5FAV",
  userId: "@alice:example.org",
  homeserverUrl: "https://matrix.example.org/",
  hueIndex: 0,
  provider: "password",
};

/** A desktop that syncs and has no sessions zone. */
const DESKTOP: CapabilitiesVm = { ...DEFAULT_CAPABILITIES, trayIcon: true, sync: true };

function viewRows(): HTMLElement[] {
  const nav = screen.getByRole("navigation", { name: "Views" });
  return within(nav)
    .getAllByRole("button")
    .filter((button) => button.closest("#sidebar-views"));
}

beforeEach(() => {
  // A fresh document: nothing has fetched the registry yet.
  shellRegistryStore.setState({ registry: null, failed: false });
  capabilitiesStore.setState({ capabilities: DEFAULT_CAPABILITIES, hydrated: false });
  primaryViewStore.getState().setView("inbox");
  accountsStore.getState().clear();
  accountsStore.getState().addAccount(account);
  accountsStore.getState().markHydrated();
  mockShellRegistry.mockReset();
  mockCapabilities.mockReset();
  mockReportFrontendError.mockReset();
});

describe("the shell reads the registry once (124.2-AC4)", () => {
  it("adds the Sessions and Tasks rows in place when sessions turns on, without a refetch", async () => {
    mockShellRegistry.mockResolvedValue(SHELL_REGISTRY_SNAPSHOT as ShellRegistryVm);
    mockCapabilities.mockResolvedValue(DESKTOP);
    render(<App />);

    // Behind the splash until the registry answers; then the desktop's rows.
    await waitFor(() => expect(capabilitiesStore.getState().hydrated).toBe(true));
    await screen.findByRole("navigation", { name: "Views" });
    const before = viewRows();
    expect(before.map((row) => row.textContent)).not.toContain("Sessions");
    expect(before.map((row) => row.textContent)).not.toContain("Tasks");

    act(() => capabilitiesStore.getState().applySnapshot({ ...DESKTOP, sessions: true }));

    const after = viewRows();
    expect(after.map((row) => row.textContent)).toEqual([
      "Chats",
      "Archive",
      "Agents",
      "Approvals",
      "Bridges",
      "Sync",
      "Files",
      "Graph",
      "Sessions",
      "Tasks",
      "Settings",
    ]);
    // In place: every row that was there is the same element.
    for (const row of before) {
      expect(after).toContain(row);
    }
    expect(mockShellRegistry).toHaveBeenCalledTimes(1);
  });
});

describe("a failed registry is said, not hidden (124.2-AC7)", () => {
  it("renders the failure sentence and no shell, and logs the failure once", async () => {
    mockShellRegistry.mockRejectedValue(new Error("shell_registry refused"));
    mockCapabilities.mockResolvedValue(DESKTOP);
    render(<App />);

    expect(await screen.findByText(SHELL_REGISTRY_FAILED_SENTENCE)).toBeInTheDocument();
    expect(screen.queryByRole("navigation", { name: "Views" })).not.toBeInTheDocument();
    expect(screen.queryByRole("main")).not.toBeInTheDocument();
    const logged = mockReportFrontendError.mock.calls.filter(
      ([source]) => source === "app.shellRegistry",
    );
    expect(logged).toHaveLength(1);
    expect(mockShellRegistry).toHaveBeenCalledTimes(1);
  });
});
