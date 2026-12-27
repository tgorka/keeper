/**
 * The inbox place (graph-modules E04 S3, S4): three lists over every drive, what is said of one that is
 * not reached, marking an item as worked on, filing it and taking that back; the feed over a stand-in
 * for the Core API.
 */
import { act, cleanup, render } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { PlaceRow } from "@/components/graph-journey/places/contract";
import type { Inbox, InboxItem, InboxList } from "@/lib/drive-inbox";
import { type FilingState, filedStore, InboxPlace, type InboxRead, inboxVm } from "./inbox";
import type { NodeAt } from "./module-nodes";
import { publishedStore } from "./published";

const core = vi.hoisted(() => ({
  call: vi.fn(),
  watch: vi.fn(),
}));
vi.mock("@/lib/core", async (original) => ({
  ...(await original<object>()),
  coreClient: () => core,
}));
vi.mock("@/lib/failure", () => ({ logFailure: () => () => {}, sayFailure: () => () => {} }));

const SERVER = "https://hq.example";
const MINE: NodeAt = { domain: "tgdrive", server: SERVER, node: "m-inbox" };
const TEAM: NodeAt = { domain: "neuradrive", server: SERVER, node: "mt-inbox" };

const folder = (name: string) => ({ entryId: `e-${name}`, drive: "main", path: `inbox/${name}` });
const INBOX: Inbox = {
  entryId: "e-inbox",
  drive: "main",
  path: "inbox",
  lists: { new: folder("new"), progress: folder("progress"), review: folder("review") },
};

function item(at: NodeAt, list: InboxList, name: string, atMs: number, more = {}): InboxItem {
  return {
    list,
    domain: at.domain,
    server: at.server,
    drive: "main",
    path: `inbox/${list}/${name}`,
    entryId: `e-${name}`,
    name,
    nodeId: `n-${name}`,
    title: name.replace(/\.md$/, ""),
    folder: false,
    atMs,
    target: null,
    ...more,
  };
}
const read = (at: NodeAt, items: InboxItem[]): InboxRead => ({
  at,
  held: { inbox: INBOX, items },
  failed: false,
});
const lost = (at: NodeAt): InboxRead => ({ at, held: null, failed: true });
const nothing = async () => null;
const titles = (rows: readonly PlaceRow[]) => rows.map(({ title }) => title);

describe("what the inbox says", () => {
  const notes = { nodeId: "n-notes", title: "Notes" };

  it("lists new, progress and review of every drive, newest first, with drive and target", () => {
    const vm = inboxVm(
      [
        read(MINE, [
          item(MINE, "new", "Idea.md", 30, { target: notes }),
          item(MINE, "new", "Older.md", 10),
          item(MINE, "review", "Report.md", 5),
        ]),
        read(TEAM, [item(TEAM, "new", "Call.md", 20), item(TEAM, "progress", "Plan.md", 40)]),
      ],
      nothing,
    );
    expect(titles(vm.face.rows)).toEqual([
      "New",
      "Idea",
      "Call",
      "Older",
      "In progress",
      "Plan",
      "To review",
      "Report",
    ]);
    const [head, idea, call] = vm.face.rows;
    expect(head).toMatchObject({ detail: "3 items" });
    expect(idea).toMatchObject({
      detail: "For Notes",
      drive: { domain: "tgdrive", server: SERVER },
      atMs: 30,
      inset: true,
      target: { to: "node", link: "keeper://d/tgdrive/node/n-Idea.md" },
    });
    expect(call).toMatchObject({ detail: "No place yet", drive: { domain: "neuradrive" } });
    expect(vm.reading).toMatchObject({ tone: "fresh", text: "1 to review" });
    expect(vm.face).toMatchObject({ total: 5, note: null });
    expect(vm.folders).toEqual([
      "keeper://d/tgdrive/node/m-inbox",
      "keeper://d/neuradrive/node/mt-inbox",
    ]);
  });

  it("shows a result handed in with its place, and one approved elsewhere without (E04-REQ-18)", () => {
    const vm = inboxVm(
      [
        read(MINE, [
          item(MINE, "review", "Here.md", 3, { target: notes }),
          item(MINE, "review", "Elsewhere.md", 2),
          // Not even its node is there before the import has come by.
          item(MINE, "review", "Just now.md", 1, { nodeId: null }),
        ]),
      ],
      nothing,
    );
    const [, , , ...review] = vm.face.rows;
    expect(review.map(({ title, detail }) => [title, detail])).toEqual([
      ["Here", "For Notes"],
      ["Elsewhere", "No place yet"],
      ["Just now", "No place yet"],
    ]);
  });

  it("lists the drive that answers and names the one that was not reached", () => {
    const vm = inboxVm([read(MINE, [item(MINE, "new", "Idea.md", 1)]), lost(TEAM)], nothing);
    expect(titles(vm.face.rows)).toEqual(["New", "Idea", "In progress", "To review"]);
    expect(vm.face.rows[2]).toMatchObject({ detail: "Nothing" });
    expect(vm.face.note).toBe("neuradrive was not reached: nothing of theirs is listed.");
    expect(vm.reading).toMatchObject({ tone: "quiet", text: "1 waiting" });
    // One read before keeps what it said, and says that it is old.
    const old = inboxVm(
      [{ ...read(MINE, [item(MINE, "new", "Idea.md", 1)]), failed: true }],
      nothing,
    );
    expect(titles(old.face.rows)).toContain("Idea");
    expect(old.face.note).toMatch(/tgdrive was not reached: listed is what was read before/);
  });

  it("never says that nothing waits before it knows", () => {
    const none = { at: MINE, held: null, failed: false };
    expect(inboxVm([none], nothing).reading.text).toBe("Reading");
    expect(inboxVm([none], nothing).face.empty).toBe("The inbox was not read yet.");
    expect(inboxVm([lost(MINE)], nothing).reading).toMatchObject({ tone: "warn" });
    const empty = inboxVm([read(MINE, [])], nothing);
    expect(empty.reading.text).toBe("Nothing waits");
    expect(empty.face).toMatchObject({ rows: [], empty: "Nothing waits in the inbox." });
  });

  it("offers to work on what is new or to review, where there is a folder for it", async () => {
    const items = (["new", "progress", "review"] as const).map((list, n) =>
      item(MINE, list, `${list}.md`, n),
    );
    const work = vi.fn(async () => "Refused.");
    const acts = (vm: ReturnType<typeof inboxVm>) =>
      vm.face.rows.filter(({ inset }) => inset).map(({ acts }) => acts?.length);
    const vm = inboxVm([read(MINE, items)], work);
    expect(acts(vm)).toEqual([1, 0, 1]);
    expect(await vm.face.rows[1].acts?.[0].run()).toBe("Refused.");
    expect(work).toHaveBeenCalledWith(INBOX, items[0]);
    const { progress: _, ...lists } = INBOX.lists;
    const without = { ...read(MINE, items), held: { inbox: { ...INBOX, lists }, items } };
    expect(acts(inboxVm([without], work))).toEqual([0, 0, 0]);
  });

  it("leads to Files for an item the map does not hold", () => {
    const vm = inboxVm([read(MINE, [item(MINE, "new", "a.md", 1, { nodeId: null })])], nothing);
    expect(vm.face.rows[1].target).toMatchObject({ to: "elsewhere" });
  });
});

const SAID = { tags: [], properties: {} };
const at = ({ domain, server }: NodeAt) => ({ domain, server });

describe("filing on the stone", () => {
  const notes = { nodeId: "n-notes", title: "Notes" };
  const does = (): FilingState["do"] => ({
    file: vi.fn(async () => null),
    elsewhere: vi.fn(() => null),
    words: vi.fn(),
    choose: vi.fn(),
    name: vi.fn(),
    answer: vi.fn(async () => null),
    cancel: vi.fn(),
    undo: vi.fn(async () => null),
    finish: vi.fn(async () => null),
    follow: vi.fn(async () => null),
  });
  const idea = item(MINE, "new", "Idea.md", 2, { target: notes });
  const loose = item(MINE, "progress", "Loose.md", 1);
  const filing = (more: Partial<FilingState> = {}): FilingState => ({
    filed: [],
    ask: null,
    do: does(),
    ...more,
  });
  const vmOf = (state: FilingState, items = [idea, loose]) =>
    inboxVm([read(MINE, items)], nothing, state);

  it("files where an item is meant to go, offers another place, and asks one without", () => {
    const state = filing();
    const rows = vmOf(state).face.rows.filter(({ inset }) => inset);
    expect(rows.map(({ acts }) => acts?.map(({ label }) => label))).toEqual([
      ["File", "Another place", "Work on it"],
      ["File"],
    ]);
    void rows[0].acts?.[0].run();
    expect(state.do.file).toHaveBeenCalledWith(INBOX, idea);
  });

  it("offers an item the map has elsewhere to follow, before anything else", () => {
    const state = filing();
    const [row] = vmOf(state, [{ ...idea, astray: true }]).face.rows.filter(({ inset }) => inset);
    expect(row.detail).toBe("The map has it somewhere else");
    expect(row.acts?.map(({ label }) => label)).toEqual(["Let the map follow", "File"]);
    void row.acts?.[0].run();
    expect(state.do.follow).toHaveBeenCalledWith(INBOX, { ...idea, astray: true });
  });

  it("asks where, and files only what was chosen", () => {
    const found = [
      { ...notes, within: "wiki" },
      { nodeId: "n-top", title: "Top", within: null },
    ];
    const ask = { kind: "place", inbox: INBOX, item: loose, words: "no", found } as const;
    const state = filing({ ask: { ...ask, chosen: null } });
    const { face } = vmOf(state);
    expect(face).toMatchObject({ rows: [], empty: "", lead: "Where does “Loose” go?" });
    expect(face.choices?.[0].options.map(({ label }) => label)).toEqual(["wiki › Notes", "Top"]);
    expect(face.acts[0]).toMatchObject({ label: "File", off: "Choose where it goes." });
    face.choices?.[0].choose("n-notes");
    expect(state.do.choose).toHaveBeenCalledWith(found[0]);
    const chosen = vmOf(filing({ ask: { ...ask, chosen: notes } })).face;
    expect(chosen.choices?.[0].value).toBe("n-notes");
    expect(chosen.acts[0].off).toBeNull();
    const none = vmOf(filing({ ask: { ...ask, found: [], chosen: null } })).face;
    expect(none).toMatchObject({ choices: [], lead: "No folder of this drive is called so." });
  });

  it("asks for another name, and says why one is none", () => {
    const ask = { kind: "name", inbox: INBOX, item: idea, place: notes, taken: "idea.md" } as const;
    const { face } = vmOf(filing({ ask: { ...ask, name: "Idea.md" } }));
    expect(face.lead).toBe("“idea.md” is in Notes already. Give this one another name.");
    expect(face.fields?.[0].value).toBe("Idea.md");
    expect(vmOf(filing({ ask: { ...ask, name: " " } })).face.acts[0].off).toBe("Enter a name.");
  });

  it("lists what the map has not followed, but not what this window filed itself", () => {
    const left = ["n-a", "n-b"].map((nodeId) => ({ ...MINE, nodeId, title: nodeId }));
    const filed = [
      {
        ...MINE,
        entryId: "e-b",
        nodeId: "n-b",
        title: "b",
        folder: false,
        into: { entryId: "e-notes", drive: "main", path: "Notes", title: "Notes", name: "b.md" },
        from: { entryId: "e-new", drive: "main", path: "inbox/new", name: "b.md" },
        filed: { was: SAID, gave: SAID, targets: [], made: [], had: [] },
        requestId: "r",
        unread: false,
      },
    ];
    const drives = [{ ...read(MINE, []), held: { inbox: INBOX, items: [], left } }];
    const { rows } = inboxVm(drives, nothing, filing({ filed })).face;
    expect(titles(rows)).toEqual(["Filed", "b", "Not on the map yet", "n-a"]);
    expect(rows[1]).toMatchObject({ detail: "In Notes", acts: [{ label: "Undo" }] });
    expect(rows[3].acts?.[0].label).toBe("Let the map follow");
    // One whose change waits no more can be taken back, or made to follow.
    const refused = filed.map((one) => ({ ...one, requestId: null }));
    expect(titles(inboxVm(drives, nothing, filing({ filed: refused })).face.rows)).toEqual([
      "Filed",
      "b",
      "Not on the map yet",
      "n-a",
      "n-b",
    ]);
    // One of which not all could be read is read again.
    const state = filing({ filed: filed.map((one) => ({ ...one, unread: true })) });
    const row = inboxVm(drives, nothing, state).face.rows[1];
    expect(row.acts?.map(({ label }) => label)).toEqual(["Read it again", "Undo"]);
    void row.acts?.[0].run();
    expect(state.do.finish).toHaveBeenCalledWith({ ...at(MINE), nodeId: "n-b" });
    // Nothing is offered where nobody can file.
    expect(inboxVm(drives, nothing).face.rows).toEqual([]);
  });
});

describe("the feed", () => {
  const entry = (id: string, path: string, kind: string, node: string | null, mtime = 1) => ({
    id,
    drive: "main",
    path,
    name: path.slice(path.lastIndexOf("/") + 1),
    kind,
    mtime_ms: mtime,
    node: node === null ? null : { id: node, title: node, lifecycle: "active" },
  });
  let inNew: ReturnType<typeof entry>[] = [];
  let inProgress: ReturnType<typeof entry>[] = [];
  let inNotes: ReturnType<typeof entry>[] = [];
  let onMap: string[] = [];
  let deleted = false;
  let away = new Set<string>();
  let moved: (() => void)[] = [];

  beforeEach(() => {
    vi.useFakeTimers();
    inNew = [
      entry("e-idea", "inbox/new/Idea.md", "file", "Idea"),
      entry("e-x", "inbox/new/.x", "file", null),
    ];
    inProgress = [];
    inNotes = [];
    deleted = false;
    onMap = ["Idea"];
    filedStore.setState({ items: [] });
    away = new Set(["neuradrive"]);
    moved = [];
    core.watch.mockImplementation((_op, _input, { onEvent }: { onEvent(): void }) => {
      moved.push(onEvent);
      return { started: Promise.resolve(), stop: () => {} };
    });
    core.call.mockImplementation(async (op: string, input: Record<string, unknown>) => {
      const { domain } = input.target as NodeAt;
      if (away.has(domain)) throw new Error("not reached");
      if (op === "graph.view_node") {
        const id = input.node === "n-notes" ? "e-notes" : "e-inbox";
        const properties = [{ key: "okf:directory", value: `files:${domain}/${id}` }];
        return { lifecycle: "active", properties, locator: { entry_id: "e-left" } };
      }
      if (op === "graph.find") {
        const node = (id: string) => ({ node: { id, title: id } });
        const at = (id: string, hits: string[]) => ({
          collection: { id, title: id },
          path: [],
          hits: hits.map(node),
        });
        return { groups: input.text === undefined ? [at("n-new", onMap)] : [at("w", ["n-notes"])] };
      }
      if (op === "files.get") return { file: "/cache" };
      if (op === "graph.cypher") {
        const cell = (id: string, title: string) => ({ nodes: [{ node: { id, title } }] });
        return { ok: true, rows: [[cell("Idea", "Idea"), cell("n-notes", "Notes")]] };
      }
      if (op === "files.move" && !String(input.to).startsWith("inbox/progress")) {
        const to = String(input.to);
        const filed = to.startsWith("Notes/");
        const its = [entry("e-idea", to, "file", "Idea")];
        [inNew, inNotes] = filed ? [[], [...inNotes, ...its]] : [its, []];
        return { outcome: "accepted" };
      }
      if (op === "files.move") {
        inProgress = [entry("e-idea", "inbox/progress/Idea.md", "file", "Idea")];
        inNew = [];
        return { outcome: "accepted" };
      }
      if (op === "graph.edit") {
        // The map follows, as the graph's own rows do.
        const { kind } = input.edit as { kind: string };
        if (kind === "file_entry") onMap = onMap.filter((id) => id !== "Idea");
        if (kind === "unfile_entry") onMap = [...onMap, "Idea"];
        return { ok: true, kept: true };
      }
      const at = input.entry;
      if (at === "e-left") {
        throw { code: "X", reason: deleted ? "not_found" : "not_a_folder", message: "no" };
      }
      const folders = ["new", "progress", "review"].map((name) =>
        entry(`e-${name}`, `inbox/${name}`, "dir", `n-${name}`),
      );
      if (at === "e-notes") {
        return { folder: entry("e-notes", "Notes", "dir", "n-notes"), entries: inNotes };
      }
      if (at === "e-inbox")
        return { folder: entry("e-inbox", "inbox", "dir", null), entries: folders };
      const own = folders.find(({ id }) => id === at);
      return {
        folder: own,
        entries: at === "e-new" ? inNew : at === "e-progress" ? inProgress : [],
      };
    });
  });
  afterEach(() => {
    cleanup();
    vi.useRealTimers();
  });

  const place = () => publishedStore.getState().places.find(({ id }) => id === "inbox");
  const pass = (ms = 0) => act(() => vi.advanceTimersByTimeAsync(ms));
  const AT = [MINE, TEAM];

  it("reads every drive, asks an absent one again, and hears a drive that moved", async () => {
    render(<InboxPlace at={AT} />);
    await pass();
    expect(titles(place()?.face.rows ?? [])).toEqual(["New", "Idea", "In progress", "To review"]);
    expect(place()?.face.rows[1].detail).toBe("For Notes");
    expect(place()?.face.note).toMatch(/^neuradrive was not reached/);
    away.clear();
    await pass(3_000);
    expect(place()?.face.note).toBeNull();
    inNew = [...inNew, entry("e-next", "inbox/new/Next.md", "file", "Next", 9)];
    for (const say of moved) say();
    await pass(1_000);
    expect(titles(place()?.face.rows ?? []).slice(0, 3)).toEqual(["New", "Next", "Next"]);
  });

  it("moves an item to progress, with its target, and shows it there", async () => {
    render(<InboxPlace at={[MINE]} />);
    await pass();
    const act1 = place()?.face.rows[1].acts?.find(({ id }) => id === "work");
    let said: unknown = "";
    await act(async () => {
      said = await act1?.run();
    });
    expect(said).toBeNull();
    await pass();
    expect(titles(place()?.face.rows ?? [])).toEqual(["New", "In progress", "Idea", "To review"]);
    expect(place()?.face.rows[2]).toMatchObject({ detail: "For Notes" });
    expect(place()?.face.rows[2].acts?.map(({ id }) => id)).toEqual(["file", "elsewhere"]);
    expect(core.call).toHaveBeenCalledWith(
      "files.move",
      expect.objectContaining({ entry: "e-idea", to: "inbox/progress/Idea.md" }),
    );
  });

  const rowOf = (title: string) =>
    place()?.face.rows.find((row) => row.inset && row.title === title) as PlaceRow;
  const press = async (row: PlaceRow | undefined, id: string) => {
    let said: unknown;
    await act(async () => {
      said = await row?.acts?.find((one) => one.id === id)?.run();
    });
    await pass();
    return said;
  };
  const edits = () =>
    core.call.mock.calls.flatMap(([op, input]) => (op === "graph.edit" ? [input.edit] : []));

  it("files with one press, and takes it back with one", async () => {
    core.call.mockClear();
    render(<InboxPlace at={[MINE]} />);
    await pass();
    expect(await press(rowOf("Idea"), "file")).toBeNull();
    expect(titles(place()?.face.rows ?? [])).toEqual(["Filed", "Idea"]);
    expect(rowOf("Idea")).toMatchObject({ detail: "In Notes" });
    expect(edits()).toEqual([{ kind: "file_entry", entry_id: "e-idea", folder: "e-notes" }]);
    expect(await press(rowOf("Idea"), "undo")).toBeNull();
    expect(titles(place()?.face.rows ?? []).slice(0, 2)).toEqual(["New", "Idea"]);
    expect(rowOf("Idea").detail).toBe("For Notes");
    expect(filedStore.getState().items).toEqual([]);
  });

  it("offers the undo while the window is open, until the item is changed", async () => {
    const first = render(<InboxPlace at={[MINE]} />);
    await pass();
    await press(rowOf("Idea"), "file");
    first.unmount();
    render(<InboxPlace at={[MINE]} />);
    await pass();
    expect(rowOf("Idea").acts?.[0].label).toBe("Undo");
    inNotes = [entry("e-idea", "Notes/Renamed.md", "file", "Idea")];
    for (const say of moved) say();
    await pass(1_000);
    expect(place()?.face.rows).toEqual([]);
  });

  it("asks for another name on the stone, and files under it", async () => {
    inNotes = [entry("e-x", "Notes/idea.md", "file", "x")];
    core.call.mockClear();
    render(<InboxPlace at={[MINE]} />);
    await pass();
    expect(await press(rowOf("Idea"), "file")).toBeNull();
    expect(place()?.face.lead).toMatch(/^“idea.md” is in Notes already/);
    expect(edits()).toEqual([]);
    act(() => place()?.face.fields?.[0].change("Idea 2.md"));
    await act(async () => void (await place()?.face.acts[0].run()));
    await pass();
    expect(rowOf("Idea 2")).toMatchObject({ detail: "In Notes" });
    expect(edits()).toMatchObject([{ named: "Idea.md" }]);
  });

  it("finds another place by its name, and forgets the question when it is taken back", async () => {
    render(<InboxPlace at={[MINE]} />);
    await pass();
    await press(rowOf("Idea"), "elsewhere");
    expect(place()?.face.lead).toBe("Where does “Idea” go?");
    act(() => place()?.face.fields?.[0].change("not"));
    await pass(250);
    const choice = place()?.face.choices?.[0];
    expect(choice?.options).toEqual([{ id: "n-notes", label: "w › n-notes" }]);
    act(() => choice?.choose("n-notes"));
    expect(place()?.face.acts[0].off).toBeNull();
    act(() => place()?.face.cancel?.());
    expect(titles(place()?.face.rows ?? []).slice(0, 2)).toEqual(["New", "Idea"]);
    expect(inNotes).toEqual([]);
  });

  it.each([
    ["before", "files.get"],
    ["while", "files.move"],
  ])("moves nothing when it is cancelled %s the move goes out, or says that it went", async (when, held) => {
    const answer = core.call.getMockImplementation();
    let go: () => void = () => {};
    const wait = new Promise<void>((done) => {
      go = done;
    });
    core.call.mockImplementation(async (op, input) => {
      if (op === held) await wait;
      return answer?.(op, input);
    });
    core.call.mockClear();
    render(<InboxPlace at={[MINE]} />);
    await pass();
    await press(rowOf("Idea"), "elsewhere");
    act(() => place()?.face.fields?.[0].change("not"));
    await pass(250);
    act(() => place()?.face.choices?.[0].choose("n-notes"));
    let said: unknown;
    await act(async () => {
      const filing = Promise.resolve(place()?.face.acts[0].run());
      await vi.advanceTimersByTimeAsync(0);
      expect(core.call.mock.calls.some(([op]) => op === held)).toBe(true);
      place()?.face.cancel?.();
      go();
      said = await filing;
    });
    await pass();
    if (when === "before") {
      expect(said).toBeNull();
      expect(core.call.mock.calls.some(([op]) => op === "files.move")).toBe(false);
      expect(inNotes).toEqual([]);
      return;
    }
    expect(said).toBe("“Idea” had already gone to n-notes when you cancelled. Undo takes it back.");
    expect(rowOf("Idea").acts?.[0].label).toBe("Undo");
  });

  it("lists an item whose file left without the map, and lets the map follow", async () => {
    onMap = ["Idea", "n-gone"];
    core.call.mockClear();
    render(<InboxPlace at={[MINE]} />);
    await pass();
    expect(titles(place()?.face.rows ?? []).slice(0, 2)).toEqual(["Not on the map yet", "n-gone"]);
    expect(await press(rowOf("n-gone"), "finish")).toBeNull();
    expect(edits()).toEqual([{ kind: "file_entry", entry_id: "e-left" }]);
  });

  it("lists nothing as left behind whose file was deleted", async () => {
    onMap = ["Idea", "n-gone"];
    deleted = true;
    render(<InboxPlace at={[MINE]} />);
    await pass();
    expect(titles(place()?.face.rows ?? []).slice(0, 2)).toEqual(["New", "Idea"]);
  });

  it("finds an item back in the inbox that the map has elsewhere, and repairs it", async () => {
    onMap = [];
    core.call.mockClear();
    render(<InboxPlace at={[MINE]} />);
    await pass();
    expect(rowOf("Idea").detail).toBe("The map has it somewhere else");
    expect(await press(rowOf("Idea"), "follow")).toBeNull();
    expect(edits()).toEqual([{ kind: "unfile_entry", entry_id: "e-idea", folder: "e-new" }]);
  });

  it("says that the map did not follow once the change that waited was refused", async () => {
    const answer = core.call.getMockImplementation();
    let state = "queued";
    core.call.mockImplementation(async (op: string, input: Record<string, unknown>) => {
      if (op === "graph.edit") return { ok: true, kept: true, request_id: "r", filed: null };
      if (op === "graph.pending") return { ok: true, entries: [{ request_id: "r", state }] };
      return answer?.(op, input);
    });
    render(<InboxPlace at={[MINE]} />);
    await pass();
    await press(rowOf("Idea"), "file");
    expect(titles(place()?.face.rows ?? [])).toEqual(["Filed", "Idea"]);
    state = "conflict";
    for (const say of moved) say();
    await pass(1_000);
    expect(titles(place()?.face.rows ?? [])).toEqual([
      "Filed",
      "Idea",
      "Not on the map yet",
      "Idea",
    ]);
  });

  it("undoes a filing the map took late with what it changed then", async () => {
    const answer = core.call.getMockImplementation();
    const record = { was: SAID, gave: SAID, targets: ["n-notes"], made: [], had: [] };
    let takes = false;
    core.call.mockClear();
    core.call.mockImplementation(async (op: string, input: Record<string, unknown>) => {
      if (op !== "graph.edit") return answer?.(op, input);
      return takes
        ? { ok: true, kept: true, filed: record }
        : { ok: false, kept: false, sentence: "Not now." };
    });
    render(<InboxPlace at={[MINE]} />);
    await pass();
    expect(await press(rowOf("Idea"), "file")).toMatch(/did not take it: Not now/);
    takes = true;
    const behind = place()?.face.rows.find(({ id }) => id.startsWith("left:"));
    expect(await press(behind, "finish")).toBeNull();
    await press(rowOf("Idea"), "undo");
    expect(edits()[2]).toMatchObject({ kind: "unfile_entry", filed: record });
  });

  it("is off the map when it goes", async () => {
    const { unmount } = render(<InboxPlace at={[MINE]} />);
    await pass();
    expect(place()).toBeDefined();
    unmount();
    expect(place()).toBeUndefined();
  });
});
