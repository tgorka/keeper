/**
 * A kept search on the real map (epic-journey-places, E06-REQ-30, 31; JP/AD-10): its flag says what
 * its answer says, it stays itself when its folder is gone, and what is new in it is the same in a
 * list and in a table.
 */
import { act, fireEvent, screen, waitFor, within } from "@testing-library/react";
import { afterEach, beforeAll, describe, expect, it, vi } from "vitest";
import { resetCoreClientForTest } from "@/lib/core";
import { nodeLink } from "@/lib/links/keeper-link";
import { answer, back, goTo, NO_PINS, opened, rig, settle } from "@/test/river-map-rig";
import { RIVER_DRIVES, RIVER_IDS } from "../../../../dev/river-fixture";
import { driveKey } from "../atlas";
import { RIVER_MENU } from "../pressed";
import { NO_QUESTION, type SearchQuestion } from "../search-question";
import type { PlacesDoc } from "./contract";
import { newSearch } from "./kept-search-stone";

/** One kept search, called `kept`, with its flag in the near bank's slot. */
const keeping = (part: Partial<SearchQuestion>, known: string[] | null = null): PlacesDoc => {
  const search = { ...newSearch({ ...NO_QUESTION, text: "harbor", ...part }, "kept"), known };
  return {
    ...NO_PINS,
    searches: [search],
    pins: [{ kind: "place", id: "messages" }, null, null, null, { kind: "search", id: search.id }],
  };
};
const flag = () => document.querySelector<HTMLElement>('.place-flag[data-slot="4"]') as HTMLElement;
const goThere = () => within(flag()).getByRole("button", { name: /^Go to kept/ });
const stands = async () => {
  await waitFor(() => expect(answer()).not.toBeNull());
  await settle(200);
};

// A menu comes with its press (`pressed.test.tsx`): here it is there at once.
beforeAll(() => RIVER_MENU.load());

afterEach(() => {
  resetCoreClientForTest();
  vi.restoreAllMocks();
});

describe("a kept search", () => {
  it("is read in the drive it names though that is off the map, as its answer is", async () => {
    rig();
    const [, neura] = RIVER_DRIVES;
    await opened({ doc: keeping({ drives: [driveKey(neura)] }) });
    await waitFor(() => expect(flag()).toHaveTextContent(/result/));
    fireEvent.click(screen.getByRole("button", { name: "Options" }));
    fireEvent.click(screen.getByRole("menuitemcheckbox", { name: new RegExp(neura.domain) }));
    await settle(400);
    goTo("kept");
    await stands();
    const found = answer()?.querySelectorAll("[data-row]").length ?? 0;
    expect(found).toBeGreaterThan(0);
    expect(flag()).toHaveTextContent(new RegExp(`${found} results?$`));
  });

  it("is looked at once more when it was forgotten and is kept again", async () => {
    rig();
    const { port } = await opened({ doc: NO_PINS });
    const search = newSearch({ ...NO_QUESTION, text: "harbor" });
    const known = () => port.doc.get()?.searches[0]?.known?.length ?? 0;
    await act(async () => void (await port.change({ kind: "keepSearch", search })));
    await waitFor(() => expect(known()).toBeGreaterThan(0));
    await act(async () => void (await port.change({ kind: "forgetSearch", id: search.id })));
    await settle(200);
    await act(async () => void (await port.change({ kind: "keepSearch", search })));
    await waitFor(() => expect(known()).toBeGreaterThan(0));
  });
});

describe("a kept search whose folder is gone", () => {
  const under = { id: "n-gone", title: "Harbor plans", drives: [driveKey(RIVER_DRIVES[0])] };
  const SAID = "The folder “Harbor plans” is gone, so everywhere was searched instead.";

  it("says that its folder is gone, and is still the one that was kept", async () => {
    rig();
    await opened({ doc: keeping({ under }) });
    await waitFor(() => expect(flag()).toHaveTextContent("Its folder is gone"));
    goTo("kept");
    await stands();
    expect(answer()).toHaveTextContent(SAID);
    expect(goThere()).toHaveAttribute("aria-current");
    expect(screen.queryByRole("button", { name: "Keep this search" })).toBeNull();
    expect(screen.getByRole("button", { name: "Forget kept" })).toBeInTheDocument();
  });

  it("leaves the question and what was known of it alone, and is itself again on the way back", async () => {
    rig();
    const doc = keeping({ under }, [nodeLink("tgdrive", RIVER_IDS.notes)]);
    const { port } = await opened({ doc });
    goTo("kept");
    await stands();
    // Everywhere's results are not what is new in it.
    expect(screen.queryByRole("radio", { name: /^New/ })).toBeNull();
    goTo("Messages");
    await screen.findByRole("heading", { name: "Messages" });
    await settle(200);
    expect(port.doc.get()?.searches).toEqual(doc.searches);
    fireEvent.click(back());
    await stands();
    expect(answer()).toHaveTextContent(SAID);
    expect(goThere()).toHaveAttribute("aria-current");
  });

  it("is said of the drives it names, where it is narrowed to some", async () => {
    rig();
    await opened({ doc: keeping({ under, drives: under.drives }) });
    goTo("kept");
    await stands();
    expect(answer()).toHaveTextContent("is gone, so all of tgdrive was searched instead.");
  });

  it("says nothing any more once the person asks something else", async () => {
    rig();
    await opened({ doc: keeping({ under }) });
    goTo("kept");
    await stands();
    const field = document.querySelector(".journey-search-input") as HTMLElement;
    fireEvent.change(field, { target: { value: "berth" } });
    await waitFor(() => expect(answer()).toHaveTextContent("“berth”"));
    expect(answer()).not.toHaveTextContent("is gone");
    expect(screen.getByRole("button", { name: "Keep this search" })).toBeInTheDocument();
  });
});

describe("what is new in a query's table", () => {
  const ids = [RIVER_IDS.notes, RIVER_IDS.journal, RIVER_IDS.work];
  const link = (id: string) => nodeLink("tgdrive", id);
  /** One folder a row, with a number beside it: more than a list of nodes. */
  const table = () =>
    rig({
      answer: (operation, input) => {
        if (operation !== "graph.cypher") return undefined;
        const { domain } = (input as { target: { domain: string } }).target;
        const row = (id: string, at: number) => {
          const node = { id, kind: "Collection", title: id, link: link(id) };
          return [
            { kind: "node", text: id, nodes: [{ node, path: [], collection: null }] },
            { kind: "number", text: String(at), value: at, nodes: [] },
          ];
        };
        return {
          ok: true,
          domain,
          revision: "0",
          columns: ["folder", "files"],
          rows: domain === "tgdrive" ? ids.map(row) : [],
          truncated: false,
          elapsed_ms: 1,
          problem: null,
        };
      },
    });
  const query = { how: "cypher", text: "MATCH (a)-->(b) RETURN a, count(b)" } as const;
  const rows = () => [...(answer()?.querySelectorAll<HTMLElement>("tbody tr") ?? [])];

  it("is shown alone from the reading that counts it, and marked among all", async () => {
    table();
    await opened({ doc: keeping(query, ids.slice(0, 2).map(link)) });
    await waitFor(() => expect(flag()).toHaveTextContent("1 new"));
    fireEvent.click(within(flag()).getByRole("button", { name: /1 new/ }));
    await stands();
    expect(answer()).toHaveTextContent("New 1");
    // One row alone stands as a sheet, a line for each of its columns.
    await waitFor(() => expect(answer()).toHaveTextContent(ids[2]));
    expect(answer()).not.toHaveTextContent(ids[0]);
    expect(answer()).not.toHaveTextContent(ids[1]);
    fireEvent.click(screen.getByRole("radio", { name: "All 3" }));
    await waitFor(() => expect(rows()).toHaveLength(3));
    expect(rows().map((row) => within(row).queryAllByText(", new").length)).toEqual([0, 0, 1]);
  });

  it("is known once the person looked at it and left", async () => {
    table();
    const { port } = await opened({ doc: keeping(query, ids.slice(0, 2).map(link)) });
    goTo("kept");
    await stands();
    goTo("Messages");
    await waitFor(() =>
      expect([...(port.doc.get()?.searches[0].known ?? [])].sort()).toEqual(ids.map(link).sort()),
    );
  });
});
