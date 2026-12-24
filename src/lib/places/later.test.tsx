import { act, cleanup, render } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { laterCreate, laterFeed, loadingPlace, PEOPLE_SIGN } from "./later";
import {
  createsStore,
  drawnStore,
  giveCreate,
  publishedStore,
  publishPlace,
  showPlaces,
} from "./published";

vi.mock("@/lib/failure", () => ({ logFailure: () => () => {} }));

const place = () => publishedStore.getState().places.find(({ id }) => id === "people");
const settle = () => act(() => vi.advanceTimersByTimeAsync(0));

/** A feed that publishes one thing, and the promise its code comes by. */
function late() {
  let come: () => void = () => {};
  let fail: () => void = () => {};
  function Feed() {
    publishPlace("people", { ...loadingPlace(PEOPLE_SIGN), title: "Loaded" });
    return null;
  }
  const load = vi.fn(
    () =>
      new Promise<{ default: typeof Feed }>((resolve, reject) => {
        come = () => resolve({ default: Feed });
        fail = () => reject(new Error("no chunk"));
      }),
  );
  return { load, Late: laterFeed(PEOPLE_SIGN, load), come: () => come(), fail: () => fail() };
}

beforeEach(() => {
  vi.useFakeTimers();
  drawnStore.setState({ drawn: false });
});
afterEach(() => {
  cleanup();
  vi.useRealTimers();
});

describe("a feed that comes after the map", () => {
  it("is not asked for before the map has drawn, and says that it is loading", async () => {
    const { load, Late, come } = late();
    render(<Late />);
    await act(() => vi.advanceTimersByTimeAsync(60_000));
    expect(load).not.toHaveBeenCalled();
    expect(place()?.reading.text).toBe("Loading");
    expect(place()?.face.empty).toBe("Loading People.");

    // The map says that it shows no place: it has drawn all the same.
    act(() => showPlaces([]));
    expect(load).not.toHaveBeenCalled();
    await settle();
    expect(load).toHaveBeenCalledTimes(1);
    expect(place()?.reading.text).toBe("Loading");
    come();
    await settle();
    expect(place()?.title).toBe("Loaded");
  });

  it("is given what its place is given, and may not be wanted without it", async () => {
    const Feed = vi.fn((_: { at: string[] }) => null);
    const load = vi.fn(async () => ({ default: Feed }));
    const Late = laterFeed(PEOPLE_SIGN, load, ({ at }) => at.length > 0);
    const { rerender } = render(<Late at={[]} />);
    act(() => showPlaces([]));
    await settle();
    expect(place()).toBeUndefined();
    expect(load).not.toHaveBeenCalled();
    rerender(<Late at={["alpha"]} />);
    expect(place()?.reading.text).toBe("Loading");
    await settle();
    expect(Feed.mock.lastCall?.[0]).toEqual({ at: ["alpha"] });
  });

  it("says that it did not come, and tries again when asked", async () => {
    const { load, Late, come, fail } = late();
    render(<Late />);
    act(() => showPlaces([]));
    await settle();
    fail();
    await settle();
    expect(place()?.reading).toMatchObject({ tone: "warn", text: "Not loaded" });
    expect(place()?.face.empty).toBe("People could not be loaded.");
    expect(load).toHaveBeenCalledTimes(1);

    act(() => void place()?.face.acts[0]?.run());
    expect(place()?.reading.text).toBe("Loading");
    await settle();
    come();
    await settle();
    expect(place()?.title).toBe("Loaded");
  });

  it("goes with the map, and is there at once when that comes back", async () => {
    const { load, Late, come } = late();
    const first = render(<Late />);
    act(() => showPlaces([]));
    await settle();
    first.unmount();
    expect(place()).toBeUndefined();
    come();
    await settle();
    expect(place()).toBeUndefined();
    render(<Late />);
    expect(place()?.title).toBe("Loaded");
    expect(load).toHaveBeenCalledTimes(1);
  });

  it("shares an in-flight load across unmount and remount rather than calling load twice", async () => {
    const { load, Late, come } = late();
    const first = render(<Late />);
    act(() => showPlaces([]));
    await settle();
    expect(load).toHaveBeenCalledTimes(1);
    first.unmount();

    render(<Late />);
    await settle();
    expect(load).toHaveBeenCalledTimes(1);
    come();
    await settle();
    expect(place()?.title).toBe("Loaded");
  });
});

describe("a new action that comes after the map", () => {
  const said = () => createsStore.getState().tides ?? null;

  it("stands on the stone, off until its code is there, and offers to try again where it did not come", async () => {
    let come = () => {};
    let fail = () => {};
    const Tide = () => {
      giveCreate("tides", {
        act: { id: "new", label: "New tide", run: () => null },
        why: null,
        asks: null,
      });
      return null;
    };
    const load = vi.fn(
      () =>
        new Promise<{ default: typeof Tide }>((resolve, reject) => {
          come = () => resolve({ default: Tide });
          fail = () => reject(new Error("no chunk"));
        }),
    );
    const Late = laterCreate("tides", { id: "new", label: "New tide", icon: "plus" }, load);
    const { unmount } = render(<Late />);
    await act(() => vi.advanceTimersByTimeAsync(60_000));
    expect(load).not.toHaveBeenCalled();
    expect(said()).toMatchObject({
      act: { id: "new", label: "New tide", main: true, off: "keeper is still loading this." },
      why: null,
      asks: null,
    });

    act(() => showPlaces([]));
    await settle();
    fail();
    await settle();
    expect(said()).toMatchObject({
      act: { id: "new", label: "Try again" },
      why: "New tide could not be loaded.",
    });
    expect(said()?.act.off).toBeUndefined();

    act(() => void said()?.act.run());
    expect(said()?.act.off).toBe("keeper is still loading this.");
    await settle();
    expect(load).toHaveBeenCalledTimes(2);
    come();
    await settle();
    expect(said()?.act).toMatchObject({ label: "New tide" });
    unmount();
    expect(said()).toBeNull();
  });
});
