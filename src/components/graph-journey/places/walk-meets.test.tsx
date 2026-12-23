/**
 * Leaving and coming back where two things meet (epic-journey-places): a search over a feature's
 * stone, a flag pressed while a stone is on its way, two presses at once, and what is said to be
 * read.
 */
import { fireEvent, screen, waitFor, within } from "@testing-library/react";
import { afterEach, beforeAll, describe, expect, it, vi } from "vitest";
import { resetCoreClientForTest } from "@/lib/core";
import { nodeLink } from "@/lib/links/keeper-link";
import {
  answer,
  back,
  crumbs,
  enter,
  gate,
  goTo,
  NO_PINS,
  opened,
  pressStone,
  rig,
  river,
  settle,
} from "@/test/river-map-rig";
import { RIVER_IDS } from "../../../../dev/river-fixture";
import { placesFixture, placesPort } from "../../../../dev/river-places-fixture";
import { RIVER_MENU } from "../pressed";

const heading = (name: string) => screen.findByRole("heading", { name });
const left = () =>
  document.querySelector<HTMLElement>('[data-place="parent"] [data-stone-button]') as HTMLElement;
const type = async (text: string) => {
  const field = document.querySelector(".journey-search-input") as HTMLElement;
  field.focus();
  fireEvent.change(field, { target: { value: text } });
  await waitFor(() => expect(answer()).not.toBeNull());
  await settle(300);
};
const picked = () => river().querySelector('[data-place-row][aria-current="true"]');
// A menu comes with its press (`pressed.test.tsx`): here it is there at once.
beforeAll(() => RIVER_MENU.load());

afterEach(() => {
  resetCoreClientForTest();
  vi.restoreAllMocks();
  vi.useRealTimers();
});

describe("an answer that is ended over a feature's stone", () => {
  it("leaves the row that was chosen on it", async () => {
    rig();
    await opened();
    goTo("Messages");
    await heading("Messages");
    fireEvent.click(river().querySelectorAll<HTMLElement>("[data-place-row]")[1]);
    const id = picked()?.getAttribute("data-place-row");
    expect(id).toBeTruthy();
    await type("harbor");
    fireEvent.keyDown(answer() as HTMLElement, { key: "Escape" });
    await heading("Messages");
    expect(picked()?.getAttribute("data-place-row")).toBe(id);
  });

  it("gives the focus to it", async () => {
    rig();
    await opened();
    goTo("Messages");
    await heading("Messages");
    await type("harbor");
    answer()?.querySelector<HTMLElement>("[data-row]")?.focus();
    fireEvent.keyDown(document.activeElement as HTMLElement, { key: "Escape" });
    await heading("Messages");
    await settle(200);
    expect(river()).toContainElement(document.activeElement as HTMLElement);
  });
});

describe("“Back to” on the left stone", () => {
  it("names what the arrow names while an answer stands over a feature", async () => {
    rig();
    await opened();
    await enter("Notes");
    goTo("Messages");
    await heading("Messages");
    await type("harbor");
    expect(back()).toHaveAttribute("title", "Back to Messages");
    expect(left()).toHaveAccessibleName("Back to Messages");
  });

  it("names what the arrow names when a flag was pressed before a stone came", async () => {
    const slow = gate((op, { focus }) => op === "graph.river" && focus === RIVER_IDS.notes);
    slow.rig();
    await opened();
    slow.shut();
    pressStone("Notes");
    await settle();
    goTo("Messages");
    await heading("Messages");
    await slow.open();
    await settle(200);
    expect(left()).toHaveAccessibleName(back().title);
  });
});

it("makes no visit of going to the stone one stands on (E06-REQ-07)", async () => {
  rig();
  await opened();
  fireEvent.click(await screen.findByRole("button", { name: "All drives contains Notes" }));
  const note = await screen.findByRole("dialog");
  fireEvent.click(within(note).getAllByRole("button", { name: /^Go to/ })[0]);
  await settle(200);
  expect(back()).toBeDisabled();
});

it("goes where the person pressed last when both are still looked up", async () => {
  const slow = gate((op) => op === "link.resolve");
  slow.rig();
  const to = (id: string, title: string, node: string) => ({
    id,
    title,
    target: { to: "node" as const, link: nodeLink("tgdrive", node) },
  });
  const rows = [to("a", "First", RIVER_IDS.journal), to("b", "Second", RIVER_IDS.work)];
  await opened({
    places: placesFixture(0).map((place) =>
      place.id === "messages" ? { ...place, face: { ...place.face, rows } } : place,
    ),
  });
  goTo("Messages");
  await heading("Messages");
  slow.shut();
  fireEvent.click(within(river()).getByRole("button", { name: "Open First" }));
  await settle();
  fireEvent.click(within(river()).getByRole("button", { name: "Open Second" }));
  await settle();
  await slow.open();
  await settle(300);
  expect(crumbs()).toEqual(["All drives", "Notes", "Work"]);
});

describe("Pinned places", () => {
  it("lists Searches, which can have a flag as every place can (E06-REQ-10)", async () => {
    rig();
    await opened({ doc: NO_PINS });
    fireEvent.click(screen.getByRole("button", { name: "Options" }));
    fireEvent.click(screen.getByRole("menuitem", { name: "Pinned places" }));
    await heading("Pinned places");
    await waitFor(() => expect(within(river()).getByText("Searches")).toBeInTheDocument());
  });

  it("tells the features it lists that somebody reads them", async () => {
    rig();
    const port = placesPort(placesFixture(0), NO_PINS);
    let told: readonly string[] = [];
    port.showing = (ids) => {
      told = ids;
    };
    await opened({ port });
    fireEvent.click(screen.getByRole("button", { name: "Options" }));
    fireEvent.click(screen.getByRole("menuitem", { name: "Pinned places" }));
    await heading("Pinned places");
    expect(river()).toHaveTextContent("Recording, 12 minutes 41 seconds");
    expect(told).toContain("recordings");
  });
});
