/**
 * What stands on a node by its module (graph-modules E03 S1): the nodes one view is given, in every
 * drive and as they move; a module of its own brought by its fill, binding and feed alone, and one
 * nobody knows, on the real map; and that no feed of the map writes to a graph.
 */
import { clearMocks } from "@tauri-apps/api/mocks";
import {
  act,
  cleanup,
  fireEvent,
  render,
  renderHook,
  screen,
  waitFor,
  within,
} from "@testing-library/react";
import { useEffect } from "react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { PlaceVm } from "@/components/graph-journey/places/contract";
import RiverView from "@/components/graph-journey/river-view";
import type { NodeSlotProps } from "@/lib/contributions/nodes";
import {
  type CoreFrame,
  type CoreTransport,
  createCoreClient,
  createTauriCoreTransport,
  resetCoreClientForTest,
} from "@/lib/core";
import { companionStore } from "@/lib/stores/companion";
import { shellRegistryStore } from "@/lib/stores/shell-registry";
import { loadCatalogueOperations } from "@/test/catalogue";
import { crumbs, enter, goHome, NO_PINS, rig, river, shellWith } from "@/test/river-map-rig";
import { installMockShell } from "../../../dev/mock-shell";
import { growRiver, RIVER_IDS, resetRiverFixture, TEAM_IDS } from "../../../dev/river-fixture";
import { placesPort } from "../../../dev/river-places-fixture";
import { CHANGED_WAIT_MS } from "./drive-folders";
import PlaceFeeds, { ModuleViews } from "./feeds";
import { laterFeed, laterSettings, type PlaceSign } from "./later";
import { stonesOf } from "./module-nodes";
import { giveSettings, settingsStore, useSettingsHere } from "./module-settings";
import {
  drawnStore,
  PLACE_ORDER,
  publishedPlaces,
  publishedStore,
  publishPlace,
  showPlaces,
} from "./published";

/** What a test binds beside keeper's own, or in place of it. */
const bound = vi.hoisted(() => ({
  views: {} as Record<string, unknown>,
  creates: {} as Record<string, unknown>,
  settings: {} as Record<string, unknown>,
}));
vi.mock("@/lib/contributions/nodes", async (original) => {
  const real = await original<typeof import("@/lib/contributions/nodes")>();
  return {
    ...real,
    NODE_SLOTS: {
      ...real.NODE_SLOTS,
      get [real.NODE_VIEW_SLOT]() {
        return { ...real.NODE_SLOTS[real.NODE_VIEW_SLOT], ...bound.views };
      },
      get [real.NODE_CREATE_SLOT]() {
        return { ...real.NODE_SLOTS[real.NODE_CREATE_SLOT], ...bound.creates };
      },
      get [real.NODE_SETTINGS_SLOT]() {
        return { ...real.NODE_SLOTS[real.NODE_SETTINGS_SLOT], ...bound.settings };
      },
    },
  };
});

const failures = vi.hoisted(() => ({ said: [] as string[] }));
vi.mock("@/lib/failure", async (original) => ({
  ...(await original<typeof import("@/lib/failure")>()),
  logFailure: (source: string) => () => void failures.said.push(source),
}));

/** The registry with more fills of a node's slots, as another module's manifest brings them. */
function declare(...fills: string[]): void {
  const { registry } = shellRegistryStore.getState();
  if (registry === null) throw new Error("no registry");
  const condition = { capability: null, tier: null };
  shellRegistryStore.setState({
    registry: {
      ...registry,
      slots: registry.slots.map((slot) =>
        slot.id.startsWith("node/")
          ? {
              ...slot,
              fills: [
                ...slot.fills,
                ...fills
                  .filter((id) => slot.id === `node/${id.split(".")[1]}/v1`)
                  .map((id) => ({ id, module: "app", component: id, condition })),
              ],
            }
          : slot,
      ),
    },
  });
}

/** The registry with `module` alone on its nodes, however many modules keeper has by now. */
function declareOnly(module: string): void {
  const { registry } = shellRegistryStore.getState();
  if (registry === null) throw new Error("no registry");
  const slots = registry.slots.map((slot) =>
    slot.id.startsWith("node/")
      ? { ...slot, fills: slot.fills.filter(({ id }) => id.startsWith(`${module}.`)) }
      : slot,
  );
  shellRegistryStore.setState({ registry: { ...registry, slots } });
}

/** `ms` later, with the chunks that were asked for until then. */
const pass = (ms: number) =>
  act(async () => {
    await vi.advanceTimersByTimeAsync(ms);
    await vi.dynamicImportSettled();
    await vi.advanceTimersByTimeAsync(0);
  });

beforeEach(() => {
  bound.views = {};
  bound.creates = {};
  bound.settings = {};
  failures.said = [];
  drawnStore.setState({ drawn: false });
});
afterEach(() => {
  cleanup();
  resetCoreClientForTest();
  vi.useRealTimers();
});

describe("the nodes of a module (E03-REQ-02, E03-REQ-03)", () => {
  const SERVER = "https://hq.example";
  /** By drive, its collections: title → id and module. */
  let drives: Record<string, Record<string, { node: string; module?: string }>>;
  /** By module's node, the edges that end on it: relation → the node it comes from. */
  let edges: Record<string, Record<string, string>>;
  /** Drives whose graph is not on this device. */
  let away: Set<string>;
  let asked: { operation: string; input: unknown }[];
  let frames: Map<string, (frame: CoreFrame) => void>;
  let stopped: string[];
  /** What each view was given, newest last, and how many of them stand. */
  let given: NodeSlotProps[];
  let standing: number;

  function Probe(props: NodeSlotProps) {
    given.push(props);
    useEffect(() => {
      standing += 1;
      return () => {
        standing -= 1;
      };
    }, []);
    return null;
  }
  const last = (module = "recordings") => given.filter((props) => props.module === module).pop();
  const at = (module?: string) => last(module)?.at.map(({ domain, node }) => [domain, node]);
  const asks = (operation: string) => asked.filter((one) => one.operation === operation);
  /** The drives a module's node was looked for in, in the order they were asked. */
  const finds = () =>
    asks("graph.find")
      .map(({ input }) => input as { target: { domain: string }; properties: string[] })
      .filter(({ properties }) => properties[0] === "keeper:module=recordings")
      .map(({ target }) => target.domain);

  const move = (domain: string) =>
    frames.get(domain)?.({ type: "event", seq: 1, output: { domain } } as CoreFrame);

  beforeEach(() => {
    vi.useFakeTimers();
    drives = {
      alpha: { Audio: { node: "a1", module: "recordings" }, recordings: { node: "a2" } },
      beta: { recordings: { node: "b1", module: "recordings" } },
    };
    edges = {};
    away = new Set();
    asked = [];
    frames = new Map();
    stopped = [];
    given = [];
    standing = 0;
    bound.views = { "recordings.view": Probe };
    declareOnly("recordings");
    const watched: string[] = [];
    const transport: CoreTransport = {
      async call(operation, input) {
        asked.push({ operation, input });
        if (operation === "app.domains") {
          return { domains: Object.keys(drives).map((domain) => ({ domain, server: SERVER })) };
        }
        const { target, properties } = input as {
          target: { domain: string };
          properties: string[];
        };
        if (away.has(target.domain)) throw new Error("graph_unavailable");
        if (operation === "graph.view_node") {
          const from = Object.entries(edges[(input as { node: string }).node] ?? {});
          return {
            ok: true,
            incoming: from.map(([relation, id]) => ({
              edge_id: `e-${id}`,
              relation,
              source: { id, title: `Titled ${id}` },
            })),
          };
        }
        const hits = Object.values(drives[target.domain])
          .filter(({ module }) => properties[0] === `keeper:module=${module}`)
          .map(({ node }) => ({ node: { id: node }, incoming: 0 }));
        return { ok: true, groups: hits.length === 0 ? [] : [{ hits }], count: hits.length };
      },
      async watch(operation, input, onFrame) {
        asked.push({ operation, input });
        const { domain } = (input as { target: { domain: string } }).target;
        if (away.has(domain)) throw new Error("graph_unavailable");
        frames.set(domain, onFrame);
        return watched.push(domain);
      },
      async cancel(watch) {
        stopped.push(watched[watch - 1]);
      },
      describe: () => Promise.reject(new Error("nobody asks")),
    };
    resetCoreClientForTest(createCoreClient(transport));
    showPlaces([]);
  });

  it("are looked for once the map has drawn: a view stands without them until then", async () => {
    drawnStore.setState({ drawn: false });
    render(<ModuleViews />);
    await pass(1_000);
    expect(last()?.at).toEqual([]);
    expect(asked).toEqual([]);
    act(() => showPlaces([]));
    await pass(0);
    expect(at()).toHaveLength(2);
    expect(standing).toBe(1);
  });

  it("are given to one view, one for each drive, whatever each calls it", async () => {
    render(<ModuleViews />);
    await pass(0);
    expect(standing).toBe(1);
    expect(last()).toEqual({
      module: "recordings",
      space: "stone",
      settings: [],
      at: [
        { domain: "alpha", server: SERVER, node: "a1" },
        { domain: "beta", server: SERVER, node: "b1" },
      ],
    });
    expect(asks("graph.find").map(({ input }) => input)).toEqual(
      ["alpha", "beta"].map((domain) => ({
        target: { domain, server: SERVER },
        kind: "Collection",
        properties: ["keeper:module=recordings"],
        limit: 1,
      })),
    );
    // Each drive is listened to before it is read: a change between the two is heard.
    expect(asked.map(({ operation }) => operation)).toEqual([
      "app.domains",
      "graph.watch",
      "graph.watch",
      ...Array(2).fill("graph.find"),
    ]);
    // Once: nothing polls while no graph moves.
    await pass(600_000);
    expect(finds()).toEqual(["alpha", "beta"]);
    expect(failures.said).toEqual([]);
  });

  it("are given to what a module makes new beside its view, to that module's alone (E03 S3)", async () => {
    declare("tides.view", "tides.create", "wind.create");
    const made: NodeSlotProps[] = [];
    bound.views = { "recordings.view": Probe, "tides.view": Probe };
    bound.creates = {
      "recordings.create": () => null,
      "tides.create": (props: NodeSlotProps) => {
        made.push(props);
        return null;
      },
      // A module without a view has no stone to put it on.
      "wind.create": (props: NodeSlotProps) => {
        made.push(props);
        return null;
      },
    };
    drives.beta.Tides = { node: "b2", module: "tides" };
    render(<ModuleViews />);
    await pass(0);
    expect(new Set(made.map(({ module }) => module))).toEqual(new Set(["tides"]));
    expect(made[made.length - 1]).toEqual(last("tides"));
    expect(made[made.length - 1]?.at.map(({ domain, node }) => [domain, node])).toEqual([
      ["beta", "b2"],
    ]);
  });

  it("bring its settings by a press alone, with the nodes that configure it in each drive (E03 S4)", async () => {
    declare("tides.view", "wind.settings");
    edges = {
      a1: { "keeper:configures": "a7", "okf:links_to": "a8" },
      b1: { "okf:links_to": "b8" },
    };
    const opened: NodeSlotProps[] = [];
    let mounted = 0;
    function Settings(props: NodeSlotProps) {
      opened.push(props);
      useEffect(() => {
        mounted += 1;
        giveSettings(props.module, { settings: [], links: [] });
        return () => {
          mounted -= 1;
        };
      }, [props.module]);
      return null;
    }
    bound.views = { "recordings.view": Probe, "tides.view": Probe };
    bound.settings = { "recordings.settings": Settings };
    const { unmount } = render(<ModuleViews />);
    await pass(0);
    // A module without such a fill has none to offer, and nobody looked for the nodes of the other's.
    expect(settingsStore.getState()).toEqual({ recordings: null, wind: null });
    expect(opened).toEqual([]);
    expect(asks("graph.view_node")).toEqual([]);

    const { result } = renderHook(() => useSettingsHere("recordings"));
    const answer = vi.fn();
    act(() => void Promise.resolve(result.current?.act.run()).then(answer));
    await pass(0);
    expect(mounted).toBe(1);
    expect(answer).toHaveBeenCalledWith(null);
    expect(result.current?.face?.done).toBe(true);
    expect(opened[opened.length - 1]).toEqual({
      ...last(),
      settings: [{ domain: "alpha", server: SERVER, node: "a7", title: "Titled a7" }],
    });
    // Nothing writes, and each drive is asked for its own node alone.
    expect(asks("graph.view_node").map(({ input }) => input)).toEqual([
      { target: { domain: "alpha", server: SERVER }, node: "a1" },
      { target: { domain: "beta", server: SERVER }, node: "b1" },
    ]);

    act(() => result.current?.face?.cancel?.());
    expect(mounted).toBe(0);
    expect(result.current?.face).toBeNull();
    unmount();
    expect(settingsStore.getState()).toEqual({});
  });

  it("stand without the settings node of a drive that cannot be read", async () => {
    edges = { a1: { "keeper:configures": "a7" }, b1: { "keeper:configures": "b7" } };
    const opened: NodeSlotProps[] = [];
    bound.settings = {
      "recordings.settings": (props: NodeSlotProps) => {
        opened.push(props);
        return null;
      },
    };
    render(<ModuleViews />);
    await pass(0);
    away.add("beta");
    const { result } = renderHook(() => useSettingsHere("recordings"));
    act(() => void result.current?.act.run());
    await pass(0);
    expect(opened[opened.length - 1].settings.map(({ node }) => node)).toEqual(["a7"]);
    expect(failures.said).toContain("places.modules.settings");
  });

  it("say when the settings could not be loaded, and the next press asks again", async () => {
    const load = vi
      .fn<() => Promise<{ default: () => null }>>()
      .mockRejectedValueOnce(new Error("no chunk"))
      .mockResolvedValue({ default: () => null });
    bound.settings = { "recordings.settings": laterSettings("recordings", load) };
    render(<ModuleViews />);
    await pass(0);
    expect(load).not.toHaveBeenCalled();
    const { result } = renderHook(() => useSettingsHere("recordings"));
    const answer = vi.fn();
    act(() => void Promise.resolve(result.current?.act.run()).then(answer));
    await pass(0);
    expect(answer).toHaveBeenCalledWith("These settings could not be loaded. Try again.");
    expect(result.current?.face).toBeNull();
    act(() => void result.current?.act.run());
    await pass(0);
    expect(load).toHaveBeenCalledTimes(2);
  });

  it("are each module's own, and a view that is given the same is not drawn again", async () => {
    drives.beta.Tides = { node: "b2", module: "tides" };
    declare("tides.view");
    bound.views = { "recordings.view": Probe, "tides.view": Probe };
    render(<ModuleViews />);
    await pass(0);
    expect(standing).toBe(2);
    expect(at()).toEqual([
      ["alpha", "a1"],
      ["beta", "b1"],
    ]);
    expect(at("tides")).toEqual([["beta", "b2"]]);
    const before = last()?.at;
    drives.alpha.Sea = { node: "a3", module: "tides" };
    move("alpha");
    await pass(CHANGED_WAIT_MS);
    expect(at("tides")).toEqual([
      ["alpha", "a3"],
      ["beta", "b2"],
    ]);
    // The same value: what Recordings says does not hang on another module's nodes.
    expect(last()?.at).toBe(before);
  });

  it("are read again in the drive whose graph moved, a burst once, until the map is left", async () => {
    const { unmount } = render(<ModuleViews />);
    await pass(0);
    drives.beta = { Calls: { node: "b9", module: "recordings" } };
    move("beta");
    move("beta");
    await pass(CHANGED_WAIT_MS);
    expect(finds()).toEqual(["alpha", "beta", "beta"]);
    expect(at()).toEqual([
      ["alpha", "a1"],
      ["beta", "b9"],
    ]);
    // It is no module's any more.
    drives.alpha = {};
    move("alpha");
    await pass(CHANGED_WAIT_MS);
    expect(at()).toEqual([["beta", "b9"]]);
    move("beta");
    unmount();
    await pass(CHANGED_WAIT_MS);
    expect(stopped).toEqual(["alpha", "beta"]);
    expect(finds()).toHaveLength(4);
  });

  it("wait for a drive that is not here yet, and are kept while one cannot be read", async () => {
    away.add("beta");
    render(<ModuleViews />);
    await pass(0);
    expect(at()).toEqual([["alpha", "a1"]]);
    await pass(3_000);
    away.clear();
    await pass(10_000);
    expect(at()).toEqual([
      ["alpha", "a1"],
      ["beta", "b1"],
    ]);
    // It is heard from then on, and what it said stands while it cannot say it again.
    away.add("beta");
    move("beta");
    await pass(CHANGED_WAIT_MS);
    expect(finds().slice(-1)).toEqual(["beta"]);
    expect(at()).toHaveLength(2);
    away.clear();
    drives.beta = {};
    await pass(3_000);
    expect(at()).toEqual([["alpha", "a1"]]);
  });

  it("are looked for once there is a drive", async () => {
    const later = drives;
    drives = {};
    render(<ModuleViews />);
    await pass(0);
    expect(at()).toEqual([]);
    drives = later;
    await pass(3_000);
    expect(at()).toHaveLength(2);
    await pass(600_000);
    expect(asks("app.domains")).toHaveLength(2);
  });

  it("are read again when a watch ends, for what was not heard", async () => {
    render(<ModuleViews />);
    await pass(0);
    drives.alpha = { Audio: { node: "a5", module: "recordings" } };
    frames.get("alpha")?.({ type: "end" } as CoreFrame);
    await pass(3_000);
    expect(at()?.[0]).toEqual(["alpha", "a5"]);
    drives.alpha = {};
    move("alpha");
    await pass(CHANGED_WAIT_MS);
    expect(at()).toEqual([["beta", "b1"]]);
  });
});

describe("the stones a feature stands on (E03-REQ-04)", () => {
  const folder = (domain: string, link: string | null) => ({
    domain,
    drive: "main",
    path: "media/recordings",
    link,
    profileId: null,
  });

  it("are the folders of a domain's other drives too, where its node is the folder of one", () => {
    const at = [{ domain: "alpha", server: "https://hq.example", node: "a1" }];
    const main = folder("alpha", "keeper://d/alpha/node/a1");
    const archive = { ...folder("alpha", "keeper://d/alpha/node/a7"), drive: "archive" };
    expect(stonesOf(at, [main, archive])).toEqual([main.link, archive.link]);
    expect(stonesOf(at, [main])).toEqual([main.link]);
  });

  it("are its module's nodes, and the folder of today in a drive that has none", () => {
    const at = [{ domain: "alpha", server: "https://hq.example", node: "a1" }];
    const folders = [
      folder("alpha", "keeper://d/alpha/node/a2"),
      folder("beta", "keeper://d/beta/node/b1"),
      folder("gamma", null),
    ];
    expect(stonesOf(at, folders)).toEqual(["keeper://d/alpha/node/a1", "keeper://d/beta/node/b1"]);
    expect(stonesOf([], folders)).toEqual(["keeper://d/alpha/node/a2", "keeper://d/beta/node/b1"]);
  });
});

describe("a module on the real map", () => {
  const port = () => ({ ...placesPort([], NO_PINS), feeds: publishedPlaces, showing: showPlaces });
  const strip = () => river().querySelector<HTMLElement>("[data-place-strip]");
  /** The map with what the modules say beside it, as keeper's window mounts them. */
  const open = async () => {
    render(
      <>
        <RiverView shell={shellWith(port())} />
        <ModuleViews />
      </>,
    );
    await screen.findByRole("list", { name: "All drives entries" });
  };

  const TIDES = { id: "tides", title: "Tides", icon: "clock", cloth: "blue" } as const;
  function TidesPlace({ at }: NodeSlotProps) {
    useEffect(() => {
      const place: PlaceVm = {
        ...(TIDES satisfies PlaceSign),
        folders: stonesOf(at, []),
        reading: { tone: "quiet", text: "High water at 14:10" },
        face: { acts: [], rows: [], links: [], empty: "No tide today." },
        ties: [],
      };
      publishPlace(TIDES.id, place);
      return () => publishPlace(TIDES.id, null);
    }, [at]);
    return null;
  }

  it("needs its fill, its binding and its feed, and its reading stands on its stone (E03-REQ-06)", async () => {
    declare("tides.view");
    // As a new feed comes: a chunk of its own, once the map has drawn.
    bound.views = {
      "recordings.view": () => null,
      "tides.view": laterFeed(TIDES, async () => ({ default: TidesPlace })),
    };
    rig();
    growRiver.folder("x-sea", "Sea", RIVER_IDS.root, { module: "tides", priority: 1 });
    growRiver.file("x-sea", "xf-log", "Tide log");
    growRiver.folder("x-harbour", "Harbour water", TEAM_IDS.folder, { module: "tides" });
    await open();
    await enter("Sea");
    await waitFor(() => expect(strip()?.dataset.placeStrip).toBe("tides"));
    expect(within(strip() as HTMLElement).getByText("High water at 14:10")).toBeInTheDocument();
    expect(within(river()).getByText("Tide log")).toBeInTheDocument();
    // One stone of two drives, and the module's in both.
    expect(publishedStore.getState().places.find(({ id }) => id === "tides")?.folders).toEqual([
      "keeper://d/tgdrive/node/x-sea",
      "keeper://d/neuradrive/node/x-harbour",
    ]);
  });

  it("nobody knows is a plain list that keeps its properties (E03-REQ-05)", async () => {
    declareOnly("recordings");
    bound.views = { "recordings.view": TidesPlace };
    rig();
    growRiver.folder("x-far", "Far away", RIVER_IDS.root, { module: "teleport", priority: 1 });
    growRiver.file("x-far", "xf-gate", "Gate");
    growRiver.folder("x-near", "Near", "x-far");
    growRiver.folder("x-calls", "Calls", RIVER_IDS.root, { module: "recordings", priority: 2 });
    growRiver.file("x-calls", "xf-call", "Weekly call");
    await open();
    await enter("Calls");
    await waitFor(() => expect(strip()).not.toBeNull());
    await goHome();

    await enter("Far away");
    expect(crumbs()).toEqual(["All drives", "Far away"]);
    const list = screen.getByRole("list", { name: "Far away entries" });
    expect(
      [...list.querySelectorAll(".journey-face-name")].map(({ textContent }) => textContent),
    ).toEqual(["Gate", "Near"]);
    expect(strip()).toBeNull();
    expect(failures.said).toEqual([]);

    const stone = river().querySelector("[data-stone-button]") as HTMLElement;
    fireEvent.keyDown(stone, { key: "i" });
    const inspector = await screen.findByRole("complementary", { name: "Inspector" });
    fireEvent.click(await within(inspector).findByTestId("journey-inspector-toggle"));
    await waitFor(() =>
      expect(inspector.querySelector('[data-field="property:keeper:module"]')).toHaveTextContent(
        "teleport",
      ),
    );
  });
});

describe("the feeds of the map (E03-REQ-07)", () => {
  /** The operations of the catalogue that change something. */
  const changing = new Set(
    loadCatalogueOperations().flatMap(({ id, effect }) =>
      effect === "write" || effect === "decide" ? [id] : [],
    ),
  );

  /** Every feed over the mocked shell, all of them looked at; what each asks of keeper is written down. */
  async function overTheShell() {
    Reflect.deleteProperty(window, "__TAURI_INTERNALS__");
    installMockShell();
    vi.useFakeTimers();
    // The mock names its recordings by this week's days: an hour begun late on its last evening would rename them.
    vi.setSystemTime(new Date().setHours(12, 0, 0, 0));
    vi.spyOn(console, "debug").mockImplementation(() => {});
    vi.spyOn(console, "info").mockImplementation(() => {});
    companionStore.setState({ on: true });
    const commands: string[] = [];
    const internals = Reflect.get(window, "__TAURI_INTERNALS__") as {
      invoke(command: string, ...rest: unknown[]): unknown;
    };
    const { invoke } = internals;
    internals.invoke = (command, ...rest) => {
      commands.push(command);
      return invoke(command, ...rest);
    };
    const shell = createTauriCoreTransport("test");
    const called: string[] = [];
    const ears = new Set<(frame: CoreFrame) => void>();
    resetCoreClientForTest(
      createCoreClient({
        ...shell,
        call(operation, input) {
          called.push(operation);
          return shell.call(operation, input);
        },
        watch(operation, input, onFrame) {
          called.push(operation);
          if (operation === "graph.watch") ears.add(onFrame);
          return shell.watch(operation, input, onFrame);
        },
      }),
    );
    const { unmount } = render(<PlaceFeeds />);
    // All of them are looked at, so all of them read.
    act(() => showPlaces([...PLACE_ORDER]));
    await pass(1_000);
    await pass(5_000);
    return {
      called,
      commands,
      ears,
      async close() {
        act(() => showPlaces([]));
        unmount();
        await pass(60_000);
        companionStore.setState({ on: null });
        clearMocks();
        Reflect.deleteProperty(window, "__TAURI_INTERNALS__");
        vi.restoreAllMocks();
      },
    };
  }
  const places = () => publishedStore.getState().places;
  const place = (id: string) => places().find((one) => one.id === id);

  it("write no graph event when they are mounted, refreshed and taken away", async () => {
    resetRiverFixture();
    growRiver.folder("x-audio", "Audio", RIVER_IDS.root, { module: "recordings" });
    const { called, ears, close } = await overTheShell();
    expect(place("recordings")?.folders).toEqual(["keeper://d/tgdrive/node/x-audio"]);
    const mounted = called.length;
    for (let round = 1; round <= 5; round += 1) {
      for (const heard of ears) {
        heard({ type: "event", seq: round, output: { domain: "tgdrive", changed: ["x-audio"] } });
      }
      await pass(60_000);
    }
    expect(called.slice(mounted)).toContain("graph.find");
    await close();
    expect(places()).toEqual([]);

    for (const write of ["edit", "apply", "enqueue", "propose"]) {
      expect(changing).toContain(`graph.${write}`);
    }
    expect(called.filter((operation) => changing.has(operation))).toEqual([]);
  });

  it("only read, however often: an hour of what keeper does writes nothing (E05-REQ-05)", async () => {
    resetRiverFixture();
    const doings = ["activity", "sync", "devices", "jobs", "notifications"];
    for (const module of doings) {
      growRiver.folder(`x-${module}`, `My ${module}`, RIVER_IDS.root, { module });
    }
    const { called, commands, close } = await overTheShell();
    for (const module of doings) {
      expect(place(module)?.folders).toEqual([`keeper://d/tgdrive/node/x-${module}`]);
    }
    const settled = { called: called.length, commands: commands.length };
    for (let minute = 0; minute < 60; minute += 1) await pass(60_000);
    const hour = commands.slice(settled.commands);
    // Five seconds apart: as often as anything here is read.
    for (const reading of ["files_sync_overview", "device_facts"]) {
      expect(hour.filter((command) => command === reading)).toHaveLength(720);
    }
    // No graph moved, so none was asked again, and nothing the catalogue calls a change was called.
    expect(called.slice(settled.called).filter((one) => one.startsWith("graph."))).toEqual([]);
    expect(called.filter((operation) => changing.has(operation))).toEqual([]);
    // What the window asks beside the catalogue has no such word: of a graph and the files, these reads alone.
    const asked = new Set(commands.filter((command) => /^(files|graph)_/.test(command)));
    expect([...asked].sort()).toEqual([
      "files_readonly_list",
      "files_readonly_roots",
      "files_roles",
      "files_sync_overview",
    ]);
    // Nor does any other command have a name that changes something: what was seen is kept by a press alone.
    const writes =
      /_(set|put|change|add|remove|delete|create|save|write|send|edit|apply|enqueue|now)$/;
    expect(commands.filter((command) => writes.test(command))).toEqual([]);
    await close();
  });
});
