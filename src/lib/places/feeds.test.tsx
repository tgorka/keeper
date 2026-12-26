import { act, cleanup, render } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { companionStore } from "@/lib/stores/companion";
import { platformStore } from "@/lib/stores/platform";
import { LateCompanionPlace, LateWindowsPlace } from "./feeds";
import { drawnStore, publishedStore, showPlaces } from "./published";

const seen = vi.hoisted(() => ({ loaded: 0, windows: 0, look: vi.fn(async () => {}) }));
vi.mock("./companion", () => {
  seen.loaded += 1;
  return { CompanionPlace: () => null };
});
vi.mock("./windows", () => {
  seen.windows += 1;
  return { WindowsPlace: () => null };
});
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
