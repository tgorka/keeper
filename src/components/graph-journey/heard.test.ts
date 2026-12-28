import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { heard, pressedNow, underWay } from "./heard";

let button: HTMLButtonElement;
beforeEach(() => {
  vi.useFakeTimers();
  button = document.createElement("button");
  document.body.append(button);
});
afterEach(() => {
  vi.useRealTimers();
  button.remove();
});
const press = () => button.dispatchEvent(new Event("pointerdown", { bubbles: true }));
const going = () => button.hasAttribute("data-going");

it("shows a press for as long as anything of it is on the way", () => {
  const looked = heard(button);
  const loaded = heard(button, button);
  looked();
  looked();
  expect(going()).toBe(true);
  loaded();
  expect(going()).toBe(false);
});

it("still knows the press when a slow step of it hands on to the next one", () => {
  press();
  const looked = heard(pressedNow());
  vi.advanceTimersByTime(5_000);
  expect(pressedNow()).toBeNull();
  looked();
  expect(pressedNow()).toBe(button);
  vi.advanceTimersByTime(1_001);
  expect(pressedNow()).toBeNull();
});

it("shows on the whole row that a button in it was pressed", () => {
  const row = document.createElement("div");
  row.className = "journey-face-row";
  button.replaceWith(row);
  row.append(button);
  press();
  const looked = heard(pressedNow());
  expect(row.hasAttribute("data-going")).toBe(true);
  vi.advanceTimersByTime(5_000);
  looked();
  expect(pressedNow()).toBe(row);
  row.remove();
});

it("ends with the answer, also with one that did not come", async () => {
  press();
  const failed = underWay(Promise.reject(new Error("away")));
  expect(going()).toBe(true);
  await expect(failed).rejects.toThrow("away");
  expect(going()).toBe(false);
});
