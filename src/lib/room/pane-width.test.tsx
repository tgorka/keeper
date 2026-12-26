import { act, render, screen } from "@testing-library/react";
import { useState } from "react";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { Dialog, DialogContent, DialogDescription, DialogTitle } from "@/components/ui/dialog";
import { PANE_BOX_ATTRIBUTE, PaneWidthProvider, usePaneWidth, WindowWidth } from "./pane-width";

const windowWidth = window.innerWidth;
let observed: { box: Element; tell: (width: number) => void }[] = [];

function resizeWindow(width: number) {
  Object.defineProperty(window, "innerWidth", { value: width, configurable: true, writable: true });
  window.dispatchEvent(new Event("resize"));
}

beforeEach(() => {
  observed = [];
  vi.stubGlobal(
    "ResizeObserver",
    class {
      constructor(private readonly heard: ResizeObserverCallback) {}
      observe(box: Element) {
        const tell = (width: number) =>
          this.heard([{ contentRect: { width } } as ResizeObserverEntry], this);
        observed.push({ box, tell });
      }
      unobserve() {}
      disconnect() {
        observed = [];
      }
    },
  );
  vi.spyOn(HTMLElement.prototype, "clientWidth", "get").mockReturnValue(721);
  resizeWindow(1440);
});
afterEach(() => {
  vi.unstubAllGlobals();
  vi.restoreAllMocks();
  resizeWindow(windowWidth);
});

function Width({ name = "width" }: { name?: string }) {
  return <output aria-label={name}>{usePaneWidth()}</output>;
}

function Box({ children }: { children: React.ReactNode }) {
  const [box, setBox] = useState<HTMLElement | null>(null);
  return (
    <div ref={setBox} data-testid="box">
      <PaneWidthProvider box={box}>{children}</PaneWidthProvider>
    </div>
  );
}

const said = (name = "width") => screen.getByLabelText(name).textContent;

it("answers what the window says where there is no box, and follows it", () => {
  render(<Width />);
  expect(said()).toBe("1440");
  act(() => resizeWindow(1000));
  expect(said()).toBe("1000");
});

it("answers the box's width and follows the box, not the window", () => {
  render(
    <Box>
      <Width />
    </Box>,
  );
  expect(said()).toBe("721");
  act(() => resizeWindow(1000));
  expect(said()).toBe("721");
  act(() => observed[0].tell(648));
  expect(said()).toBe("648");
});

it("keeps the last width while the box is not displayed", () => {
  render(
    <Box>
      <Width />
    </Box>,
  );
  act(() => observed[0].tell(0));
  expect(said()).toBe("721");
});

it("makes the box the container its panes' classes ask, and leaves none behind", () => {
  function Leaving({ boxed }: { boxed: boolean }) {
    const [box, setBox] = useState<HTMLElement | null>(null);
    return (
      <div ref={setBox} data-testid="box">
        {boxed && <PaneWidthProvider box={box}>inside</PaneWidthProvider>}
      </div>
    );
  }
  const { rerender } = render(<Leaving boxed />);
  expect(screen.getByTestId("box")).toHaveAttribute(PANE_BOX_ATTRIBUTE);
  rerender(<Leaving boxed={false} />);
  expect(screen.getByTestId("box")).not.toHaveAttribute(PANE_BOX_ATTRIBUTE);
  expect(observed).toHaveLength(0);
});

it("lets a dialog opened from a pane ask the window: it stands outside the box", () => {
  render(
    <Box>
      <Width name="pane" />
      <Dialog open>
        <DialogContent>
          <DialogTitle>Question</DialogTitle>
          <DialogDescription>Asked from a pane.</DialogDescription>
          <WindowWidth>
            <Width name="dialog" />
          </WindowWidth>
        </DialogContent>
      </Dialog>
    </Box>,
  );
  expect(said("pane")).toBe("721");
  expect(said("dialog")).toBe("1440");
  expect(screen.getByRole("dialog").closest(`[${PANE_BOX_ATTRIBUTE}]`)).toBeNull();
});
