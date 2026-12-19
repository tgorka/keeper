import { act, render, screen } from "@testing-library/react";
import { describe, expect, it, vi } from "vitest";

/**
 * How many times the renderer chunk was requested. The lazy wrapper is the only importer of
 * `surface-view`, and this file imports it nowhere else, so the factory runs exactly when the
 * wrapper's `React.lazy` asks for the chunk.
 */
const requested = vi.hoisted(() => ({ count: 0 }));

vi.mock("@/components/a2ui/surface-view", async (importOriginal) => {
  requested.count += 1;
  return importOriginal();
});

import { TRIAGE_COMPONENTS, TRIAGE_STATE, TRIAGE_SURFACE_ID } from "@/components/a2ui/fixtures";
import { A2UI_CATALOG_UNKNOWN_SENTENCE, A2uiLazySurface } from "@/components/a2ui/lazy-surface";
import { PANEL_REASON_TESTID } from "@/lib/panel-kinds";
import { createMemoryA2uiTransport } from "@/lib/stores/a2ui-memory-transport";
import { createA2uiMirror } from "@/lib/stores/a2ui-mirror";
import { A2UI_CATALOG_ID } from "@/lib/stores/a2ui-transport";

describe("the lazy wrapper over a surface of a newer catalog (E03-REQ-21, E03-REQ-35)", () => {
  it("says keeper needs an update without requesting the renderer chunk, and loads it once drawable", async () => {
    const fake = createMemoryA2uiTransport();
    const mirror = createA2uiMirror(fake.transport, { report: vi.fn() });
    mirror.start();
    // What Rust streams for a definition of a digest it does not know: no components, the flag on
    // the batch only.
    fake.deliver({
      surfaceId: TRIAGE_SURFACE_ID,
      revision: 1,
      newerCatalog: true,
      messages: [
        {
          version: "1.0",
          createSurface: { surfaceId: TRIAGE_SURFACE_ID, catalogId: A2UI_CATALOG_ID },
        },
        {
          version: "1.0",
          updateDataModel: { surfaceId: TRIAGE_SURFACE_ID, path: "/state", value: {} },
        },
      ],
    });
    expect(mirror.store.getState().surfaces[TRIAGE_SURFACE_ID]?.catalogKnown).toBe(false);
    await act(async () => {
      render(<A2uiLazySurface mirror={mirror} surfaceId={TRIAGE_SURFACE_ID} />);
    });
    expect(screen.getByTestId(PANEL_REASON_TESTID)).toHaveTextContent(
      A2UI_CATALOG_UNKNOWN_SENTENCE,
    );
    expect(requested.count).toBe(0);

    // Redrawn from this keeper's catalog: the wrapper asks for the chunk and draws it.
    await act(async () => {
      fake.deliver({
        surfaceId: TRIAGE_SURFACE_ID,
        revision: 2,
        messages: [
          {
            version: "1.0",
            createSurface: { surfaceId: TRIAGE_SURFACE_ID, catalogId: A2UI_CATALOG_ID },
          },
          {
            version: "1.0",
            updateComponents: { surfaceId: TRIAGE_SURFACE_ID, components: TRIAGE_COMPONENTS },
          },
          {
            version: "1.0",
            updateDataModel: { surfaceId: TRIAGE_SURFACE_ID, path: "/state", value: TRIAGE_STATE },
          },
        ],
      });
    });
    // The chunk's first import transforms the renderer (all of `@a2ui/*` under the trimmed run):
    // longer than a wait's default budget, within the test's.
    expect(
      await screen.findByLabelText("Triage note", {}, { timeout: 12_000 }),
    ).toBeInTheDocument();
    expect(requested.count).toBe(1);
    expect(screen.queryByText(A2UI_CATALOG_UNKNOWN_SENTENCE)).toBeNull();
  });
});
