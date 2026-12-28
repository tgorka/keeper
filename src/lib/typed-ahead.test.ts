/** Letters that come before the field they were typed for (`typed-ahead.ts`). */
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { awaitField, LATE_MS, OVERTAKEN_MS, typedAhead } from "./typed-ahead";

const heard: string[] = [];
const map = (event: KeyboardEvent) => heard.push(event.key);
let field: HTMLInputElement;
let elsewhere: HTMLButtonElement;

beforeEach(() => {
  vi.useFakeTimers({ toFake: ["setTimeout", "clearTimeout"] });
  field = document.createElement("input");
  elsewhere = document.createElement("button");
  document.body.append(field, elsewhere);
  heard.length = 0;
  window.addEventListener("keydown", map, true);
});
afterEach(() => {
  typedAhead();
  window.removeEventListener("keydown", map, true);
  field.remove();
  elsewhere.remove();
  vi.useRealTimers();
});

/** An event that the hand made `ago` ms before the page hears it. */
const made = <T extends Event>(event: T, ago: number): T => {
  Object.defineProperty(event, "timeStamp", { value: performance.now() - ago });
  return event;
};
const type = (key: string, ago = 0, how: KeyboardEventInit = {}) => {
  const event = made(
    new KeyboardEvent("keydown", { key, bubbles: true, cancelable: true, ...how }),
    ago,
  );
  (document.activeElement ?? document.body).dispatchEvent(event);
  return event;
};
const press = (on: Element, ago = 0) =>
  on.dispatchEvent(made(new MouseEvent("pointerdown", { bubbles: true }), ago));
const drained = () => Promise.resolve();

describe("a key that overtook the press before it", () => {
  it("is written into the field that press gives the focus, before what is typed next", async () => {
    const p = type("p", 900);
    expect(p.defaultPrevented).toBe(true);
    press(field, 1_800);
    field.focus();
    await drained();
    expect(field.value).toBe("p");
    expect(type("r").defaultPrevented).toBe(false);
    vi.runAllTimers();
    // The field's own key was heard as ever, and the late one never.
    expect(heard).toEqual(["r"]);
  });

  it("is heard as ever where no press comes, a moment later and once", () => {
    type("p", 900);
    expect(heard).toEqual([]);
    vi.advanceTimersByTime(OVERTAKEN_MS);
    expect(heard).toEqual(["p"]);
    vi.runAllTimers();
    expect(heard).toEqual(["p"]);
  });

  it("waits for what the press opens, and comes after it", () => {
    type("p", 900);
    press(elsewhere, 1_800);
    vi.advanceTimersByTime(OVERTAKEN_MS);
    expect(heard).toEqual([]);
    elsewhere.focus();
    vi.runAllTimers();
    expect(heard).toEqual(["p"]);
  });

  it("comes before a press that was made after it", () => {
    type("p", 900);
    press(elsewhere, 100);
    expect(heard).toEqual(["p"]);
  });

  it("is no key in time, nor a chord, nor what presses the button with the focus", () => {
    for (const [key, ago, how] of [
      ["p", LATE_MS - 20, {}],
      ["k", 900, { altKey: true }],
      ["c", 900, { ctrlKey: true }],
      ["Enter", 900, {}],
      [" ", 900, {}],
      ["Home", 900, {}],
      ["Escape", 900, {}],
      // Another clock's time says nothing.
      ["p", 1_000_000, {}],
      ["ą", 900, { isComposing: true }],
      ["Process", 900, {}],
    ] as const) {
      heard.length = 0;
      expect(type(key, ago, how).defaultPrevented).toBe(false);
      expect(heard).toEqual([key]);
    }
  });
});

describe("a field that is on its way", () => {
  it("gets what is typed meanwhile, in its order and over what is chosen in it, and no key is the map's", async () => {
    field.value = "before";
    awaitField();
    for (const key of ["p", "r", "x", "Backspace", "o", " ", "ż", "ArrowDown", "Home"]) {
      expect(type(key, 0, key === "ż" ? { altKey: true } : {}).defaultPrevented).toBe(true);
    }
    expect(heard).toEqual([]);
    const input = vi.fn();
    field.addEventListener("input", input);
    field.focus();
    field.select();
    await drained();
    expect(field.value).toBe("pro ż");
    expect(input).toHaveBeenCalledOnce();
    expect(field.selectionStart).toBe(5);
    type("b");
    expect(heard).toEqual(["b"]);
  });

  it("hears Enter once the words are in it", async () => {
    awaitField();
    type("a");
    type("Enter");
    const said: string[] = [];
    field.addEventListener("keydown", ({ key }) => said.push(`${key} ${field.value}`));
    field.focus();
    await drained();
    expect(said).toEqual(["Enter a"]);
  });

  it("does not press again what was held down to ask for it, and writes a letter of two halves", async () => {
    awaitField();
    expect(type("Enter", 0, { repeat: true }).defaultPrevented).toBe(true);
    type("😀");
    const keys = vi.fn();
    field.addEventListener("keydown", keys);
    field.focus();
    await drained();
    expect(field.value).toBe("😀");
    expect(keys).not.toHaveBeenCalled();
  });

  it.each<[string, (over: () => void) => void]>([
    ["Escape", () => type("Escape")],
    ["another press", () => press(elsewhere)],
    ["its own failure", (over) => over()],
    ["time", () => vi.advanceTimersByTime(20_000)],
  ])("is waited for no longer after %s, and the keys are the map's again", async (_, stop) => {
    const over = awaitField();
    type("p");
    stop(over);
    heard.length = 0;
    type("p");
    expect(heard).toEqual(["p"]);
    field.focus();
    await drained();
    expect(field.value).toBe("");
  });

  it("takes in the letter that had overtaken the press which asks for it", async () => {
    type("p", 900);
    press(elsewhere, 1_800);
    awaitField();
    vi.advanceTimersByTime(1_000);
    type("l");
    field.focus();
    await drained();
    expect(field.value).toBe("pl");
    expect(heard).toEqual([]);
  });

  it("leaves chords and Tab alone, and gives a list its letters", () => {
    awaitField();
    expect(type("k", 0, { altKey: true }).defaultPrevented).toBe(false);
    expect(type("Tab").defaultPrevented).toBe(false);
    type("f");
    type("i");
    expect(typedAhead()).toBe("fi");
    expect(typedAhead()).toBe("");
    heard.length = 0;
    type("p");
    expect(heard).toEqual(["p"]);
  });
});
