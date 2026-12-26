/**
 * What a topic lists, by module (`topic-list.tsx`; D-63), over the real River and two drives that
 * share the topic `events` (`topicRiver` in `dev/river-fixture.ts`).
 */
import { fireEvent, screen, waitFor, within } from "@testing-library/react";
import axe from "axe-core";
import { afterEach, beforeAll, beforeEach, describe, expect, it, vi } from "vitest";
import { resetCoreClientForTest } from "@/lib/core";
import type { DomainVm, GraphFindInput, GraphRiverNodeVm } from "@/lib/core/gen/operations";
import { back, enter, opened, rig, river } from "@/test/river-map-rig";
import {
  ALPHA_DOMAIN,
  BETA_DOMAIN,
  growRiver,
  TOPIC_DRIVES,
  topicRiver,
} from "../../../dev/river-fixture";
import type { RiverTransportOptions } from "../../../dev/river-transport";
import type { FinderHit } from "./atlas";
import { FACE_FILTER, TOPIC_LIST } from "./pressed";
import { byModule, ELSEWHERE } from "./topic-list";

beforeAll(() => FACE_FILTER.load());

vi.mock("@/lib/failure", async (original) => ({
  ...(await original<typeof import("@/lib/failure")>()),
  logFailure: () => () => {},
}));

beforeEach(() => topicRiver());
afterEach(() => {
  resetCoreClientForTest();
  vi.restoreAllMocks();
});

const drives = { domains: TOPIC_DRIVES, keep: true };
/** The map, walked to the topic and, with `names`, on from there. */
async function topic(options: RiverTransportOptions = {}, ...names: string[]) {
  const transport = rig({ ...drives, ...options });
  await opened();
  for (const name of ["wiki", "Events", ...names]) await enter(name);
  return transport;
}
const listOf = (name: string) => screen.getByRole("list", { name: `${name} entries` });
/** The list as it stands: each group's name, and the rows under it with their drives. */
function groups(list: HTMLElement) {
  const out: [string, string[]][] = [];
  for (const item of list.querySelectorAll<HTMLElement>("[data-index]")) {
    const head = item.querySelector("h4")?.textContent;
    if (head != null) out.push([head, []]);
    const name = item.querySelector(".journey-face-name")?.textContent;
    const marks = [...item.querySelectorAll<HTMLElement>("[data-drive]")].map(
      ({ dataset }) => dataset.drive,
    );
    out[out.length - 1]?.[1].push([name, ...marks].join(" "));
  }
  return out;
}
const names = (list: HTMLElement) => groups(list).map(([name]) => name);
/** The stones a line joins to the current one, by what each is called. */
const joined = () => {
  const at = river().dataset.stone ?? "";
  return [...document.querySelectorAll<SVGElement>(".journey-edge-contains")]
    .map((line) => (line.dataset.edge ?? "").split(":"))
    .filter(([, from]) => from === at)
    .map(([, , to]) => document.querySelector(`[data-stone="${to}"] .journey-title-text`))
    .map((title) => title?.textContent);
};
const bank = () =>
  [...document.querySelectorAll('[data-place="right"] .journey-title-text')].map(
    (title) => title.textContent,
  );

describe("the groups", () => {
  const module = (drive: DomainVm, id: string, title: string, number: number | null) => ({
    drive,
    node: { module: id, title, priority_number: number } as GraphRiverNodeVm,
  });
  const hit = (title: string, at: FinderHit["module"] = null) =>
    ({ node: { id: title, title }, module: at }) as FinderHit;
  const said = (hits: FinderHit[], order: readonly DomainVm[] = TOPIC_DRIVES) =>
    byModule(hits, order).map(({ title, hits }) => [title, hits.map(({ node }) => node.title)]);

  it("stand in the order of their modules' numbers, what lies in none last", () => {
    const at = (id: string, number: number | null) => module(ALPHA_DOMAIN, id, id, number);
    expect(
      said([
        hit("loose"),
        hit("b", at("files", 60)),
        hit("a", at("files", 60)),
        hit("talk", at("recordings", 45)),
        hit("odd", at("odd", null)),
        hit("last", at("temp", 99)),
        hit("page", at("wiki", 30)),
      ]),
    ).toEqual([
      ["wiki", ["page"]],
      ["recordings", ["talk"]],
      // Its rows keep the order they had.
      ["files", ["b", "a"]],
      ["temp", ["last"]],
      ["odd", ["odd"]],
      [ELSEWHERE, ["loose"]],
    ]);
  });

  it("are one a module, called as the first drive calls it and by the lowest number", () => {
    const hits = [
      hit("one", module(BETA_DOMAIN, "wiki", "Handbook", 5)),
      hit("two", module(ALPHA_DOMAIN, "wiki", "Notes", 70)),
      hit("three", module(ALPHA_DOMAIN, "tasks", "To do", 20)),
    ];
    const rest = ["To do", ["three"]];
    expect(said(hits)).toEqual([["Notes", ["one", "two"]], rest]);
    expect(said(hits, [BETA_DOMAIN, ALPHA_DOMAIN])).toEqual([["Handbook", ["one", "two"]], rest]);
  });
});

describe("a topic on the map", () => {
  it("shows a page, a file, a recording, a task and what is in no module, each under a name", async () => {
    await topic({}, "Hackathons");
    const list = listOf("Hackathons");
    await waitFor(() =>
      expect(groups(list)).toEqual([
        ["tasks", ["Book the hall alpha"]],
        ["wiki", ["After the event beta", "How to run a hackathon alpha"]],
        ["recordings", ["Call with the sponsors beta", "Opening talk alpha"]],
        ["files", ["Budget beta", "Floor plan alpha"]],
        [ELSEWHERE, ["Names for the teams alpha"]],
      ]),
    );
  });

  it("has a heading for each group, and keys that go from row to row past it", async () => {
    await topic({}, "Hackathons");
    const list = listOf("Hackathons");
    const headings = await within(list).findAllByRole("heading", { level: 4 });
    expect(headings.map((one) => one.textContent)).toEqual(names(list));
    const rows = within(list).getAllByRole("link");
    const items = [...list.querySelectorAll("[data-index]")];
    expect(items.map((item) => item.getAttribute("aria-posinset"))).toEqual(
      items.map((_, at) => String(at + 1)),
    );
    expect(rows).toHaveLength(8);
    rows[0].focus();
    for (const row of rows.slice(1)) {
      fireEvent.keyDown(document.activeElement as Element, { key: "ArrowDown" });
      await waitFor(() => expect(row).toHaveFocus());
    }
    fireEvent.keyDown(document.activeElement as Element, { key: "Home" });
    await waitFor(() => expect(rows[0]).toHaveFocus());
    const { violations } = await axe.run(river(), {
      rules: { "color-contrast": { enabled: false } },
    });
    expect(violations.map(({ id, nodes }) => [id, nodes[0]?.html])).toEqual([]);
  });

  it("groups what the stone's own filter finds, and nothing that a wider one does", async () => {
    await topic();
    await waitFor(() => expect(names(listOf("Events"))).toContain("recordings"));
    fireEvent.click(within(river()).getByRole("button", { name: "Filter in Events" }));
    fireEvent.change(within(river()).getByRole("textbox", { name: "Filter Events" }), {
      target: { value: "the" },
    });
    const found = await screen.findByRole("list", { name: "Events filter results" });
    await waitFor(() =>
      expect(groups(found)).toEqual([
        ["tasks", ["Book the hall alpha"]],
        // Only the other drive has something there, which calls it so.
        ["handbook", ["After the event beta"]],
        ["calls", ["Call with the sponsors beta"]],
        ["files", ["The season alpha"]],
        [ELSEWHERE, ["Names for the teams alpha"]],
      ]),
    );
    fireEvent.click(within(river()).getByRole("button", { name: "In Events" }));
    await waitFor(() => {
      const wider = screen.getByRole("list", { name: "Events filter results" });
      expect(within(wider).getAllByRole("link").length).toBeGreaterThan(4);
      expect(within(wider).queryByRole("heading")).toBeNull();
    });
  });

  it("leaves every other stone's list as it was", async () => {
    const load = vi.spyOn(TOPIC_LIST, "load");
    rig(drives);
    await opened();
    await enter("wiki");
    await within(listOf("wiki")).findByText("After the event");
    expect(within(listOf("wiki")).queryByRole("heading")).toBeNull();
    expect(load).not.toHaveBeenCalled();
  });

  it("names the drive that does not answer, and has the other's rows in their groups", async () => {
    const failing = (operation: string, input: unknown) => {
      const { target, collection } = input as GraphFindInput;
      if (operation !== "graph.find" || target.domain !== "beta") return;
      if (collection === "b-hackathons") throw new Error("it could not be read");
    };
    await topic({ answer: failing }, "Hackathons");
    const alert = await within(river()).findByRole("alert");
    expect(alert).toHaveTextContent("keeper could not read beta here.");
    expect(groups(listOf("Hackathons"))).toEqual([
      ["tasks", ["Book the hall alpha"]],
      ["wiki", ["How to run a hackathon alpha"]],
      ["recordings", ["Opening talk alpha"]],
      ["files", ["Floor plan alpha"]],
      [ELSEWHERE, ["Names for the teams alpha"]],
    ]);
  });

  describe("of more than one page", () => {
    beforeEach(() => {
      const tags = ["events/hackathons"];
      for (let i = 0; i < 130; i += 1) {
        const name = String(i).padStart(3, "0");
        growRiver.file("a-files", `af-${i}`, `page ${name}`, undefined, { tags });
        growRiver.file("b-tasks", `bf-${i}`, `job ${name}`, undefined, { tags });
      }
    });
    const scroller = () => river().querySelector(".journey-face-scroller") as HTMLElement;
    const scrollTo = (top: number) => {
      scroller().scrollTop = top;
      fireEvent.scroll(scroller());
    };
    /** The rows that are drawn, each by its place in the list, with the heading over it. */
    const drawn = () =>
      [...listOf("Hackathons").querySelectorAll<HTMLElement>("[data-index]")].map((item) => [
        Number(item.dataset.index),
        item.querySelector("h4")?.textContent ?? null,
        item.querySelector(".journey-face-name")?.textContent,
      ]);

    it("is read whole before it is shown, so no group stands in parts", async () => {
      const { calls } = await topic({}, "Hackathons");
      const pages = () =>
        calls.filter(
          ({ operation, input }) =>
            operation === "graph.find" &&
            (input as GraphFindInput).collection === "b-hackathons" &&
            (input as GraphFindInput).kind === undefined,
        ).length;
      const read = pages();
      expect(read).toBeGreaterThan(1);
      // Every task, though they came on several pages, and then the wiki's.
      const second = listOf("Hackathons").querySelector<HTMLElement>("[data-index='1'] > *");
      const height = Number.parseFloat(second?.style.height ?? "0");
      expect(height).toBeGreaterThan(0);
      scrollTo(height * 128);
      await waitFor(() => expect(drawn().some(([at]) => at === 133)).toBe(true));
      const about = drawn().filter(([at]) => Number(at) >= 129 && Number(at) <= 133);
      expect(about).toEqual([
        [129, null, "job 128"],
        [130, null, "job 129"],
        [131, "wiki", "After the event"],
        [132, null, "How to run a hackathon"],
        [133, "recordings", "Call with the sponsors"],
      ]);
      expect(pages()).toBe(read);
    });

    it("has the person where they were when they come back to it", async () => {
      await topic({}, "Hackathons");
      scrollTo(2_000);
      await waitFor(() => expect(drawn()[0][0]).toBeGreaterThan(30));
      const [before, top] = [drawn(), scroller().scrollTop];
      const path = screen.getByRole("navigation", { name: "Breadcrumb" });
      fireEvent.click(within(path).getByRole("button", { name: "wiki" }));
      await screen.findByRole("list", { name: "wiki entries" });
      fireEvent.click(back());
      await screen.findByRole("list", { name: "Hackathons entries" });
      await waitFor(() => expect(drawn()).toEqual(before));
      expect(scroller().scrollTop).toBe(top);
    });
  });

  it("stands without its groups where what makes them does not come, and says so", async () => {
    const load = vi.spyOn(TOPIC_LIST, "load").mockRejectedValue(new Error("offline"));
    vi.spyOn(TOPIC_LIST, "get").mockReturnValue(null);
    const { calls } = await topic({}, "Hackathons");
    const alert = await within(river()).findByRole("alert");
    expect(alert).toHaveTextContent("keeper could not open this topic's groups. Try again.");
    expect(within(listOf("Hackathons")).getAllByRole("link")).toHaveLength(8);
    expect(within(listOf("Hackathons")).queryByRole("heading")).toBeNull();
    // Only that is asked for again: the rows are there.
    const [before, asked] = [load.mock.calls.length, calls.length];
    fireEvent.click(within(alert).getByRole("button", { name: "Retry" }));
    await waitFor(() => expect(load.mock.calls.length).toBe(before + 1));
    expect(calls.length).toBe(asked);
    // A wider filter has no groups, so it lacks none.
    await within(river()).findByRole("alert");
    fireEvent.click(within(river()).getByRole("button", { name: "Filter in Hackathons" }));
    fireEvent.click(within(river()).getByRole("button", { name: "In Hackathons" }));
    fireEvent.change(within(river()).getByRole("textbox", { name: "Filter Hackathons" }), {
      target: { value: "the" },
    });
    await screen.findByRole("list", { name: "Hackathons filter results" });
    expect(within(river()).queryByRole("alert")).toBeNull();
  });
});

describe("a folder a topic only tags", () => {
  it("stands on the bank and no line joins it, scrolled to and filtered too", async () => {
    for (const name of ["One", "Two", "Three", "Four", "Five"]) {
      growRiver.folder(`a-${name}`, name, "a-files", { tags: ["events"] });
    }
    await topic();
    expect(bank()).toEqual(["Five", "Four", "Hackathons"]);
    expect(joined()).toEqual(["Hackathons"]);
    // The bank two stones on: what stands there comes from two pages.
    const scroll = () =>
      fireEvent.wheel(document.querySelector('[data-place="right"]') as Element, { deltaY: 120 });
    scroll();
    await waitFor(() => expect(bank()).toEqual(["Hackathons", "One", "Posters"]));
    expect(joined()).toEqual(["Hackathons"]);
    scroll();
    await waitFor(() => expect(bank()).toEqual(["Posters", "Three", "Two"]));
    expect(joined()).toEqual([]);
    fireEvent.click(within(river()).getByRole("button", { name: "Filter in Events" }));
    fireEvent.click(within(river()).getByRole("button", { name: "Folders" }));
    await waitFor(() => expect(bank()).toEqual(["Five", "Four", "Hackathons"]));
    expect(joined()).toEqual(["Hackathons"]);
  });
});
