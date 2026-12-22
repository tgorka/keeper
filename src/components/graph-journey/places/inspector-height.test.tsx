/** What the open inspector covers, as it stands (epic-journey-places, JP/AD-4). */
import { act, render, screen } from "@testing-library/react";
import { useRef } from "react";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { useInspectorHeight } from "./inspector-height";

let resized: (() => void)[] = [];
const original = globalThis.ResizeObserver;

beforeEach(() => {
  resized = [];
  globalThis.ResizeObserver = class {
    constructor(private readonly heard: () => void) {}
    observe() {
      resized.push(this.heard);
    }
    unobserve() {}
    disconnect() {
      resized = resized.filter((heard) => heard !== this.heard);
    }
  } as unknown as typeof ResizeObserver;
  vi.spyOn(HTMLElement.prototype, "offsetHeight", "get").mockImplementation(function (
    this: HTMLElement,
  ) {
    return Number(this.dataset.height ?? 0);
  });
});

afterEach(() => {
  globalThis.ResizeObserver = original;
  vi.restoreAllMocks();
});

function Stage({ over }: { over: boolean }) {
  const plane = useRef<HTMLDivElement>(null);
  const height = useInspectorHeight(plane, over);
  return (
    <div ref={plane} data-testid="map">
      {height}
    </div>
  );
}
const view = (panel: { key: string; height: number } | null, over = true) => (
  <div className="journey-map-shell">
    <Stage over={over} />
    {panel !== null && (
      <aside key={panel.key} className="journey-water-inspector" data-height={panel.height} />
    )}
  </div>
);
const height = () => screen.getByTestId("map").textContent;

it("is the panel's own height, follows it, and is nothing once it is closed", () => {
  const { rerender } = render(view(null));
  expect(height()).toBe("0");
  rerender(view({ key: "folder", height: 206 }));
  expect(height()).toBe("206");
  // All its properties: the same panel, taller, and the map hears it from the panel.
  document.querySelector<HTMLElement>("aside")?.setAttribute("data-height", "357");
  act(() => {
    for (const heard of resized) heard();
  });
  expect(height()).toBe("357");
  // A file's panel in its place.
  rerender(view({ key: "file", height: 130 }));
  expect(height()).toBe("130");
  expect(resized).toHaveLength(1);
  rerender(view(null));
  expect(height()).toBe("0");
  expect(resized).toHaveLength(0);
});

it("is nothing on a phone, where the panel stands under the map", () => {
  render(view({ key: "folder", height: 206 }, false));
  expect(height()).toBe("0");
});
