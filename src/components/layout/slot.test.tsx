/**
 * A slot renders its fills and nothing of its own (story 124.3-AC6).
 *
 * Over a fixture registry: the order is the one Rust composed (the host's
 * `SlotDecl` list, then unnamed fills by id — `keeper-runtime`'s
 * `unnamed_fills_follow_the_named_ones_by_id`), and the host must neither
 * re-sort it nor wrap it; a fill whose condition fails is absent; a fill or a
 * panel kind no binding answers is logged once and draws nothing, or the
 * panel's one sentence.
 */
import { act, render, screen } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

const { mockReportFrontendError } = vi.hoisted(() => ({ mockReportFrontendError: vi.fn() }));

vi.mock("@/lib/crash-report", async (importOriginal) => ({
  ...(await importOriginal<typeof import("@/lib/crash-report")>()),
  reportFrontendError: mockReportFrontendError,
}));

import { PANEL_UNSUPPORTED_SENTENCE, PanelStrip } from "@/components/layout/panel-strip";
import { Slot, type SlotFills } from "@/components/layout/slot";
import type { ShellRegistryVm } from "@/lib/ipc/client";
import type { Condition } from "@/lib/ipc/gen/Condition";
import { capabilitiesStore, DEFAULT_CAPABILITIES } from "@/lib/stores/capabilities";
import { panelsStore, resetPanelsStoreForTest } from "@/lib/stores/panels";
import { shellRegistryStore } from "@/lib/stores/shell-registry";

const ALWAYS: Condition = { capability: null, tier: null };
const SLOT = "fixture/rail/v1";

function fill(id: string, condition: Condition = ALWAYS) {
  return { id, module: "fixture", component: id, condition };
}

/**
 * `fixture/rail/v1` as Rust serves it for `SlotDecl { order: ["zeta",
 * "alpha"] }` — the two it names in reverse id order — and an unnamed `beta`
 * after them; `gated` waits on a capability that is off; `ghost` is bound by
 * no host.
 */
const FIXTURE: ShellRegistryVm = {
  views: [],
  categories: [],
  panelKinds: [{ id: "recording", module: "fixture", fallbackName: null, component: "tape" }],
  slots: [
    {
      id: SLOT,
      module: "fixture",
      fills: [
        fill("zeta"),
        fill("alpha"),
        fill("beta"),
        fill("gated", { capability: "recording", tier: null }),
      ],
    },
  ],
  commands: [],
};

const FILLS: SlotFills<{ label: string }> = {
  zeta: ({ label }) => <button type="button">{`zeta ${label}`}</button>,
  alpha: ({ label }) => <button type="button">{`alpha ${label}`}</button>,
  beta: ({ label }) => <button type="button">{`beta ${label}`}</button>,
  gated: ({ label }) => <button type="button">{`gated ${label}`}</button>,
};

const real = shellRegistryStore.getState().registry;

beforeEach(() => {
  mockReportFrontendError.mockReset();
  shellRegistryStore.setState({ registry: FIXTURE });
  capabilitiesStore.setState({
    capabilities: { ...DEFAULT_CAPABILITIES, recording: false },
  });
});

afterEach(() => {
  shellRegistryStore.setState({ registry: real });
  capabilitiesStore.setState({ capabilities: DEFAULT_CAPABILITIES });
});

describe("a slot (124.3-AC6)", () => {
  it("renders its present fills as direct children, in host order, with no element of its own", () => {
    render(
      <div data-testid="host">
        <Slot id={SLOT} props={{ label: "x" }} fills={FILLS} />
      </div>,
    );

    const children = [...screen.getByTestId("host").children];
    expect(children.map((child) => child.tagName)).toEqual(["BUTTON", "BUTTON", "BUTTON"]);
    expect(children.map((child) => child.textContent)).toEqual(["zeta x", "alpha x", "beta x"]);
  });

  it("leaves nothing for a fill whose condition fails, and shows it once it holds", () => {
    render(
      <div data-testid="host">
        <Slot id={SLOT} props={{ label: "x" }} fills={FILLS} />
      </div>,
    );
    expect(screen.queryByText("gated x")).not.toBeInTheDocument();

    act(() => {
      capabilitiesStore.setState({ capabilities: { ...DEFAULT_CAPABILITIES, recording: true } });
    });
    expect(screen.getByTestId("host").lastElementChild).toHaveTextContent("gated x");
  });

  it("stands for some of its fills alone where the host says which", () => {
    render(
      <div data-testid="host">
        <Slot id={SLOT} props={{ label: "x" }} fills={FILLS} only={({ id }) => id !== "alpha"} />
      </div>,
    );
    const children = [...screen.getByTestId("host").children];
    expect(children.map((child) => child.textContent)).toEqual(["zeta x", "beta x"]);
  });

  it("hands the host the fills to draw itself, and an empty list when none is present", () => {
    const separated = (fills: readonly unknown[]) =>
      fills.length === 0 ? null : <hr data-testid="separator" />;
    const { rerender } = render(
      <Slot id={SLOT} props={{ label: "x" }} fills={FILLS}>
        {separated}
      </Slot>,
    );
    expect(screen.getByTestId("separator")).toBeInTheDocument();

    rerender(
      <Slot id="fixture/none/v1" props={{ label: "x" }} fills={FILLS}>
        {separated}
      </Slot>,
    );
    expect(screen.queryByTestId("separator")).not.toBeInTheDocument();
  });

  it("renders nothing for an unbound fill, and logs it once", () => {
    shellRegistryStore.setState({
      registry: { ...FIXTURE, slots: [{ id: SLOT, module: "fixture", fills: [fill("ghost")] }] },
    });
    const { rerender } = render(
      <div data-testid="host">
        <Slot id={SLOT} props={{ label: "x" }} fills={FILLS} />
      </div>,
    );
    rerender(
      <div data-testid="host">
        <Slot id={SLOT} props={{ label: "y" }} fills={FILLS} />
      </div>,
    );
    render(<Slot id={SLOT} props={{ label: "z" }} fills={FILLS} />);

    expect(screen.getAllByTestId("host")[0]?.childElementCount).toBe(0);
    const logged = mockReportFrontendError.mock.calls.filter(
      ([source]) => source === "shell.unboundFill",
    );
    expect(logged).toHaveLength(1);
  });

  it("renders the unsupported sentence for an unbound panel kind, and logs it once", () => {
    resetPanelsStoreForTest();
    panelsStore.getState().setActiveTarget({ kind: "recording", sessionId: "s1" });
    render(<PanelStrip />);
    render(<PanelStrip />);

    expect(screen.getAllByText(PANEL_UNSUPPORTED_SENTENCE)).toHaveLength(2);
    const logged = mockReportFrontendError.mock.calls.filter(
      ([source]) => source === "panel.unboundKind",
    );
    expect(logged).toHaveLength(1);
  });
});
