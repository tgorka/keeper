/** The commands of what the person saved (MW/AD-4; E02-REQ-11, 12): the list, and what is typed of it. */
import { describe, expect, it } from "vitest";
import { placesFixture } from "../../../../dev/river-places-fixture";
import type { Pin, PlacesDoc } from "../places/contract";
import type { LinkState } from "../places/links";
import { NO_QUESTION } from "../search-question";
import { parseSaved, type SavedSources, savedCommands, startingAs } from "./saved";

const LINK = "keeper://d/tgdrive/node/n";
const FILE = "keeper://d/neuradrive/node/f";
const node = (link: string, title: string, folder: boolean): Pin => ({
  kind: "node",
  link,
  title,
  folder,
});
const search = (id: string, name: string, drives: string[] | null) => ({
  id,
  name,
  question: { ...NO_QUESTION, text: name, drives },
  savedAtMs: 0,
  known: null,
});
const doc: PlacesDoc = {
  pins: [node(LINK, "Żółw", true), { kind: "search", id: "s" }, null, null, null],
  more: [
    { kind: "place", id: "messages" },
    { kind: "place", id: "tokens" },
    node(FILE, "Plan.pdf", false),
  ],
  searches: [
    search("s", "Harbor", ["https://hq.example tgdrive", "https://hq.example neuradrive"]),
    search("t", "Berths", null),
  ],
  commands: {
    [`node:${LINK}`]: "zolw",
    [`node:${FILE}`]: "plan",
    "place:messages": "messages",
    "place:tokens": "tokens",
    "search:s": "harbor-2",
    "search:t": "harbor",
  },
  seen: {},
};
const sources = (more: Partial<SavedSources> = {}): SavedSources => ({
  doc,
  byId: new Map(placesFixture(0).map((place) => [place.id, place])),
  links: { get: () => undefined },
  ...more,
});
const saved = savedCommands(sources());

describe("the saved commands", () => {
  it("are everything saved once, by name, each with what it is and where", () => {
    expect(saved.map(({ name, title, icon, detail }) => [name, title, icon, detail])).toEqual([
      ["harbor", "Berths", "bookmark", "Every drive"],
      ["harbor-2", "Harbor", "bookmark", "tgdrive and neuradrive"],
      ["messages", "Messages", "mail", expect.any(String)],
      ["plan", "Plan.pdf", "file", "neuradrive"],
      ["tokens", "Tokens", "pin", "Not in this window"],
      ["zolw", "Żółw", "folder", "tgdrive"],
    ]);
    const messages = placesFixture(0).find(({ id }) => id === "messages");
    expect(saved[2].detail).toBe(messages?.reading.text);
    expect(saved[5]).toMatchObject({ key: `node:${LINK}`, pin: doc.pins[0] });
  });

  it("say a node's title of now, and nothing where nothing is kept", () => {
    const now = { hit: { node: { title: "Turtle" } } } as LinkState;
    const links = { get: (link: string) => (link === LINK ? now : ("gone" as const)) };
    const titles = savedCommands(sources({ links })).map(({ title }) => title);
    expect(titles).toContain("Turtle");
    expect(titles).toContain("Plan.pdf");
    expect(savedCommands(sources({ doc: null }))).toEqual([]);
    expect(savedCommands(sources({ doc: { ...doc, commands: undefined } }))).toEqual([]);
  });

  it.each([
    ["/", ["harbor", "harbor-2", "messages", "plan", "tokens", "zolw"]],
    ["/zo", ["zolw"]],
    ["/ŻÓ", ["zolw"]],
    ["/harbor", ["harbor", "harbor-2"]],
    ["/harbor ", []],
    ["/harbor::", []],
    ["harbor", []],
  ])("%j narrows them to %j", (text, names) => {
    expect(startingAs(text, saved).map(({ name }) => name)).toEqual(names);
  });

  it.each([
    ["/harbor", { kind: "go", saved: { name: "harbor" } }],
    [" /Żółw ", { kind: "go", saved: { name: "zolw" } }],
    ["/zolw some words", { kind: "error", message: "/zolw takes no text." }],
    ["/zolw::tgdrive", { kind: "error", message: "/zolw takes no drive." }],
    ["/harb", { kind: "incomplete", reason: "Incomplete command “/harb”. Press Tab to complete." }],
  ])("reads %j", (text, parsed) => {
    expect(parseSaved(text, saved)).toMatchObject(parsed);
  });

  it.each(["/", "/harb words", "/nothing", "/harb::x"])("knows nothing of %j", (text) => {
    expect(parseSaved(text, saved)).toBeNull();
  });
});
