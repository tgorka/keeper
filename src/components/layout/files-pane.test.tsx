import { act, cleanup, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { ReadOnlyRootVm } from "@/lib/ipc/client";

const filesReadonlyRoots = vi.fn(async (): Promise<ReadOnlyRootVm[]> => []);
const filesReadonlyList = vi.fn(
  (_domain: string, _drive: string, _path: string) => new Promise(() => {}),
);
const filesRoles = vi.fn(
  async (_domain: string, _drive: string): Promise<Record<string, string>> => ({}),
);

vi.mock("@/lib/ipc/client", async (importOriginal) => {
  const actual = await importOriginal<typeof import("@/lib/ipc/client")>();
  return {
    ...actual,
    filesReadonlyRoots: () => filesReadonlyRoots(),
    filesReadonlyList: (domain: string, drive: string, path: string) =>
      filesReadonlyList(domain, drive, path),
    filesRoles: (domain: string, drive: string) => filesRoles(domain, drive),
  };
});

import { READ_ONLY_ROOTS_SLOT } from "@/components/files/read-only-root";
import {
  FILES_NO_PROFILES_SENTENCE,
  FILES_PANE_TITLE,
  FILES_READING_SENTENCE,
  FILES_REFRESH_LABEL,
  FilesPane,
} from "@/components/layout/files-pane";
import {
  COLUMN_COLLAPSE_PREFIX,
  COLUMN_EXPAND_PREFIX,
  COLUMN_RAIL_CONTROL_SLOT,
} from "@/components/layout/surface-column";
import { COLUMN_RESIZER_LABEL } from "@/components/ui/resizable-columns";
import {
  COLUMN_KEY_STEP,
  COLUMN_WIDTH_COOKIE,
  readColumnWidths,
  SURFACE_COLUMNS,
} from "@/lib/column-widths";
import { type Room, RoomContext } from "@/lib/room/room";
import { resetColumnFoldForTest } from "@/lib/stores/column-fold";
import { panelsStore, resetPanelsStoreForTest } from "@/lib/stores/panels";

function driveRoot(overrides: Partial<ReadOnlyRootVm> = {}): ReadOnlyRootVm {
  return {
    domain: "home",
    drive: "vault",
    label: "Vault",
    rootId: "root-1",
    write: { writable: false, reason: "Read-only drive." },
    freshness: { asOfMs: null, state: "current", sentence: null },
    ...overrides,
  };
}

beforeEach(() => {
  filesReadonlyRoots.mockReset();
  filesReadonlyRoots.mockResolvedValue([]);
  filesReadonlyList.mockReset();
  filesReadonlyList.mockImplementation(() => new Promise(() => {}));
  filesRoles.mockReset();
  filesRoles.mockResolvedValue({});
  resetColumnFoldForTest();
  resetPanelsStoreForTest();
  // biome-ignore lint/suspicious/noDocumentCookie: the width outlives a mount too
  document.cookie = `${COLUMN_WIDTH_COOKIE}=; path=/; max-age=0`;
});

afterEach(() => {
  cleanup();
  vi.clearAllMocks();
});

describe("FilesPane", () => {
  it("names itself as a region and shows empty state when no drives exist", async () => {
    render(<FilesPane />);
    expect(screen.getByRole("region", { name: FILES_PANE_TITLE })).toBeInTheDocument();
    expect(screen.getByText(FILES_READING_SENTENCE)).toBeInTheDocument();
    expect(await screen.findByText(FILES_NO_PROFILES_SENTENCE)).toBeInTheDocument();
  });

  it("renders keeper-files drive roots and reloads on Refresh", async () => {
    filesReadonlyRoots.mockResolvedValue([driveRoot({ label: "Vault" })]);
    render(<FilesPane />);

    const rootSection = await screen.findByRole("region", { name: "Vault" });
    expect(rootSection).toBeInTheDocument();
    expect(rootSection.closest(`[data-slot="${READ_ONLY_ROOTS_SLOT}"]`)).not.toBeNull();
    expect(filesReadonlyRoots).toHaveBeenCalledTimes(1);

    fireEvent.click(screen.getByRole("button", { name: FILES_REFRESH_LABEL }));
    await waitFor(() => expect(filesReadonlyRoots).toHaveBeenCalledTimes(2));
  });
});

describe("FilesPane — the tree is a column", () => {
  const label = SURFACE_COLUMNS["files-tree"].label;

  it("folds to a strip with Refresh on the rail and unfolds back", async () => {
    filesReadonlyRoots.mockResolvedValue([driveRoot({ label: "Vault" })]);
    render(<FilesPane />);
    await screen.findByRole("region", { name: "Vault" });

    fireEvent.click(screen.getByRole("button", { name: `${COLUMN_COLLAPSE_PREFIX} ${label}` }));

    expect(screen.queryByRole("region", { name: "Vault" })).toBeNull();
    const railRefresh = screen.getByRole("button", { name: FILES_REFRESH_LABEL });
    expect(railRefresh).toHaveAttribute("data-slot", COLUMN_RAIL_CONTROL_SLOT);
    expect(screen.getByRole("region", { name: FILES_PANE_TITLE })).toBeInTheDocument();

    fireEvent.click(railRefresh);
    await waitFor(() => expect(filesReadonlyRoots).toHaveBeenCalledTimes(2));

    fireEvent.click(screen.getByRole("button", { name: `${COLUMN_EXPAND_PREFIX} ${label}` }));
    expect(await screen.findByRole("region", { name: "Vault" })).toBeInTheDocument();
  });

  it("carries a seam that remembers the width across a remount", async () => {
    filesReadonlyRoots.mockResolvedValue([driveRoot({ label: "Vault" })]);
    const first = render(<FilesPane />);
    await screen.findByRole("region", { name: "Vault" });

    const seam = screen.getByRole("separator", { name: `${COLUMN_RESIZER_LABEL} ${label}` });
    fireEvent.keyDown(seam, { key: "ArrowRight" });
    const wider = SURFACE_COLUMNS["files-tree"].defaultWidth + COLUMN_KEY_STEP;
    expect(readColumnWidths(document.cookie)["files-tree"]).toBe(wider);

    first.unmount();
    render(<FilesPane />);
    expect(await screen.findByRole("region", { name: FILES_PANE_TITLE })).toHaveStyle({
      flexBasis: `${wider}px`,
    });
  });
});

describe("FilesPane — dynamic room width", () => {
  function roomWith(need: (px: number) => void): Room {
    return {
      width: 648,
      height: 500,
      size: "stone",
      faces: null,
      within: () => () => {},
      beforeLeave: () => () => {},
      need,
      hold: () => () => {},
      bar: () => {},
      place: () => {},
      leadToOpen: () => false,
    };
  }

  it("asks room.need(220 + 280 * openPanels) for 2+ open panels and 0 for 0–1 panels", () => {
    const need = vi.fn<(px: number) => void>();
    render(
      <RoomContext value={roomWith(need)}>
        <FilesPane />
      </RoomContext>,
    );
    expect(need).toHaveBeenLastCalledWith(0);

    // Open a second panel: 2 open panels -> 220 + 280 * 2 = 780.
    act(() => {
      panelsStore.getState().setActiveTarget({
        kind: "file",
        profileId: "p1",
        relativePath: "a.md",
      });
      panelsStore.getState().openPanel({
        kind: "file",
        profileId: "p1",
        relativePath: "b.md",
      });
    });
    expect(need).toHaveBeenLastCalledWith(780);

    // Open a third panel: 3 open panels -> 220 + 280 * 3 = 1060.
    act(() => {
      panelsStore.getState().openPanel({
        kind: "file",
        profileId: "p1",
        relativePath: "c.md",
      });
    });
    expect(need).toHaveBeenLastCalledWith(1060);

    // Folding two panels leaves 1 open panel -> drops back to 0.
    const [, second, third] = panelsStore.getState().panels;
    act(() => {
      panelsStore.getState().toggleFold(second.id);
      panelsStore.getState().toggleFold(third.id);
    });
    expect(need).toHaveBeenLastCalledWith(0);
  });

  it("shrinks down to its 220 px floor inside a room box while keeping shrink-0 outside", () => {
    render(<FilesPane />);
    const filesRegion = screen.getByRole("region", { name: FILES_PANE_TITLE });
    expect(filesRegion).toHaveClass("shrink-0");
    expect(filesRegion).toHaveClass("in-data-[pane-box]:shrink");
    expect(filesRegion).toHaveStyle({ minWidth: `${SURFACE_COLUMNS["files-tree"].minWidth}px` });
  });
});
