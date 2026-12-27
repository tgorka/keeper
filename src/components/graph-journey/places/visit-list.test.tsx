import { fireEvent, render, screen } from "@testing-library/react";
import { describe, expect, it, vi } from "vitest";
import type { GraphRiverNodeVm } from "@/lib/core/gen/operations";
import { RiverContextMenu } from "../river-menu";
import { NO_TOPS } from "../river-stone-face";
import { NO_QUESTION } from "../search-question";
import { FIRST_REQUEST } from "../use-river";
import { type VisitListInput, visitEntries } from "./visit-list";
import type { Visit } from "./visits";

const on = (title: string, how: Partial<Visit> = {}): Visit => ({
  stand: { at: "map" },
  request: { ...FIRST_REQUEST, focus: title },
  title,
  filter: null,
  row: null,
  through: null,
  tops: NO_TOPS,
  bankOffset: 0,
  ...how,
});

function listing(visits: Visit[], how: Partial<VisitListInput> = {}) {
  const choose = vi.fn();
  const entries = visitEntries({
    visits,
    isRoot: (focus) => focus === "All drives",
    placeIcon: (id) => (id === "messages" ? "mail" : undefined),
    choose,
    ...how,
  });
  render(
    <RiverContextMenu menu={{ x: 0, y: 0, label: "Places behind", entries }} onClose={() => {}} />,
  );
  return { choose, items: () => screen.getAllByRole("menuitem") };
}

describe("visitEntries", () => {
  it("says of each what it is, in words and at its icon, in the order given", () => {
    const journal = { title: "Journal" } as GraphRiverNodeVm;
    const { items } = listing([
      on("Notes", { row: { id: "j", holder: "Notes", node: journal } }),
      on("Notes"),
      on("Messages", { stand: { at: "place", id: "messages", onlyFresh: false } }),
      on("“harbor”", {
        stand: { at: "answer", question: { ...NO_QUESTION, text: "harbor" }, saved: null },
      }),
      on("All drives"),
    ]);
    const names = ["Notes › Journal, Folder", "Notes, Folder", "Messages, Feature"];
    expect(items().map((item) => item.textContent)).toEqual([
      ...names,
      "“harbor”, Search",
      "All drives, Drives",
    ]);
    expect(screen.getByRole("menuitem", { name: "Messages, Feature" })).toBeInTheDocument();
    expect(screen.getByTitle("Feature")).toBeInTheDocument();
    // The first has the focus, as in every menu of the map.
    expect(items()[0]).toHaveFocus();
  });

  it("names a Connections step once, even on a file in the root", () => {
    const node = { title: "Journal" } as GraphRiverNodeVm;
    const { items } = listing([
      on("Connections of Journal", {
        request: FIRST_REQUEST,
        row: { id: "j", holder: "Notes", node, connections: { offset: 0 } },
      }),
    ]);
    expect(items()[0].textContent).toBe("Connections of Journal, Connections");
  });

  it("chooses the visit itself", () => {
    const visits = [on("Notes"), on("Work")];
    const { choose, items } = listing(visits);
    fireEvent.click(items()[1]);
    expect(choose.mock.calls[0][0]).toBe(visits[1]);
  });

  it("ends with the whole history where there is one", () => {
    const whole = vi.fn();
    const { items } = listing([on("Notes")], { whole });
    expect(screen.getByRole("separator")).toBeInTheDocument();
    const last = items()[1];
    expect(last).toHaveTextContent("Whole history");
    fireEvent.click(last);
    expect(whole).toHaveBeenCalledOnce();
  });

  it("offers it alone, without a line, where nothing lies that way", () => {
    const { items } = listing([], { whole: () => {} });
    expect(items()).toHaveLength(1);
    expect(screen.queryByRole("separator")).toBeNull();
  });

  it("renders a room visit as View with no drive marks, taking priority over any file field", () => {
    const drive = { server: "https://hq.example.org", domain: "harbor", drive: "main" };
    const { items } = listing([
      on("Files", { stand: { at: "room", view: "files" }, file: null }),
      on("Chats", {
        stand: { at: "room", view: "inbox" },
        file: {
          node: { id: "f1", title: "Secret draft" },
          place: { drive, id: "f1" },
          path: [],
          over: null,
          row: null,
        } as never,
      }),
    ]);
    expect(items().map((item) => item.textContent)).toEqual(["Files, View", "Chats, View"]);
    expect(screen.getAllByTitle("View")).toHaveLength(2);
    expect(document.querySelector(".journey-drive-marks")).toBeNull();
  });
});
