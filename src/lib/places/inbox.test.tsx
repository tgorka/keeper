/**
 * The inbox place (graph-modules E04 S3): three lists over every drive, what is said of one that is
 * not reached, and marking an item as worked on; the feed over a stand-in for the Core API.
 */
import { act, cleanup, render } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { PlaceRow } from "@/components/graph-journey/places/contract";
import type { Inbox, InboxItem, InboxList } from "@/lib/drive-inbox";
import { InboxPlace, type InboxRead, inboxVm } from "./inbox";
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
  let away = new Set<string>();
  let moved: (() => void)[] = [];

  beforeEach(() => {
    vi.useFakeTimers();
    inNew = [
      entry("e-idea", "inbox/new/Idea.md", "file", "Idea"),
      entry("e-x", "inbox/new/.x", "file", null),
    ];
    inProgress = [];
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
        return { properties: [{ key: "okf:directory", value: `files:${domain}/e-inbox` }] };
      }
      if (op === "graph.cypher") {
        const cell = (id: string, title: string) => ({ nodes: [{ node: { id, title } }] });
        return { ok: true, rows: [[cell("Idea", "Idea"), cell("n-notes", "Notes")]] };
      }
      if (op === "files.move") {
        inProgress = [entry("e-idea", "inbox/progress/Idea.md", "file", "Idea")];
        inNew = [];
        return { outcome: "accepted" };
      }
      if (op === "graph.edit") return { ok: true, kept: true };
      const at = input.entry;
      const folders = ["new", "progress", "review"].map((name) =>
        entry(`e-${name}`, `inbox/${name}`, "dir", null),
      );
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
    const act1 = place()?.face.rows[1].acts?.[0];
    let said: unknown = "";
    await act(async () => {
      said = await act1?.run();
    });
    expect(said).toBeNull();
    await pass();
    expect(titles(place()?.face.rows ?? [])).toEqual(["New", "In progress", "Idea", "To review"]);
    expect(place()?.face.rows[2]).toMatchObject({ detail: "For Notes", acts: [] });
    expect(core.call).toHaveBeenCalledWith(
      "files.move",
      expect.objectContaining({ entry: "e-idea", to: "inbox/progress/Idea.md" }),
    );
  });

  it("is off the map when it goes", async () => {
    const { unmount } = render(<InboxPlace at={[MINE]} />);
    await pass();
    expect(place()).toBeDefined();
    unmount();
    expect(place()).toBeUndefined();
  });
});
