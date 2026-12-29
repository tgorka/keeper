/** The keys of what stands on the map under a view (`dialog-keys.ts`), and that no dialog there hears them by itself. */
import { readdirSync, readFileSync } from "node:fs";
import { basename, resolve } from "node:path";
import { fireEvent } from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";
import { dialogEscape, keysInReach } from "./dialog-keys";

const offs: (() => void)[] = [];
afterEach(() => {
  for (const off of offs.splice(0)) off();
  document.body.replaceChildren();
});
/** A dialog on the map, and the map's own box around it. */
function onTheMap() {
  const map = document.body.appendChild(document.createElement("div"));
  return { map, dialog: { current: map.appendChild(document.createElement("div")) } };
}
const pressEscape = () => fireEvent.keyDown(document.body, { key: "Escape" });

describe("the keys of a dialog on the map", () => {
  it("are its own wherever the focus is, and no more once it is over", () => {
    const { dialog } = onTheMap();
    const [leave, behind] = [vi.fn(), vi.fn()];
    document.body.addEventListener("keydown", behind, { once: true });
    const off = dialogEscape(dialog, leave);
    expect(pressEscape()).toBe(false);
    expect(leave).toHaveBeenCalledOnce();
    expect(behind).not.toHaveBeenCalled();
    fireEvent.keyDown(document.body, { key: "a" });
    off();
    expect(pressEscape()).toBe(true);
    expect(leave).toHaveBeenCalledOnce();
  });

  it.each([["inert"], ["data-sunk"]])("are somebody else's while the map is %s", (away) => {
    const { map, dialog } = onTheMap();
    const [leave, hear] = [vi.fn(), vi.fn()];
    offs.push(dialogEscape(dialog, leave), keysInReach(dialog, hear, false));
    map.setAttribute(away, "");
    expect(pressEscape()).toBe(true);
    expect([leave, hear].map((one) => one.mock.calls.length)).toEqual([0, 0]);
    map.removeAttribute(away);
    expect(pressEscape()).toBe(false);
    expect(leave).toHaveBeenCalledOnce();
  });

  it("go on where it does not take them", () => {
    const { dialog } = onTheMap();
    offs.push(dialogEscape(dialog, () => false));
    expect(pressEscape()).toBe(true);
  });
});

describe("whatever draws a dialog on the map", () => {
  const SRC = resolve(import.meta.dirname, "..");
  const drawn = [
    "components/graph-journey",
    "components/agents-inside",
    "lib/contributions",
    "lib/places",
  ]
    .flatMap((dir) =>
      readdirSync(resolve(SRC, dir), { recursive: true, encoding: "utf8" }).map((file) =>
        resolve(SRC, dir, file),
      ),
    )
    .filter((file) => file.endsWith(".tsx") && !file.endsWith(".test.tsx"))
    .map((file) => ({ name: basename(file), text: readFileSync(file, "utf8") }))
    // As an attribute of an element, and not in a selector.
    .filter(({ text }) => /\s(role="(alert)?dialog"|aria-modal=)/.test(text));

  it("is found, all of them", () => {
    expect(drawn.map(({ name }) => name)).toEqual(
      expect.arrayContaining([
        "bundle-dialog.tsx",
        "conversation-chat-dialog.tsx",
        "inbox-drop-dialog.tsx",
        "journey-action-dialog.tsx",
        "leave-out-dialog.tsx",
        "node-open.tsx",
        "promote-dialog.tsx",
        "relation.tsx",
        "rules-dialog.tsx",
        "stone-face.tsx",
        "topic-dialog.tsx",
      ]),
    );
  });

  // By that a view over the map knows what to lead out to (`DIALOG_ON_MAP` in `ground.tsx`).
  it("says by being modal that it asks, but for the note on a relationship, which only tells", () => {
    const only = drawn.filter(({ text }) =>
      [...text.matchAll(/\srole="dialog"([^>]*)/g)].some(
        ([, rest]) => !rest.includes('aria-modal="true"'),
      ),
    );
    expect(only.map(({ name }) => name)).toEqual(["relation.tsx"]);
  });

  // The open file hears its keys on its own element, where nothing reaches it once that is out of reach.
  const ON_ITSELF = "leaf-viewer.tsx";
  it.each(drawn)("hears its keys by the helper, and none of the window by itself: $name", ({
    name,
    text,
  }) => {
    if (name === ON_ITSELF) expect(text).not.toContain("dialog-keys");
    else expect(text).toMatch(/\b(dialogEscape|keysInReach)\(/);
    expect(text).not.toMatch(/(window|document)\s*\.addEventListener\(\s*"key/);
    // What it gives the helper is the element it draws.
    for (const [, ref] of text.matchAll(/(?:dialogEscape|keysInReach)\(\s*(\w+)/g))
      expect(text).toMatch(new RegExp(`ref=\\{${ref}\\}`));
  });
});
