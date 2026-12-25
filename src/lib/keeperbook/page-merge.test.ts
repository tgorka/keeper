/** K1-REQ-02: two people on one page. */
import { expect, it } from "vitest";
import { losses, play, prove } from "./page-model-harness";

it("loses nothing of two people and looks the same to both", () => {
  prove(2, 1, 150, 100);
});

it("notices a loss: the app's comparison letter by letter fails the same proof", () => {
  // Not a wish but the reason for `pageSplices`: with it switched off strokes do get lost, and the proof sees it.
  const lost = Array.from({ length: 60 }, (_, i) => losses(play(i + 1, 2, 100, "core"), "core"));
  expect(lost.flat().some((it) => /^stroke .* is lost$/.test(it))).toBe(true);
});
