/** The first line in sight stays there when an editor changes its width; jsdom has no layout, so it is told one. */
import * as view from "@codemirror/view";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { holdsPlace } from "./minimal-change";

let width = 500;
let top = 0;
/** Every observer there is: the editor has some of its own. */
const observers = new Set<() => void>();
const editors: view.EditorView[] = [];
beforeEach(() => {
  width = 500;
  top = 0;
  // As the browser's: it speaks once as it begins, and at each change after.
  vi.stubGlobal(
    "ResizeObserver",
    class {
      constructor(private readonly heard: () => void) {
        observers.add(heard);
      }
      observe() {
        queueMicrotask(this.heard);
      }
      disconnect() {
        observers.delete(this.heard);
      }
    },
  );
});
afterEach(() => {
  // An editor left standing measures once more when the page it was in is gone.
  for (const made of editors.splice(0)) made.destroy();
  observers.clear();
  document.body.replaceChildren();
  vi.unstubAllGlobals();
  vi.restoreAllMocks();
});

const frame = () => new Promise((done) => setTimeout(done, 40));
async function editor() {
  const box = document.createElement("div");
  Object.defineProperty(box, "clientWidth", { get: () => width });
  Object.defineProperty(box, "scrollTop", { get: () => top });
  document.body.append(box);
  const made = new view.EditorView({
    parent: box,
    doc: Array.from({ length: 40 }, (_, i) => `Line ${i}`).join("\n"),
    extensions: [holdsPlace(view)],
  });
  editors.push(made);
  vi.spyOn(made, "posAtCoords").mockReturnValue(70);
  // The measuring itself is the editor's; here it is only asked for.
  vi.spyOn(made, "requestMeasure").mockImplementation((asked) => void asked?.read(made));
  const went: number[] = [];
  const dispatch = made.dispatch.bind(made);
  vi.spyOn(made, "dispatch").mockImplementation((...specs: Parameters<typeof dispatch>) => {
    const [{ effects }] = specs as { effects?: { value?: { range?: { head: number } } } }[];
    if (effects?.value?.range !== undefined) went.push(effects.value.range.head);
    dispatch(...specs);
  });
  await frame();
  const scroll = (to: number) => {
    top = to;
    box.dispatchEvent(new Event("scroll"));
  };
  const resize = async (to: number) => {
    width = to;
    for (const speaks of [...observers]) speaks();
    await frame();
  };
  return { made, went, scroll, resize };
}

it("brings the first line in sight back once the width is another", async () => {
  const { went, scroll, resize } = await editor();
  expect(went).toEqual([]);
  scroll(900);
  await resize(500);
  expect(went).toEqual([]);
  await resize(1200);
  expect(went).toEqual([70]);
});

it("moves with what is written above it", async () => {
  const { made, went, scroll, resize } = await editor();
  scroll(900);
  made.dispatch({ changes: { from: 0, insert: "Mine. " } });
  await resize(1200);
  expect(went).toEqual([76]);
});

it("leaves a text at its very top alone, and one that is out of sight", async () => {
  const { went, scroll, resize } = await editor();
  await resize(1200);
  scroll(900);
  await resize(0);
  await resize(1200);
  expect(went).toEqual([]);
});
