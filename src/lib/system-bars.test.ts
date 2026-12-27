import { act } from "@testing-library/react";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { leadingDrawerStore } from "@/lib/stores/leading-drawer";

const told = vi.hoisted(() => vi.fn(async (_top: boolean, _bottom: boolean) => {}));
vi.mock("@/lib/ipc/client", async (real) => ({
  ...(await real<typeof import("@/lib/ipc/client")>()),
  systemBars: told,
}));

const { followSystemBars } = await import("./system-bars");

const root = document.documentElement;
let stop = () => {};
/** The uppermost thing at the top of the window; under it is keeper's ground. */
let over: HTMLElement | null = null;
const settle = () => act(async () => void (await vi.advanceTimersByTimeAsync(500)));

beforeEach(() => {
  vi.useFakeTimers({
    toFake: ["setTimeout", "clearTimeout", "requestAnimationFrame", "cancelAnimationFrame"],
  });
  told.mockClear();
  over = null;
  document.body.style.backgroundColor = "rgb(242, 241, 236)";
  document.elementsFromPoint = (_x, y) => (over !== null && y < 100 ? [over, root] : [root]);
  // A canvas of one pixel, as far as solid and clear colours go.
  let pixel = [255, 255, 255];
  const paper = {
    fillStyle: "white",
    fillRect() {
      const parts = this.fillStyle.match(/[\d.]+/g)?.map(Number) ?? [];
      if (this.fillStyle === "white") pixel = [255, 255, 255];
      else if ((parts[3] ?? 1) === 1) pixel = parts.slice(0, 3);
    },
    getImageData: () => ({ data: [...pixel, 255] }),
  };
  vi.spyOn(HTMLCanvasElement.prototype, "getContext").mockReturnValue(paper as never);
  stop = followSystemBars();
});
afterEach(() => {
  stop();
  root.classList.remove("dark");
  document.body.removeAttribute("style");
  leadingDrawerStore.getState().close();
  vi.useRealTimers();
  vi.restoreAllMocks();
});

it("says what lies under the bars, follows keeper's day, and says nothing twice", async () => {
  await settle();
  expect(told.mock.calls).toEqual([[false, false]]);
  document.body.style.backgroundColor = "rgb(16, 18, 17)";
  root.classList.add("dark");
  await settle();
  expect(told).toHaveBeenLastCalledWith(true, true);
  window.dispatchEvent(new Event("resize"));
  await settle();
  expect(told).toHaveBeenCalledTimes(2);
});

it("follows a dark menu that lies under the clock alone, and its end", async () => {
  await settle();
  over = document.body.appendChild(document.createElement("div"));
  over.style.backgroundColor = "rgb(6, 30, 27)";
  leadingDrawerStore.getState().open();
  await settle();
  expect(told).toHaveBeenLastCalledWith(true, false);
  over.remove();
  over = null;
  leadingDrawerStore.getState().close();
  await settle();
  expect(told).toHaveBeenLastCalledWith(false, false);
});

it("says it again to a window that was away, and nothing any more once it is stopped", async () => {
  await settle();
  document.dispatchEvent(new Event("visibilitychange"));
  await settle();
  expect(told.mock.calls).toEqual([
    [false, false],
    [false, false],
  ]);
  stop();
  document.body.style.backgroundColor = "rgb(16, 18, 17)";
  root.classList.add("dark");
  await settle();
  expect(told).toHaveBeenCalledTimes(2);
});
