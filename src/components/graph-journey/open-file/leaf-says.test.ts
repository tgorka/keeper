import { describe, expect, it, vi } from "vitest";
import type { LiveFileState } from "@/components/viewers/live/live-file";
import { type LeafActs, type LeafNow, leafPeople, leafSays, leafState } from "./leaf-says";

const NOW: LeafNow = {
  title: "Harbor walk",
  fileName: "harbor-walk.md",
  page: false,
  text: true,
  savable: true,
  canSave: false,
  dirty: false,
  saving: false,
  refused: false,
  live: null,
  managed: true,
  versionsOpen: false,
  commentsOpen: false,
  comments: 0,
  selected: false,
  windows: true,
  modal: false,
  onlyFull: false,
};
const acts = (): LeafActs => ({
  save: vi.fn(),
  versions: vi.fn(),
  comment: vi.fn(),
  comments: vi.fn(),
  reload: vi.fn(),
  rename: vi.fn(),
  remove: vi.fn(),
  window: vi.fn(),
});
const says = (more: Partial<LeafNow> = {}) => leafSays({ ...NOW, ...more }, acts());
const labels = (at: "bar" | "more", more?: Partial<LeafNow>) =>
  (says(more).controls ?? []).filter((c) => (c.at ?? "bar") === at).map(({ label }) => label);

describe("what an open file says in the frame's bar", () => {
  it.each([
    ["Saved", "live", {}],
    ["Unsaved", "idle", { dirty: true }],
    ["Saving…", "working", { dirty: true, saving: true }],
    ["Not saved", "fault", { dirty: true, refused: true }],
    ["Read only", "idle", { savable: false }],
  ] as const)("says %s, with a lamp's shape of its own", (words, lamp, now) => {
    expect(leafState({ ...NOW, ...now })).toEqual({ words, lamp });
  });

  it("says nothing of keeping a file that is no text", () => {
    expect(leafState({ ...NOW, text: false })).toBeNull();
  });

  it("has Save and Versions in the bar and all else a file could do under More", () => {
    expect(labels("bar")).toEqual(["Save", "Versions"]);
    expect(labels("more", { comments: 2 })).toEqual([
      "Comment on selection",
      "Comments (2)",
      "Reload file",
      "Open in a window",
      "Rename…",
      "Delete…",
    ]);
  });

  it("offers what cannot be done as off, and what is not there not at all", () => {
    const off = (now: Partial<LeafNow>) =>
      (says(now).controls ?? []).filter(({ disabled }) => disabled).map(({ id }) => id);
    expect(off({})).toEqual(["save", "comment"]);
    expect(off({ dirty: true, canSave: true, selected: true })).toEqual([]);
    expect(off({ managed: false })).toEqual(["save", "versions", "comment", "rename", "delete"]);
    expect(labels("bar", { savable: false })).toEqual(["Versions"]);
    expect(labels("more", { text: false, windows: false })).toEqual([
      "Reload file",
      "Rename…",
      "Delete…",
    ]);
  });

  it("has nothing to change and nobody to comment to where the map is only read", () => {
    expect(labels("bar", { fixed: true, savable: false })).toEqual(["Versions"]);
    expect(labels("more", { fixed: true, windows: false })).toEqual(["Reload file"]);
  });

  it("names the kind of file by its ending, when that is one", () => {
    expect(says().badge).toBe("MD");
    expect(says({ fileName: "notes" }).badge).toBeNull();
    expect(says({ fileName: "a.somethinglong" }).badge).toBeNull();
    // A page is one also where its file's name does not say it any more.
    expect(says({ fileName: "walk.html" }).badge).toBe("HTML");
    expect(says({ fileName: "walk.html", page: true }).badge).toBe("PAGE");
    expect(says({ fileName: "walk.page.html" }).badge).toBe("PAGE");
  });

  it("names each person once, though they have it open twice, and nobody when it is not live", () => {
    const peer = { displayName: "Ada", anchor: null, head: null };
    const live = {
      active: true,
      peers: [
        { ...peer, actorId: "a", clientId: "1" },
        { ...peer, actorId: "a", clientId: "2" },
        { ...peer, displayName: "Ben", actorId: "b", clientId: "3" },
      ],
    } as unknown as LiveFileState;
    expect(leafPeople(live).map(({ name }) => name)).toEqual(["Ada", "Ben"]);
    expect(leafPeople({ ...live, active: false })).toEqual([]);
  });

  it("offers no name and no deletion where nothing may be changed (D-116)", () => {
    expect(labels("bar", { fixed: true, savable: false })).toEqual(["Versions"]);
    const more = labels("more", { fixed: true, savable: false });
    expect(more).toContain("Reload file");
    expect(more).not.toContain("Rename…");
    expect(more).not.toContain("Delete…");
  });
});
