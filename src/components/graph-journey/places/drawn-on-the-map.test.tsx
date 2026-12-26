/**
 * A face a feature draws itself (D-122), on the real map: the wider rock, what gives way to it, the ways
 * off it, and what a visit and the kept history hold of it.
 */
import { act, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { useEffect } from "react";
import { afterEach, beforeAll, beforeEach, describe, expect, it, vi } from "vitest";
import { resetCoreClientForTest } from "@/lib/core";
import { requestRiverPlace, resetRequestedPlaceForTest } from "@/lib/places/requested-place";
import { platformStore } from "@/lib/stores/platform";
import {
  back,
  crumbs,
  goTo,
  NOTES,
  opened,
  rig,
  river,
  settle,
  shellWith,
} from "@/test/river-map-rig";
import { docFixture, placesFixture, placesPort } from "../../../../dev/river-places-fixture";
import { FEATURE_STONE } from "../pressed";
import RiverView from "../river-view";
import type { DrawnFaceProps, HistoryChange, PlaceLink, PlaceVm, ThreadAt } from "./contract";

// The stone comes with its press (`pressed.test.tsx`): here it is there at once.
beforeAll(() => FEATURE_STONE.load());

const linux = platformStore.getState().desktop;
beforeEach(() => {
  platformStore.setState({ desktop: { ...linux, chord: "linux" } as typeof linux });
  for (const [name, size] of [
    ["clientWidth", 1368],
    ["clientHeight", 910],
  ] as const) {
    vi.spyOn(Element.prototype, name, "get").mockImplementation(function (this: Element) {
      return this.classList.contains("journey-plane") ? size : 0;
    });
  }
  const kept = new Map<string, string>();
  vi.stubGlobal("localStorage", {
    getItem: (key: string) => kept.get(key) ?? null,
    setItem: (key: string, value: string) => void kept.set(key, value),
  });
});
afterEach(() => {
  platformStore.setState({ desktop: linux });
  resetRequestedPlaceForTest();
  resetCoreClientForTest();
  vi.unstubAllGlobals();
  vi.restoreAllMocks();
});

/** What stands on the face: T3 Code goes where it is told, and the face says so. */
let now: ThreadAt;
let given: { kept: ThreadAt | null }[];
function Face({ title, links, kept, onKept, onTarget }: DrawnFaceProps) {
  // biome-ignore lint/correctness/useExhaustiveDependencies: as it comes to stand.
  useEffect(() => {
    given.push({ kept });
    onKept(kept ?? now);
  }, []);
  return (
    <div>
      <h3 tabIndex={-1} data-focus-home="">
        {title}
      </h3>
      <p>{`${links.length} neighbours`}</p>
      <button type="button" onClick={() => onKept(now)}>
        Goes on
      </button>
      <button type="button" onClick={() => onTarget({ to: "under" })}>
        Put away
      </button>
    </div>
  );
}

const LINK: PlaceLink = {
  id: "saved",
  verb: "Saved in",
  title: "Notes",
  icon: "file",
  target: { to: "node", link: NOTES },
};
const conversation = (draw: PlaceVm["face"]["draw"] = async () => Face): PlaceVm => ({
  id: "conversation",
  title: "Restore map position",
  icon: "agent",
  cloth: "jade",
  folders: [],
  reading: { tone: "quiet", text: "Open" },
  face: { draw, acts: [], rows: [], links: [LINK], empty: "" },
  ties: [],
});
const COMPANION: PlaceVm = {
  ...conversation(),
  id: "companion",
  title: "Companion",
  face: { acts: [], rows: [], links: [], empty: "Nothing." },
};

const A = { environmentId: "env", threadId: "a" };
const B = { environmentId: "env", threadId: "b" };
/** To the stone, and until its face is there; `bare`: this one has none yet. */
const stand = async (bare = false) => {
  act(() => requestRiverPlace("conversation"));
  if (!bare) await screen.findByText("1 neighbours");
  return await screen.findByRole("heading", { name: "Restore map position" });
};

async function map(place = conversation()) {
  now = A;
  given = [];
  rig();
  const kept: HistoryChange[] = [];
  const nothing = { off: false, visits: [] };
  const port = {
    ...placesPort(
      [...placesFixture(0).filter(({ id }) => id !== "companion"), COMPANION, place],
      docFixture(0),
    ),
    history: {
      doc: { get: () => nothing, subscribe: () => () => {} },
      change: async (change: HistoryChange) => void kept.push(change),
    },
  };
  const { view } = await opened({
    port,
    shell: {
      talk: {
        panel: async () => () => <aside className="journey-talk" aria-label="Conversation" />,
        dictates: () => true,
      },
    },
  });
  return { port, kept, view };
}

/** On a wide map the bank shows one of the list's folders, and a button into it. */
const enter = async (name: string) => {
  fireEvent.click(await screen.findByRole("button", { name: `Enter ${name}` }));
  await screen.findByRole("list", { name: `${name} entries` });
};

const box = (selector: string) => {
  const { left, width } = (document.querySelector(selector) as HTMLElement).style;
  return { left: Number.parseFloat(left), width: Number.parseFloat(width) };
};

describe("a stone with a drawn face", () => {
  it("is wider, has its neighbours beside it, no column of the map's and no pin", async () => {
    await map();
    const list = box('[data-place="river"]');
    await stand();
    // The stone's own title has it until the face is there, and the face's after that.
    await waitFor(() => expect(given).toHaveLength(1));
    expect(screen.getByRole("heading", { name: "Restore map position" })).toHaveFocus();
    expect(crumbs()).toEqual(["All drives", "Restore map position"]);
    const rock = box('[data-place="river"]');
    expect(rock.width).toBeCloseTo(1368 * 0.65);
    expect(rock.width).toBeGreaterThan(list.width);
    expect(rock.left).toBeCloseTo(171);
    expect(within(river()).getByText("1 neighbours")).toBeInTheDocument();
    expect(river().querySelector(".place-stone-body, .place-stone-pin")).toBeNull();
    expect(screen.queryByRole("button", { name: /^(Pin|Unpin) Restore/ })).toBeNull();
    const neighbour = document.querySelector("[data-place-link]");
    expect(neighbour).toHaveAccessibleName(/Saved in.*Notes/);
    // The river's light is where it was, in reach.
    expect(screen.getByRole("button", { name: /^Change light at the house/ })).toBeEnabled();
  });

  it("answers no P", async () => {
    const { port } = await map();
    const title = await stand();
    fireEvent.keyDown(title, { key: "p" });
    await settle();
    expect(port.changes).toEqual([]);
    expect(crumbs()).toEqual(["All drives", "Restore map position"]);
  });

  it("has the map's own conversation give way, which is there again as it was left", async () => {
    await map();
    const panel = () => screen.queryByRole("complementary", { name: "Conversation" });
    fireEvent.click(await screen.findByRole("button", { name: /^Ask / }));
    await waitFor(() => expect(panel()).not.toBeNull());
    await stand();
    expect(panel()).toBeNull();
    expect(screen.queryByRole("button", { name: /^Ask / })).toBeNull();
    // Its key opens nothing over the drawn face either.
    fireEvent.keyDown(window, { key: "\\", code: "Backslash", altKey: true });
    expect(panel()).toBeNull();
    fireEvent.click(screen.getByRole("button", { name: "Put away" }));
    await waitFor(() => expect(panel()).not.toBeNull());
  });

  it.each([
    ["its own button", () => fireEvent.click(screen.getByRole("button", { name: "Put away" }))],
    [
      "Escape",
      () =>
        fireEvent.keyDown(screen.getByRole("heading", { name: "Restore map position" }), {
          key: "Escape",
        }),
    ],
  ])("is left for the map under it by %s", async (_, leave) => {
    await map();
    await enter("Notes");
    await stand();
    leave();
    await screen.findByRole("list", { name: "Notes entries" });
    expect(crumbs()).toEqual(["All drives", "Notes"]);
    expect(river()).toContainElement(document.activeElement as HTMLElement);
  });

  it("is left for the map, and not for the feature it was opened from; Back leads there", async () => {
    await map();
    goTo("Messages");
    await screen.findByRole("heading", { name: "Messages" });
    await stand();
    expect(back()).toHaveAttribute("title", "Back to Messages");
    fireEvent.click(screen.getByRole("button", { name: "Put away" }));
    await screen.findByRole("list", { name: "All drives entries" });
    await stand();
    fireEvent.click(back());
    await screen.findByRole("list", { name: "All drives entries" });
  });

  it("brings back with a step what stood there, not what came after it", async () => {
    await map();
    await stand();
    await waitFor(() => expect(given).toHaveLength(1));
    fireEvent.click(document.querySelector("[data-place-link]") as HTMLElement);
    await screen.findByRole("list", { name: "Notes entries" });
    now = B;
    fireEvent.click(back());
    await waitFor(() => expect(given).toEqual([{ kept: null }, { kept: A }]));
    // What it goes to meanwhile is no step, and is what a later one brings.
    fireEvent.click(screen.getByRole("button", { name: "Goes on" }));
    fireEvent.click(document.querySelector("[data-place-link]") as HTMLElement);
    await screen.findByRole("list", { name: "Notes entries" });
    fireEvent.click(back());
    await waitFor(() => expect(given[2]).toEqual({ kept: B }));
  });

  it("is no line of the kept history, by its title or at all", async () => {
    const { kept } = await map();
    await enter("Notes");
    await stand();
    await settle();
    goTo("Messages");
    await screen.findByRole("heading", { name: "Messages" });
    await waitFor(() => expect(JSON.stringify(kept)).toContain("Messages"));
    expect(kept.length).toBeGreaterThan(1);
    expect(JSON.stringify(kept)).not.toMatch(/Restore|"conversation"/);
  });

  it("says so under its title when its face did not come, and tries again", async () => {
    let tries = 0;
    await map(
      conversation(async () => {
        tries += 1;
        if (tries === 1) throw new Error("no chunk");
        return Face;
      }),
    );
    const title = await stand(true);
    expect(title).toHaveFocus();
    fireEvent.click(await within(river()).findByRole("button", { name: "Try again" }));
    expect(await screen.findByText("1 neighbours")).toBeInTheDocument();
  });

  it.each([
    ["deep in a folder", async () => enter("Notes")],
    ["at a feature", async () => goTo("Messages")],
  ])("is come to from another view of keeper's, though the map was left %s", async (_, walk) => {
    const { port, view } = await map();
    await walk();
    await settle();
    view.unmount();
    requestRiverPlace("conversation");
    render(<RiverView shell={shellWith(port)} />);
    expect(await screen.findByText("1 neighbours")).toBeInTheDocument();
    await settle(200);
    expect(screen.getByText("1 neighbours")).toBeInTheDocument();
    expect(crumbs()).toEqual(["All drives", "Restore map position"]);
  });

  it("stands again when the map was left on it, and is no second step", async () => {
    const { port, view } = await map();
    await enter("Notes");
    await stand();
    await waitFor(() => expect(given).toHaveLength(1));
    view.unmount();
    requestRiverPlace("conversation");
    render(<RiverView shell={shellWith(port)} />);
    await waitFor(() => expect(given).toHaveLength(2));
    await settle(200);
    expect(back()).toHaveAttribute("title", "Back to Notes");
    fireEvent.click(back());
    await screen.findByRole("list", { name: "Notes entries" });
  });

  it("stays put away when the person comes back to the map, from wherever", async () => {
    const { port, view } = await map();
    await enter("Notes");
    await stand();
    fireEvent.click(screen.getByRole("button", { name: "Put away" }));
    await screen.findByRole("list", { name: "Notes entries" });
    // To Files, or to the whole window and back: nobody asks for the stone.
    view.unmount();
    render(<RiverView shell={shellWith(port)} />);
    await screen.findByRole("list", { name: "Notes entries" });
    await settle(200);
    expect(crumbs()).toEqual(["All drives", "Notes"]);
    expect(screen.queryByText("1 neighbours")).toBeNull();
  });

  it("is not waited for by a map that was left on it when it has gone meanwhile", async () => {
    const { port, view } = await map();
    await enter("Notes");
    await stand();
    view.unmount();
    port.publish([COMPANION]);
    render(<RiverView shell={shellWith(port)} />);
    await screen.findByRole("list", { name: "Notes entries" });
    act(() => port.publish([COMPANION, conversation()]));
    await settle(200);
    // The next conversation is another one, and does not stand up unasked.
    expect(crumbs()).toEqual(["All drives", "Notes"]);
  });

  it("goes with its place: the map stands again by itself", async () => {
    const { port } = await map();
    await stand();
    act(() => port.publish([COMPANION]));
    await screen.findByRole("list", { name: "All drives entries" });
  });
});
