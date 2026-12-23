import { describe, expect, it } from "vitest";
import vectors from "./card.vectors.json";
import {
  isNodeLink,
  LIMITS,
  OPEN_IN_ATLAS,
  PAGE_MIME,
  PAGE_URI,
  pickedContext,
  readCard,
  SHOW_ATLAS,
} from "./contract";

describe("the atlas card's contract", () => {
  it("has the vectors' names and limits", () => {
    expect(vectors.limits).toEqual(LIMITS);
    expect(vectors.page).toEqual({ uri: PAGE_URI, mime: PAGE_MIME });
    expect(vectors.tools).toEqual([SHOW_ATLAS, OPEN_IN_ATLAS]);
  });

  it.each(vectors.cards)("reads $name", ({ card }) => {
    expect(readCard(card)).toEqual(card);
  });

  it.each(vectors.refused)("refuses $name", ({ card }) => {
    expect(readCard(card)).toBeNull();
  });

  it("refuses what is no card at all", () => {
    for (const value of [undefined, null, "card", 1, [], {}]) expect(readCard(value)).toBeNull();
  });

  it.each(vectors.links)("takes $link: $node", ({ link, node }) => {
    expect(isNodeLink(link)).toBe(node);
  });

  it("gives the agent links alone, and nothing at all once none is picked", () => {
    const link = "keeper://d/harbor/node/a";
    expect(pickedContext([link])).toEqual({ structuredContent: { keeper_picked: [link] } });
    expect(pickedContext([])).toEqual({});
  });
});
