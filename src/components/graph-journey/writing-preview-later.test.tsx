import { render, screen } from "@testing-library/react";
import { afterEach, expect, it, vi } from "vitest";
import { RIVER_DOMAIN, riverFrame } from "../../../dev/river-fixture";
import { LaterWritingPreview, PREVIEW } from "./writing-preview-later";

afterEach(() => {
  vi.unstubAllGlobals();
  vi.restoreAllMocks();
});

it("waits for the map to draw before requesting the wide preview", async () => {
  const load = vi.spyOn(PREVIEW, "load");
  const frames: FrameRequestCallback[] = [];
  vi.stubGlobal("requestAnimationFrame", (run: FrameRequestCallback) => frames.push(run));
  const { node } = riverFrame({ target: RIVER_DOMAIN, focus: null, page_size: 4 }).stones[0];
  render(
    <ul>
      <LaterWritingPreview
        node={node}
        bounds={{ top: 0, left: 0, width: 320, height: 300 }}
        canOpen
        onOpen={vi.fn()}
        onInspect={vi.fn()}
        onMenu={vi.fn()}
      />
    </ul>,
  );
  expect(load).not.toHaveBeenCalled();
  vi.unstubAllGlobals();
  for (const draw of frames) draw(performance.now());
  expect(await screen.findByRole("button", { name: "Open" })).toBeInTheDocument();
  expect(load).toHaveBeenCalledOnce();
});
