import { render, screen } from "@testing-library/react";
import { useEffect } from "react";
import { afterEach, describe, expect, it, vi } from "vitest";
import { PaneWidthContext } from "@/lib/room/pane-width";
import { type Room, RoomContext } from "@/lib/room/room";

const bodySpy = vi.hoisted(() => ({
  mounts: 0,
  lastWithin: undefined as ((step: () => boolean) => () => void) | undefined,
}));

vi.mock("@/components/settings/settings-dialog", () => ({
  // The sections themselves are covered by `settings-dialog.test.tsx` and the
  // categories by `settings-categories.test.tsx`; what this file is about is
  // the pane around them — that it renders the shared body at all, hands it an
  // `open` it can hydrate from, picks the arrangement for the tier and pane
  // width without remounting, wires `room.within`, and carries no modal.
  SettingsBody: ({
    open,
    layout,
    within,
  }: {
    open: boolean;
    layout: string;
    within?: (step: () => boolean) => () => void;
  }) => {
    bodySpy.lastWithin = within;
    useEffect(() => {
      bodySpy.mounts += 1;
    }, []);
    return <div data-testid="settings-body" data-open={String(open)} data-layout={layout} />;
  },
}));

const shell = vi.hoisted(() => ({ phone: false }));
vi.mock("@/hooks/use-shell-layout", () => ({ useShellLayout: () => shell }));

import { SETTINGS_PANE_TITLE, SettingsPane } from "@/components/layout/settings-pane";

function fakeRoom(within: Room["within"]): Room {
  return {
    width: 721,
    height: 497,
    size: "stone",
    faces: null,
    within,
    beforeLeave: () => () => {},
    need: () => {},
    hold: () => () => {},
    bar: () => {},
    place: () => {},
    leadToOpen: () => false,
  };
}

afterEach(() => {
  shell.phone = false;
  bodySpy.mounts = 0;
  bodySpy.lastWithin = undefined;
});

describe("SettingsPane", () => {
  it("renders the shared settings body as an already-open surface", () => {
    render(<SettingsPane />);

    const body = screen.getByTestId("settings-body");
    // A mounted pane is unambiguously open: it exists only while it is the
    // active view. Passing `false` would leave every section unhydrated and the
    // pane permanently blank.
    expect(body).toHaveAttribute("data-open", "true");
  });

  it("is a pane, not a dialog", () => {
    render(<SettingsPane />);

    // The whole point of the change: no focus trap, no overlay over the app.
    expect(screen.queryByRole("dialog")).not.toBeInTheDocument();
    expect(screen.getByRole("region", { name: SETTINGS_PANE_TITLE })).toBeInTheDocument();
  });

  it("names itself the way the other primary views do", () => {
    render(<SettingsPane />);

    expect(screen.getByRole("heading", { name: SETTINGS_PANE_TITLE })).toBeInTheDocument();
  });

  it("uses drill layout on a narrow room stone (< 768px), rail when wide, and keeps one mount across resizes", () => {
    const within = vi.fn(() => () => {});
    const room = fakeRoom(within);
    const { rerender } = render(
      <RoomContext value={room}>
        <PaneWidthContext value={648}>
          <SettingsPane />
        </PaneWidthContext>
      </RoomContext>,
    );

    expect(screen.getByTestId("settings-body")).toHaveAttribute("data-layout", "drill");
    expect(bodySpy.lastWithin).toBe(within);
    expect(bodySpy.mounts).toBe(1);

    rerender(
      <RoomContext value={room}>
        <PaneWidthContext value={721}>
          <SettingsPane />
        </PaneWidthContext>
      </RoomContext>,
    );
    expect(screen.getByTestId("settings-body")).toHaveAttribute("data-layout", "drill");
    expect(bodySpy.mounts).toBe(1);

    rerender(
      <RoomContext value={room}>
        <PaneWidthContext value={960}>
          <SettingsPane />
        </PaneWidthContext>
      </RoomContext>,
    );
    expect(screen.getByTestId("settings-body")).toHaveAttribute("data-layout", "rail");
    // Switching between stone (`drill`) and full screen (`rail`) never remounts SettingsBody.
    expect(bodySpy.mounts).toBe(1);
  });

  it("uses drill inside ScrollArea without room.within on the phone tier", () => {
    shell.phone = true;
    render(<SettingsPane />);
    expect(screen.getByTestId("settings-body")).toHaveAttribute("data-layout", "drill");
    expect(bodySpy.lastWithin).toBeUndefined();
    expect(document.querySelector('[data-slot="scroll-area"]')).not.toBeNull();
  });
});
