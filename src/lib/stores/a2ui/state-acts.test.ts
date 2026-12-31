/** Renaming, removing and bringing back over an in-memory drive (D-125); `state-acts.trial.ts` does it on a real one. */
import { beforeEach, describe, expect, it, vi } from "vitest";
import { createMemoryDrive, MEMORY_SERVER } from "@/lib/stores/a2ui/memory-drive";
import type { FileState } from "@/lib/stores/a2ui/saved-files";
import { isSavedPanel } from "@/lib/stores/a2ui/saved-names";
import type { DrivePlace } from "@/lib/stores/a2ui/saved-places";
import {
  bringBack,
  isAName,
  outcomeSentence,
  removeKept,
  removeState,
  renamedFile,
  renameState,
  stateDrive,
} from "@/lib/stores/a2ui/state-acts";
import { a2uiCall, resetA2uiAppForTest } from "@/lib/stores/a2ui-app";
import { createMemoryA2uiTransport } from "@/lib/stores/a2ui-memory-transport";

vi.mock("@/lib/crash-report", async (importOriginal) => ({
  ...(await importOriginal<typeof import("@/lib/crash-report")>()),
  reportFrontendError: () => {},
}));

const PLACE: DrivePlace = {
  server: MEMORY_SERVER,
  domain: "harbor",
  drive: "harbor",
  label: "Harbor",
  own: true,
  readers: [],
  writable: true,
  hasGraph: true,
};
const FOLDER = "files/panels/Dawn-bird-count";
const at = (name: string) => `${FOLDER}/2026-06-18-${name}.panel.json`;
const TEXT = '{"panel_id":"a", "state": {"n": 1.50}}\n';

let memory: ReturnType<typeof createMemoryDrive>;
let drive: ReturnType<typeof stateDrive>;
let sweep: FileState;
const paths = () => Object.keys(memory.files("harbor")).sort();

/** The entry `id` as the list shows it now. */
async function shown(id: string): Promise<FileState> {
  const entry = (await drive.list(FOLDER))?.find((one) => one.id === id);
  if (entry === undefined) throw new Error("not in the list");
  const { path, revision, contentId, size } = entry;
  return {
    from: "drive",
    id,
    place: PLACE,
    name: "First sweep",
    at: null,
    path,
    revision,
    contentId,
    size,
    link: null,
    node: null,
    nodeFollows: false,
  };
}

beforeEach(async () => {
  memory = createMemoryDrive([
    { name: "harbor", displayName: "Harbor", kind: "personal", readers: ["Wren"] },
  ]);
  drive = stateDrive(memory.client, PLACE);
  memory.write("harbor", at("0650-At-sunrise"), "{}");
  sweep = await shown(memory.write("harbor", at("0712-First-sweep"), TEXT));
});

describe("the new name of a file (D-125)", () => {
  it.each([
    ["2026-06-18-0712-First-sweep.panel.json", "Second", "2026-06-18-0712-Second.panel.json"],
    ["2026-06-18-0712.panel.json", "a/b [c]", "2026-06-18-0712-a-b-c.panel.json"],
    // An hour the clocks went over in spring is still the hour that stands there.
    ["2026-03-29-0230-x.panel.json", "y", "2026-03-29-0230-y.panel.json"],
    ["birds.panel.json", "Herons", "Herons.panel.json"],
    ["2026-06-18-0712-x.panel (2).json", "y", "2026-06-18-0712-y.panel.json"],
  ])("%s as %s", (file, name, is) => {
    expect(renamedFile(file, name)).toBe(is);
  });

  it("is a saved state's whatever is typed, and never longer than one", () => {
    for (const name of ["x.md", "x.panel.md", "../../x", "🐦".repeat(99), "x.json"]) {
      const file = renamedFile("2026-06-18-0712-First.panel.json", name);
      expect(isSavedPanel(file) && !file.includes("/"), file).toBe(true);
      expect([...file].length).toBeLessThanOrEqual(80 + ".panel.json".length);
    }
    expect([" ", "//", "\u202e", "a"].map(isAName)).toEqual([false, false, false, true]);
  });
});

describe("a new name", () => {
  it("changes the file's name alone", async () => {
    expect(await renameState(drive, sweep, "Second sweep")).toEqual({ kind: "done", event: null });
    expect(memory.files("harbor")).toEqual({
      [at("0650-At-sunrise")]: "{}",
      [at("0712-Second-sweep")]: TEXT,
    });
    expect((await shown(sweep.id)).contentId).toBe(sweep.contentId);
  });

  it("asks nothing of the drive where it is the same name", async () => {
    const asked = memory.calls.length;
    expect((await renameState(drive, sweep, "First sweep")).kind).toBe("done");
    expect(memory.calls.length).toBe(asked);
  });

  it("may differ in its letters' case alone", async () => {
    expect((await renameState(drive, sweep, "first SWEEP")).kind).toBe("done");
    expect(paths()).toContain(at("0712-first-SWEEP"));
  });

  it("is told to be taken, whatever its case, and counts nothing up", async () => {
    memory.write("harbor", at("0712-second-Sweep"), "{}");
    const before = paths();
    const outcome = await renameState(drive, sweep, "Second sweep");
    expect(outcome).toEqual({ kind: "not", why: "taken" });
    expect(paths()).toEqual(before);
    expect(memory.calls.map(({ operation }) => operation)).not.toContain("files.move");
  });

  it("is told to be taken where only the server knows it yet", async () => {
    memory.write("harbor", at("0712-Second-sweep"), "{}");
    const { list } = drive;
    let looks = 0;
    drive.list = async (path) => {
      looks += 1;
      const there = await list(path);
      return looks > 1 ? there : (there?.filter(({ name }) => !name.includes("Second")) ?? null);
    };
    expect(await renameState(drive, sweep, "Second sweep")).toEqual({ kind: "not", why: "taken" });
  });

  it("leaves a file alone that somebody renamed, moved or removed meanwhile", async () => {
    memory.change("harbor", sweep.id, at("0712-Theirs"));
    expect(await renameState(drive, sweep, "Mine")).toEqual({ kind: "not", why: "changed" });
    memory.change("harbor", sweep.id, "files/archive/x.panel.json");
    expect(await renameState(drive, sweep, "Mine")).toEqual({ kind: "not", why: "gone" });
    memory.change("harbor", sweep.id, null);
    expect(await renameState(drive, sweep, "Mine")).toEqual({ kind: "not", why: "gone" });
    expect(paths()).toEqual([at("0650-At-sunrise")]);
  });

  it("without the server is certain that nothing was done, and sends nothing", async () => {
    memory.setOffline(true);
    const outcome = await renameState(drive, sweep, "Second sweep");
    expect(outcome).toEqual({ kind: "not", why: "offline" });
    expect(memory.calls.map(({ operation }) => operation)).not.toContain("files.move");
    if (outcome.kind === "done") throw new Error("done");
    expect(outcomeSentence("rename", outcome)).toBe(
      "The drive cannot be reached right now. Nothing was renamed.",
    );
  });

  it("whose answer was lost is looked up, and is done", async () => {
    memory.loseNextChange();
    expect((await renameState(drive, sweep, "Second sweep")).kind).toBe("done");
    expect(paths()).toContain(at("0712-Second-sweep"));
  });

  it("whose answer nobody can look up is unknown, and is found at the next try", async () => {
    memory.loseNextChange("cut");
    const outcome = await renameState(drive, sweep, "Second sweep");
    expect(outcome).toEqual({ kind: "unknown" });
    if (outcome.kind === "done") throw new Error("done");
    expect(outcomeSentence("rename", outcome)).toMatch(
      /does not know whether this state was renamed/,
    );
    memory.setOffline(false);
    expect((await renameState(drive, sweep, "Second sweep")).kind).toBe("done");
    const moves = memory.calls.filter(({ operation }) => operation === "files.move");
    expect(moves).toHaveLength(1);
  });

  it("is done where the server cannot be asked, but this device heard of it meanwhile", async () => {
    const lost = { code: "UNAVAILABLE", reason: "offline", message: "", retryable: true };
    const { last } = drive;
    let sent = false;
    const heard = {
      ...drive,
      last: async (id: string) => (sent ? Promise.reject(lost) : last(id)),
      rename: async (id: string, path: string) => {
        sent = true;
        memory.change("harbor", id, path);
        throw lost;
      },
    };
    expect((await renameState(heard, sweep, "Second sweep")).kind).toBe("done");
  });

  it("is unknown where the request itself may still be on its way", async () => {
    const rename = vi.fn(async () => {
      throw { code: "UNAVAILABLE", reason: "unanswered", message: "", retryable: true };
    });
    expect(await renameState({ ...drive, rename }, sweep, "Second")).toEqual({ kind: "unknown" });
  });

  it.each([
    ["REFUSED", "forbidden", "", "The drive does not let you do this. Nothing was renamed."],
    ["REFUSED", "propose_required", "", "The drive does not let you do this. Nothing was renamed."],
    ["REFUSED", "change_limit", "", "The drive refused it. Nothing was renamed."],
    ["NOT_FOUND", "not_held", "", "The drive is not on this device any more. Nothing was renamed."],
    [
      "INVALID_ARGUMENT",
      "name_refused",
      "",
      "The drive does not take this name. Give it another one.",
    ],
    ["INVALID_ARGUMENT", "usage", "x", "The drive refused it. Nothing was renamed."],
    [
      "INVALID_ARGUMENT",
      "usage",
      "files.move does not take expected_revision",
      "keeper’s service is older than this window. Restart keeper. Nothing was renamed.",
    ],
    [
      "REFUSED",
      "conflict",
      "",
      "The drive has something newer than this device. Nothing was renamed. Try again in a moment.",
    ],
    [
      "INTERNAL",
      "storage",
      "",
      "keeper got no clear answer, so it does not know whether this state was renamed.",
    ],
  ])("refused with %s %s %s says %s", async (code, reason, message, sentence) => {
    const rename = async () => {
      throw { code, reason, message, retryable: false };
    };
    const outcome = await renameState({ ...drive, rename }, sweep, "Second");
    if (outcome.kind === "done") throw new Error("done");
    expect(outcomeSentence("rename", outcome)).toBe(sentence);
    expect(paths()).toContain(at("0712-First-sweep"));
  });

  it("names the state where its row does not say which it is", () => {
    const of = (why: "gone" | "changed") =>
      outcomeSentence("remove", { kind: "not", why }, "“Tides”");
    expect(of("gone")).toBe("“Tides” is not there any more. Somebody moved or removed it.");
    expect(of("changed")).toBe("Somebody changed “Tides” meanwhile. Nothing was deleted.");
    expect(outcomeSentence("remove", { kind: "not", why: "gone" })).toMatch(/^This state is not/);
    const not = (why: "offline" | "taken" | "bad_name" | "behind") =>
      outcomeSentence("rename", { kind: "not", why }, "“Tides”");
    expect(not("offline")).toBe("“Tides” was not renamed. The drive cannot be reached right now.");
    expect(not("taken")).toBe("“Tides” was not renamed. That name is taken.");
    expect(not("bad_name")).toBe("“Tides” was not renamed. The drive does not take that name.");
    expect(not("behind")).toBe(
      "“Tides” was not renamed. The drive has something newer than this device. Try again in a moment.",
    );
  });

  it.each(["history_unread", "locked"])("does not blame the connection for %s", async (reason) => {
    const last = async () => {
      throw { code: "UNAVAILABLE", reason, message: "", retryable: true };
    };
    const outcome = await removeState({ ...drive, last }, sweep);
    if (outcome.kind === "done") throw new Error("done");
    expect(outcomeSentence("remove", outcome)).toBe(
      "keeper cannot tell yet how this file stands on the drive. Nothing was deleted. Try again in a moment.",
    );
    expect(paths()).toContain(at("0712-First-sweep"));
  });

  it("is refused where this device is behind, and says what it hears of it, or that it heard nothing", async () => {
    memory.setBehind("harbor", true);
    memory.change("harbor", sweep.id, at("0712-Theirs"));
    expect(await renameState(drive, sweep, "Mine")).toEqual({ kind: "not", why: "behind" });
    expect(await removeState(drive, sweep)).toEqual({ kind: "not", why: "changed" });
    setTimeout(() => memory.setBehind("harbor", false), 400);
    expect(await renameState(drive, sweep, "Mine")).toEqual({ kind: "not", why: "changed" });
    expect(paths()).toContain(at("0712-Theirs"));
  });

  it("does not blame the connection where this device's own copy cannot be read", async () => {
    const list = async () => {
      throw { code: "INTERNAL", reason: "storage", message: "", retryable: false };
    };
    const outcome = await renameState({ ...drive, list }, sweep, "Second");
    expect(outcome).toEqual({ kind: "not", why: "unread" });
  });
});

describe("a removal", () => {
  const removed = async () => {
    const outcome = await removeState(drive, sweep);
    if (outcome.kind !== "done" || outcome.event === null) throw new Error("no event");
    return outcome.event;
  };

  it("takes the file away, and its event brings the very same back", async () => {
    const event = await removed();
    expect(paths()).toEqual([at("0650-At-sunrise")]);
    expect((await bringBack(drive, sweep, event)).kind).toBe("done");
    expect(memory.files("harbor")[at("0712-First-sweep")]).toBe(TEXT);
    expect((await shown(sweep.id)).contentId).toBe(sweep.contentId);
  });

  it("takes no version but the one that was seen", async () => {
    memory.change("harbor", sweep.id, at("0712-Theirs"));
    expect(await removeState(drive, sweep)).toEqual({ kind: "not", why: "changed" });
    expect(paths()).toContain(at("0712-Theirs"));
    memory.change("harbor", sweep.id, null);
    expect(await removeState(drive, sweep)).toEqual({ kind: "not", why: "gone" });
  });

  it("without the server is certain that nothing was done", async () => {
    memory.setOffline(true);
    expect(await removeState(drive, sweep)).toEqual({ kind: "not", why: "offline" });
    expect(memory.calls.map(({ operation }) => operation)).not.toContain("files.delete");
    expect(paths()).toContain(at("0712-First-sweep"));
  });

  it("whose answer was lost is looked up, and can still be undone", async () => {
    memory.loseNextChange();
    const event = await removed();
    expect((await bringBack(drive, sweep, event)).kind).toBe("done");
    expect(paths()).toContain(at("0712-First-sweep"));
  });

  it("whose answer nobody can look up is unknown", async () => {
    memory.loseNextChange("cut");
    expect(await removeState(drive, sweep)).toEqual({ kind: "unknown" });
  });

  it("is brought back once, though the answer of that was lost", async () => {
    const event = await removed();
    memory.loseNextChange("cut");
    expect(await bringBack(drive, sweep, event)).toEqual({ kind: "unknown" });
    memory.setOffline(false);
    expect((await bringBack(drive, sweep, event)).kind).toBe("done");
    const back = memory.calls.filter(({ operation }) => operation === "files.reverse");
    expect(back).toHaveLength(1);
  });

  it("brought back by two at once is back for both, and never in its own way", async () => {
    const event = await removed();
    const both = [bringBack(drive, sweep, event), bringBack(drive, sweep, event)];
    expect((await Promise.all(both)).map(({ kind }) => kind)).toEqual(["done", "done"]);
    const sent = memory.calls.filter(({ operation }) => operation === "files.reverse");
    expect(sent).toHaveLength(2);
    // Where nobody says by then what became of it, the list has it: it is no other file with its name.
    memory.change("harbor", sweep.id, null);
    let asked = 0;
    const last: typeof drive.last = async (entry) => {
      asked += 1;
      if (asked > 1) throw new Error("no answer");
      const was = await drive.last(entry);
      await drive.reverse(event);
      return was;
    };
    expect((await bringBack({ ...drive, last }, sweep, event)).kind).toBe("done");
  });

  it("does not come back over a file that has its name now", async () => {
    const event = await removed();
    memory.write("harbor", at("0712-first-sweep"), "theirs");
    const outcome = await bringBack(drive, sweep, event);
    expect(outcome).toEqual({ kind: "not", why: "taken" });
    if (outcome.kind === "done") throw new Error("done");
    expect(outcomeSentence("back", outcome)).toMatch(/Another file has the name of this state now/);
    expect(memory.files("harbor")[at("0712-first-sweep")]).toBe("theirs");
  });
});

describe("a kept state", () => {
  const lost = { code: "UNAVAILABLE", reason: "unanswered", message: "", retryable: true };
  /** `a2ui.kept_remove` whose answer is lost, before it is done or after. */
  function begin(when?: "before" | "after", list = true) {
    const store = createMemoryA2uiTransport();
    store.agent.upsert("birds", { title: "Birds", components: [], state: {} });
    const { call } = store.transport;
    let gone = false;
    const asked: typeof call = async (operation, input) => {
      if (operation === "a2ui.kept_list" && gone && !list) throw lost;
      if (operation !== "a2ui.kept_remove" || when === undefined) return call(operation, input);
      gone = true;
      if (when === "after") await call(operation, input);
      throw lost;
    };
    resetA2uiAppForTest({ ...store.transport, call: asked });
    return store;
  }
  const keep = async () => (await a2uiCall("a2ui.state_keep", { surface_id: "birds" })).kept_id;

  it("is removed for good, and one that is gone already is removed", async () => {
    const store = begin();
    const kept_id = await keep();
    expect(await removeKept({ kept_id })).toEqual({ kind: "done", later: false });
    expect(store.saved.kept()).toEqual([]);
    expect(await removeKept({ kept_id })).toEqual({ kind: "done", later: false });
  });

  it("whose answer was lost is looked for in the list before anything is told", async () => {
    begin("after");
    expect(await removeKept({ kept_id: await keep() })).toEqual({ kind: "done", later: false });
    begin("before");
    expect((await removeKept({ kept_id: await keep() })).kind).toBe("not");
    begin("after", false);
    expect(await removeKept({ kept_id: await keep() })).toEqual({ kind: "unknown" });
  });

  it("is a panel that could not be kept as well, by its surface", async () => {
    const store = begin();
    store.saved.leave({ surface_id: "huge", bytes: 9, why: "too_large" });
    expect(await removeKept({ surface_id: "huge" })).toEqual({ kind: "done", later: false });
    expect((await a2uiCall("a2ui.kept_list", {})).left).toEqual([]);
  });
});
