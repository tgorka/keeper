import { cleanup, renderHook, waitFor } from "@testing-library/react";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import type { HqStatusVm } from "@/lib/ipc/client";
import { hqStatusSubscribe, hqStatusUnsubscribe, listenHqPairOffer } from "@/lib/ipc/client";
import { hqPairOfferStore } from "@/lib/stores/hq-pair-offer";
import { primaryViewStore, RIVER_VIEW } from "@/lib/stores/primary-view";
import { settingsUiStore } from "@/lib/stores/settings-ui";
import { wizardStore } from "@/lib/stores/wizard";
import { useHqPairOffer } from "./use-hq-pair-offer";

vi.mock("@/lib/ipc/client", async (original) => ({
  ...(await original<typeof import("@/lib/ipc/client")>()),
  listenHqPairOffer: vi.fn(),
  hqStatusSubscribe: vi.fn(),
  hqStatusUnsubscribe: vi.fn(async () => {}),
}));

const NO_SERVER: HqStatusVm = {
  server: null,
  phase: "noServer",
  sentence: "No server is set.",
  device: null,
  databases: [],
  waitingHere: 0,
  devices: [],
  offer: null,
  signIn: { state: "unavailable", sentence: null, namePending: false },
};

let offerEvent: () => void = () => {};

beforeEach(() => {
  vi.clearAllMocks();
  hqPairOfferStore.getState().close();
  settingsUiStore.getState().clearReveal();
  primaryViewStore.setState({ view: RIVER_VIEW });
  wizardStore.setState({ active: true, dismissed: false, step: "welcome", accountId: null });
  vi.mocked(listenHqPairOffer).mockImplementation(async (heard) => {
    offerEvent = heard;
    return () => {};
  });
  vi.mocked(hqStatusSubscribe).mockImplementation(() => new Promise(() => {}));
});

afterEach(() => {
  cleanup();
  hqPairOfferStore.getState().close();
  settingsUiStore.getState().clearReveal();
  primaryViewStore.setState({ view: "inbox" });
  wizardStore.setState({ active: false, dismissed: false, step: "welcome", accountId: null });
});

it("opens the standalone pairing dialog without switching primaryView to settings and steps setup aside", async () => {
  const { result } = renderHook(() => useHqPairOffer());
  await waitFor(() => expect(listenHqPairOffer).toHaveBeenCalled());

  offerEvent();

  expect(result.current.current).toBe(true);
  expect(hqPairOfferStore.getState().open).toBe(true);
  expect(primaryViewStore.getState().view).toBe(RIVER_VIEW);
  expect(settingsUiStore.getState().reveal).toBeNull();
  expect(wizardStore.getState()).toMatchObject({ active: false, dismissed: true });
});

it("opens the pairing dialog with the waiting server address when a link arrived before mount", async () => {
  vi.mocked(hqStatusSubscribe).mockImplementation(async (onStatus) => {
    onStatus({ ...NO_SERVER, offer: "https://agents.example.org" });
    return "sub-wait";
  });
  primaryViewStore.setState({ view: "sync" });

  const { result } = renderHook(() => useHqPairOffer());

  await waitFor(() => expect(hqPairOfferStore.getState().open).toBe(true));
  expect(hqPairOfferStore.getState().offer).toBe("https://agents.example.org");
  expect(result.current.current).toBe(true);
  expect(primaryViewStore.getState().view).toBe("sync");
  expect(settingsUiStore.getState().reveal).toBeNull();
  expect(hqStatusUnsubscribe).toHaveBeenCalledWith("sub-wait");
});

it("does not interrupt bridges that are being connected", async () => {
  wizardStore.setState({ step: "discovery" });
  renderHook(() => useHqPairOffer());
  await waitFor(() => expect(listenHqPairOffer).toHaveBeenCalled());

  offerEvent();

  expect(hqPairOfferStore.getState().open).toBe(true);
  expect(wizardStore.getState().active).toBe(true);
});
