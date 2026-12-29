/**
 * Walking while things are on their way (epic-journey-places, E06-REQ-06, 07): a step while a frame,
 * a link or an answer is awaited, features and rows that come late or are gone, and keys with nothing
 * focused. Each was found by the independent review of the walk.
 */
import { act, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";
import { coreClient, resetCoreClientForTest } from "@/lib/core";
import type { GraphSearchOutput } from "@/lib/core/gen/operations";
import { nodeLink } from "@/lib/links/keeper-link";
import { requestRiverNode, resetRequestedPlaceForTest } from "@/lib/places/requested-place";
import { primaryViewStore, RIVER_VIEW } from "@/lib/stores/primary-view";
import { itsTurn } from "@/test/letter-turn";
import {
  altLeft,
  answer,
  back,
  crumbs,
  enter,
  flags,
  forward,
  gate,
  goHome,
  goTo,
  NO_PINS,
  NOTES,
  opened,
  pressStone,
  rig,
  river,
  settle,
  shellWith,
} from "@/test/river-map-rig";
import { RIVER_DRIVES, RIVER_IDS } from "../../../../dev/river-fixture";
import { docFixture, placesFixture } from "../../../../dev/river-places-fixture";
import { growSearch } from "../../../../dev/river-search-fixture";
import RiverView from "../river-view";
import type { PlaceRow, PlaceVm } from "./contract";

const type = async (text: string) => {
  fireEvent.change(document.querySelector(".journey-search-input") as HTMLElement, {
    target: { value: text },
  });
  await waitFor(() => expect(answer()).not.toBeNull());
  await settle(300);
};
const heading = (name: string) => screen.findByRole("heading", { name });
const withRows = (id: string, rows: PlaceRow[]): PlaceVm[] =>
  placesFixture(0).map((place) =>
    place.id === id ? { ...place, face: { ...place.face, rows } } : place,
  );
/** tgdrive's graph is not on this device until `come`. */
function lateDrive() {
  let here = false;
  return {
    come: () => {
      here = true;
    },
    answer: (operation: string, input: unknown) => {
      const { target } = input as { target?: { domain: string } };
      if (!here && operation === "graph.river" && target?.domain === "tgdrive") {
        throw {
          code: "UNAVAILABLE",
          reason: "graph_unavailable",
          message: "not here yet",
          retryable: true,
        };
      }
      return undefined;
    },
  };
}

afterEach(() => {
  resetCoreClientForTest();
  vi.restoreAllMocks();
  vi.useRealTimers();
});

describe("a step while a frame is on its way", () => {
  it("goes back to the stone on screen, and the new one never comes", async () => {
    const slow = gate((op, { focus }) => op === "graph.river" && focus === RIVER_IDS.notes);
    slow.rig();
    await opened();
    slow.shut();
    pressStone("Notes");
    await settle();
    fireEvent.click(back());
    await slow.open();
    await settle();
    expect(crumbs()).toEqual(["All drives"]);
  });

  it("takes two quick ones as two", async () => {
    const slow = gate((op, { focus }) => op === "graph.river" && focus === RIVER_IDS.notes);
    const transport = slow.rig();
    await opened();
    await enter("Notes");
    await goHome();
    act(() => transport.emit([], true));
    await settle();
    slow.shut();
    fireEvent.click(back());
    fireEvent.click(back());
    await slow.open();
    expect(crumbs()).toEqual(["All drives"]);
    expect(forward()).toBeEnabled();
  });

  it("goes back from a file's flag that has not opened yet", async () => {
    const slow = gate(
      (op, { focus, budget }) => op === "graph.river" && focus === RIVER_IDS.notes && budget !== 1,
    );
    slow.rig();
    const link = nodeLink("tgdrive", "f-notes-4");
    await opened({
      doc: {
        ...NO_PINS,
        pins: [{ kind: "node", link, title: "File", folder: false }, null, null, null, null],
      },
    });
    await settle(200);
    await enter("Session records");
    slow.shut();
    goTo("");
    await settle();
    fireEvent.click(back());
    await slow.open();
    await settle(200);
    expect(crumbs()).toEqual(["All drives", "Session records"]);
  });

  it("keeps nobody from what is asked for from outside once it failed, and comes with Retry", async () => {
    primaryViewStore.setState({ view: RIVER_VIEW });
    resetRequestedPlaceForTest();
    let broken = false;
    rig({
      answer: (op, input) => {
        if (
          broken &&
          op === "graph.river" &&
          (input as { focus?: string }).focus === RIVER_IDS.notes
        ) {
          throw { code: "UNAVAILABLE", reason: "gone", message: "not now", retryable: true };
        }
        return undefined;
      },
    });
    await opened();
    await enter("Notes");
    await enter("Journal");
    broken = true;
    fireEvent.click(back());
    const retry = await screen.findByRole("button", { name: "Retry" });
    broken = false;
    fireEvent.click(retry);
    await screen.findByRole("list", { name: "Notes entries" });
    expect(forward()).toHaveAccessibleName("Forward to Journal");

    fireEvent.click(forward());
    await screen.findByRole("list", { name: "Journal entries" });
    broken = true;
    fireEvent.click(back());
    await screen.findByRole("button", { name: "Retry" });
    act(() => requestRiverNode(nodeLink("tgdrive", RIVER_IDS.sessions)));
    await screen.findByRole("list", { name: "Session records entries" });
    resetRequestedPlaceForTest();
  });

  it("puts nothing back once it failed and they stayed, though the drive changes there", async () => {
    let broken = false;
    const transport = rig({
      answer: (op) => {
        if (broken && op === "graph.river") {
          throw { code: "UNAVAILABLE", reason: "gone", message: "not now", retryable: true };
        }
        return undefined;
      },
    });
    await opened();
    goTo("Messages");
    await heading("Messages");
    // Over the same stone, with one drive less.
    fireEvent.click(screen.getByRole("button", { name: "Options" }));
    fireEvent.click(await screen.findByRole("menuitemcheckbox", { name: "neuradrive" }));
    await settle(200);
    // What was read before is forgotten, so the step has to ask, and is refused.
    broken = true;
    act(() => transport.emit([], true));
    await screen.findByRole("button", { name: "Retry" });
    const asked = transport.calls.length;
    fireEvent.click(back());
    await waitFor(() => expect(transport.calls.length).toBeGreaterThan(asked));
    await settle(200);
    expect(screen.getByRole("heading", { name: "Messages" })).toBeInTheDocument();
    broken = false;
    act(() => transport.emit([], true));
    await settle(300);
    expect(screen.queryByRole("button", { name: "Retry" })).toBeNull();
    expect(screen.getByRole("heading", { name: "Messages" })).toBeInTheDocument();
  });

  it("is overtaken by a stone pressed after it, however slow it was", async () => {
    const slow = gate((op) => op === "graph.view_node");
    slow.rig();
    const { view, port } = await opened({ doc: NO_PINS });
    await enter("Notes");
    await enter("Journal");
    await enter("2026");
    await goHome();
    view.unmount();
    render(<RiverView shell={shellWith(port)} />);
    await screen.findByRole("list", { name: "All drives entries" });
    await settle();
    slow.shut();
    fireEvent.click(back());
    await settle();
    pressStone("Session records");
    await settle(200);
    await slow.open();
    await settle(200);
    expect(crumbs()).toEqual(["All drives", "Session records"]);
  });

  it("keeps the bank where it was when the drives change meanwhile", async () => {
    const slow = gate((op, { focus }) => op === "graph.river" && focus !== RIVER_IDS.notes);
    const transport = slow.rig();
    await opened({ doc: NO_PINS });
    const bank = () =>
      [...document.querySelectorAll('[data-place="right"] .journey-title-text')]
        .map((title) => title.textContent)
        .join("|");
    fireEvent.click(screen.getByRole("button", { name: "Next collections" }));
    await settle(100);
    const was = bank();
    pressStone(was.split("|")[0]);
    await settle(100);
    act(() => transport.emit([], true));
    await settle(100);
    slow.shut();
    fireEvent.click(back());
    await settle();
    act(() => transport.emit([], true));
    await slow.open();
    await settle(800);
    expect(crumbs()).toEqual(["All drives"]);
    expect(bank()).toBe(was);
  });
});

describe("an answer on its way, and one that went", () => {
  it("is a stand of its own while it is awaited: two quick steps lose nothing", async () => {
    const slow = gate((op) => op === "graph.search");
    slow.rig();
    await opened();
    await enter("Notes");
    await type("harbor");
    goTo("Messages");
    await heading("Messages");
    slow.shut();
    fireEvent.click(back());
    await settle();
    fireEvent.click(back());
    await slow.open();
    await settle(300);
    expect(crumbs()).toEqual(["All drives", "Notes"]);
    expect(answer()).toBeNull();
    expect(forward()).toHaveAttribute("title", "Forward to “harbor”");
  });

  it("counts the bar's next answer when a flag's was called off", async () => {
    const slow = gate((op) => op === "graph.search");
    slow.rig();
    await opened();
    await settle(200);
    await enter("Notes");
    slow.shut();
    goTo("harbor");
    await settle();
    altLeft();
    await settle();
    await slow.open();
    await type("ferry");
    expect(back()).toHaveAttribute("title", "Back to Notes");
  });

  it.each([
    ["is where one was", false],
    ["leaves one who went on to another row there", true],
  ])("gone back to while a drive is slow, %s once all is there", async (_, wentOn) => {
    const slow = gate(
      (op, input) =>
        op === "graph.search" && (input.target as { domain: string }).domain === "neuradrive",
    );
    slow.rig();
    growSearch();
    await opened();
    await type("what did we agree about the harbor berth");
    const rows = () => [...(answer() as HTMLElement).querySelectorAll<HTMLElement>("[data-row]")];
    const focused = () => (document.activeElement as HTMLElement).dataset.row;
    const theirs = rows().find(({ dataset }) => dataset.row?.startsWith("tf-")) as HTMLElement;
    const id = theirs.dataset.row;
    fireEvent.click(theirs);
    goTo("Messages");
    await heading("Messages");
    slow.shut();
    fireEvent.click(back());
    await waitFor(() => expect(answer()).toHaveTextContent("Still searching neuradrive."));
    expect(rows().some(({ dataset }) => dataset.row === id)).toBe(false);
    if (wentOn) {
      rows()[0].focus();
      fireEvent.keyDown(rows()[0], { key: "ArrowDown" });
      await settle();
    }
    const at = focused();
    await slow.open();
    await settle(200);
    expect(answer()).not.toHaveTextContent("Still searching");
    if (wentOn) expect([focused(), focused() === id]).toEqual([at, false]);
    else expect(focused()).toBe(id);
  });

  it("leaves no step to where one is when Escape ends it", async () => {
    rig();
    await opened();
    await type("harbor");
    fireEvent.keyDown(answer() as HTMLElement, { key: "Escape" });
    await settle();
    expect(back()).toBeDisabled();
    await enter("Notes");
    await type("harbor");
    fireEvent.keyDown(answer() as HTMLElement, { key: "Escape" });
    await settle();
    fireEvent.click(back());
    await screen.findByRole("list", { name: "All drives entries" });
  });

  it("ends for All drives when it stands over All drives", async () => {
    rig();
    await opened();
    await type("harbor");
    fireEvent.keyDown(answer() as HTMLElement, { key: "Home", code: "Home" });
    await settle();
    expect(answer()).toBeNull();
  });

  it("leads to the folder under a feature by its row, and by Back through the feature", async () => {
    rig();
    await opened();
    await enter("Notes");
    goTo("Messages");
    await heading("Messages");
    await type("notes");
    fireEvent.click(answer()?.querySelector(`[data-row="${RIVER_IDS.notes}"]`) as HTMLElement);
    await screen.findByRole("list", { name: "Notes entries" });
    fireEvent.click(back());
    await waitFor(() => expect(answer()).not.toBeNull());
    fireEvent.click(back());
    await heading("Messages");
    await type("harbor");
    const left = () =>
      document.querySelector('[data-place="parent"] [data-stone-button]') as HTMLElement;
    fireEvent.click(left());
    await heading("Messages");
    fireEvent.click(left());
    await screen.findByRole("list", { name: "Notes entries" });
  });

  it("leaves what a person saw of a kept search known, however new it was", async () => {
    let grown = false;
    let newest: string | null = null;
    const inner = new WeakSet<object>();
    const transport = rig({
      answer: (operation, input) => {
        if (operation !== "graph.search" || inner.has(input as object)) return undefined;
        const asked = { ...(input as { target: { domain: string } }) };
        inner.add(asked);
        return transport.call(operation, asked).then((found) => {
          const all = found as GraphSearchOutput;
          if (asked.target.domain !== "tgdrive") return all;
          const last = all.hits[all.hits.length - 1];
          newest = last?.placed?.node.link ?? null;
          return grown ? all : { ...all, hits: all.hits.slice(0, -1), count: all.count - 1 };
        });
      },
    });
    const { port } = await opened();
    await settle(400);
    goTo("harbor");
    await waitFor(() => expect(answer()).not.toBeNull());
    await settle(300);
    goTo("Messages");
    await settle(200);
    grown = true;
    act(() => transport.emit([], false));
    await settle(200);
    goTo("harbor");
    await waitFor(() => expect(answer()).not.toBeNull());
    await settle(900);
    goTo("Messages");
    await settle(200);
    expect(port.doc.get()?.searches[0].known).toContain(newest);
  });
});

describe("what comes late, or is gone", () => {
  it("does not move a person who went on before a link was found", async () => {
    const slow = gate((op) => op === "link.resolve");
    slow.rig();
    const link = nodeLink("tgdrive", RIVER_IDS.journal);
    await opened({
      places: withRows("messages", [
        { id: "x", title: "Attachment", target: { to: "node", link } },
      ]),
    });
    goTo("Messages");
    await heading("Messages");
    slow.shut();
    fireEvent.click(within(river()).getByRole("button", { name: "Open Attachment" }));
    await settle();
    goTo("Settings");
    await heading("Settings");
    await slow.open();
    await settle();
    expect(screen.getByRole("heading", { name: "Settings" })).toBeInTheDocument();
  });

  it("waits on its stone for a feature that says itself a moment later", async () => {
    rig();
    const { view, port } = await opened();
    goTo("Recordings");
    await heading("Recordings");
    const all = port.feeds.get();
    view.unmount();
    port.publish(all.filter(({ id }) => id !== "recordings"));
    render(<RiverView shell={shellWith(port)} />);
    await settle(300);
    act(() => port.publish(all));
    expect(await heading("Recordings")).toBeInTheDocument();
  });

  it("passes over a feature that is not here any more, and says so", async () => {
    rig();
    const { port } = await opened();
    await enter("Session records");
    goTo("Messages");
    await heading("Messages");
    await goHome();
    act(() => port.publish(port.feeds.get().filter(({ id }) => id !== "messages")));
    fireEvent.click(back());
    await screen.findByRole("list", { name: "Session records entries" });
    expect(screen.getByRole("alert")).toHaveTextContent("Messages is not here now.");
  });

  it("gives the focus to the stone when the row they left through is gone", async () => {
    rig();
    const row: PlaceRow = { id: "gone", title: "Gone one", target: { to: "node", link: NOTES } };
    const stays: PlaceRow = { id: "stays", title: "Stays" };
    const { port } = await opened({ places: withRows("notifications", [row, stays]) });
    goTo("Notifications");
    await heading("Notifications");
    fireEvent.click(within(river()).getByRole("button", { name: "Open Gone one" }));
    await screen.findByRole("list", { name: "Notes entries" });
    act(() => port.publish(withRows("notifications", [stays])));
    river().querySelector<HTMLElement>("[data-stone-button]")?.focus();
    altLeft();
    const title = await heading("Notifications");
    await waitFor(() => expect(title).toHaveFocus(), { timeout: 3_000 });
    // And it is not taken away again when the row returns.
    act(() => port.publish(withRows("notifications", [row, stays])));
    await settle();
    expect(title).toHaveFocus();
  });

  it("finds a pinned folder again when its drive comes", async () => {
    const drive = lateDrive();
    rig({ answer: drive.answer });
    vi.useFakeTimers({ shouldAdvanceTime: true });
    await opened({
      doc: {
        ...NO_PINS,
        pins: [{ kind: "node", link: NOTES, title: "Notes", folder: true }, null, null, null, null],
      },
    });
    await act(async () => void (await vi.advanceTimersByTimeAsync(300)));
    expect(flags()).toHaveTextContent("Not here now");
    drive.come();
    await act(async () => void (await vi.advanceTimersByTimeAsync(20_000)));
    expect(flags()).not.toHaveTextContent("Not here now");
  });

  it("knows a pinned folder that another drive joined", async () => {
    const drive = lateDrive();
    const transport = rig({ answer: drive.answer });
    const { port } = await opened({ doc: NO_PINS });
    await enter("Session records");
    fireEvent.keyDown(river(), { key: "p", code: "KeyP" });
    await itsTurn();
    drive.come();
    act(() => transport.emit([], true));
    await settle(300);
    const retry = screen.queryByRole("button", { name: "Retry" });
    if (retry !== null) fireEvent.click(retry);
    await settle(300);
    fireEvent.keyDown(river(), { key: "p", code: "KeyP" });
    await itsTurn();
    expect(port.changes.map(({ kind }) => kind)).toEqual(["pin", "unpin"]);
  });

  it("offers nothing that was visited over other drives", async () => {
    rig();
    const { view, port } = await opened();
    await enter("Session records");
    view.unmount();
    const client = coreClient();
    const call = client.call.bind(client);
    vi.spyOn(client, "call").mockImplementation(((operation: never, input: never) =>
      operation === "app.domains"
        ? Promise.resolve({ domains: [RIVER_DRIVES[2]] })
        : call(operation, input)) as typeof client.call);
    render(<RiverView shell={shellWith(port)} />);
    await settle(500);
    expect(back()).toBeDisabled();
    expect(screen.queryByRole("alert")).toBeNull();
  });
});

describe("the keyboard", () => {
  it("keeps what is typed in a filter in the filter", async () => {
    rig();
    await opened();
    await enter("Notes");
    fireEvent.click(screen.getByRole("button", { name: "Filter in Notes" }));
    fireEvent.change(await screen.findByRole("textbox", { name: "Filter Notes" }), {
      target: { value: "jour" },
    });
    const results = await screen.findByRole("list", { name: "Notes filter results" });
    fireEvent.click(await within(results).findByRole("link", { name: /^Journal/ }));
    await waitFor(() => expect(crumbs()).toEqual(["All drives", "Notes", "Journal"]));
    altLeft();
    const field = await screen.findByRole("textbox", { name: "Filter Notes" });
    await settle(300);
    field.focus();
    fireEvent.change(field, { target: { value: "" } });
    await settle(1_500);
    expect(field).toHaveFocus();
  });

  it("hears the places' keys with nothing focused, before keeper's own views", async () => {
    rig();
    await opened();
    await enter("Notes");
    (document.activeElement as HTMLElement | null)?.blur();
    const shell = vi.fn();
    window.addEventListener("keydown", shell);
    fireEvent.keyDown(document.body, { key: "2", code: "Digit2", altKey: true });
    await heading("Messages");
    expect(shell).not.toHaveBeenCalled();
    (document.activeElement as HTMLElement | null)?.blur();
    altLeft(document.body);
    await screen.findByRole("list", { name: "Notes entries" });
    // Any other key is still keeper's.
    fireEvent.keyDown(document.body, { key: "9", code: "Digit9", altKey: true });
    expect(shell).toHaveBeenCalledOnce();
    window.removeEventListener("keydown", shell);
  });

  it("goes off a feature with one Escape, whatever filter waits under it", async () => {
    rig();
    await opened();
    await enter("Notes");
    fireEvent.click(screen.getByRole("button", { name: "Filter in Notes" }));
    fireEvent.change(await screen.findByRole("textbox", { name: "Filter Notes" }), {
      target: { value: "jour" },
    });
    await screen.findByRole("list", { name: "Notes filter results" });
    goTo("Messages");
    fireEvent.keyDown(await heading("Messages"), { key: "Escape" });
    await screen.findByRole("list", { name: "Notes filter results" });
  });

  it("makes no visit of an Escape off a feature reached from another", async () => {
    rig();
    await opened();
    await enter("Notes");
    goTo("Messages");
    await heading("Messages");
    fireEvent.click(document.querySelector("[data-place-link]") as HTMLElement);
    fireEvent.keyDown(await heading("Notifications"), { key: "Escape" });
    await screen.findByRole("list", { name: "Notes entries" });
    expect(back()).toHaveAttribute("title", "Back to Messages");
  });
});

it("offers the flags a node's own window cannot draw when one has to give its place", async () => {
  rig();
  const { port } = await opened({ places: [], doc: { ...docFixture(0), searches: [] } });
  await enter("Notes");
  fireEvent.click(within(river()).getByRole("button", { name: /^Pin Notes/ }));
  fireEvent.click(await screen.findByRole("button", { name: "Give it a flag" }));
  fireEvent.click(await within(river()).findByRole("button", { name: "Replace Messages" }));
  await waitFor(() => expect(port.changes.map(({ kind }) => kind)).toEqual(["pinMore", "pin"]));
});
