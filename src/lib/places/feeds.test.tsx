import { act, cleanup, render } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { companionStore } from "@/lib/stores/companion";
import { LateCompanionPlace } from "./feeds";
import { drawnStore, publishedStore, showPlaces } from "./published";

const seen = vi.hoisted(() => ({ loaded: 0, look: vi.fn(async () => {}) }));
vi.mock("./companion", () => {
  seen.loaded += 1;
  return { CompanionPlace: () => null };
});
vi.mock("@/lib/stores/companion", async (original) => ({
  ...(await original<typeof import("@/lib/stores/companion")>()),
  lookAtCompanion: seen.look,
}));

const place = () => publishedStore.getState().places.find(({ id }) => id === "companion");

beforeEach(() => {
  drawnStore.setState({ drawn: false });
  companionStore.setState({ on: null });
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
