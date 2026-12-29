import { act, cleanup, render } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { type CoreClient, resetCoreClientForTest } from "@/lib/core";
import { accountsStore } from "@/lib/stores/accounts";
import { companionStore } from "@/lib/stores/companion";
import { homeStore } from "@/lib/stores/hidden-views";
import { platformStore } from "@/lib/stores/platform";
import { resetDraftedForTest } from "@/lib/stores/proposed-drafts";
import { homeVm } from "@/test/home-vm";
import { draftsFake } from "../../../dev/messenger/drafts";
import {
  LateChangesPlace,
  LateCompanionPlace,
  LateDraftsPlace,
  LateMessagesPlace,
  LateWindowsPlace,
} from "./feeds";
import { drawnStore, publishedStore, showPlaces } from "./published";

const seen = vi.hoisted(() => ({
  loaded: 0,
  windows: 0,
  messages: 0,
  drafts: 0,
  changes: 0,
  pending: vi.fn(async (): Promise<unknown[]> => []),
  look: vi.fn(async () => {}),
}));
vi.mock("./companion", () => {
  seen.loaded += 1;
  return { CompanionPlace: () => null };
});
vi.mock("./windows", () => {
  seen.windows += 1;
  return { WindowsPlace: () => null };
});
vi.mock("./messages", () => {
  seen.messages += 1;
  return { MessagesPlace: () => null };
});
vi.mock("./drafts", () => {
  seen.drafts += 1;
  return { DraftsPlace: () => null };
});
vi.mock("./changes", () => {
  seen.changes += 1;
  return { ChangesPlace: () => null };
});
vi.mock("@/lib/ipc/client", async (original) => ({
  ...(await original<typeof import("@/lib/ipc/client")>()),
  listPendingDrafts: seen.pending,
}));
vi.mock("@/lib/stores/companion", async (original) => ({
  ...(await original<typeof import("@/lib/stores/companion")>()),
  lookAtCompanion: seen.look,
}));

const place = (which = "companion") =>
  publishedStore.getState().places.find(({ id }) => id === which);

beforeEach(() => {
  drawnStore.setState({ drawn: false });
  companionStore.setState({ on: null });
  platformStore.setState({ disclosure: null });
});
afterEach(cleanup);

describe("the Companion's feed on the map", () => {
  it("is loaded on no device that has the companion off, and says it is loading where it is on", async () => {
    render(<LateCompanionPlace />);
    expect(seen.look).toHaveBeenCalledTimes(1);
    act(() => companionStore.setState({ on: false }));
    act(() => showPlaces([]));
    await new Promise((resolve) => setTimeout(resolve, 20));
    expect(place()).toBeUndefined();
    expect(seen.loaded).toBe(0);

    act(() => companionStore.setState({ on: true }));
    expect(place()?.reading.text).toBe("Loading");
    await vi.waitFor(() => expect(seen.loaded).toBe(1));
  });
});

describe("keeper's windows on the map", () => {
  it("come after the map has drawn, and never on a phone, which has one", async () => {
    platformStore.setState({
      disclosure: { heading: "On this iPhone", lines: [], docsUrl: "", docsLabel: "" },
    });
    render(<LateWindowsPlace />);
    act(() => showPlaces([]));
    await new Promise((resolve) => setTimeout(resolve, 20));
    expect(place("windows")).toBeUndefined();
    expect(seen.windows).toBe(0);
    cleanup();

    platformStore.setState({ disclosure: null });
    drawnStore.setState({ drawn: false });
    render(<LateWindowsPlace />);
    expect(place("windows")?.reading.text).toBe("Loading");
    await new Promise((resolve) => setTimeout(resolve, 20));
    expect(seen.windows).toBe(0);
    act(() => showPlaces([]));
    await vi.waitFor(() => expect(seen.windows).toBe(1));
  });
});

describe("Messages on the map", () => {
  it("come after the map has drawn, and never where neither chats nor agents are shown", async () => {
    const accounts = accountsStore.getState().accounts;
    const home = homeStore.getState();
    try {
      // Agents are hidden, and there is no account whose chats could be read.
      homeStore.setState({ home: homeVm({ hiddenViews: ["agents"] }), settled: true });
      accountsStore.setState({ accounts: [] });
      render(<LateMessagesPlace />);
      act(() => showPlaces([]));
      await new Promise((resolve) => setTimeout(resolve, 20));
      expect(place("messages")).toBeUndefined();
      expect(seen.messages).toBe(0);
      cleanup();

      homeStore.setState({ home: homeVm({ hiddenViews: [] }), settled: true });
      drawnStore.setState({ drawn: false });
      render(<LateMessagesPlace />);
      expect(place("messages")?.reading.text).toBe("Loading");
      await new Promise((resolve) => setTimeout(resolve, 20));
      expect(seen.messages).toBe(0);
      act(() => showPlaces([]));
      await vi.waitFor(() => expect(seen.messages).toBe(1));
    } finally {
      accountsStore.setState({ accounts });
      homeStore.setState(home);
    }
  });
});

describe("Drafts on the map", () => {
  it("are asked for once the map has drawn, and are nowhere while none waits or Approvals is hidden", async () => {
    const home = homeStore.getState();
    // No program left a draft.
    const { operations } = draftsFake([]);
    resetCoreClientForTest({
      call: (operation: string, input: unknown) => operations[operation](input),
    } as unknown as CoreClient);
    const drew = async () => {
      act(() => showPlaces([]));
      await act(() => new Promise((resolve) => setTimeout(resolve, 20)));
    };
    try {
      render(<LateDraftsPlace />);
      await act(async () => {});
      expect(seen.pending).not.toHaveBeenCalled();
      await drew();
      expect(seen.pending).toHaveBeenCalled();
      // Never "Loading": most people have none, and would see the place come and go.
      expect(place("drafts")).toBeUndefined();
      expect(seen.drafts).toBe(0);
      cleanup();

      seen.pending.mockResolvedValue([{ accountId: "a", roomId: "!r:h", body: "x" }]);
      homeStore.setState({ home: homeVm({ hiddenViews: ["approval"] }), settled: true });
      render(<LateDraftsPlace />);
      await drew();
      expect(place("drafts")).toBeUndefined();
      expect(seen.drafts).toBe(0);

      act(() => homeStore.setState({ home: homeVm({ hiddenViews: [] }), settled: true }));
      await vi.waitFor(() => expect(seen.drafts).toBe(1));
    } finally {
      homeStore.setState(home);
      cleanup();
      resetDraftedForTest();
      resetCoreClientForTest();
    }
  });
});

describe("Changes on the map", () => {
  it("never say that they load, for most people have none, and are not asked for on a phone", async () => {
    const drew = async () => {
      act(() => showPlaces([]));
      await act(() => new Promise((resolve) => setTimeout(resolve, 20)));
    };
    const heading = { heading: "On this iPhone", lines: [], docsUrl: "", docsLabel: "" };
    platformStore.setState({ disclosure: heading });
    render(<LateChangesPlace />);
    await drew();
    expect(seen.changes).toBe(0);
    cleanup();

    platformStore.setState({ disclosure: null });
    drawnStore.setState({ drawn: false });
    const said: unknown[] = [];
    const stop = publishedStore.subscribe(() => said.push(place("changes")?.reading.text));
    render(<LateChangesPlace />);
    expect(seen.changes).toBe(0);
    await drew();
    await vi.waitFor(() => expect(seen.changes).toBe(1));
    stop();
    expect(said.filter((text) => text !== undefined)).toEqual([]);
  });
});
