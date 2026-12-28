/** The list of everything keeper has, on the real River in the shell's real ground (all-in-river E04-REQ-01). */
import { act, fireEvent, screen, waitFor } from "@testing-library/react";
import { describe, expect, it, vi } from "vitest";
import { showingStore } from "@/lib/places/published";
import { primaryViewStore } from "@/lib/stores/primary-view";
import {
  button,
  enterRow,
  list,
  onAWideMap,
  openList,
  press,
  row,
  standsOn,
} from "@/test/places-list-rig";
import { goToView, inTheShell, leaveRoom, roomBox } from "@/test/river-in-the-shell-rig";
import { back, goTo, river } from "@/test/river-map-rig";
import { placesFixture } from "../../../../dev/river-places-fixture";

vi.mock("@/lib/contributions/journey-shell", async () => ({
  DesktopJourneyView: (await import("@/test/map-in-shell")).MapInShell,
}));

onAWideMap();

describe("Places beside the path", () => {
  it("opens one list of the views and the places, and the focus goes to its first row", async () => {
    await inTheShell();
    expect(button()).toHaveAttribute("aria-expanded", "false");
    await openList();
    expect(button()).toHaveAttribute("aria-expanded", "true");
    // A long list draws what is near the eye, as all of the map's: all of it is there for who walks it.
    const names: string[] = [];
    for (let on = null as string | null; ; press("ArrowDown")) {
      const now = (document.activeElement as HTMLElement).dataset.listed as string;
      if (now === on) break;
      names.push(now);
      on = now;
    }
    press("Home");
    expect(names.slice(0, 3)).toEqual(["view:home", "view:inbox", "view:archive"]);
    expect(names).not.toContain("view:journey");
    // Whatever stands on the map is in it, once.
    for (const { id } of placesFixture(0)) {
      const of = {
        messages: "inbox",
        recordings: "recordings",
        settings: "settings",
        sync: "sync",
      }[id];
      expect(names.filter((one) => one === `view:${of}` || one === `place:${id}`)).toHaveLength(1);
    }
    expect(names).toEqual(expect.arrayContaining(["place:pins", "place:searches"]));
    expect(document.activeElement).toBe(row("Home"));
    // It says how many there are, in the line the map's own lists have.
    const said = document.querySelector("[data-places-list] .journey-face-more")?.textContent;
    expect(said).toMatch(new RegExp(`^1–\\d+ of ${names.length} $`));
  });

  it("goes by Escape, by its button and by Back to river, and the focus is where it was", async () => {
    await inTheShell();
    const stone = river().querySelector<HTMLElement>("[data-stone-button]") as HTMLElement;
    for (const close of [
      () => press("Escape"),
      () => fireEvent.click(screen.getByRole("button", { name: "Back to river" })),
    ]) {
      stone.focus();
      await openList();
      expect(stone).not.toHaveFocus();
      close();
      expect(list()).toBeNull();
      expect(stone).toHaveFocus();
    }
    await openList();
    fireEvent.click(button());
    expect(list()).toBeNull();
    // Nobody was anywhere: then it is the button that opened it.
    act(() => (document.activeElement as HTMLElement | null)?.blur());
    await openList();
    press("Escape");
    expect(button()).toHaveFocus();
  });

  it("leaves the stone under it as it was: the same one, with what was written and chosen on it", async () => {
    await inTheShell();
    goTo("Recordings");
    await waitFor(() => expect(standsOn()).toBe("recordings"));
    const under = river();
    const steps = back().disabled;
    await openList();
    expect(river()).toBe(under);
    expect(document.querySelector(".journey-plane")).toHaveAttribute("data-listing");
    press("Escape");
    expect(river()).toBe(under);
    expect(document.querySelector(".journey-plane")).not.toHaveAttribute("data-listing");
    expect(back().disabled).toBe(steps);
  });

  it("is walked by the arrows, Home, End and letters, and has the row used last the next time", async () => {
    await inTheShell();
    await openList();
    press("ArrowDown");
    expect(row(/^Chats/)).toHaveFocus();
    press("ArrowUp");
    press("ArrowUp");
    expect(row("Home")).toHaveFocus();
    press("End");
    const last = document.activeElement as HTMLElement;
    const { setsize, posinset } = { setsize: "aria-setsize", posinset: "aria-posinset" };
    const at = last.closest("li") as HTMLElement;
    expect(at.getAttribute(posinset)).toBe(at.getAttribute(setsize));
    press("Home");
    // A letter of the map's own (light, Motion, the inspector) is a letter here.
    const light = document.querySelector<HTMLElement>(".journey-view")?.dataset.light;
    press("a");
    expect(row(/^Archive/)).toHaveFocus();
    press("r");
    expect(row(/^Archive/)).toHaveFocus();
    act(() => void vi.spyOn(performance, "now").mockReturnValue(performance.now() + 5_000));
    press("l");
    expect(document.querySelector<HTMLElement>(".journey-view")?.dataset.light).toBe(light);
    vi.mocked(performance.now).mockRestore();
    row("Agents").focus();
    enterRow();
    await waitFor(() => expect(primaryViewStore.getState().view).toBe("agents"));
    await leaveRoom();
    await openList();
    expect(row("Agents")).toHaveFocus();
  });

  it("shows how every feature is while it is open, and only then", async () => {
    await inTheShell();
    const before = showingStore.getState().ids;
    await openList();
    expect(showingStore.getState().ids).toEqual(expect.arrayContaining(["sync", "messages"]));
    press("Escape");
    expect(showingStore.getState().ids).toEqual(before);
  });

  it("goes when the person goes on by any other way", async () => {
    await inTheShell();
    await openList();
    goTo("Messages");
    await waitFor(() => expect(standsOn()).toBe("messages"));
    expect(list()).toBeNull();
    await openList();
    fireEvent.click(back());
    await waitFor(() => expect(standsOn()).toBeNull());
    expect(list()).toBeNull();
    await openList();
    goToView("files");
    await waitFor(() => expect(roomBox()).not.toBeNull());
    expect(list()).toBeNull();
  });
});
