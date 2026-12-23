/** `atlas-card-live/told.mjs`: the end-to-end run sees whatever a model is told beside a pick. */
import { describe, expect, it } from "vitest";
import { newTexts, wrongInTurn, wrongWithPick } from "./atlas-card-live/told.mjs";

const LINK = "keeper://d/harbor/node/a";
const OTHER = "keeper://d/harbor/node/b";
const TITLE = "Approach from the west";
const asked = { links: [LINK, OTHER], titles: [TITLE, "Boats"], link: LINK };
const note = `<app>{"keeper_picked":["${LINK}"]}</app>`;
/** The card's answer, whole in one text, as a tool's result is. */
const card = {
  role: "user",
  content: [{ type: "tool_result", content: `[{"title":"${TITLE}"}]` }],
};
const before = { system: "You are.", messages: [{ role: "user", content: "Which?" }, card] };
type Block = { type: string; text: string };
const text = (words: string): Block => ({ type: "text", text: words });
const sent = (...blocks: Block[]) => ({
  ...before,
  messages: [
    ...before.messages,
    { role: "assistant", content: "These." },
    { role: "user", content: [text("Work from it."), ...blocks] },
  ],
});
const wrong = (body: unknown) => wrongWithPick(body, [before], asked);

describe("what a model is told in the whole turn", () => {
  const first = sent(text(note));
  const said = (words: string) => ({
    ...first,
    messages: [...first.messages, { role: "assistant", content: words }],
  });
  const turn = (...bodies: unknown[]) => wrongInTurn(bodies, [before], "Work from it.", asked);

  it("is right when the requests around it tell nothing more", () => {
    // Its own question after the answer, with the whole conversation in it again.
    expect(turn(first, said("I will."))).toBeNull();
    expect(turn({ system: "Name this chat." }, first, said("I will."))).toBeNull();
  });

  it.each([
    ["a later request with a title", [first, said(`I will work from ${TITLE}.`)]],
    ["a later request with the pick again", [first, said(`${note} `)]],
    ["an earlier request with another link", [{ system: OTHER }, first]],
    ["a title in the first of two that hold the message", [sent(text(note), text(TITLE)), first]],
    ["no request with the message", [{ system: "Name this chat." }]],
  ])("is wrong with %s", (_, bodies) => {
    expect(turn(...bodies)).not.toBeNull();
  });
});

describe("what a model is told of a pick", () => {
  it("is right with the link alone, though the conversation holds the titles", () => {
    expect(wrong(sent(text(note)))).toBeNull();
    expect(newTexts(sent(text(note)), [before])).toContain(note);
    expect(newTexts(sent(text(note)), [before])).not.toContain("Which?");
  });

  it.each([
    ["a title in a block of its own", sent(text(note), text(TITLE))],
    ["a title in the pick's block", sent(text(`${note} ${TITLE}`))],
    ["a title before the last answer", { ...sent(text(note)), system: `You are. ${TITLE}` }],
    ["the card's answer once more", { ...sent(text(note)), again: card.content }],
    ["another link", sent(text(note), text(OTHER))],
    ["the link twice", sent(text(note), text(LINK))],
    ["the pick twice", sent(text(note), text(`${note} `))],
    ["no pick", sent()],
  ])("is wrong with %s", (_, body) => {
    expect(wrong(body)).not.toBeNull();
  });
});
