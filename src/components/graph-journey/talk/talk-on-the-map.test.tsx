/** The conversation on the real map: its room, its key, what it is about, and where it is not offered. */
import { act, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { RiverTalkProps } from "@/components/workspace/river-talk";
import { resetCoreClientForTest } from "@/lib/core";
import type { RoomOnRiver } from "@/lib/room/ground";
import { platformStore } from "@/lib/stores/platform";
import { rig, settle, shellWith } from "@/test/river-map-rig";
import { docFixture, placesFixture, placesPort } from "../../../../dev/river-places-fixture";
import type { PlaceVm } from "../places/contract";
import RiverView from "../river-view";
import type { JourneyShell } from "../shell-port";

const COMPANION: PlaceVm = {
  id: "companion",
  title: "Companion",
  icon: "agent",
  cloth: "jade",
  folders: [],
  reading: { tone: "quiet", text: "All settled" },
  face: { acts: [], rows: [], links: [], empty: "Nothing." },
  ties: [],
};

/** Stands for the panel the shell brings: it says what it was given. */
function Panel({ subject, dictate, onFold, onSubjectRemoved }: RiverTalkProps) {
  return (
    <aside className="journey-talk" aria-label="Conversation">
      <p>{subject === null ? "about nothing" : `about ${subject.title}, ${subject.link}`}</p>
      <p>{`microphone ${dictate}`}</p>
      <button type="button" onClick={onFold}>
        Fold
      </button>
      <button type="button" onClick={onSubjectRemoved}>
        Take off
      </button>
    </aside>
  );
}

const linux = platformStore.getState().desktop;
beforeEach(() => {
  platformStore.setState({ desktop: { ...linux, chord: "linux" } as typeof linux });
  vi.stubGlobal("localStorage", undefined);
  for (const [name, size] of [
    ["clientWidth", 1260],
    ["clientHeight", 910],
  ] as const) {
    vi.spyOn(Element.prototype, name, "get").mockImplementation(function (this: Element) {
      return this.classList.contains("journey-plane") ? size : 0;
    });
  }
});
afterEach(() => {
  platformStore.setState({ desktop: linux });
  resetCoreClientForTest();
  vi.unstubAllGlobals();
  vi.restoreAllMocks();
});

async function open(places: PlaceVm[], more: Partial<JourneyShell> = {}) {
  rig();
  const port = placesPort(places, docFixture(0));
  const shell: JourneyShell = {
    ...shellWith(port),
    talk: { panel: async () => Panel, dictates: () => true },
    commands: { pinnedCompanion: () => ({ label: "Nixi", threadId: "t", environmentId: null }) },
    ...more,
  };
  const view = render(<RiverView shell={shell} />);
  await screen.findByRole("list", { name: "All drives entries" });
  return (room: RoomOnRiver | null) => view.rerender(<RiverView shell={shell} room={room} />);
}

const others = () => placesFixture(0).filter(({ id }) => id !== "companion");
const line = () => screen.queryByRole("button", { name: /^Ask / });
const panel = () => screen.queryByRole("complementary", { name: "Conversation" });
const key = () => fireEvent.keyDown(window, { key: "\\", code: "Backslash", altKey: true });

describe("the conversation on the map", () => {
  it("is asked from its line by name, stands in the preview's place and folds back to it", async () => {
    await open([...others(), COMPANION]);
    await waitFor(() => expect(line()).toHaveAccessibleName("Ask Nixi"));
    // The preview comes after the map, in a part of its own.
    await waitFor(() =>
      expect(document.querySelectorAll('[data-place="right"]')).not.toHaveLength(0),
    );
    fireEvent.click(line() as HTMLElement);
    await waitFor(() => expect(panel()).toBeInTheDocument());
    expect(line()).toBeNull();
    expect(document.querySelectorAll('[data-place="right"]')).toHaveLength(0);
    // The top of the drives is about nothing; a folder is about itself.
    expect(panel()).toHaveTextContent("about nothing");
    const fold = screen.getByRole("button", { name: "Fold" });
    act(() => fold.focus());
    fireEvent.click(fold);
    await waitFor(() => expect(line()).toHaveFocus());
    await waitFor(() =>
      expect(document.querySelectorAll('[data-place="right"]')).not.toHaveLength(0),
    );
  });

  it("goes along where the person walks, and is about what is before them", async () => {
    await open([...others(), COMPANION]);
    key();
    await waitFor(() => expect(panel()).toBeInTheDocument());
    // The preview gave its place away: the row leads there.
    fireEvent.click(screen.getByRole("button", { name: "Enter Notes" }));
    await screen.findByRole("list", { name: "Notes entries" });
    await waitFor(() => expect(panel()).toHaveTextContent("about Notes, keeper://d/"));
    fireEvent.click(screen.getByRole("button", { name: "Take off" }));
    expect(panel()).toHaveTextContent("about nothing");
    key();
    await waitFor(() => expect(panel()).toBeNull());
  });

  it("is not unfolded by its key under a view, where nobody would see it", async () => {
    const under = await open([...others(), COMPANION]);
    await waitFor(() => expect(line()).not.toBeNull());
    const door = {
      leave: vi.fn(),
      back: vi.fn(),
      focus: vi.fn(),
      owns: () => false,
      place: vi.fn(),
      makeWay: vi.fn(),
    };
    under({ view: "sync", title: "Sync", width: 640, covered: false, door });
    key();
    await settle();
    expect(panel()).toBeNull();
    // Options does not offer it either.
    fireEvent.click(screen.getByRole("button", { name: "Options" }));
    await screen.findByRole("menuitem", { name: /^Search / });
    expect(screen.queryByRole("menuitem", { name: /^Ask Nixi/ })).toBeNull();
    fireEvent.keyDown(document.activeElement ?? document.body, { key: "Escape" });
    under(null);
    key();
    await waitFor(() => expect(panel()).toBeInTheDocument());
  });

  it("starts the microphone from the line", async () => {
    await open([...others(), COMPANION]);
    fireEvent.click(await screen.findByRole("button", { name: /^Dictate to / }));
    await waitFor(() => expect(panel()).toHaveTextContent("microphone 1"));
  });

  it.each([
    ["the companion is off", others(), {}],
    ["the shell brings none, as on the web", [...others(), COMPANION], { talk: undefined }],
  ] as const)("is not offered where %s", async (_, places, more) => {
    await open([...places], more);
    await settle();
    expect(line()).toBeNull();
    key();
    await settle();
    expect(panel()).toBeNull();
  });

  it("says so when it could not come, and folds", async () => {
    await open([...others(), COMPANION], {
      talk: { panel: () => Promise.reject(new Error("no chunk")), dictates: () => false },
    });
    fireEvent.click(await waitFor(() => line() as HTMLElement));
    expect(await screen.findByRole("alert")).toHaveTextContent("could not open the conversation");
    expect(line()).toBeInTheDocument();
  });
});
