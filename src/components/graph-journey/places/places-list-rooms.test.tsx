/** The list of all places over a view of keeper's, and what is left of it in Options. */
import { act, fireEvent, screen, waitFor, within } from "@testing-library/react";
import { describe, expect, it, vi } from "vitest";
import { primaryViewStore } from "@/lib/stores/primary-view";
import { list, onAWideMap, openList, press, row, standsOn } from "@/test/places-list-rig";
import { goToView, inTheShell, mayLeave, roomBox } from "@/test/river-in-the-shell-rig";
import { back, opened, rig, settle } from "@/test/river-map-rig";

vi.mock("@/lib/contributions/journey-shell", async () => ({
  DesktopJourneyView: (await import("@/test/map-in-shell")).MapInShell,
}));

onAWideMap();

describe("from a room", () => {
  const words = () => screen.getByRole<HTMLTextAreaElement>("textbox", { name: "Words" });
  const inRoom = async (view: string) => {
    goToView(view);
    const box = await screen.findByRole("textbox", { name: "Words" });
    box.focus();
    words().setSelectionRange(11, 11);
  };

  it("stands over it while it makes way, and gives the cursor back", async () => {
    await inTheShell();
    await inRoom("files");
    const box = words();
    await openList();
    expect(roomBox()).toHaveAttribute("data-hidden");
    expect(screen.getByRole("button", { name: "Back to Files" })).toBeInTheDocument();
    expect(row("Files")).toHaveAttribute("aria-current", "page");
    press("Escape");
    expect(list()).toBeNull();
    expect(roomBox()).not.toHaveAttribute("data-hidden");
    await waitFor(() => expect(box).toHaveFocus());
    expect(box.selectionStart).toBe(11);
  });

  it("leads to another room in the place of this one, and Back to the one before", async () => {
    await inTheShell();
    await inRoom("files");
    await openList();
    fireEvent.click(row("Agents"));
    await waitFor(() => expect(roomBox()?.dataset.room).toBe("agents"));
    await settle();
    expect(document.querySelectorAll(".room")).toHaveLength(1);
    fireEvent.click(back());
    await waitFor(() => expect(roomBox()?.dataset.room).toBe("files"));
  });

  it.each([
    ["another room", /^Agents/],
    ["a stone", /^Sync/],
  ])("with unsaved work asks before it leads to %s, and all stays when the person stays", async (_, to) => {
    let answer = (_: boolean) => {};
    mayLeave.answer = () => new Promise((done) => (answer = done));
    await inTheShell();
    await inRoom("files");
    const box = words();
    fireEvent.change(box, { target: { value: "a sentence that goes on" } });
    box.setSelectionRange(9, 9);
    await openList();
    fireEvent.click(row(to));
    expect(list()).toBeNull();
    await act(async () => answer(false));
    await settle();
    expect(primaryViewStore.getState().view).toBe("files");
    expect(words()).toBe(box);
    expect(box).toHaveValue("a sentence that goes on");
    expect(roomBox()).not.toHaveAttribute("data-hidden");
    expect(box).toHaveFocus();
    expect(box.selectionStart).toBe(9);
    expect(standsOn()).toBeNull();
  });
});

describe("Options", () => {
  const entries = async () => {
    fireEvent.click(screen.getByRole("button", { name: "Options" }));
    const menu = await screen.findByRole("menu");
    return within(menu)
      .getAllByRole("menuitem")
      .map((item) => item.textContent);
  };

  it("lists no place where the bar has the button", async () => {
    await inTheShell();
    expect(await entries()).not.toContain("Recordings");
  });

  it("goes on listing them where it has none: a node's window, a phone, a tablet", async () => {
    rig();
    await opened();
    expect(screen.queryByRole("button", { name: /^Places(?! (behind|ahead))/ })).toBeNull();
    expect(await entries()).toContain("Recordings");
  });
});
