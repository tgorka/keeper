/**
 * The shell, recorded (story 124.2-AC1, AC2).
 *
 * The golden beside this file was written by this test at the rung's base,
 * before the sidebar, the view ladder and Settings read the registry, and is
 * never edited afterwards: the registry-built shell must draw exactly what the
 * hand-written one drew. It records, from the DOM of the real components,
 *
 * - the desktop sidebar's rows (name, text, which row is `aria-current` for
 *   every primary view), folded and unfolded, for the 16 combinations of the
 *   four flags the rows read;
 * - the phone drawer's rows for the 16 reduced shapes over the tier-neutral
 *   flags;
 * - which panes the desktop frame renders beside the sidebar, and whether the
 *   panel strip is mounted, for each primary view × the 16 combinations;
 * - the Settings body's category list, categories, sections and this-device
 *   notes, in `rail` and `drill`, for every reachable combination of the five
 *   flags and the tier `SettingsBody` reads;
 * - and all of it before the capability mirror has hydrated.
 *
 * `KEEPER_WRITE_SHELL_GOLDEN=1` rewrites the golden; it was run once, at the
 * base, and must never be needed again in this story.
 *
 * The identity cases (AC2) sit below: a panel holding a note keeps its strip,
 * and its editor, across Files → Sessions → Tasks; the chat list survives
 * Chats → Archive; and a view whose condition is false shows the chat windows.
 */
import { existsSync, readFileSync, writeFileSync } from "node:fs";
import { dirname, resolve } from "node:path";
import { fileURLToPath } from "node:url";
import { act, cleanup, render, screen } from "@testing-library/react";
import { type ReactNode, useEffect } from "react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { AppShell } from "@/components/layout/app-shell";
import { PANEL_STRIP_LABEL } from "@/components/layout/panel-strip";
import { SidebarPane } from "@/components/layout/sidebar-pane";
import { SettingsBody } from "@/components/settings/settings-dialog";
import { TooltipProvider } from "@/components/ui/tooltip";
import type { CapabilitiesVm, NoteVaultVm } from "@/lib/ipc/client";
import { capabilitiesStore, DEFAULT_CAPABILITIES } from "@/lib/stores/capabilities";
import { detailStore } from "@/lib/stores/detail-ui";
import { notesVaultsStore, resetNotesVaultsStoreForTest } from "@/lib/stores/notes-vaults";
import { panelsStore, resetPanelsStoreForTest } from "@/lib/stores/panels";
import { type PrimaryView, primaryViewStore } from "@/lib/stores/primary-view";
import { shellRegistryStore } from "@/lib/stores/shell-registry";
import { resetSidebarFoldForTest } from "@/lib/stores/sidebar-fold";

// The one mock `app-shell.test.tsx` uses: the window layer under the band.
vi.mock("@/lib/titlebar-drag", () => ({ beginTitleBarDrag: vi.fn() }));

// The note editor COMPONENT, so AC2 can count how often it mounts. It renders
// the `frame` the strip hands it, which is the whole of the strip's contract
// with it (`panel-strip.test.tsx` stubs it the same way).
const editor = vi.hoisted(() => ({ mounts: 0 }));
vi.mock(import("@/components/notes/note-editor"), async (importOriginal) => ({
  ...(await importOriginal()),
  NoteEditor: function NoteEditorStub({ frame }: { frame?: ReactNode }) {
    useEffect(() => {
      editor.mounts += 1;
    }, []);
    return <div data-testid="note-editor-stub">{frame}</div>;
  },
}));

// The golden is the app module's hand-written shell (124.2): a view another module contributes —
// the graph module's River view (E02-REQ-48) — was never part of it, so the shell is drawn here
// from the committed registry's `app` views.
beforeEach(() => {
  const registry = shellRegistryStore.getState().registry;
  if (registry !== null) {
    shellRegistryStore.setState({
      registry: { ...registry, views: registry.views.filter((view) => view.module === "app") },
    });
  }
});

const GOLDEN_PATH = resolve(
  dirname(fileURLToPath(import.meta.url)),
  "shell-equivalence.golden.json",
);

const PRIMARY_VIEWS: readonly PrimaryView[] = [
  "inbox",
  "archive",
  "agents",
  "approval",
  "bridges",
  "recording",
  "recordings",
  "files",
  "notes",
  "sessions",
  "settings",
];

/** Every combination of `flags`, in a fixed order. */
function combinations<K extends keyof CapabilitiesVm>(
  flags: readonly K[],
): Array<Record<K, boolean>> {
  const out: Array<Record<K, boolean>> = [];
  for (let mask = 0; mask < 1 << flags.length; mask += 1) {
    const combo = {} as Record<K, boolean>;
    flags.forEach((flag, index) => {
      combo[flag] = (mask & (1 << index)) !== 0;
    });
    out.push(combo);
  }
  return out;
}

/** A stable key for a combination: `recording=1,sync=0,…`. */
function keyOf(combo: Partial<Record<keyof CapabilitiesVm, boolean>>): string {
  return Object.entries(combo)
    .map(([flag, on]) => `${flag}=${on ? 1 : 0}`)
    .join(",");
}

/** The four flags the sidebar's rows read. */
const ROW_FLAGS = ["recording", "notes", "sessions"] as const;
/** The tier-neutral flags (`capabilities.ts`), the phone's only shapes. */
const PHONE_FLAGS = ["notes", "sessions", "shareOut"] as const;
/** The four flags `SettingsBody` reads beside the tier. */
const SETTINGS_FLAGS = ["globalHotkey", "recording", "launchAtLogin", "transcription"] as const;

/** A desktop: one desktop-only flag on, so the tier reads as a desktop. */
function desktop(flags: Partial<CapabilitiesVm>): CapabilitiesVm {
  return { ...DEFAULT_CAPABILITIES, trayIcon: true, ...flags };
}

/** A phone: only tier-neutral flags may be on. */
function phone(flags: Partial<CapabilitiesVm>): CapabilitiesVm {
  return { ...DEFAULT_CAPABILITIES, ...flags };
}

function hydrate(capabilities: CapabilitiesVm | null): void {
  if (capabilities === null) {
    capabilitiesStore.setState({ capabilities: DEFAULT_CAPABILITIES, hydrated: false });
  } else {
    capabilitiesStore.getState().applySnapshot(capabilities);
  }
}

function resetShell(): void {
  cleanup();
  detailStore.setState({ open: false });
  primaryViewStore.getState().setView("inbox");
  capabilitiesStore.setState({ capabilities: DEFAULT_CAPABILITIES, hydrated: false });
  resetPanelsStoreForTest();
  resetSidebarFoldForTest();
  resetNotesVaultsStoreForTest();
  for (const cookie of document.cookie.split(";")) {
    const name = cookie.split("=")[0]?.trim();
    if (name) {
      // biome-ignore lint/suspicious/noDocumentCookie: clearing every store's remembered state between renders is this harness's job
      document.cookie = `${name}=; path=/; max-age=0`;
    }
  }
}

afterEach(resetShell);

interface Row {
  label: string | null;
  text: string;
}

function viewRows(): HTMLElement[] {
  const nav = screen.getByRole("navigation", { name: "Views" });
  const list = nav.querySelector<HTMLElement>("#sidebar-views");
  if (list === null) {
    throw new Error("the views list is not mounted");
  }
  return Array.from(list.querySelectorAll<HTMLElement>("button"));
}

function rowOf(button: HTMLElement): Row {
  return { label: button.getAttribute("aria-label"), text: (button.textContent ?? "").trim() };
}

/** The rows, and which one is current for each primary view. */
function recordSidebar(collapsed: boolean): {
  rows: Row[];
  current: Record<string, string | null>;
} {
  const view = render(
    <TooltipProvider>
      <SidebarPane collapsed={collapsed} onToggleFold={null} />
    </TooltipProvider>,
  );
  const rows = viewRows().map(rowOf);
  const current: Record<string, string | null> = {};
  for (const primary of PRIMARY_VIEWS) {
    act(() => primaryViewStore.getState().setView(primary));
    const marked = viewRows().filter((button) => button.getAttribute("aria-current") !== null);
    current[primary] =
      marked.length === 0
        ? null
        : marked
            .map((button) => `${rowOf(button).text}:${button.getAttribute("aria-current")}`)
            .join("|");
  }
  view.unmount();
  act(() => primaryViewStore.getState().setView("inbox"));
  return { rows, current };
}

/** What an element calls itself: its role and name, or the first labelled thing inside it. */
function describeElement(element: Element): string {
  const own = (node: Element): string | null => {
    const role = node.getAttribute("role");
    const label = node.getAttribute("aria-label");
    const labelledBy = node.getAttribute("aria-labelledby");
    const named =
      label ??
      (labelledBy === null
        ? null
        : labelledBy
            .split(/\s+/)
            .map((id) => document.getElementById(id)?.textContent ?? "")
            .join(" ")
            .trim());
    if (named === null && role === null) {
      return null;
    }
    const roleText = role === null ? "" : `[role=${role}]`;
    const nameText = named === null ? "" : `"${named}"`;
    return `${node.tagName.toLowerCase()}${roleText}${nameText}`;
  };
  const self = own(element);
  if (self !== null) {
    return self;
  }
  for (const node of element.querySelectorAll("*")) {
    const inner = own(node);
    if (inner !== null) {
      return `${element.tagName.toLowerCase()} > ${inner}`;
    }
  }
  return element.tagName.toLowerCase();
}

/** The desktop frame's row: the sidebar, then the panes the primary view renders. */
function frameRow(container: HTMLElement): Element {
  const root = container.firstElementChild;
  const row = root
    ? Array.from(root.children).find(
        (child) => child.classList.contains("min-h-0") && child.classList.contains("flex-1"),
      )
    : undefined;
  if (row === undefined) {
    throw new Error("the desktop frame's row is not mounted");
  }
  return row;
}

/** Which panes the desktop frame renders beside the sidebar, and whether the strip is there. */
function recordFrame(view: PrimaryView): { panes: string[]; strip: boolean } {
  act(() => primaryViewStore.getState().setView(view));
  const { container, unmount } = render(<AppShell />);
  const panes = Array.from(frameRow(container).children).slice(1).map(describeElement);
  const strip = document.querySelector(`[aria-label="${PANEL_STRIP_LABEL}"]`) !== null;
  unmount();
  resetShell();
  return { panes, strip };
}

interface CategoryRecord {
  id: string | null;
  heading: string;
  hidden: boolean;
  sections: Array<string | null>;
  notes: string[];
}

/** The settings body as drawn: the category list, then every category with its sections and notes. */
function recordSettings(layout: "rail" | "drill"): {
  list: string[];
  categories: CategoryRecord[];
} {
  const { container, unmount } = render(
    <TooltipProvider>
      <SettingsBody open onOpenChange={() => {}} layout={layout} />
    </TooltipProvider>,
  );
  const nav = container.querySelector('nav[aria-label="Settings categories"]');
  const list = nav
    ? Array.from(nav.querySelectorAll("button")).map((button) => {
        const current = button.getAttribute("aria-current");
        return `${(button.textContent ?? "").trim()}${current === null ? "" : `:${current}`}`;
      })
    : [];
  const categories = Array.from(
    container.querySelectorAll<HTMLElement>("section[data-settings-category]"),
  ).map((section) => ({
    id: section.getAttribute("data-settings-category"),
    heading: (section.querySelector("h2")?.textContent ?? "").trim(),
    hidden: section.hidden === true,
    sections: Array.from(section.querySelectorAll(":scope > [data-settings-section]")).map((slot) =>
      slot.getAttribute("data-settings-section"),
    ),
    notes: Array.from(section.querySelectorAll(":scope > footer li")).map(
      (note) => note.textContent ?? "",
    ),
  }));
  unmount();
  return { list, categories };
}

function recordAll(): Record<string, unknown> {
  const sidebar: Record<string, unknown> = {};
  const frame: Record<string, unknown> = {};
  const recordDesktop = (key: string, capabilities: CapabilitiesVm | null) => {
    hydrate(capabilities);
    sidebar[key] = { folded: recordSidebar(true), unfolded: recordSidebar(false) };
    resetShell();
    const views: Record<string, unknown> = {};
    for (const view of PRIMARY_VIEWS) {
      hydrate(capabilities);
      views[view] = recordFrame(view);
    }
    frame[key] = views;
  };
  recordDesktop("prehydration", null);
  for (const combo of combinations(ROW_FLAGS)) {
    recordDesktop(keyOf(combo), desktop(combo));
  }

  const drawer: Record<string, unknown> = {};
  for (const combo of combinations(PHONE_FLAGS)) {
    hydrate(phone(combo));
    drawer[keyOf(combo)] = recordSidebar(false);
    resetShell();
  }

  const settings: Record<string, unknown> = {};
  const recordSettingsFor = (key: string, capabilities: CapabilitiesVm | null) => {
    hydrate(capabilities);
    settings[key] = { rail: recordSettings("rail"), drill: recordSettings("drill") };
    resetShell();
  };
  recordSettingsFor("prehydration", null);
  for (const combo of combinations(SETTINGS_FLAGS)) {
    recordSettingsFor(`desktop:${keyOf(combo)}`, desktop(combo));
  }
  // The phone tier.
  recordSettingsFor("phone", phone({}));

  return { sidebar, drawer, frame, settings };
}

describe("the shell equals the one recorded at the base (124.2-AC1)", () => {
  it("draws the sidebar, the drawer, the frame and Settings exactly as the golden", () => {
    const recorded = `${JSON.stringify(recordAll(), null, 2)}\n`;
    if (process.env.KEEPER_WRITE_SHELL_GOLDEN === "1") {
      writeFileSync(GOLDEN_PATH, recorded);
    }
    expect(existsSync(GOLDEN_PATH)).toBe(true);
    expect(JSON.parse(recorded)).toEqual(JSON.parse(readFileSync(GOLDEN_PATH, "utf8")));
  }, 300_000);
});

describe("the same elements survive the same switches (124.2-AC2)", () => {
  it("keeps one panel strip, and one editor, across Files, Sessions and Tasks", () => {
    hydrate(desktop({ notes: true, sessions: true }));
    notesVaultsStore.getState().setVaults([{ id: "v1" } as NoteVaultVm]);
    act(() => {
      panelsStore.getState().setActiveTarget({ kind: "note", vaultId: "v1", noteId: "n1" });
      primaryViewStore.getState().setView("files");
    });
    render(<AppShell />);
    const strip = screen.getByLabelText(PANEL_STRIP_LABEL);
    expect(screen.getByTestId("note-editor-stub")).toBeInTheDocument();
    // However often the first frame settled it, the editor is mounted now;
    // from here on a switch of view must not mount it again.
    const mounted = editor.mounts;
    expect(mounted).toBeGreaterThan(0);

    for (const view of ["sessions", "files"] as const) {
      act(() => primaryViewStore.getState().setView(view));
      expect(screen.getByLabelText(PANEL_STRIP_LABEL)).toBe(strip);
      expect(screen.getByTestId("note-editor-stub")).toBeInTheDocument();
      expect(editor.mounts).toBe(mounted);
    }
  });

  it("keeps the chat list from Chats to Archive", () => {
    hydrate(desktop({}));
    const { container } = render(<AppShell />);
    const chatList = frameRow(container).children[1];
    expect(chatList).toBeDefined();
    expect(chatList?.contains(screen.getByLabelText("Loading conversations"))).toBe(true);

    act(() => primaryViewStore.getState().setView("archive"));
    expect(frameRow(container).children[1]).toBe(chatList);
  });

  it("shows the chat windows for a view whose condition is false", () => {
    hydrate(desktop({ recording: false }));
    act(() => primaryViewStore.getState().setView("recording"));
    const { container } = render(<AppShell />);
    expect(screen.queryByRole("region", { name: "Recording" })).not.toBeInTheDocument();
    expect(
      frameRow(container).children[1]?.contains(screen.getByLabelText("Loading conversations")),
    ).toBe(true);
    expect(screen.getByRole("main")).toBeInTheDocument();
  });
});
