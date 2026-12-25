import { renderHook, waitFor } from "@testing-library/react";
import { beforeEach, expect, it, vi } from "vitest";
import { listenHqPairOffer } from "@/lib/ipc/client";
import { primaryViewStore } from "@/lib/stores/primary-view";
import { wizardStore } from "@/lib/stores/wizard";
import { useHqPairOffer } from "./use-hq-pair-offer";

vi.mock("@/lib/ipc/client", async (original) => ({
  ...(await original<typeof import("@/lib/ipc/client")>()),
  listenHqPairOffer: vi.fn(),
  hqStatusSubscribe: vi.fn(() => new Promise(() => {})),
}));

let offer: () => void = () => {};

beforeEach(async () => {
  vi.mocked(listenHqPairOffer).mockImplementation(async (heard) => {
    offer = heard;
    return () => {};
  });
  wizardStore.setState({ active: true, dismissed: false, step: "welcome", accountId: null });
  renderHook(() => useHqPairOffer());
  await waitFor(() => expect(listenHqPairOffer).toHaveBeenCalled());
});

it("takes a scanned pairing link past the first-run setup to its question", () => {
  offer();
  expect(primaryViewStore.getState().view).toBe("settings");
  expect(wizardStore.getState()).toMatchObject({ active: false, dismissed: true });
});

it("does not interrupt bridges that are being connected", () => {
  wizardStore.setState({ step: "discovery" });
  offer();
  expect(wizardStore.getState().active).toBe(true);
});
