/**
 * The command of everything saved (E02-REQ-11…15; MW/AD-3, MW/AD-4) over the real map: listed and run
 * in the search bar, and changed in the Inspector. The port refuses as Rust does.
 */
import { act, fireEvent, screen, waitFor, within } from "@testing-library/react";
import { afterEach, beforeAll, describe, expect, it, vi } from "vitest";
import { resetCoreClientForTest } from "@/lib/core";
import { nodeLink } from "@/lib/links/keeper-link";
import { applied } from "@/lib/places/kept";
import { itsTurn } from "@/test/letter-turn";
import {
  answer,
  back,
  crumbs,
  enter,
  forward,
  goTo,
  NO_PINS,
  NOTES,
  opened,
  rig,
  river,
  settle,
} from "@/test/river-map-rig";
import { refusal } from "../../../../dev/mock-places";
import { RIVER_IDS } from "../../../../dev/river-fixture";
import { placesFixture, type placesPort } from "../../../../dev/river-places-fixture";
import { RIVER_MENU, SAVED_INSPECTOR, WATER_INSPECTOR } from "../pressed";
import { NO_QUESTION } from "../search-question";
import type { Pin, PlacesChange, PlacesDoc, PlaceVm } from "./contract";
import { newSearch } from "./kept-search-stone";

// What comes with its press is `pressed.test.tsx`'s: here it is there at once.
beforeAll(async () => {
  await Promise.all([RIVER_MENU.load(), SAVED_INSPECTOR.load(), WATER_INSPECTOR.load()]);
});

afterEach(() => {
  resetCoreClientForTest();
  vi.restoreAllMocks();
});

const WALK = nodeLink("tgdrive", RIVER_IDS.harborWalk);
const GONE = nodeLink("tgdrive", "n-gone");
const harbor = newSearch({ ...NO_QUESTION, text: "harbor" }, "Żółw");
const node = (link: string, title: string, folder = true): Pin => ({
  kind: "node",
  link,
  title,
  folder,
});
const place = (id: string): Pin => ({ kind: "place", id });
const SAVED: PlacesDoc = {
  ...NO_PINS,
  pins: [
    node(NOTES, "Notes"),
    node(WALK, "Harbor walk", false),
    place("messages"),
    node(GONE, "Zone"),
    { kind: "search", id: harbor.id },
  ],
  more: [place("tokens")],
  searches: [harbor],
};

/** A port that settles, keeps and refuses as `keeper_settings::journey_places` does. */
function portOf(doc: PlacesDoc, feeds: readonly PlaceVm[]): ReturnType<typeof placesPort> {
  let kept = applied(doc, { kind: "see", notices: [], atMs: 0 });
  const heard = new Set<() => void>();
  const subscribe = (changed: () => void) => {
    heard.add(changed);
    return () => heard.delete(changed);
  };
  const changes: PlacesChange[] = [];
  return {
    changes,
    publish: () => {},
    doc: { get: () => kept, subscribe },
    feeds: { get: () => feeds, subscribe },
    async change(change) {
      changes.push(change);
      const message = refusal(change, kept as Parameters<typeof refusal>[1]);
      if (message !== null) throw { code: "internal", message, retriable: false };
      kept = applied(kept, change);
      for (const one of heard) one();
    },
  };
}

async function stand(doc = SAVED) {
  const transport = rig();
  const { port } = await opened({ port: portOf(doc, placesFixture(0)) });
  await settle();
  const searched = () => transport.calls.filter(({ operation }) => operation === "graph.search");
  return { port, searched };
}

const bar = () => document.querySelector<HTMLInputElement>(".journey-search-input") as HTMLElement;
const words = () => (bar() as HTMLInputElement).value;
const folded = () => screen.queryByRole("tablist", { name: "How to search" }) === null;
const list = () => screen.queryByRole("listbox", { name: "Command completions" });
const items = () => (list() === null ? [] : within(list() as HTMLElement).getAllByRole("option"));
const labels = () =>
  items().map((item) => item.querySelector(".journey-commands-label")?.textContent);
const write = async (text: string) => {
  fireEvent.click(bar());
  act(() => bar().focus());
  fireEvent.change(bar(), { target: { value: text } });
  // The runtime comes with the unfolded bar.
  await waitFor(() => expect(document.querySelector("[data-command-menu]")).not.toBeNull());
};
const press = (key: string) => fireEvent.keyDown(bar(), { key });
const run = async (text: string) => {
  await write(text);
  press("Enter");
  await settle(200);
};
const inside = () => expect(river()).toContainElement(document.activeElement as HTMLElement);

describe("the list in the bar (E02-REQ-11)", () => {
  it("has keeper's own first, then the saved by name with icon, title and drive", async () => {
    await stand();
    await write("/");
    const own = labels().filter((label) => ["/cypher", "/nixi", "/recording"].includes(`${label}`));
    expect(own.length).toBeGreaterThan(0);
    expect(labels()).toEqual([
      ...own,
      "/harbor-walk",
      "/messages",
      "/notes",
      "/tokens",
      "/zolw",
      "/zone",
    ]);
    const said = (label: string) => items()[labels().indexOf(label)];
    expect(said("/notes")).toHaveTextContent("Folder/notesNotestgdrive");
    expect(said("/harbor-walk")).toHaveTextContent("File/harbor-walkHarbor walktgdrive");
    expect(said("/zolw")).toHaveTextContent("Kept search/zolwŻółwEvery drive");
    expect(said("/tokens")).toHaveTextContent("Feature/tokensTokensNot in this window");
    for (const item of items().slice(own.length)) expect(item.querySelector("svg")).not.toBeNull();
  });

  it("is narrowed by what is typed, with accents or without, and the marked one is in view", async () => {
    await stand();
    const seen = vi.fn();
    HTMLElement.prototype.scrollIntoView = seen;
    await write("/zo");
    expect(labels()).toEqual(["/zolw", "/zone"]);
    seen.mockClear();
    press("ArrowDown");
    expect(items()[1]).toHaveAttribute("aria-selected", "true");
    expect(seen.mock.contexts).toEqual([items()[1]]);
    await write("/żó");
    expect(labels()).toEqual(["/zolw", "/zone"]);
    await write("/żół");
    expect(labels()).toEqual(["/zolw"]);
    press("Tab");
    expect(words()).toBe("/zolw");
  });
});

describe("a saved command (E02-REQ-12)", () => {
  it("goes to a folder, and Back returns; the bar is folded and holds nothing", async () => {
    await stand();
    await run("/notes");
    await screen.findByRole("list", { name: "Notes entries" });
    expect(folded()).toBe(true);
    expect(words()).toBe("");
    inside();
    fireEvent.click(back());
    await screen.findByRole("list", { name: "All drives entries" });
  });

  it("goes to a file in its folder, to a feature, and to a kept search", async () => {
    await stand();
    await run("/harbor-walk");
    await waitFor(() => expect(crumbs().slice(-1)).toEqual(["Harbor walk"]));
    await run("/messages");
    expect(await screen.findByRole("heading", { name: "Messages" })).toHaveFocus();
    await run("/zolw");
    await waitFor(() => expect(answer()).not.toBeNull());
    expect(words()).toBe("harbor");
    expect(folded()).toBe(true);
    // From an answer too: Back returns to it, not to what stood under it.
    await run("/notes");
    await screen.findByRole("list", { name: "Notes entries" });
    expect(words()).toBe("");
    expect(back()).toHaveAttribute("title", "Back to “harbor”");
    fireEvent.click(back());
    await waitFor(() => expect(answer()).not.toBeNull());
  });

  it("is chosen with a press, and as the marked one with Enter", async () => {
    await stand();
    await write("/");
    fireEvent.click(items()[labels().indexOf("/messages")]);
    await screen.findByRole("heading", { name: "Messages" });
    await write("/");
    while (items()[labels().indexOf("/notes")].ariaSelected !== "true") press("ArrowDown");
    expect(screen.getByText("Enter goes to Notes.")).toBeInTheDocument();
    press("Enter");
    await screen.findByRole("list", { name: "Notes entries" });
    // The first that begins so, where keeper has none that does.
    await run("/zo");
    await waitFor(() => expect(answer()).not.toBeNull());
  });

  it("moves nobody who is there, and leaves what is ahead", async () => {
    await stand();
    await enter("Notes");
    goTo("Messages");
    await screen.findByRole("heading", { name: "Messages" });
    fireEvent.click(back());
    await screen.findByRole("list", { name: "Notes entries" });
    await run("/notes");
    expect(crumbs()).toEqual(["All drives", "Notes"]);
    expect(words()).toBe("");
    expect(back()).toHaveAttribute("title", "Back to All drives");
    expect(forward()).toHaveAttribute("title", "Forward to Messages");
    inside();
  });

  it("leaves the answer that stands", async () => {
    await stand();
    goTo("Żółw");
    await waitFor(() => expect(answer()).not.toBeNull());
    await settle(200);
    const steps = back().title;
    await run("/zolw");
    expect(answer()).not.toBeNull();
    expect(answer()).toHaveTextContent("“harbor”");
    expect(words()).toBe("harbor");
    expect(folded()).toBe(true);
    expect(back()).toHaveAttribute("title", steps);
    expect(answer()).toContainElement(document.activeElement as HTMLElement);
  });

  it("says what its flag says of a thing that is gone", async () => {
    await stand();
    await run("/zone");
    expect(screen.getByRole("alert")).toHaveTextContent("Zone is gone.");
    expect(folded()).toBe(true);
    expect(words()).toBe("");
    expect(crumbs()).toEqual(["All drives"]);
  });

  it("says that a feature is not in this window, and the bar stays", async () => {
    await stand();
    await run("/tokens");
    expect(screen.getByText("Tokens is not in this window.")).toBeInTheDocument();
    expect(folded()).toBe(false);
    expect(words()).toBe("/tokens");
  });

  it("takes no text and no drive", async () => {
    await stand();
    await run("/notes some words");
    expect(screen.getByText("/notes takes no text.")).toBeInTheDocument();
    await run("/notes::tgdrive");
    expect(screen.getByText("/notes takes no drive.")).toBeInTheDocument();
    expect(crumbs()).toEqual(["All drives"]);
  });
});

describe("an unknown command (E02-REQ-15)", () => {
  it("is said, and never searched for", async () => {
    const { searched } = await stand();
    await settle(200);
    const before = searched().length;
    for (const text of ["/nothing-like-it", "/plan-2027", "/żaba"]) {
      await run(text);
      await settle(250);
      expect(screen.getByText(`Unknown command: ${text}.`)).toBeInTheDocument();
    }
    expect(searched()).toHaveLength(before);
  });

  it("is so before the runtime has come too, and a saved one runs then", async () => {
    vi.resetModules();
    // Everything anew, so the bar has not loaded its runtime yet.
    const { useBarCommands } = await import("../commands/use-commands");
    const { renderHook } = await import("@testing-library/react");
    const go = vi.fn(() => true);
    const cancel = vi.fn();
    const kept = applied(SAVED, { kind: "see", notices: [], atMs: 0 });
    const hook = renderHook(
      ({ text }) =>
        useBarCommands({
          text,
          cypher: false,
          unfolded: false,
          saved: {
            places: { doc: kept, byId: new Map(), links: { get: () => undefined } },
            go,
          },
          onText: () => {},
          onCancelSearch: cancel,
          onOpenCypher: () => {},
          onDone: () => {},
        }),
      { initialProps: { text: "/plan-2027" } },
    );
    const enterNow = () => {
      const event = {
        key: "Enter",
        nativeEvent: {},
        preventDefault: vi.fn(),
        stopPropagation() {},
      };
      return hook.result.current.onKeyDown(event as never);
    };
    expect(hook.result.current.menu).toBeNull();
    // Taken by the commands: the bar does not search.
    expect(enterNow()).toBe(true);
    hook.rerender({ text: "/notes" });
    expect(enterNow()).toBe(true);
    await waitFor(() => expect(go).toHaveBeenCalledExactlyOnceWith(kept.pins[0]));
    expect(cancel).not.toHaveBeenCalled();
  });
});

const panel = () => screen.queryByRole("complementary", { name: "Inspector" });
const row = () => within(panel() as HTMLElement).queryByRole("group", { name: "Command" });
const change = (name: string) =>
  screen.getByRole("button", { name: `Change the command /${name}` });
const field = () => screen.getByRole<HTMLInputElement>("textbox", { name: "Command" });
const inspect = async () => {
  fireEvent.click(screen.getByRole("button", { name: "Options" }));
  fireEvent.click(screen.getByRole("menuitemcheckbox", { name: /^Inspector/ }));
  await waitFor(() => expect(panel()).not.toBeNull());
};
const rename = async (from: string, to: string) => {
  fireEvent.click(change(from));
  expect(field()).toHaveFocus();
  expect(field()).toHaveValue(from);
  fireEvent.change(field(), { target: { value: to } });
  fireEvent.submit(field().closest("form") as HTMLFormElement);
  await settle();
};

describe("the row Command (E02-REQ-13, 14)", () => {
  const messages = async () => {
    goTo("Messages");
    await screen.findByRole("heading", { name: "Messages" });
  };
  const notes = async () => {
    await enter("Notes");
  };
  const search = async () => {
    goTo("Żółw");
    await waitFor(() => expect(answer()).not.toBeNull());
    await settle(200);
  };

  it.each([
    ["a node", notes, "notes", () => screen.findByRole("list", { name: "Notes entries" })],
    ["a feature", messages, "messages", () => screen.findByRole("heading", { name: "Messages" })],
    ["a kept search", search, "zolw", () => waitFor(() => expect(answer()).not.toBeNull())],
  ])("renames the command of %s, which is listed and run under it", async (_, go, from, there) => {
    await stand();
    await go();
    await inspect();
    await rename(from, "quay");
    expect(change("quay")).toHaveFocus();
    // Elsewhere, then back by the new name.
    await run("/harbor-walk");
    await waitFor(() => expect(crumbs().slice(-1)).toEqual(["Harbor walk"]));
    await write("/");
    expect(labels()).toContain("/quay");
    expect(labels()).not.toContain(`/${from}`);
    await run("/quay");
    await there();
  });

  it("is taken back by Escape, which closes nothing else", async () => {
    await stand();
    await messages();
    await inspect();
    fireEvent.click(change("messages"));
    // A letter that closes the Inspector elsewhere is a letter here.
    fireEvent.keyDown(field(), { key: "i" });
    fireEvent.change(field(), { target: { value: "post" } });
    fireEvent.keyDown(field(), { key: "Escape" });
    expect(change("messages")).toHaveFocus();
    expect(panel()).not.toBeNull();
    fireEvent.keyDown(change("messages"), { key: "Escape" });
    expect(panel()).toBeNull();
    expect(crumbs()).toEqual(["All drives", "Messages"]);
    expect(screen.getByRole("heading", { name: "Messages" })).toHaveFocus();
  });

  it("is made of the title again when it is left empty", async () => {
    await stand();
    await notes();
    await inspect();
    await rename("notes", "quay");
    await rename("quay", "");
    expect(change("notes")).toBeInTheDocument();
  });

  it.each([
    ["messages", "Something else you saved has this command."],
    ["nixi", "keeper has a command of this name itself."],
    ["A b!", "A command is up to 40 letters from a to z"],
  ])("says why %j is refused, and the old one stands", async (name, why) => {
    const { port } = await stand();
    await notes();
    await inspect();
    await rename("notes", name);
    expect(within(row() as HTMLElement).getByRole("alert")).toHaveTextContent(why);
    expect(field()).toHaveValue(name);
    expect(field()).toHaveFocus();
    expect(field()).toHaveAccessibleDescription(expect.stringContaining(why));
    expect(port.doc.get()?.commands?.[`node:${NOTES}`]).toBe("notes");
    fireEvent.keyDown(field(), { key: "Escape" });
    expect(change("notes")).toHaveFocus();
  });

  it("stands folded and unfolded", async () => {
    await stand();
    await notes();
    await inspect();
    fireEvent.click(screen.getByTestId("journey-inspector-toggle"));
    expect(change("notes")).toBeInTheDocument();
  });

  it("is there of a node that cannot be read", async () => {
    rig({
      answer: (operation) => {
        if (operation === "graph.view_node") throw new Error("offline");
        return undefined;
      },
    });
    await opened({ port: portOf(SAVED, placesFixture(0)) });
    await notes();
    await inspect();
    await waitFor(() =>
      expect(within(panel() as HTMLElement).getByRole("alert")).toBeInTheDocument(),
    );
    await rename("notes", "quay");
    expect(change("quay")).toBeInTheDocument();
  });

  it("is not there of what is not saved", async () => {
    await stand({ ...SAVED, pins: [null, null, place("messages"), null, null], searches: [] });
    await notes();
    await inspect();
    expect(row()).toBeNull();
    fireEvent.click(screen.getByRole("button", { name: "Close inspector" }));
    await messages();
    await act(async () => {
      fireEvent.click(screen.getByRole("button", { name: /^Pinned\. Unpin Messages/ }));
    });
    fireEvent.keyDown(screen.getByRole("heading", { name: "Messages" }), { key: "i" });
    await itsTurn();
    expect(panel()).toBeNull();
  });

  it("is the search's until a result is picked, which has its own Inspector", async () => {
    await stand();
    await search();
    await inspect();
    expect(panel()).toHaveTextContent("Kept search");
    expect(panel()).toHaveTextContent("What “harbor” finds now.");
    expect(change("zolw")).toBeInTheDocument();
    const first = answer()?.querySelector<HTMLElement>("[data-row]") as HTMLElement;
    fireEvent.keyDown(first, { key: "i" });
    await waitFor(() => expect(panel()).not.toHaveTextContent("Kept search"));
    expect(panel()).not.toBeNull();
    expect(screen.queryByRole("button", { name: "Change the command /zolw" })).toBeNull();
  });

  it("is the answer's where one stands over a feature's stone, and never that feature's", async () => {
    await stand();
    goTo("Messages");
    await screen.findByRole("heading", { name: "Messages" });
    await search();
    await inspect();
    expect(panel()).toHaveTextContent("Kept search");
    const first = answer()?.querySelector<HTMLElement>("[data-row]") as HTMLElement;
    fireEvent.keyDown(first, { key: "i" });
    await waitFor(() => expect(panel()).not.toHaveTextContent("Kept search"));
    expect(panel()).not.toBeNull();
    expect(panel()).not.toHaveTextContent("Feature");
    expect(screen.queryByRole("group", { name: "Command" })).toBeNull();
  });

  it("stays open when the command of the feature one stands on is run", async () => {
    await stand();
    goTo("Messages");
    await screen.findByRole("heading", { name: "Messages" });
    await inspect();
    await run("/messages");
    expect(panel()).toHaveTextContent("Feature");
    expect(change("messages")).toBeInTheDocument();
  });

  it("leaves an Escape that ends a composition to the field", async () => {
    await stand();
    goTo("Messages");
    await screen.findByRole("heading", { name: "Messages" });
    await inspect();
    fireEvent.click(change("messages"));
    fireEvent.keyDown(field(), { key: "Escape", isComposing: true });
    expect(field()).toHaveValue("messages");
  });
});
