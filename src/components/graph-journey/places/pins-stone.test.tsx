/**
 * Everything pinned, on one stone of the real map (MW/AD-3): what it lists and says, what one press on
 * each of it opens, and a flag and a pin as two things.
 */
import { act, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { afterEach, beforeAll, describe, expect, it, vi } from "vitest";
import { coreClient, resetCoreClientForTest } from "@/lib/core";
import { nodeLink } from "@/lib/links/keeper-link";
import {
  answer,
  back,
  crumbs,
  enter,
  flags,
  goHome,
  NO_PINS,
  NOTES,
  rig,
  river,
  settle,
  shellWith,
} from "@/test/river-map-rig";
import {
  OUTSIDE,
  RIVER_DOMAIN,
  RIVER_IDS,
  sourceRiver,
  TEAM_IDS,
} from "../../../../dev/river-fixture";
import { docFixture, placesFixture, placesPort } from "../../../../dev/river-places-fixture";
import type { RiverTransportOptions } from "../../../../dev/river-transport";
import { driveKey } from "../atlas";
import type { LeafViewerProps } from "../leaf-viewer";
import { RIVER_MENU } from "../pressed";
import RiverView from "../river-view";
import { NO_QUESTION } from "../search-question";
import type { JourneyShell } from "../shell-port";
import type { Pin, PlacesDoc } from "./contract";

// A menu comes with its press (`pressed.test.tsx`): here it is there at once.
beforeAll(() => RIVER_MENU.load());

afterEach(() => {
  resetCoreClientForTest();
  vi.restoreAllMocks();
});

const [PAGE, , SSH] = OUTSIDE;
const place = (id: string): Pin => ({ kind: "place", id });
const node = (domain: string, id: string, title: string, folder = false): Pin => ({
  kind: "node",
  link: nodeLink(domain, id),
  title,
  folder,
});
const WALK = node("tgdrive", RIVER_IDS.harborWalk, "Harbor walk");
const WEB = node("tgdrive", PAGE.id, PAGE.title);
const STANDUP = node("neuradrive", TEAM_IDS.standup, "Standup");
const WIKI = node("neuradrive", TEAM_IDS.wiki, "Company wiki", true);
const FEES = {
  id: "fees",
  name: "Fees",
  question: { ...NO_QUESTION, text: "harbor", drives: [driveKey(RIVER_DOMAIN)] },
  savedAtMs: 0,
  known: [],
};
/** Eight of every kind, in two drives: five have a flag. */
const EIGHT: PlacesDoc = {
  ...NO_PINS,
  searches: [FEES],
  pins: [
    place("recordings"),
    { kind: "node", link: NOTES, title: "Notes", folder: true },
    { kind: "search", id: FEES.id },
    WALK,
    place("messages"),
  ],
  more: [WEB, STANDUP, WIKI],
};
const withPins = (pins: (Pin | null)[], more: Pin[] = []): PlacesDoc => ({
  ...NO_PINS,
  pins: Array.from({ length: 5 }, (_, slot) => pins[slot] ?? null),
  more,
});

function Leaf({ node, onClose }: LeafViewerProps) {
  return (
    <div role="dialog" aria-label={node.title}>
      <button type="button" onClick={onClose}>
        Close the file
      </button>
    </div>
  );
}

async function map(
  doc: PlacesDoc | null,
  { shell = {}, ...options }: RiverTransportOptions & { shell?: Partial<JourneyShell> } = {},
) {
  sourceRiver();
  rig({ keep: true, ...options });
  const port = placesPort(placesFixture(0), doc);
  const openAddress = vi.fn(async () => {});
  render(<RiverView shell={{ ...shellWith(port), LeafViewer: Leaf, openAddress, ...shell }} />);
  await screen.findByRole("list", { name: "All drives entries" });
  return { port, openAddress };
}
/** From Options, as every place is reached. */
async function toPins() {
  fireEvent.click(screen.getByRole("button", { name: "Options" }));
  fireEvent.click(screen.getByRole("menuitem", { name: "Pins" }));
  await screen.findByRole("heading", { name: "Pins" });
  // The links of what has no flag are read once somebody stands here.
  await settle(150);
}
const rows = () => [...river().querySelectorAll<HTMLElement>("[data-place-row]")];
const row = (title: string) => {
  const found = rows().find(
    (one) => one.querySelector(".journey-face-name")?.textContent === title,
  );
  if (found === undefined) throw new Error(`no row ${title}`);
  return found;
};
const says = (title: string) => row(title).querySelector(".place-row-detail")?.textContent;
const actsOf = (title: string) =>
  within(row(title).closest(".place-row") as HTMLElement)
    .getAllByRole("button")
    .filter((one) => one.dataset.act !== undefined)
    .map((one) => one.textContent);
const pressAct = (title: string, act: string) =>
  fireEvent.click(
    within(row(title).closest(".place-row") as HTMLElement).getByRole("button", { name: act }),
  );
const line = () => document.querySelector<HTMLElement>("[data-pinned-line]") as HTMLElement;
const kinds = (port: ReturnType<typeof placesPort>) => port.changes.map(({ kind }) => kind);
const pressP = () => fireEvent.keyDown(river(), { key: "p", code: "KeyP" });

describe("a sixth pin (E02-REQ-04)", () => {
  it("is pinned without a flag and without a question, and a line says so", async () => {
    const { port } = await map(docFixture(0));
    // A region is heard only when it stood before its words came.
    expect(line()).toHaveAttribute("role", "status");
    expect(line()).toBeEmptyDOMElement();
    await enter("Notes");
    pressP();
    await waitFor(() => expect(line()).toHaveTextContent("Notes stands in Pins without a flag."));
    expect(port.changes).toEqual([
      { kind: "pinMore", pin: { kind: "node", link: NOTES, title: "Notes", folder: true } },
    ]);
    expect(screen.queryByRole("group", { name: /gives its place/ })).toBeNull();
    // P again unpins it, and there is nothing left to say.
    pressP();
    await waitFor(() => expect(kinds(port)).toEqual(["pinMore", "unpinMore"]));
    expect(line()).toBeEmptyDOMElement();
  });

  it("is given a flag from the line, and what gave its place stays in Pins", async () => {
    const { port } = await map(docFixture(0));
    await enter("Notes");
    pressP();
    fireEvent.click(await screen.findByRole("button", { name: "Give it a flag" }));
    const question = await within(river()).findByRole("group", {
      name: /gives its place to Notes/,
    });
    expect(question).toContainElement(document.activeElement as HTMLElement);
    expect(line()).toBeEmptyDOMElement();
    fireEvent.click(within(question).getByRole("button", { name: "Replace Settings" }));
    await waitFor(() => expect(kinds(port)).toEqual(["pinMore", "pin"]));
    expect(port.doc.get()?.more).toEqual([place("settings")]);
    // The button that asked is gone: the focus is on the stone, not on the page.
    await waitFor(() => expect(river()).toContainElement(document.activeElement as HTMLElement));
    await toPins();
    expect(rows()).toHaveLength(6);
    expect(row("Settings")).toBeInTheDocument();
  });

  it("takes the line and the question away with the stone", async () => {
    await map(docFixture(0));
    await enter("Notes");
    pressP();
    await screen.findByRole("button", { name: "Give it a flag" });
    await goHome();
    expect(line()).toBeEmptyDOMElement();
    await enter("Notes");
    pressP();
    pressP();
    fireEvent.click(await screen.findByRole("button", { name: "Give it a flag" }));
    await screen.findByRole("group", { name: /gives its place/ });
    await goHome();
    expect(screen.queryByRole("group", { name: /gives its place/ })).toBeNull();
  });

  it("says nothing on the next stone when keeper answers only there", async () => {
    const { port } = await map(docFixture(0));
    let kept = () => {};
    const change = port.change.bind(port);
    port.change = async (one) => {
      await change(one);
      await new Promise<void>((done) => {
        kept = done;
      });
    };
    await enter("Notes");
    pressP();
    await goHome();
    await act(async () => kept());
    expect(line()).toBeEmptyDOMElement();
  });

  it("says keeper's refusal and no line", async () => {
    const { port } = await map(docFixture(0));
    port.change = async () => {
      throw { code: "internal", message: "There is room for 200 pins.", retriable: false };
    };
    await enter("Notes");
    pressP();
    expect(await screen.findByRole("alert")).toHaveTextContent("There is room for 200 pins.");
    expect(line()).toBeEmptyDOMElement();
  });

  it("does not stand while a slot is free: the pin takes it", async () => {
    const doc = docFixture(0);
    const { port } = await map({ ...doc, pins: [...doc.pins.slice(0, 4), null] });
    await enter("Notes");
    pressP();
    await waitFor(() =>
      expect(port.changes).toEqual([
        { kind: "pin", slot: 4, pin: { kind: "node", link: NOTES, title: "Notes", folder: true } },
      ]),
    );
    await settle();
    expect(line()).toBeEmptyDOMElement();
  });
});

describe("the stone of all pins (E02-REQ-05)", () => {
  it("lists every one, those with a flag first, each with its icon, its drive and what it says now", async () => {
    await map(EIGHT);
    await toPins();
    const listed = rows().map((one) => [
      one.querySelector(".journey-face-name")?.textContent,
      // The drive's mark has its name as text, for whoever does not see it.
      one.closest(".place-row")?.querySelector(".place-row-end .sr-only")?.textContent ?? null,
    ]);
    expect(listed).toEqual([
      ["Recordings", null],
      ["Notes", "in tgdrive"],
      ["Fees", "in tgdrive"],
      ["Harbor walk", "in tgdrive"],
      ["Messages", null],
      ["Tide tables", "in tgdrive"],
      ["Standup", "in neuradrive"],
      ["Company wiki", "in neuradrive"],
    ]);
    for (const one of rows()) {
      expect(one.querySelector("svg.journey-face-row-icon")).not.toBeNull();
    }
    expect(says("Recordings")).toMatch(/^Recording, 12 .* · Flag: left bank, above$/);
    expect(says("Notes")).toMatch(/^\d+ items · Flag: right bank, above$/);
    expect(says("Fees")).toMatch(/^\d+ new · Flag: left bank, below$/);
    expect(says("Harbor walk")).toBe("2026 · Flag: right bank, below");
    expect(says("Messages")).toBe("3 unread · Flag: near bank, middle");
    expect(says("Tide tables")).toBe("Outside");
    expect(says("Standup")).toBe("Session records");
    expect(says("Company wiki")).toMatch(/^\d+ items?$/);
  });

  it("says how many there are, on its own flag too", async () => {
    await map({ ...EIGHT, pins: [place("pins"), ...EIGHT.pins.slice(1)] });
    expect(document.querySelector('.place-flag[data-slot="0"]')).toHaveTextContent("8 pins");
    await toPins();
    expect(says("Pins")).toBe("8 pins · Flag: left bank, above");
  });

  it("says that nothing is pinned, and how to pin", async () => {
    await map(NO_PINS);
    await toPins();
    expect(rows()).toHaveLength(0);
    expect(river()).toHaveTextContent(/Nothing is pinned yet\. Pin a stone with the control/);
  });

  it("reads the links of what has no flag only while somebody stands there", async () => {
    const asked: string[] = [];
    await map(EIGHT, {
      answer: (operation, input) => {
        if (operation === "graph.river") asked.push((input as { focus: string }).focus);
        return undefined;
      },
    });
    await settle(150);
    expect(asked).toContain(RIVER_IDS.harborWalk);
    expect(asked).not.toContain(TEAM_IDS.standup);
    await toPins();
    expect(asked).toContain(TEAM_IDS.standup);
  });

  it("reads no other link again at an unpin, and keeps the readings that were on their way", async () => {
    const asked: string[] = [];
    let come = () => {};
    let held = false;
    await map(EIGHT, {
      answer: (operation, input) => {
        if (operation !== "graph.river") return undefined;
        const { focus } = input as { focus: string };
        asked.push(focus);
        if (held || focus !== TEAM_IDS.standup) return undefined;
        held = true;
        return new Promise((resolve, reject) => {
          come = () =>
            void coreClient()
              .call("graph.river", input as never)
              .then(resolve, reject);
        });
      },
    });
    await toPins();
    expect(says("Company wiki")).toBe("Folder");
    const before = asked.length;
    pressAct("Harbor walk", "Unpin");
    await waitFor(() => expect(rows()).toHaveLength(7));
    pressAct("Tide tables", "Unpin");
    await waitFor(() => expect(rows()).toHaveLength(6));
    await settle(150);
    expect(asked.slice(before)).toEqual([]);
    await act(async () => come());
    await waitFor(() => expect(says("Company wiki")).toMatch(/^\d+ items?$/));
    expect(says("Standup")).toBe("Session records");
  });
});

describe("one press on a pin (E02-REQ-06)", () => {
  it("opens a file over the map, once for a double click, and closes back onto its row", async () => {
    await map(EIGHT);
    await toPins();
    const at = { path: crumbs(), back: back().title };
    fireEvent.click(row("Standup"), { detail: 1 });
    fireEvent.click(row("Standup"), { detail: 2 });
    fireEvent.doubleClick(row("Standup"), { detail: 2 });
    expect(await screen.findByRole("dialog", { name: "Standup" })).toBeInTheDocument();
    expect(screen.getAllByRole("dialog")).toHaveLength(1);
    fireEvent.click(screen.getByRole("button", { name: "Close the file" }));
    expect(screen.queryByRole("dialog")).toBeNull();
    expect(screen.getByRole("heading", { name: "Pins" })).toBeInTheDocument();
    // It was no step on the way.
    expect({ path: crumbs(), back: back().title }).toEqual(at);
    await waitFor(() => expect(row("Standup")).toHaveFocus());
    // Enter does the same.
    fireEvent.keyDown(row("Harbor walk"), { key: "Enter" });
    expect(await screen.findByRole("dialog", { name: "Harbor walk" })).toBeInTheDocument();
  });

  it("shows a file on the map where that is asked, and Back returns to the row", async () => {
    await map(EIGHT);
    await toPins();
    pressAct("Harbor walk", "Show on the map");
    await waitFor(() => expect(crumbs().slice(-2)).toEqual(["2026", "Harbor walk"]));
    expect(screen.queryByRole("dialog")).toBeNull();
    fireEvent.click(back());
    await screen.findByRole("heading", { name: "Pins" });
    await waitFor(() => expect(row("Harbor walk")).toHaveFocus());
  });

  it("travels to a folder, stands on a feature's stone and answers a kept search", async () => {
    await map(EIGHT);
    await toPins();
    fireEvent.click(row("Company wiki"));
    await screen.findByRole("list", { name: "Company wiki entries" });
    await toPins();
    fireEvent.click(row("Messages"));
    await screen.findByRole("heading", { name: "Messages" });
    await toPins();
    fireEvent.click(row("Fees"));
    await waitFor(() => expect(answer()).not.toBeNull());
  });

  it("presses nothing on the stone that came under the second click of a double click", async () => {
    await map(EIGHT);
    await toPins();
    fireEvent.click(row("Messages"), { detail: 1 });
    await screen.findByRole("heading", { name: "Messages" });
    const [first] = rows();
    fireEvent.click(first, { detail: 2 });
    fireEvent.doubleClick(first, { detail: 2 });
    expect(first).not.toHaveAttribute("aria-current");
    // The next press is one again.
    fireEvent.click(first, { detail: 1 });
    expect(first).toHaveAttribute("aria-current", "true");
  });

  it("opens a web page in the browser", async () => {
    const { openAddress } = await map(EIGHT);
    await toPins();
    fireEvent.click(row("Tide tables"));
    await waitFor(() => expect(openAddress).toHaveBeenCalledOnce());
    expect(vi.mocked(openAddress).mock.calls[0]).toContain(PAGE.address);
    expect(screen.getByRole("heading", { name: "Pins" })).toBeInTheDocument();
  });

  it("closes what is outside keeper, shown over the map, back onto its row too", async () => {
    const nodeOpen = vi.fn(async () => ({ onClose }: { onClose(): void }) => (
      <button type="button" onClick={onClose}>
        Close the address
      </button>
    ));
    await map(withPins([node("tgdrive", SSH.id, SSH.title)]), { shell: { nodeOpen } });
    await toPins();
    fireEvent.click(row(SSH.title));
    fireEvent.click(await screen.findByRole("button", { name: "Close the address" }));
    await waitFor(() => expect(row(SSH.title)).toHaveFocus());
  });
});

describe("a flag and a pin (E02-REQ-07)", () => {
  it("are two things: given a flag, lowered, unpinned", async () => {
    const { port } = await map(withPins([place("messages")], [WALK]));
    await toPins();
    expect(actsOf("Harbor walk")).toEqual(["Show on the map", "Give it a flag", "Unpin"]);
    pressAct("Harbor walk", "Give it a flag");
    await waitFor(() => expect(says("Harbor walk")).toBe("2026 · Flag: right bank, above"));
    expect(port.changes).toEqual([{ kind: "pin", slot: 1, pin: WALK }]);
    pressAct("Harbor walk", "Take the flag down");
    await waitFor(() => expect(says("Harbor walk")).toBe("2026"));
    expect(port.doc.get()).toMatchObject({ pins: [place("messages"), null, null, null, null] });
    pressAct("Harbor walk", "Unpin");
    await waitFor(() => expect(rows()).toHaveLength(1));
    expect(kinds(port)).toEqual(["pin", "lower", "unpinMore"]);
  });

  it("asks on the stone which flag gives its place, and the focus returns to the row", async () => {
    const { port } = await map(EIGHT);
    await toPins();
    pressAct("Standup", "Give it a flag");
    const question = await within(river()).findByRole("group", { name: /its place to Standup/ });
    fireEvent.click(within(question).getByRole("button", { name: "Replace Messages" }));
    await waitFor(() => expect(says("Standup")).toBe("Session records · Flag: near bank, middle"));
    expect(says("Messages")).toBe("3 unread");
    expect(rows()).toHaveLength(8);
    expect(kinds(port)).toEqual(["pin"]);
    await waitFor(() => expect(row("Standup")).toHaveFocus());
  });

  it("are told apart in the flag's menu", async () => {
    const { port } = await map(EIGHT);
    const menu = (title: string) =>
      fireEvent.contextMenu(within(flags()).getByRole("button", { name: `Go to ${title}` }));
    menu("Messages");
    fireEvent.click(await screen.findByRole("menuitem", { name: "Take the flag down" }));
    await waitFor(() => expect(port.doc.get()?.more).toContainEqual(place("messages")));
    menu("Recordings");
    fireEvent.click(await screen.findByRole("menuitem", { name: "Unpin" }));
    await waitFor(() => expect(kinds(port)).toEqual(["lower", "unpin"]));
    expect(port.doc.get()?.pins[0]).toBeNull();
  });

  it("unpins at the stone's head by whichever drive's link it was pinned", async () => {
    // `Session records` is one stone of two drives.
    const team = node("neuradrive", TEAM_IDS.sessions, "Session records", true);
    const { port } = await map({ ...docFixture(0), more: [team] });
    await enter("Session records");
    fireEvent.click(within(river()).getByRole("button", { name: "Pinned. Unpin Session records" }));
    await waitFor(() => expect(port.changes).toEqual([{ kind: "unpinMore", pin: team }]));
    expect(within(river()).getByRole("button", { name: "Pin Session records" })).toBeVisible();
  });

  it("says that keeper refused, and moves nothing", async () => {
    const { port } = await map(EIGHT);
    await toPins();
    port.change = async () => {
      throw { code: "internal", message: "Not now.", retriable: false };
    };
    pressAct("Standup", "Unpin");
    expect(await screen.findByRole("alert")).toHaveTextContent("Not now.");
    expect(rows()).toHaveLength(8);
  });
});

describe("a pin that leads nowhere (E02-REQ-09)", () => {
  const LOST = node("tgdrive", "n-lost", "Lost plan");
  const FAR = node("alpha", "n-far", "Far plan", true);
  const answers = (code: string) => (operation: string, input: unknown) => {
    if (operation === "graph.river" && (input as { focus?: string }).focus === "n-lost") {
      throw { code, reason: "unknown_node", message: "gone", retryable: false };
    }
    return undefined;
  };

  it("says which, opens nothing, and can be unpinned", async () => {
    const { port } = await map(withPins([LOST], [FAR]), { answer: answers("NOT_FOUND") });
    await toPins();
    expect(says("Lost plan")).toBe("Gone from its drive · Flag: left bank, above");
    expect(says("Far plan")).toBe("Its drive is not on this device");
    expect(actsOf("Lost plan")).toEqual(["Take the flag down", "Unpin"]);
    expect(actsOf("Far plan")).toEqual(["Unpin"]);
    expect(within(river()).queryByRole("link", { name: /plan/ })).toBeNull();
    fireEvent.click(row("Lost plan"));
    await settle();
    expect(screen.queryByRole("alert")).toBeNull();
    expect(crumbs()).toEqual(["All drives", "Pins"]);
    pressAct("Lost plan", "Unpin");
    await waitFor(() => expect(rows()).toHaveLength(1));
    pressAct("Far plan", "Unpin");
    await waitFor(() => expect(rows()).toHaveLength(0));
    expect(kinds(port)).toEqual(["unpin", "unpinMore"]);
  });

  it("is tried again when it could only not be found just now", async () => {
    vi.spyOn(console, "error").mockImplementation(() => {});
    await map(withPins([], [LOST]), { answer: answers("INTERNAL") });
    await toPins();
    expect(says("Lost plan")).toBe("keeper could not find it just now");
    fireEvent.click(row("Lost plan"));
    expect(await screen.findByRole("alert")).toHaveTextContent(
      "keeper could not find this just now.",
    );
    expect(screen.getByRole("heading", { name: "Pins" })).toBeInTheDocument();
  });
});
