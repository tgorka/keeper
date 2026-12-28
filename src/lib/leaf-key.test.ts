/** By what names an open file is known, and when two are one. */
import { expect, it } from "vitest";
import { bareLeaf } from "@/lib/bare-leaf";
import { isSameLeaf, keptLeaf, knownLeaf, leafKey } from "@/lib/leaf-key";
import type { KeptOpenLeaf } from "@/lib/stores/leaf-drafts";

const drive = { server: "https://hq.example", domain: "harbor" };
const other = { server: "https://hq.example", domain: "highlands" };
const byNode = (id: string, at = drive): KeptOpenLeaf => ({
  node: { id, kind: "Resource", link: "", priority: "normal", title: id },
  place: { drive: at, id },
  path: [],
});
const plan = bareLeaf({ domain: "harbor", entryId: "e-1", path: "docs/Week plan.md" }, drive);

it("names a file without a node by its entry, with its own name and address", () => {
  expect(plan.node).toMatchObject({
    title: "Week plan.md",
    link: "keeper://d/harbor/path/docs/Week%20plan.md",
  });
  expect(leafKey(plan)).toBe("entry harbor e-1");
  expect(knownLeaf(plan)).toBeNull();
  expect(knownLeaf(byNode("n-1"))).toEqual(byNode("n-1"));
});

it("keeps that name when its node is known, and is the same file under both", () => {
  const known: KeptOpenLeaf = { ...plan, found: byNode("n-1") };
  expect(leafKey(known)).toBe(leafKey(plan));
  expect(knownLeaf(known)).toEqual(byNode("n-1"));
  expect(isSameLeaf(known, plan)).toBe(true);
  expect(isSameLeaf(known, byNode("n-1"))).toBe(true);
  expect(isSameLeaf(plan, byNode("n-1"))).toBe(false);
  expect(isSameLeaf(plan, { ...byNode("n-1"), entryId: "e-1" })).toBe(true);
});

it("tells apart another node, another entry, another drive and none at all", () => {
  expect(isSameLeaf(byNode("n-1"), byNode("n-2"))).toBe(false);
  expect(isSameLeaf(byNode("n-1"), byNode("n-1", other))).toBe(false);
  const twin = bareLeaf({ domain: "highlands", entryId: "e-1", path: "docs/Week plan.md" }, other);
  expect(isSameLeaf(plan, twin)).toBe(false);
  expect(isSameLeaf(plan, null)).toBe(false);
  expect(isSameLeaf(null, null)).toBe(true);
});

it("keeps of a leaf what opens it again", () => {
  const open = { ...plan, row: "r", returnTo: null, over: null, step: true };
  expect(keptLeaf(open)).toEqual({ ...plan, found: undefined });
  expect(keptLeaf({ ...byNode("n-1"), entryId: "e-1" })).toEqual(byNode("n-1"));
});
