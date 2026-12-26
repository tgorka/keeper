/** Where the focus goes as a room closes: to what opened it, the row beside it, or the stone. */
import { afterEach, expect, it } from "vitest";
import { findOpener, openerNow } from "./opener";

afterEach(() => document.body.replaceChildren());

const map = (rows: readonly string[]) => {
  document.body.innerHTML = `<div id="ground"><div data-place="river"><button data-stone-button="s"></button>${rows
    .map((id) => `<button data-place-row="${id}">${id}</button>`)
    .join("")}</div></div>`;
  return document.getElementById("ground") as HTMLElement;
};
const row = (id: string) => document.querySelector<HTMLElement>(`[data-place-row="${id}"]`);

it("goes back to what had the focus", () => {
  const ground = map(["a", "b"]);
  row("b")?.focus();
  expect(findOpener(openerNow(null), ground)).toBe(row("b"));
});

it("knows a press that gave its button no focus, and forgets an old one", () => {
  const ground = map(["a", "b"]);
  const on = row("a") as HTMLElement;
  expect(findOpener(openerNow({ on, at: performance.now() }), ground)).toBe(on);
  expect(openerNow({ on, at: performance.now() - 60_000 })).toBeNull();
});

it("leaves it to a file that stands open there, which knows its caret", () => {
  const ground = map(["a"]);
  row("a")?.focus();
  const opener = openerNow(null);
  ground.insertAdjacentHTML("beforeend", "<section data-file-box><textarea></textarea></section>");
  expect(findOpener(opener, ground)).toBeNull();
  ground.querySelector("[data-file-box]")?.setAttribute("data-hidden", "");
  expect(findOpener(opener, ground)).toBe(row("a"));
});

it("finds the row again when it was drawn anew, else the one that took its place, else the stone", () => {
  map(["a", "b", "c"]);
  row("b")?.focus();
  const opener = openerNow(null);
  expect(findOpener(opener, map(["b", "a"]))).toBe(row("b"));
  expect(findOpener(opener, map(["a", "c"]))).toBe(row("c"));
  expect(findOpener(opener, map(["a"]))).toBe(row("a"));
  const empty = map([]);
  expect(findOpener(opener, empty)).toBe(empty.querySelector("[data-stone-button]"));
  expect(findOpener(null, empty)).toBe(empty.querySelector("[data-stone-button]"));
  expect(findOpener(null, null)).toBeNull();
});
