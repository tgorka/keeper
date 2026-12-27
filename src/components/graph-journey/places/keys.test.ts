/** Every key of EXPERIENCE.md › Keyboard, and nothing while a field is typed in. */
import { afterEach, describe, expect, it } from "vitest";
import { platformStore } from "@/lib/stores/platform";
import {
  isAskAboutKey,
  isAskAboutRepeat,
  isEditableTarget,
  type PlaceKey,
  placeKey,
  pointerStep,
} from "./keys";

const BACK: PlaceKey = { type: "back" };
const FORWARD: PlaceKey = { type: "forward" };
const HOME: PlaceKey = { type: "home" };
const PIN: PlaceKey = { type: "pin" };
const flag = (slot: number): PlaceKey => ({ type: "flag", slot });

/** What a real press on `target` means, as the browser hands it over. */
function press(key: string, init: KeyboardEventInit = {}, target: Element = document.body) {
  let meant: PlaceKey | null = null;
  const hear = (event: Event) => {
    meant = placeKey(event as KeyboardEvent);
  };
  document.addEventListener("keydown", hear, { once: true });
  target.dispatchEvent(
    new KeyboardEvent("keydown", { key, bubbles: true, cancelable: true, ...init }),
  );
  return meant;
}

/** `html` on the page; the element marked `id="here"`. */
function markup(html: string): Element {
  document.body.innerHTML = html;
  const here = document.querySelector("#here");
  if (here === null) throw new Error("nothing is marked");
  return here;
}

afterEach(() => {
  document.body.innerHTML = "";
});

const KEYS: [string, string, KeyboardEventInit, PlaceKey][] = [
  ["Alt ←", "ArrowLeft", { altKey: true, code: "ArrowLeft" }, BACK],
  ["Alt →", "ArrowRight", { altKey: true, code: "ArrowRight" }, FORWARD],
  ["[", "[", { code: "BracketLeft" }, BACK],
  ["]", "]", { code: "BracketRight" }, FORWARD],
  ["Home", "Home", { code: "Home" }, HOME],
  ["P", "p", { code: "KeyP" }, PIN],
  ...[1, 2, 3, 4, 5].map((n): [string, string, KeyboardEventInit, PlaceKey] => [
    `Alt ${n}`,
    `${n}`,
    { altKey: true, code: `Digit${n}` },
    flag(n - 1),
  ]),
];

describe("placeKey", () => {
  it.each(KEYS)("%s", (_, key, init, meant) => {
    expect(press(key, init)).toEqual(meant);
  });

  it.each(KEYS)("%s is no key of the map with another modifier", (_, key, init) => {
    for (const modifier of ["ctrlKey", "metaKey", "shiftKey"])
      expect(press(key, { ...init, [modifier]: true })).toBeNull();
    // With Alt taken away, or added, it is another key.
    expect(press(key, { ...init, altKey: !init.altKey })).toBeNull();
  });

  it.each(KEYS)("%s is the text's in a field, and while it is composed", (_, key, init) => {
    for (const html of ["<input id=here>", "<textarea id=here></textarea>", "<select id=here>"])
      expect(press(key, init, markup(html))).toBeNull();
    const editor = markup("<div id=here></div>");
    // jsdom has no editing: say what a browser says of a `contenteditable`.
    Object.defineProperty(editor, "isContentEditable", { value: true });
    expect(press(key, init, editor)).toBeNull();
    expect(press(key, { ...init, isComposing: true })).toBeNull();
  });

  it.each(KEYS)("%s is not the map's once something nearer took it", (_, key, init) => {
    const here = markup("<button id=here></button>");
    here.addEventListener("keydown", (event) => event.preventDefault());
    expect(press(key, init, here)).toBeNull();
  });

  it("knows the digit by its key on a Mac, where Option writes a character", () => {
    const written = ["¡", "™", "£", "¢", "∞"];
    written.forEach((key, slot) => {
      expect(press(key, { altKey: true, code: `Digit${slot + 1}` })).toEqual(flag(slot));
    });
    expect(press("§", { altKey: true, code: "Digit6" })).toBeNull();
    expect(press("º", { altKey: true, code: "Digit0" })).toBeNull();
    // Option P and Option [ write characters too, and are no key of the map.
    expect(press("π", { altKey: true, code: "KeyP" })).toBeNull();
    expect(press("“", { altKey: true, code: "BracketLeft" })).toBeNull();
  });

  it("takes the number pad for what it says: a digit, or an arrow without Num Lock", () => {
    expect(press("4", { altKey: true, code: "Numpad4" })).toEqual(flag(3));
    expect(press("ArrowLeft", { altKey: true, code: "Numpad4" })).toEqual(BACK);
    expect(press("End", { altKey: true, code: "Numpad1" })).toBeNull();
  });

  it("does not take AltGr for Alt", () => {
    expect(press("¹", { altKey: true, modifierAltGraph: true, code: "Digit1" })).toBeNull();
    // Where a layout writes the bracket with it, the bracket is still the bracket.
    expect(press("[", { modifierAltGraph: true, code: "Digit8" })).toEqual(BACK);
  });

  it("pins once however long P is held, and steps on while an arrow is", () => {
    expect(press("p", { repeat: true })).toBeNull();
    expect(press("P", {})).toEqual(PIN);
    expect(press("ArrowLeft", { altKey: true, repeat: true })).toEqual(BACK);
  });

  it("leaves Home to a list, and takes it on the stones, the path and the flags", () => {
    const lists = [
      '<div class="journey-vlist" id=here tabindex=0></div>',
      '<ul class="journey-stones"><li><ul><li><button id=here></button></li></ul></li></ul>',
      '<div role="menu"><button role="menuitem" id=here></button></div>',
      '<div role="listbox"><div role="option" id=here></div></div>',
    ];
    for (const html of lists) expect(press("Home", {}, markup(html))).toBeNull();
    const map = [
      '<ul class="journey-stones"><li><button id=here></button></li></ul>',
      '<nav class="journey-breadcrumb"><ol><li><button id=here></button></li></ol></nav>',
      '<ul aria-label="Pinned places"><li><button id=here></button></li></ul>',
      '<div role="group" aria-label="Pinned places"><ul><li><button id=here></button></li></ul></div>',
    ];
    for (const html of map) expect(press("Home", {}, markup(html))).toEqual(HOME);
  });

  it("means nothing by any other key", () => {
    for (const key of ["ArrowLeft", "ArrowRight", "1", "5", "End", "o", "{", "Enter", "Escape"])
      expect(press(key)).toBeNull();
    for (const key of ["ArrowUp", "ArrowDown", "Home", "6", "0", "k", " "])
      expect(press(key, { altKey: true })).toBeNull();
  });
});

describe("pointerStep", () => {
  const button = (button: number, init: MouseEventInit = {}) =>
    pointerStep(new MouseEvent("mouseup", { button, cancelable: true, ...init }));

  it("steps with the mouse's own buttons, alone", () => {
    expect(button(3)).toEqual(BACK);
    expect(button(4)).toEqual(FORWARD);
    for (const other of [0, 1, 2, 5]) expect(button(other)).toBeNull();
    for (const modifier of ["altKey", "ctrlKey", "metaKey", "shiftKey"])
      expect(button(3, { [modifier]: true })).toBeNull();
  });

  it("leaves a press something nearer took", () => {
    const event = new MouseEvent("mouseup", { button: 3, cancelable: true });
    event.preventDefault();
    expect(pointerStep(event)).toBeNull();
  });
});

describe("isAskAboutKey & isAskAboutRepeat (story 3.4, A3-REQ-05)", () => {
  const savedDesktop = platformStore.getState().desktop;
  const setChord = (chord: "linux" | "mac" | "windows") =>
    platformStore.setState({
      desktop: { ...savedDesktop, chord } as NonNullable<typeof savedDesktop>,
    });

  const dispatch = (
    key: string,
    init: KeyboardEventInit = {},
    target: Element = document.body,
    enabled = true,
  ) => {
    let matched = false;
    let repeated = false;
    const hear = (event: Event) => {
      const k = event as KeyboardEvent;
      matched = isAskAboutKey(k, enabled);
      repeated = isAskAboutRepeat(k, enabled);
    };
    document.addEventListener("keydown", hear, { once: true });
    target.dispatchEvent(
      new KeyboardEvent("keydown", { key, bubbles: true, cancelable: true, ...init }),
    );
    return { matched, repeated };
  };

  afterEach(() => {
    platformStore.setState({ desktop: savedDesktop });
    document.body.innerHTML = "";
  });

  it("matches plain Alt+a and Alt+A on Linux only when enabled", () => {
    setChord("linux");
    expect(dispatch("a", { altKey: true, code: "KeyA" })).toEqual({
      matched: true,
      repeated: false,
    });
    expect(dispatch("A", { altKey: true, code: "KeyA" })).toEqual({
      matched: true,
      repeated: false,
    });
    expect(dispatch("a", { altKey: true, code: "KeyA" }, document.body, false)).toEqual({
      matched: false,
      repeated: false,
    });

    setChord("mac");
    expect(dispatch("a", { altKey: true, code: "KeyA" })).toEqual({
      matched: false,
      repeated: false,
    });
    setChord("windows");
    expect(dispatch("a", { altKey: true, code: "KeyA" })).toEqual({
      matched: false,
      repeated: false,
    });
  });

  it("passes Polish AltGr+A (ą), Ctrl+Alt+A, Shift+Alt+A, Meta+Alt+A, and code=KeyA+key=ą untouched", () => {
    setChord("linux");
    expect(dispatch("ą", { altKey: true, modifierAltGraph: true, code: "KeyA" }).matched).toBe(
      false,
    );
    expect(dispatch("ą", { altKey: true, code: "KeyA" }).matched).toBe(false);
    expect(dispatch("a", { altKey: true, modifierAltGraph: true, code: "KeyA" }).matched).toBe(
      false,
    );
    expect(dispatch("a", { altKey: true, ctrlKey: true, code: "KeyA" }).matched).toBe(false);
    expect(dispatch("a", { altKey: true, shiftKey: true, code: "KeyA" }).matched).toBe(false);
    expect(dispatch("a", { altKey: true, metaKey: true, code: "KeyA" }).matched).toBe(false);
    expect(dispatch("a", { code: "KeyA" }).matched).toBe(false);
  });

  it("flags repeats separately so a taken press suppresses auto-repeat without acting twice", () => {
    setChord("linux");
    expect(dispatch("a", { altKey: true, code: "KeyA", repeat: true })).toEqual({
      matched: false,
      repeated: true,
    });
    expect(dispatch("ą", { altKey: true, code: "KeyA", repeat: true })).toEqual({
      matched: false,
      repeated: false,
    });
  });

  it("ignores IME composition, keyCode 229, Process/Dead, and defaultPrevented", () => {
    setChord("linux");
    expect(dispatch("a", { altKey: true, isComposing: true }).matched).toBe(false);
    expect(dispatch("Process", { altKey: true, code: "KeyA" }).matched).toBe(false);
    expect(dispatch("Dead", { altKey: true, code: "KeyA" }).matched).toBe(false);

    const k229 = new KeyboardEvent("keydown", {
      key: "a",
      altKey: true,
      code: "KeyA",
      keyCode: 229,
      bubbles: true,
      cancelable: true,
    });
    expect(isAskAboutKey(k229, true)).toBe(false);

    const btn = markup("<button id=here>Go</button>");
    btn.addEventListener("keydown", (event) => event.preventDefault());
    expect(dispatch("a", { altKey: true, code: "KeyA" }, btn).matched).toBe(false);
  });

  it("ignores editable, CodeMirror, terminal, and shadow-DOM input targets", () => {
    setChord("linux");
    const cases = [
      "<input id=here>",
      "<textarea id=here></textarea>",
      "<select id=here></select>",
      '<div role="textbox" id=here></div>',
      '<div role="searchbox" id=here></div>',
      '<div role="combobox" id=here></div>',
      '<div class="cm-editor"><div class="cm-content" id=here></div></div>',
      '<div class="xterm"><div id=here></div></div>',
      '<div data-terminal="true"><span id=here></span></div>',
    ];
    for (const html of cases) {
      const target = markup(html);
      expect(isEditableTarget(target), html).toBe(true);
      expect(dispatch("a", { altKey: true, code: "KeyA" }, target).matched, html).toBe(false);
    }

    const editable = markup("<div id=here></div>");
    Object.defineProperty(editable, "isContentEditable", { value: true });
    expect(dispatch("a", { altKey: true, code: "KeyA" }, editable).matched).toBe(false);

    // Shadow DOM input via composedPath
    const host = markup("<div id=here></div>");
    const shadow = host.attachShadow({ mode: "open" });
    const inner = document.createElement("input");
    shadow.appendChild(inner);
    let shadowMatched = true;
    document.addEventListener(
      "keydown",
      (event) => {
        shadowMatched = isAskAboutKey(event as KeyboardEvent, true);
      },
      { once: true },
    );
    inner.dispatchEvent(
      new KeyboardEvent("keydown", {
        key: "a",
        altKey: true,
        code: "KeyA",
        bubbles: true,
        composed: true,
      }),
    );
    expect(shadowMatched).toBe(false);
  });
});
