/**
 * Web pages and other things outside keeper on the map (graph-modules E07, D-83, D-89), over the real River,
 * keeper's own way to open them and `sourceRiver` (`dev/river-fixture.ts`): added to a place, pasted on a
 * stone, opened by a press, asked about where they are no web page, and never connected to before that.
 */
import { invoke } from "@tauri-apps/api/core";
import { openUrl } from "@tauri-apps/plugin-opener";
import { act, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { desktopJourneyShell } from "@/lib/contributions/journey-shell";
import { resetCoreClientForTest } from "@/lib/core";
import { enter, rig, river, settle, shellWith } from "@/test/river-map-rig";
import { OUTSIDE, type OutsideNode, RIVER_DOMAIN, sourceRiver } from "../../../dev/river-fixture";
import { docFixture, placesFixture, placesPort } from "../../../dev/river-places-fixture";
import type { RiverTransportOptions } from "../../../dev/river-transport";
import { sourcesFake } from "../../../dev/sources-fake";
import RiverView from "./river-view";
import type { JourneyShell } from "./shell-port";

vi.mock("@tauri-apps/plugin-opener", () => ({ openUrl: vi.fn(async () => {}) }));
vi.mock("@tauri-apps/api/core", async (original) => ({
  ...(await original<typeof import("@tauri-apps/api/core")>()),
  invoke: vi.fn(async () => null),
}));
vi.mock("@/lib/failure", async (original) => ({
  ...(await original<typeof import("@/lib/failure")>()),
  logFailure: () => () => {},
}));

const fetched = vi.fn(async () => new Response(""));
beforeEach(() => {
  sourceRiver();
  vi.stubGlobal("fetch", fetched);
});
afterEach(() => {
  resetCoreClientForTest();
  vi.unstubAllGlobals();
  vi.restoreAllMocks();
  vi.clearAllMocks();
});

const PAGE = OUTSIDE[0];
/** keeper's own shell, with the test's windows. */
const keeperShell = (): JourneyShell => ({
  ...shellWith(placesPort(placesFixture(0), docFixture(0))),
  openAddress: desktopJourneyShell.openAddress,
  sources: desktopJourneyShell.sources,
  nodeOpen: desktopJourneyShell.nodeOpen,
});
/** keeper's Rust behind the shell's commands, over the fixture's nodes. */
function rust(more: readonly OutsideNode[] = []) {
  const sources = sourcesFake({ nodes: [...OUTSIDE, ...more] });
  vi.mocked(invoke).mockImplementation(async (command, args) => {
    const { node, agreed, scheme } = args as Record<string, never>;
    if (command === "source_open") return sources.open({ node }, agreed);
    if (command === "source_ask_again") return sources.askAgain(scheme);
    return null;
  });
  return sources;
}

/** The map in the folder that holds one node of each kind. */
async function outside(shell: JourneyShell | undefined = keeperShell(), more = {}) {
  const options: RiverTransportOptions = { keep: true, domains: [RIVER_DOMAIN], ...more };
  const transport = rig(options);
  render(<RiverView shell={shell} />);
  await screen.findByRole("list", { name: /entries$/ });
  await enter("Outside");
  return transport;
}
const row = (title: string) =>
  screen.getByText(title, { selector: ".journey-face-name" }).closest("button") as HTMLElement;
const press = (title: string) =>
  fireEvent.click(screen.getByRole("button", { name: `Open ${title}` }));
/** The stone `name` of the bank. */
const bank = (name: string) =>
  [...document.querySelectorAll('[data-place="right"]')].find(
    (el) => el.querySelector(".journey-title-text")?.textContent === name,
  );
const inspector = () => document.querySelector<HTMLElement>(".journey-water-inspector");
const dialog = async () => within(await screen.findByRole("dialog"));
const field = (it: ReturnType<typeof within>, name: string) =>
  it.getByLabelText(name) as HTMLInputElement;
const type = (it: ReturnType<typeof within>, address: string, title: string) => {
  fireEvent.change(field(it, "Address"), { target: { value: address } });
  fireEvent.change(field(it, "Title"), { target: { value: title } });
};
const add = (it: ReturnType<typeof within>) =>
  fireEvent.click(it.getByRole("button", { name: "Add" }));
/** What the menu of the current stone asks. */
async function askToAdd(name = "Add a web page to Outside…") {
  fireEvent.contextMenu(river(), { clientX: 200, clientY: 180 });
  const item = await screen.findByRole("menuitem", { name });
  fireEvent.click(item);
  return dialog();
}
/** A keeper that keeps no view of the person's domains. */
function refuseAccounts(operation: string) {
  if (operation === "accounts.domains") throw { code: "NOT_FOUND", reason: "no_view" };
}
function paste(text: string, on: Element = river()) {
  const event = new Event("paste", { bubbles: true, cancelable: true });
  Object.assign(event, { clipboardData: { getData: () => text } });
  act(() => void on.dispatchEvent(event));
  return event;
}

describe("a node that stands for something outside keeper", () => {
  it("connects to nothing while a map with one of each kind is drawn, searched and inspected (E07-REQ-04)", async () => {
    const transport = await outside();
    for (const { title } of OUTSIDE) {
      fireEvent.click(row(title));
      if (inspector() === null) fireEvent.keyDown(row(title), { key: "i" });
      await waitFor(() => expect(inspector()).toHaveTextContent(title));
    }
    await waitFor(() => expect(inspector()).toHaveTextContent("Outside keeper"));
    fireEvent.click(screen.getByRole("button", { name: "Filter in Outside" }));
    const filter = await screen.findByRole("textbox", { name: "Filter Outside" });
    fireEvent.change(filter, { target: { value: "Tide" } });
    // What the filter found is marked in its name, so its row is found by its node.
    await waitFor(() => {
      expect(document.querySelector('[data-row="s-pigeon"]')).toBeNull();
      expect(document.querySelector(`[data-row="${PAGE.id}"]`)).toBeInTheDocument();
    });
    await settle();
    expect(fetched).not.toHaveBeenCalled();
    expect(openUrl).not.toHaveBeenCalled();
    expect(invoke).not.toHaveBeenCalled();
    // Every operation asked reads this device's own copy of the graph.
    expect([...new Set(transport.calls.map(({ operation }) => operation))].sort()).toEqual(
      expect.arrayContaining(["graph.river", "graph.view_node"]),
    );
    for (const { operation } of transport.calls) {
      expect(operation).toMatch(
        /^(app\.domains|link\.resolve|graph\.(river|view_node|find|search|vocabulary|watch))$/,
      );
    }
    expect(
      document.querySelectorAll(`a[href], img[src^="http"], link[rel="preconnect"]`),
    ).toHaveLength(0);
  });

  it("opens a web page in the browser with one press of its arrow (E07-REQ-03)", async () => {
    await outside();
    press(PAGE.title);
    await waitFor(() => expect(openUrl).toHaveBeenCalledExactlyOnceWith(PAGE.address));
    await settle();
    expect(screen.queryByRole("dialog")).toBeNull();
    expect(openUrl).toHaveBeenCalledOnce();
  });

  it("opens it by the keyboard on the picked row, in no window of keeper's", async () => {
    const shell = keeperShell();
    await outside(shell);
    const at = row(PAGE.title);
    fireEvent.keyDown(at, { key: "Enter" });
    expect(openUrl).not.toHaveBeenCalled();
    fireEvent.keyDown(row(PAGE.title), { key: "Enter" });
    await waitFor(() => expect(openUrl).toHaveBeenCalledExactlyOnceWith(PAGE.address));
    expect(shell.openWindow).not.toHaveBeenCalled();
  });

  it("says that the browser did not open", async () => {
    vi.mocked(openUrl).mockRejectedValueOnce(new Error("no browser"));
    await outside();
    press(PAGE.title);
    expect(await screen.findByRole("alert")).toHaveTextContent(
      "keeper could not open “Tide tables” in your browser.",
    );
  });

  it("shows the address of a kind nobody knows over the map, and leads back to its row (E07-REQ-06)", async () => {
    await outside();
    press("Loft");
    const it = await dialog();
    expect(await it.findByText("loft/7")).toBeInTheDocument();
    expect(it.getByRole("button", { name: "Copy" })).toBeInTheDocument();
    expect(it.queryByRole("button", { name: /browser/ })).toBeNull();
    expect(openUrl).not.toHaveBeenCalled();
    fireEvent.click(it.getByRole("button", { name: "Back to river" }));
    await waitFor(() => expect(row("Loft")).toHaveFocus());
  });

  it("asks over the map before an address leaves, and names the node to keeper and not the address (E07-REQ-11)", async () => {
    const sources = rust();
    await outside();
    press("Berths");
    const it = await dialog();
    expect(await it.findByRole("group")).toHaveTextContent("Written byAn agent");
    expect(it.getByText("postgresql://db.example/berths")).toBeInTheDocument();
    const { server, domain } = RIVER_DOMAIN;
    for (const [command, args] of vi.mocked(invoke).mock.calls) {
      expect([command, args]).toEqual([
        "source_open",
        { server, domain, node: "s-sql", agreed: null },
      ]);
    }
    // Its Escape is the question's, and the next one the frame's.
    fireEvent.keyDown(it.getByRole("group"), { key: "Escape" });
    expect(it.queryByRole("group")).toBeNull();
    expect(it.getByRole("button", { name: "Open" })).toHaveFocus();
    expect(sources.handed).toEqual([]);
    fireEvent.click(it.getByRole("button", { name: "Open" }));
    fireEvent.click(await it.findByRole("button", { name: "Open it" }));
    await waitFor(() => expect(sources.handed).toEqual(["postgresql://db.example/berths"]));
    expect(openUrl).not.toHaveBeenCalled();
  });

  it("opens what the person always allows with the press alone, and nothing stands over the map", async () => {
    const sources = rust();
    sources.allowed.add("file");
    await outside();
    press("Scans");
    await waitFor(() => expect(sources.handed).toEqual(["/srv/scans"]));
    await settle();
    expect(screen.queryByRole("dialog")).toBeNull();
    expect(sources.handed).toHaveLength(1);
  });

  it("opens a repository's page in the browser at once (E07-REQ-07)", async () => {
    await outside();
    press("Pier plans");
    await waitFor(() =>
      expect(openUrl).toHaveBeenCalledExactlyOnceWith("https://git.example/pier/plans"),
    );
    expect(invoke).not.toHaveBeenCalled();
  });

  it("asks in the Inspector where nothing stands over the map, as in a node's own window", async () => {
    const sources = rust();
    await outside({ ...keeperShell(), nodeOpen: undefined });
    press("Harbor logs");
    await waitFor(() => expect(inspector()).toHaveTextContent("sftp://harbor.example/srv/logs"));
    const it = within(inspector() as HTMLElement);
    fireEvent.click(it.getByRole("button", { name: "Open" }));
    expect(await it.findByRole("group")).toHaveTextContent("Written bySomebody else");
    fireEvent.click(it.getByRole("button", { name: "Open it" }));
    await waitFor(() => expect(sources.handed).toEqual(["sftp://harbor.example/srv/logs"]));
  });

  it("opens in a tab of the browser on keeper's web page, and shows any other address in the Inspector", async () => {
    const tab = vi.spyOn(window, "open").mockReturnValue(null);
    // The web page has no shell at all.
    const options = { keep: true, domains: [RIVER_DOMAIN] };
    rig(options);
    render(<RiverView />);
    await screen.findByRole("list", { name: /entries$/ });
    await enter("Outside");
    expect(screen.queryByRole("button", { name: /^Open How to read them/ })).toBeNull();
    press(PAGE.title);
    await waitFor(() =>
      expect(tab).toHaveBeenCalledExactlyOnceWith(PAGE.address, "_blank", "noopener,noreferrer"),
    );
    press("Loft");
    await waitFor(() => expect(inspector()).toHaveTextContent("loft/7"));
    expect(within(inspector() as HTMLElement).getByRole("button", { name: "Copy" })).toBeVisible();
    expect(openUrl).not.toHaveBeenCalled();
  });
});

describe("a web page added to a place (E07-REQ-01)", () => {
  const ADDRESS = "https://example.org/pier?b=c#d";

  it("asks for the address and a title, makes one node there, and one press takes it back", async () => {
    const transport = await outside();
    const it = await askToAdd();
    expect(it.getByRole("button", { name: "Add" })).toBeDisabled();
    type(it, ADDRESS, "Pier guide");
    add(it);
    const line = within(await screen.findByTestId("journey-topic-done"));
    expect(line.getByText("New page “Pier guide” in Outside")).toBeInTheDocument();
    expect(screen.queryByRole("dialog")).toBeNull();
    const edits = () =>
      transport.calls.filter(({ operation }) => operation === "graph.edit").map((one) => one.input);
    expect(edits()).toEqual([
      {
        target: { server: RIVER_DOMAIN.server, domain: RIVER_DOMAIN.domain },
        edit: {
          kind: "connect",
          node_id: "s-outside",
          relation: "contains",
          outgoing: true,
          target: { kind: "new", node_kind: "Resource", title: "Pier guide", address: ADDRESS },
        },
      },
    ]);
    act(() => void transport.accept());
    await waitFor(() => expect(row("Pier guide")).toBeInTheDocument());
    press("Pier guide");
    await waitFor(() => expect(openUrl).toHaveBeenCalledExactlyOnceWith(ADDRESS));
    fireEvent.click(line.getByRole("button", { name: "Undo" }));
    expect(await screen.findByText("“Pier guide” is taken back")).toBeInTheDocument();
    expect(edits()).toHaveLength(2);
    expect(edits()[1]).toMatchObject({ edit: { kind: "archive_node" } });
    act(() => void transport.accept());
    await waitFor(() =>
      expect(screen.queryByText("Pier guide", { selector: ".journey-face-name" })).toBeNull(),
    );
  });

  it("shows the node that has the address already, and makes none", async () => {
    const transport = await outside();
    const it = await askToAdd();
    type(it, ` ${PAGE.address} `, "Tides again");
    add(it);
    expect(await screen.findByText("This address stands here already.")).toBeInTheDocument();
    await waitFor(() => expect(row(PAGE.title)).toHaveAttribute("aria-current", "true"));
    await waitFor(() => expect(row(PAGE.title)).toHaveFocus());
    expect(transport.accept()).toEqual([]);
  });

  it("shows it from keeper's web page too, which proposes nothing then", async () => {
    await outside(undefined, { door: "web" });
    const it = await askToAdd();
    type(it, PAGE.address, "Tides again");
    add(it);
    expect(await screen.findByText("This address stands here already.")).toBeInTheDocument();
    await waitFor(() => expect(row(PAGE.title)).toHaveFocus());
  });

  it("says of each page what became of it, after an undo and after a page that stood there", async () => {
    const transport = await outside();
    const line = () => within(screen.getByTestId("journey-topic-done"));
    const addOne = async (address: string, title: string) => {
      const it = await askToAdd();
      type(it, address, title);
      add(it);
      await waitFor(() => expect(screen.queryByRole("dialog")).toBeNull());
    };
    await addOne(ADDRESS, "Pier guide");
    fireEvent.click(await screen.findByRole("button", { name: "Undo" }));
    await screen.findByText("“Pier guide” is taken back");
    act(() => void transport.accept());
    await addOne(PAGE.address, "Tides again");
    expect(await screen.findByRole("alert")).toHaveTextContent("stands here already");
    expect(screen.queryByTestId("journey-topic-done")).toBeNull();
    await addOne("https://example.org/second", "Second");
    expect(await screen.findByText("New page “Second” in Outside")).toBeInTheDocument();
    expect(screen.queryByRole("alert")).toBeNull();
    await addOne("https://example.org/third", "Third");
    await screen.findByText("New page “Third” in Outside");
    expect(line().getByRole("button", { name: "Undo" })).toBeEnabled();
    expect(screen.getByTestId("journey-topic-done")).toHaveFocus();
  });

  it.each([
    ["http://example.org/a", /begins with https:/],
    ["https://me:pw@host/", /sign-in before its @/],
    ["https://host.example/?access_token=x", /sign-in in “access_token”/],
    ["https://host.example/a b", /a space is %20/],
  ])("says why %s cannot be added, and keeps it in the field (E07-REQ-02)", async (address, why) => {
    const transport = await outside();
    const it = await askToAdd();
    type(it, address, "Page");
    add(it);
    expect(await it.findByRole("alert")).toHaveTextContent(why);
    expect(field(it, "Address")).toHaveValue(address);
    expect(field(it, "Title")).toHaveValue("Page");
    expect(transport.accept()).toEqual([]);
    // Typing again takes the sentence away.
    fireEvent.change(field(it, "Address"), { target: { value: ADDRESS } });
    expect(it.queryByRole("alert")).toBeNull();
  });

  it("shows an address with other letters as it will stand", async () => {
    const transport = await outside();
    const it = await askToAdd();
    type(it, "http://example.org/ż", "Page");
    add(it);
    await it.findByRole("alert");
    expect(field(it, "Address")).toHaveValue("http://example.org/%C5%BC");
    expect(transport.accept()).toEqual([]);
  });

  it("is a proposal from keeper's web page, which nothing takes back there", async () => {
    await outside(undefined, { door: "web" });
    const it = await askToAdd();
    type(it, ADDRESS, "Pier guide");
    add(it);
    const line = within(await screen.findByTestId("journey-topic-done"));
    expect(line.getByText(/Proposed/)).toBeInTheDocument();
    expect(line.queryByRole("button", { name: "Undo" })).toBeNull();
  });
});

describe("a place in a program, added to a place (E07-REQ-16)", () => {
  const TYPED = `obsidian://open?vault=My "notes"&file=it's\\a@b%20c`;
  const KEPT = "obsidian://open?vault=My%20%22notes%22&file=it%27s%5Ca%40b%20c";
  const TAKES = { programs: [RIVER_DOMAIN.domain] };
  const ADD = "Add an address to Outside…";
  const ALONE = "This drive takes web addresses alone.";

  it("is one node with the address as the dialog showed it, and opens whole after the question", async () => {
    const transport = await outside(keeperShell(), TAKES);
    const it = await askToAdd(ADD);
    expect(await it.findByRole("heading", { name: "Add an address to Outside" })).toBeVisible();
    type(it, TYPED, "Low water");
    expect(it.getByText(KEPT)).toBeInTheDocument();
    expect(it.getByText("This opens in the program for obsidian addresses.")).toBeInTheDocument();
    add(it);
    expect(await screen.findByText("New address “Low water” in Outside")).toBeInTheDocument();
    const edits = transport.calls.filter(({ operation }) => operation === "graph.edit");
    expect(edits).toHaveLength(1);
    expect(edits[0].input).toMatchObject({
      edit: { kind: "connect", target: { kind: "new", node_kind: "Resource", address: KEPT } },
    });
    act(() => void transport.accept());
    await waitFor(() => expect(row("Low water")).toBeInTheDocument());
    // keeper's Rust reads the address from the node, which the test's stand-in is told of.
    const id = row("Low water").closest<HTMLElement>("[data-row]")?.dataset.row as string;
    const sources = rust([{ id, kind: "program", title: "Low water", address: KEPT }]);
    press("Low water");
    const card = await dialog();
    expect(await card.findByRole("group")).toHaveTextContent("Schemeobsidian");
    expect(sources.handed).toEqual([]);
    fireEvent.click(card.getByRole("button", { name: "Open it" }));
    await waitFor(() => expect(sources.handed).toEqual([KEPT]));
    expect(openUrl).not.toHaveBeenCalled();
  });

  it("takes a web page there as well", async () => {
    const transport = await outside(keeperShell(), TAKES);
    const it = await askToAdd(ADD);
    type(it, "https://example.org/pier", "Pier guide");
    expect(it.queryByText(/This opens in/)).toBeNull();
    add(it);
    expect(await screen.findByText("New page “Pier guide” in Outside")).toBeInTheDocument();
    expect(transport.accept()).not.toEqual([]);
  });

  it("is refused in a drive that says nothing of them, and nothing is created", async () => {
    const transport = await outside();
    const it = await askToAdd();
    expect(it.getByRole("heading", { name: "Add a web page to Outside" })).toBeInTheDocument();
    type(it, KEPT, "Low water");
    // Said before it is asked for, and after.
    expect(await it.findByRole("status")).toHaveTextContent(ALONE);
    add(it);
    expect(await it.findByRole("alert")).toHaveTextContent(ALONE);
    expect(it.queryByRole("status")).toBeNull();
    expect(field(it, "Address")).toHaveValue(KEPT);
    expect(transport.accept()).toEqual([]);
  });

  it("waits for Rust's word where it could not be read, and still shows what would be kept", async () => {
    const transport = await outside(keeperShell(), { answer: refuseAccounts });
    const it = await askToAdd();
    type(it, TYPED, "Low water");
    await settle();
    expect(it.getByText(KEPT)).toBeInTheDocument();
    expect(it.queryByText(ALONE)).toBeNull();
    add(it);
    expect(await it.findByRole("alert")).toHaveTextContent(ALONE);
    expect(transport.accept()).toEqual([]);
  });

  it("is offered where it was pasted, with its signs written as it will be kept", async () => {
    await outside(keeperShell(), TAKES);
    expect(paste(` ${TYPED}\n`, row("Loft")).defaultPrevented).toBe(true);
    const it = await dialog();
    expect(await it.findByRole("heading", { name: "Add an address to Outside" })).toBeVisible();
    expect(field(it, "Address")).toHaveValue(KEPT);
    await waitFor(() => expect(field(it, "Title")).toHaveFocus());
  });
});

describe("a web address pasted on a stone", () => {
  it("is offered with the address filled in, for the stone it was pasted on", async () => {
    await outside();
    expect(paste(" https://example.org/pier \n", row("Loft")).defaultPrevented).toBe(true);
    const it = await dialog();
    expect(it.getByRole("heading", { name: "Add a web page to Outside" })).toBeInTheDocument();
    expect(field(it, "Address")).toHaveValue("https://example.org/pier");
    await waitFor(() => expect(field(it, "Title")).toHaveFocus());
  });

  it("is offered on a stone of the bank, by its own name", async () => {
    await outside();
    const path = screen.getByRole("navigation", { name: "Breadcrumb" });
    fireEvent.click(within(path).getAllByRole("button")[0]);
    await waitFor(() => expect(bank("Outside")).toBeDefined());
    const stone = bank("Outside")?.querySelector("[data-stone-button]") as Element;
    paste("https://example.org/pier", stone);
    const it = await dialog();
    expect(it.getByRole("heading", { name: "Add a web page to Outside" })).toBeInTheDocument();
  });

  it("is nothing where more was pasted, or into a field", async () => {
    await outside();
    expect(paste("see https://example.org/pier").defaultPrevented).toBe(false);
    fireEvent.click(screen.getByRole("button", { name: "Filter in Outside" }));
    const filter = await screen.findByRole("textbox", { name: "Filter Outside" });
    expect(paste("https://example.org/pier", filter).defaultPrevented).toBe(false);
    await settle();
    expect(screen.queryByRole("dialog")).toBeNull();
  });
});
