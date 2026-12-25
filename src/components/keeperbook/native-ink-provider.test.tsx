import { act, render, screen } from "@testing-library/react";
import { StrictMode, useContext } from "react";
import { beforeEach, expect, it, vi } from "vitest";
import type { NativeWetInk } from "@/lib/keeperbook/wet-ink";

const nativeWetInk = vi.hoisted(() => vi.fn<() => Promise<NativeWetInk | null>>());
vi.mock("@/lib/keeperbook/native-wet-ink", () => ({ nativeWetInk }));

import { WetInkContext } from "./canvas/wet-ink-context";
import { NativeInkProvider } from "./native-ink-provider";

function layer() {
  return {
    drawing: true,
    setStyle: vi.fn(),
    dried: vi.fn(),
    hide: vi.fn(),
    release: vi.fn(),
    subscribe: vi.fn(() => () => {}),
  } satisfies NativeWetInk;
}

function Page() {
  return <p>{useContext(WetInkContext) ? "native" : "page"} draws</p>;
}

beforeEach(() => {
  nativeWetInk.mockReset();
});

it("lets the page draw until the layer is up, and takes it down with the page", async () => {
  const ink = layer();
  let up: (ink: NativeWetInk) => void = () => {};
  nativeWetInk.mockReturnValue(new Promise((done) => (up = done)));
  const { unmount } = render(
    <NativeInkProvider>
      <Page />
    </NativeInkProvider>,
  );
  expect(screen.getByText("page draws")).toBeInTheDocument();
  await act(async () => up(ink));
  expect(screen.getByText("native draws")).toBeInTheDocument();
  expect(ink.release).not.toHaveBeenCalled();
  unmount();
  expect(ink.release).toHaveBeenCalledOnce();
});

it("leaves the drawing to the page where there is no layer", async () => {
  nativeWetInk.mockResolvedValue(null);
  await act(async () => {
    render(
      <NativeInkProvider>
        <Page />
      </NativeInkProvider>,
    );
  });
  expect(screen.getByText("page draws")).toBeInTheDocument();
});

it("releases a layer that came up after the page had closed", async () => {
  const ink = layer();
  let up: (ink: NativeWetInk) => void = () => {};
  nativeWetInk.mockReturnValue(new Promise((done) => (up = done)));
  render(
    <NativeInkProvider>
      <Page />
    </NativeInkProvider>,
  ).unmount();
  await act(async () => up(ink));
  expect(ink.release).toHaveBeenCalledOnce();
});

it("holds the later layer when React mounts twice", async () => {
  const first = layer();
  const second = layer();
  nativeWetInk.mockResolvedValueOnce(first).mockResolvedValueOnce(second);
  await act(async () => {
    render(
      <StrictMode>
        <NativeInkProvider>
          <Page />
        </NativeInkProvider>
      </StrictMode>,
    );
  });
  expect(screen.getByText("native draws")).toBeInTheDocument();
  expect(first.release).toHaveBeenCalledOnce();
  expect(second.release).not.toHaveBeenCalled();
});
