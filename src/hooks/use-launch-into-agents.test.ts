import { act, renderHook, waitFor } from "@testing-library/react";
import { StrictMode } from "react";
import { beforeEach, describe, expect, it, vi } from "vitest";
import { startStore, useLaunchIntoAgents } from "@/hooks/use-launch-into-agents";
import type { AgentDefaultSessionVm, ShellRegistryVm, StartView } from "@/lib/ipc/client";
import { openLinkTarget } from "@/lib/links/open-link";
import {
  COMPANION_PLACE_ID,
  requestedPlaceStore,
  resetRequestedPlaceForTest,
} from "@/lib/places/requested-place";
import { agentSessionsStore } from "@/lib/stores/agent-sessions";
import { capabilitiesStore, DEFAULT_CAPABILITIES } from "@/lib/stores/capabilities";
import { defaultAgentStore } from "@/lib/stores/default-agent";
import { homeStore } from "@/lib/stores/home";
import { platformStore } from "@/lib/stores/platform";
import { primaryViewStore, RIVER_VIEW } from "@/lib/stores/primary-view";
import { roomsStore } from "@/lib/stores/rooms";
import { shellRegistryStore } from "@/lib/stores/shell-registry";
import { homeVm } from "@/test/home-vm";

const launchAgent = vi.hoisted(() => vi.fn());
const startViewGet = vi.hoisted(() => vi.fn<() => Promise<StartView>>());
vi.mock("@/lib/ipc/client", () => ({
  agentSessionDefault: launchAgent,
  uiStartViewGet: startViewGet,
}));
vi.mock("sonner", () => ({ toast: { error: vi.fn() } }));

const target: AgentDefaultSessionVm = {
  agentActor: "assistant",
  agentName: "Assistant",
  database: "beta",
  sessionId: "device.1",
};

function registryWithoutJourney(): ShellRegistryVm {
  const current = shellRegistryStore.getState().registry;
  if (current === null) throw new Error("expected setup.ts shell registry");
  return {
    ...current,
    views: current.views.filter((view) => view.id !== "journey"),
  };
}

beforeEach(() => {
  resetRequestedPlaceForTest();
  launchAgent.mockReset().mockResolvedValue(target);
  startViewGet.mockReset().mockResolvedValue("journey");
  capabilitiesStore.setState({
    capabilities: { ...DEFAULT_CAPABILITIES, trayIcon: true },
    hydrated: true,
  });
  defaultAgentStore.setState({ navRestore: "nothing" });
  agentSessionsStore.setState({ selected: null, newSession: null });
  homeStore.setState({ home: null, settled: true });
  primaryViewStore.getState().setView("inbox");
  roomsStore.getState().selectRoom(null);
});

describe("launch view rule (C1-REQ-08, C1-REQ-10)", () => {
  it("starts on the river on desktops by default and replaces launch into Agents", async () => {
    renderHook(() => useLaunchIntoAgents());
    await waitFor(() => expect(primaryViewStore.getState().view).toBe(RIVER_VIEW));
    expect(launchAgent).not.toHaveBeenCalled();
    expect(roomsStore.getState().selected).toBeNull();
  });

  it("starts on the river on a tablet, unless the person chose another start, and as before on a phone", async () => {
    // Every reduced build says false to what only a desktop can do.
    capabilitiesStore.setState({ capabilities: DEFAULT_CAPABILITIES, hydrated: true });
    const start = async (tablet: boolean) => {
      primaryViewStore.getState().setView("inbox");
      platformStore.setState({ tablet });
      const { unmount } = renderHook(() => useLaunchIntoAgents());
      await act(async () => {});
      const { view } = primaryViewStore.getState();
      unmount();
      return view;
    };
    defaultAgentStore.setState({ navRestore: "nothing" });
    expect(await start(true)).toBe(RIVER_VIEW);
    expect(await start(false)).toBe("inbox");
    startViewGet.mockResolvedValue("inbox");
    expect(await start(true)).toBe("inbox");
    startViewGet.mockResolvedValue("journey");
    // The system closed keeper in the middle of something: that is where it goes on.
    defaultAgentStore.setState({ navRestore: "restored" });
    expect(await start(true)).toBe("inbox");
    platformStore.setState({ tablet: false });
  });

  it("waits for journey to join the shell registry after domains bind, then opens the river", async () => {
    const full = shellRegistryStore.getState().registry as ShellRegistryVm;
    shellRegistryStore.getState().applyRegistry(registryWithoutJourney());
    renderHook(() => useLaunchIntoAgents());
    // Meanwhile it says where it is going, and first that it does not know yet.
    expect(startStore.getState().to).toBe("asking");
    await act(async () => {});
    expect(primaryViewStore.getState().view).toBe("inbox");
    expect(startStore.getState().to).toBe("river");

    act(() => shellRegistryStore.getState().applyRegistry(full));
    await waitFor(() => expect(primaryViewStore.getState().view).toBe(RIVER_VIEW));
    expect(startStore.getState().to).toBeNull();
    expect(launchAgent).not.toHaveBeenCalled();
  });

  it("still opens the river when what it waits on changes meanwhile", async () => {
    let answer: (view: StartView) => void = () => {};
    startViewGet.mockImplementationOnce(
      () =>
        new Promise((done) => {
          answer = done;
        }),
    );
    renderHook(() => useLaunchIntoAgents());
    act(() => defaultAgentStore.setState({ navRestore: "restored" }));
    await act(async () => answer("journey"));
    await waitFor(() => expect(primaryViewStore.getState().view).toBe(RIVER_VIEW));
  });

  it("opens the river under StrictMode, which runs each effect twice", async () => {
    renderHook(() => useLaunchIntoAgents(), { wrapper: StrictMode });
    await waitFor(() => expect(primaryViewStore.getState().view).toBe(RIVER_VIEW));
  });

  it("yields when the person moves before journey joins the shell registry", async () => {
    const full = shellRegistryStore.getState().registry as ShellRegistryVm;
    shellRegistryStore.getState().applyRegistry(registryWithoutJourney());
    renderHook(() => useLaunchIntoAgents());
    await act(async () => {});

    act(() => primaryViewStore.getState().setView("settings"));
    expect(startStore.getState().to).toBeNull();
    act(() => shellRegistryStore.getState().applyRegistry(full));
    await act(async () => {});
    expect(primaryViewStore.getState().view).toBe("settings");
  });

  it.each([
    ["a notice, a key or the menu", () => primaryViewStore.getState().setView("inbox")],
    ["a link", () => void openLinkTarget({ kind: "view", view: "inbox" })],
  ])("stays with Chats, where a start stands already, when %s asks for them", async (_, ask) => {
    const full = shellRegistryStore.getState().registry as ShellRegistryVm;
    shellRegistryStore.getState().applyRegistry(registryWithoutJourney());
    renderHook(() => useLaunchIntoAgents());
    await act(async () => {});
    expect(startStore.getState().to).toBe("river");
    act(ask);
    expect(startStore.getState().to).toBeNull();
    act(() => shellRegistryStore.getState().applyRegistry(full));
    await act(async () => {});
    expect(primaryViewStore.getState().view).toBe("inbox");
  });

  it("stays with Chats when a link asked for them before keeper was ready to follow it", async () => {
    const full = shellRegistryStore.getState().registry as ShellRegistryVm;
    capabilitiesStore.setState({ hydrated: false });
    renderHook(() => useLaunchIntoAgents());
    openLinkTarget({ kind: "view", view: "inbox" });
    act(() => shellRegistryStore.getState().applyRegistry(registryWithoutJourney()));
    act(() => capabilitiesStore.setState({ hydrated: true }));
    await act(async () => {});
    act(() => shellRegistryStore.getState().applyRegistry(full));
    await act(async () => {});
    expect(primaryViewStore.getState().view).toBe("inbox");
  });

  it("yields when the person moves while the start-view setting is pending", async () => {
    let resolve: (value: StartView) => void = () => {};
    startViewGet.mockReturnValue(
      new Promise<StartView>((done) => {
        resolve = done;
      }),
    );
    renderHook(() => useLaunchIntoAgents());
    act(() => primaryViewStore.getState().setView("settings"));
    await act(async () => resolve("journey"));
    expect(primaryViewStore.getState().view).toBe("settings");
  });

  it("still lands on the river when keeper itself left a hidden Chats while pending", async () => {
    // Before domains bind, journey is not yet in the registry so hiding Chats falls back to Home.
    const full = shellRegistryStore.getState().registry as ShellRegistryVm;
    shellRegistryStore.getState().applyRegistry(registryWithoutJourney());
    let resolve: (value: StartView) => void = () => {};
    startViewGet.mockReturnValue(
      new Promise<StartView>((done) => {
        resolve = done;
      }),
    );
    renderHook(() => useLaunchIntoAgents());
    act(() => homeStore.getState().applyHome(homeVm({ hiddenViews: ["inbox", "archive"] })));
    expect(primaryViewStore.getState().view).toBe("home");
    act(() => shellRegistryStore.getState().applyRegistry(full));
    await act(async () => resolve("journey"));
    await waitFor(() => expect(primaryViewStore.getState().view).toBe(RIVER_VIEW));
  });

  it("still respects start_view = home after keeper closed a hidden Chats back to the River", async () => {
    let resolve: (value: StartView) => void = () => {};
    startViewGet.mockReturnValue(
      new Promise<StartView>((done) => {
        resolve = done;
      }),
    );
    renderHook(() => useLaunchIntoAgents());
    act(() => homeStore.getState().applyHome(homeVm({ hiddenViews: ["inbox", "archive"] })));
    expect(primaryViewStore.getState().view).toBe(RIVER_VIEW);
    await act(async () => resolve("home"));
    await waitFor(() => expect(primaryViewStore.getState().view).toBe("home"));
  });

  it("respects ui.start_view = inbox and never opens river or agents", async () => {
    startViewGet.mockResolvedValue("inbox");
    renderHook(() => useLaunchIntoAgents());
    await act(async () => {});
    expect(primaryViewStore.getState().view).toBe("inbox");
    expect(startStore.getState().to).toBeNull();
    expect(launchAgent).not.toHaveBeenCalled();
  });

  it("respects ui.start_view = home", async () => {
    startViewGet.mockResolvedValue("home");
    homeStore.getState().applyHome(homeVm());
    renderHook(() => useLaunchIntoAgents());
    await waitFor(() => expect(primaryViewStore.getState().view).toBe("home"));
    expect(launchAgent).not.toHaveBeenCalled();
  });

  it("opens the default agent only when ui.start_view is explicitly agents", async () => {
    startViewGet.mockResolvedValue("agents");
    renderHook(() => useLaunchIntoAgents());
    await waitFor(() =>
      expect(agentSessionsStore.getState().selected).toEqual({
        database: "beta",
        sessionId: "device.1",
      }),
    );
    expect(primaryViewStore.getState().view).toBe("agents");
    expect(roomsStore.getState().selected).toBeNull();
  });

  it("does not launch onto river when river is hidden by home", async () => {
    homeStore.getState().reset();
    renderHook(() => useLaunchIntoAgents());
    await act(async () => {});
    await act(async () => homeStore.getState().applyHome(homeVm({ hiddenViews: ["journey"] })));
    expect(primaryViewStore.getState().view).toBe("inbox");
  });

  it("does not launch onto river or agents on a phone by default", async () => {
    capabilitiesStore.setState({ capabilities: DEFAULT_CAPABILITIES, hydrated: true });
    renderHook(() => useLaunchIntoAgents());
    await act(async () => {});
    expect(primaryViewStore.getState().view).toBe("inbox");
    expect(launchAgent).not.toHaveBeenCalled();
  });

  it("redirects legacy ui.start_view = sessions to the Companion place on the river (C2-REQ-16)", async () => {
    startViewGet.mockResolvedValue("sessions" as StartView);
    renderHook(() => useLaunchIntoAgents());
    await waitFor(() => expect(primaryViewStore.getState().view).toBe(RIVER_VIEW));
    expect(requestedPlaceStore.getState().placeId).toBe(COMPANION_PLACE_ID);
    expect(launchAgent).not.toHaveBeenCalled();
  });

  it("restores a phone's navigation instead of launching over it", async () => {
    capabilitiesStore.setState({ capabilities: DEFAULT_CAPABILITIES, hydrated: true });
    defaultAgentStore.setState({ navRestore: "restored" });
    renderHook(() => useLaunchIntoAgents());
    await act(async () => {});
    expect(startViewGet).not.toHaveBeenCalled();
    expect(launchAgent).not.toHaveBeenCalled();
  });
});
