import { act, fireEvent, render, renderHook, screen } from "@testing-library/react";
import { useRef } from "react";
import { afterEach, describe, expect, it, vi } from "vitest";
import { useRowBoxes } from "./river-edges";
import { TagInput } from "./tag-input";

afterEach(() => {
  vi.restoreAllMocks();
});

describe("useRowBoxes wanted-id filtering", () => {
  it("skips DOM layout reads when wanted is empty and measures only wanted rows", () => {
    const stage = document.createElement("div");
    const scroller = document.createElement("div");
    scroller.className = "journey-face-scroller";
    const rowA = document.createElement("button");
    rowA.dataset.row = "row-a";
    const rowB = document.createElement("button");
    rowB.dataset.row = "row-b";
    scroller.append(rowA, rowB);
    stage.append(scroller);
    document.body.append(stage);

    const callsByTarget = new Map<HTMLElement, number>();
    const rectOf = vi
      .spyOn(HTMLElement.prototype, "getBoundingClientRect")
      .mockImplementation(function (this: HTMLElement) {
        callsByTarget.set(this, (callsByTarget.get(this) ?? 0) + 1);
        if (this === stage) return new DOMRect(0, 0, 1000, 500);
        if (this === scroller) return new DOMRect(100, 50, 400, 300);
        if (this === rowA) return new DOMRect(120, 80, 200, 30);
        if (this === rowB) return new DOMRect(120, 140, 200, 30);
        return new DOMRect(0, 0, 0, 0);
      });

    try {
      const ref = { current: stage };
      const { result, rerender } = renderHook(
        ({ wanted }: { wanted: ReadonlySet<string> }) => useRowBoxes(ref, 1, wanted),
        { initialProps: { wanted: new Set<string>() } },
      );

      // Empty wanted set skips every getBoundingClientRect call.
      expect(result.current[0].size).toBe(0);
      expect(rectOf).not.toHaveBeenCalled();

      act(() => result.current[1]());
      expect(rectOf).not.toHaveBeenCalled();

      // Requesting one row measures only that row (never unwanted rowB) and the scroller once.
      rerender({ wanted: new Set(["row-a"]) });
      expect(result.current[0].has("row-a")).toBe(true);
      expect(result.current[0].has("row-b")).toBe(false);
      expect(callsByTarget.get(rowA)).toBe(1);
      expect(callsByTarget.get(rowB)).toBeUndefined();
      expect(callsByTarget.get(scroller)).toBe(1);

      // Requesting two rows in the same scroller shares a single scroller measurement.
      callsByTarget.clear();
      rectOf.mockClear();
      rerender({ wanted: new Set(["row-a", "row-b"]) });
      expect(result.current[0].has("row-a")).toBe(true);
      expect(result.current[0].has("row-b")).toBe(true);
      expect(callsByTarget.get(rowA)).toBe(1);
      expect(callsByTarget.get(rowB)).toBe(1);
      expect(callsByTarget.get(scroller)).toBe(1);

      // Clearing wanted resets rows to empty without reading layout.
      callsByTarget.clear();
      rectOf.mockClear();
      rerender({ wanted: new Set<string>() });
      expect(result.current[0].size).toBe(0);
      expect(rectOf).not.toHaveBeenCalled();
    } finally {
      stage.remove();
    }
  });
});

describe("TagInput capture scroll filtering", () => {
  it("ignores scroll events from unrelated sibling containers while open", async () => {
    function Harness() {
      const siblingRef = useRef<HTMLDivElement>(null);
      return (
        <div>
          <TagInput
            label="Filter by tag"
            placeholder="#tag"
            selectedTags={[]}
            excludedTags={[]}
            onAdd={() => true}
            loadTags={async () => [
              { text: "alpha", count: 2 },
              { text: "beta", count: 1 },
            ]}
          />
          <div ref={siblingRef} data-testid="sibling-scroll" />
        </div>
      );
    }

    render(<Harness />);
    const input = screen.getByRole("combobox");
    fireEvent.focus(input);

    const rectSpy = vi.spyOn(HTMLElement.prototype, "getBoundingClientRect");
    rectSpy.mockClear();

    const sibling = screen.getByTestId("sibling-scroll");
    act(() => {
      sibling.dispatchEvent(new Event("scroll"));
    });
    expect(rectSpy).not.toHaveBeenCalled();

    // Window scroll still re-measures the popover anchor.
    act(() => {
      window.dispatchEvent(new Event("scroll"));
    });
    expect(rectSpy).toHaveBeenCalled();
  });
});
