/**
 * Saving, renaming, removing and bringing back a panel's state (D-125) on real cores of keeper against a real
 * keeper-hq: `real-core.ts` says how it is run (`bun run trial:keeperbook state-acts`).
 */
import { afterAll, describe, expect, it } from "vitest";
import { endAll, missing, RealCore, until } from "@/lib/keeperbook/real/real-core";
import { pageFiles } from "@/lib/keeperbook/session/page-files";
import { type FileState, folderOf, saveState } from "@/lib/stores/a2ui/saved-files";
import type { DrivePlace } from "@/lib/stores/a2ui/saved-places";
import {
  bringBack,
  outcomeSentence,
  removeState,
  renameState,
  stateDrive,
} from "@/lib/stores/a2ui/state-acts";
import { newestFirst } from "@/lib/stores/a2ui/state-changes";

const AT = new Date(2026, 5, 18, 7, 12);
let panels = 0;

/** The drive as `core` has it. */
function on(core: RealCore) {
  const place: DrivePlace = {
    ...core.target,
    drive: "main",
    label: "Main",
    own: true,
    readers: [],
    writable: true,
    hasGraph: true,
  };
  const files = pageFiles(core.client, core.target, core.reads);
  const drive = stateDrive(core.client, place);
  return { core, place, files, drive };
}
type Someone = ReturnType<typeof on>;

/** A panel of its own for each case, with one state of it that both have. */
async function begin(...names: string[]) {
  panels += 1;
  const panelId = `${Date.now().toString(16)}${panels}`.padStart(32, "0");
  const title = `Trial ${panelId}`;
  // Not as `JSON.stringify` would write it: every byte is to stay.
  const text = `{"format": 1,  "panel_id":"${panelId}", "state": {"n": 1.50, "s":"\\u0119"}, "components": []}\r\n`;
  const [ann, ...others] = await Promise.all(
    names.map(async (one) => on(await RealCore.open(one))),
  );
  if (ann === undefined) throw new Error("nobody");
  const { place, files } = ann;
  const made = { place, panelId, folder: { wanted: title }, at: AT, text };
  await saveState(files, { ...made, name: "First sweep" });
  const states = async (who: Someone) =>
    newestFirst((await folderOf(who.files, who.place, panelId, title))?.states ?? []);
  const has = (who: Someone, so: (states: readonly FileState[]) => boolean, what: string) =>
    until(what, async () => so(await states(who).catch(() => [])));
  await Promise.all([ann, ...others].map((who) => has(who, ({ length }) => length === 1, "it")));
  const [state] = await states(ann);
  if (state === undefined) throw new Error("not saved");
  const bytes = async (who: Someone, entry = state.id) =>
    (await who.core.file({ entry })).bytes.toString("utf8");
  return { ann, others, state, text, states, has, bytes, made };
}

afterAll(endAll);

describe.skipIf(missing !== null)(
  `a saved state on a real drive${missing ? ` (${missing})` : ""}`,
  () => {
    it("gets another name, byte for byte what it was, and others see it", async () => {
      const { ann, others, state, text, states, has, bytes } = await begin("ann", "ben");
      const [ben] = others as [Someone];
      expect((await renameState(ann.drive, state, "Second sweep")).kind).toBe("done");
      const [now] = await states(ann);
      expect(now).toMatchObject({ id: state.id, name: "Second sweep", at: AT });
      expect(now?.path).toMatch(/\/2026-06-18-0712-Second-sweep\.panel\.json$/);
      expect(now?.contentId).toBe(state.contentId);
      expect(await bytes(ann)).toBe(text);
      await has(ben, ([one]) => one?.name === "Second sweep", "ben sees the name");
      expect(await bytes(ben)).toBe(text);
    }, 60_000);

    it("is not given a name another has, and nothing is counted up", async () => {
      const { ann, state, states, files, made } = await begin("ann").then((all) => ({
        ...all,
        files: all.ann.files,
      }));
      const folder = { path: state.path.slice(0, state.path.lastIndexOf("/")) };
      await saveState(files, { ...made, folder, name: "Second sweep", text: `${made.text} ` });
      const taken = { kind: "not", why: "taken" };
      expect(await renameState(ann.drive, state, "second SWEEP")).toEqual(taken);
      // Where only the server knows that it is taken.
      const { list } = ann.drive;
      let looks = 0;
      const blind = async (path: string) => {
        looks += 1;
        const there = await list(path);
        return looks === 1 ? (there?.filter(({ id }) => id === state.id) ?? null) : there;
      };
      expect(await renameState({ ...ann.drive, list: blind }, state, "Second sweep")).toEqual(
        taken,
      );
      expect((await states(ann)).map(({ name }) => name)).toEqual(["Second sweep", "First sweep"]);
    }, 60_000);

    it("is removed, and the reversal of its event brings the very same back", async () => {
      const { ann, others, state, text, states, has, bytes } = await begin("ann", "ben");
      const [ben] = others as [Someone];
      const outcome = await removeState(ann.drive, state);
      if (outcome.kind !== "done" || outcome.event === null) throw new Error(outcome.kind);
      expect(await states(ann)).toEqual([]);
      await has(ben, ({ length }) => length === 0, "ben sees it gone");
      expect(await bringBack(ann.drive, state, outcome.event)).toMatchObject({ kind: "done" });
      const [back] = await states(ann);
      expect(back).toMatchObject({ id: state.id, path: state.path, contentId: state.contentId });
      expect(await bytes(ann)).toBe(text);
      await has(ben, ([one]) => one?.id === state.id, "ben sees it back");
      // A second press does nothing more.
      expect((await bringBack(ann.drive, state, outcome.event)).kind).toBe("done");
    }, 60_000);

    it("does not come back over a file that has its name now", async () => {
      const { ann, state, made } = await begin("ann");
      const outcome = await removeState(ann.drive, state);
      if (outcome.kind !== "done" || outcome.event === null) throw new Error(outcome.kind);
      const folder = { path: state.path.slice(0, state.path.lastIndexOf("/")) };
      await saveState(ann.files, { ...made, folder, name: "First sweep", text: `${made.text} ` });
      const back = await bringBack(ann.drive, state, outcome.event);
      expect(back).toEqual({ kind: "not", why: "taken" });
    }, 60_000);

    it("is left alone where somebody renamed, moved or removed it meanwhile", async () => {
      const { ann, others, state, states, has } = await begin("ann", "ben");
      const [ben] = others as [Someone];
      // At once, before ann's device can have heard of it.
      expect((await renameState(ben.drive, state, "Theirs")).kind).toBe("done");
      expect(await renameState(ann.drive, state, "Mine")).toEqual({ kind: "not", why: "changed" });
      expect(await removeState(ann.drive, state)).toEqual({ kind: "not", why: "changed" });
      await has(ann, ([one]) => one?.name === "Theirs", "ann sees their name");
      const [theirs] = await states(ann);
      if (theirs === undefined) throw new Error("gone");
      const away = theirs.path.replace(/[^/]+$/, "").replace("files/panels/", "files/moved-");
      await ben.files.folder("main", away.replace(/\/$/, ""));
      await ben.files.move(state.id, "main", `${away}x.panel.json`);
      await has(ann, ({ length }) => length === 0, "ann sees it moved");
      expect(await renameState(ann.drive, theirs, "Mine")).toEqual({ kind: "not", why: "gone" });
      const last = await ben.drive.last(state.id);
      expect(last).toMatchObject({ operation: "move", name: "x.panel.json" });
    }, 60_000);

    it("stays as it is without the server, and that is said for certain", async () => {
      const { ann, others, state, states, has } = await begin("ann", "ben");
      const [ben] = others as [Someone];
      ann.core.offline();
      const offline = { kind: "not", why: "offline" } as const;
      expect(await renameState(ann.drive, state, "Mine")).toEqual(offline);
      expect(await removeState(ann.drive, state)).toEqual(offline);
      expect(outcomeSentence("remove", offline)).toMatch(/cannot be reached right now/);
      ann.core.online();
      await ann.core.connected();
      await has(ann, ({ length }) => length === 1, "ann has it");
      expect((await states(ben))[0]).toMatchObject({ path: state.path, revision: state.revision });
      expect((await ben.drive.last(state.id))?.operation).toBe("create");
    }, 90_000);

    it("whose answer is lost is looked up, and can still be undone", async () => {
      const { ann, others, state, states, has } = await begin("ann", "ben");
      const [ben] = others as [Someone];
      ann.core.losesAnswerOf("files.move");
      expect((await renameState(ann.drive, state, "Second sweep")).kind).toBe("done");
      const [renamed] = await states(ann);
      if (renamed === undefined) throw new Error("gone");
      expect(renamed.name).toBe("Second sweep");
      ann.core.losesAnswerOf("files.delete");
      const outcome = await removeState(ann.drive, renamed);
      if (outcome.kind !== "done" || outcome.event === null) throw new Error(outcome.kind);
      await has(ben, ({ length }) => length === 0, "ben sees it gone");
      ann.core.losesAnswerOf("files.reverse");
      expect((await bringBack(ann.drive, renamed, outcome.event)).kind).toBe("done");
      await has(ben, ([one]) => one?.name === "Second sweep", "ben sees it back");
    }, 90_000);

    it("whose answer is lost with the network is unknown, and the next try finds it done", async () => {
      const { ann, others, state, has } = await begin("ann", "ben");
      const [ben] = others as [Someone];
      ann.core.losesAnswerOf("files.move", true);
      expect(await renameState(ann.drive, state, "Second sweep")).toEqual({ kind: "unknown" });
      await has(ben, ([one]) => one?.name === "Second sweep", "ben sees the name");
      ann.core.online();
      await ann.core.connected();
      expect((await renameState(ann.drive, state, "Second sweep")).kind).toBe("done");
      expect((await ben.drive.last(state.id))?.operation).toBe("move");
    }, 90_000);
  },
);
