import { fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { NoteTemplateVm, NoteVaultVm } from "@/lib/ipc/client";

vi.mock("@/lib/ipc/client", () => ({
  notesTemplates: vi.fn(),
  notesCaptureImpact: vi.fn(),
  frontendErrorReport: vi.fn(() => Promise.resolve()),
}));

import {
  CAPTURE_IMPACT_TITLE,
  CAPTURE_SECTION_TITLE,
  CAPTURE_TAG_NOTE,
  CAPTURE_TEMPLATE_MISSING,
  CAPTURE_TEMPLATE_NOTE,
  CaptureSettingsSection,
} from "@/components/notes/capture-settings";
import { notesCaptureImpact, notesTemplates } from "@/lib/ipc/client";
import { notesVaultsStore, resetNotesVaultsStoreForTest } from "@/lib/stores/notes-vaults";

const mockTemplates = vi.mocked(notesTemplates);
const mockImpact = vi.mocked(notesCaptureImpact);

/**
 * Two templates, never one.
 *
 * A fixture holding a single item cannot tell the right answer from a mutant
 * that keeps only the first, so a chooser fixture with one option would pass a
 * `.slice(0, 1)` that drops every template but the first from the menu.
 */
const TEMPLATES: NoteTemplateVm[] = [
  { path: "templates/capture.md", name: "Capture" },
  { path: "templates/journal-entry.md", name: "Journal Entry" },
];

function vault(p: Partial<NoteVaultVm> = {}): NoteVaultVm {
  return {
    id: p.id ?? "v1",
    profileId: p.profileId ?? "v1",
    name: p.name ?? "Second Brain",
    subfolder: p.subfolder ?? "notes",
    spacesSubfolder: p.spacesSubfolder ?? "spaces",
    root: p.root ?? "/Users/t/Sync/notes",
    indexed: p.indexed ?? true,
    noteCount: p.noteCount ?? 12,
    unreadCount: p.unreadCount ?? 0,
    captureTemplate: p.captureTemplate ?? null,
    captureTag: p.captureTag ?? null,
  };
}

/** Mount the section over a hydrated store holding `vaults`. */
function mount(vaults: NoteVaultVm[], activeVaultId: string | null = vaults[0]?.id ?? null) {
  notesVaultsStore.setState({ vaults, activeVaultId, hydrated: true });
  render(<CaptureSettingsSection open={true} />);
}

beforeEach(() => {
  resetNotesVaultsStoreForTest();
  mockTemplates.mockResolvedValue(TEMPLATES);
  mockImpact.mockResolvedValue([]);
});

afterEach(() => {
  vi.clearAllMocks();
  resetNotesVaultsStoreForTest();
});

describe("CaptureSettingsSection", () => {
  it("renders nothing when no folder has been flagged as a vault", () => {
    mount([], null);
    expect(screen.queryByText(CAPTURE_SECTION_TITLE)).toBeNull();
    expect(mockTemplates).not.toHaveBeenCalled();
  });

  /**
   * Two vaults and neither active: there is no honest answer to "which vault's
   * captures", so the section stays away rather than guessing at the first.
   */
  it("renders nothing with several vaults and none of them active", () => {
    mount([vault({ id: "v1" }), vault({ id: "v2" })], null);
    expect(screen.queryByText(CAPTURE_SECTION_TITLE)).toBeNull();
  });

  it("configures the vault that is active, not the first one listed", async () => {
    mount([vault({ id: "v1" }), vault({ id: "v2" })], "v2");
    await waitFor(() => expect(mockTemplates).toHaveBeenCalledWith("v2"));
  });

  it("shows the vault's stored template and tag rather than an empty form", async () => {
    mount([vault({ captureTemplate: "templates/capture.md", captureTag: "capture" })]);
    await waitFor(() => expect(mockTemplates).toHaveBeenCalled());
    expect(screen.getByLabelText("Captures start from")).toHaveValue("templates/capture.md");
    expect(screen.getByLabelText("Tag every capture with")).toHaveValue("capture");
  });

  it("offers every template the vault has, not only the first", async () => {
    mount([vault()]);
    await waitFor(() => expect(mockTemplates).toHaveBeenCalled());
    const options = within(screen.getByLabelText("Captures start from")).getAllByRole("option");
    expect(options.map((option) => option.textContent)).toEqual([
      "No template",
      "Capture",
      "Journal Entry",
    ]);
  });

  /**
   * Both explanations are handed to children as props — the template one to
   * `<TemplateSelect note=…>`, the tag one rendered here — and every other test
   * in this file asserts what a control DOES rather than what it says. A
   * component handed the wrong sentence, or an empty one, would pass all of
   * them: the tag line is the only place the folding rule and the
   * leave-it-empty escape hatch are stated at all.
   */
  it("explains both controls, in the words the surface owns", async () => {
    mount([vault()]);
    await waitFor(() => expect(mockTemplates).toHaveBeenCalled());
    expect(screen.getByText(CAPTURE_TEMPLATE_NOTE)).toBeTruthy();
    expect(screen.getByText(CAPTURE_TAG_NOTE)).toBeTruthy();
  });

  it("keeps showing a template the vault no longer has, and says so", async () => {
    mount([vault({ captureTemplate: "templates/gone.md" })]);
    await waitFor(() => expect(mockTemplates).toHaveBeenCalled());

    const select = screen.getByLabelText("Captures start from");
    expect(select).toHaveValue("templates/gone.md");
    await screen.findByText(CAPTURE_TEMPLATE_MISSING);
    expect(within(select).getByText("templates/gone.md — not in this vault")).toBeTruthy();
  });

  /**
   * An empty list from a failed read is not evidence a template is gone, and
   * accusing a perfectly good setting is how a person clears one that works.
   */
  it("does not call a template missing when the list simply failed to load", async () => {
    // `mockRejectedValue` builds its rejected promise the moment it is
    // CONFIGURED, so a rejection nothing ends up calling is an unhandled
    // rejection vitest reports while the test passes. The implementation form
    // defers the throw to the call, where the component's `catch` is waiting.
    mockTemplates.mockImplementation(async () => {
      throw new Error("offline");
    });
    mount([vault({ captureTemplate: "templates/capture.md" })]);
    await waitFor(() => expect(mockTemplates).toHaveBeenCalled());

    const select = await screen.findByLabelText("Captures start from");
    expect(select).toHaveValue("templates/capture.md");
    expect(screen.queryByText(CAPTURE_TEMPLATE_MISSING)).toBeNull();
  });

  // -------------------------------------------------------------------------
  // The consequence, which is the reason this surface exists
  // -------------------------------------------------------------------------

  it("asks Rust what the tag being TYPED would cost, before it is saved", async () => {
    mount([vault()]);
    await waitFor(() => expect(mockImpact).toHaveBeenCalledWith("v1", null));

    fireEvent.change(screen.getByLabelText("Tag every capture with"), {
      target: { value: "capture" },
    });

    await waitFor(() => expect(mockImpact).toHaveBeenCalledWith("v1", "capture"));
  });

  it("renders every space the tag would displace, not only the first", async () => {
    mockImpact.mockResolvedValue([
      "A new note can't satisfy is:untagged, so this note is in the vault but won't appear in Inbox.",
      "A new note can't satisfy is:untagged, so this note is in the vault but won't appear in Unfiled.",
    ]);
    mount([vault({ captureTag: "capture" })]);

    await screen.findByText(CAPTURE_IMPACT_TITLE);
    const items = screen.getAllByRole("listitem");
    expect(items).toHaveLength(2);
    expect(items[0]?.textContent).toContain("Inbox");
    expect(items[1]?.textContent).toContain("Unfiled");
  });

  it("says nothing about consequences when there are none", async () => {
    mount([vault({ captureTag: "capture" })]);
    await waitFor(() => expect(mockImpact).toHaveBeenCalled());
    expect(screen.queryByText(CAPTURE_IMPACT_TITLE)).toBeNull();
  });

  /**
   * keeper could not work out the consequence, so it claims none. An invented
   * sentence about Inbox would be a claim about a query nobody evaluated.
   */
  it("shows no consequence rather than a guessed one when the read fails", async () => {
    mockImpact.mockImplementation(async () => {
      throw new Error("no index yet");
    });
    mount([vault({ captureTag: "capture" })]);
    await waitFor(() => expect(mockImpact).toHaveBeenCalled());
    expect(screen.queryByText(CAPTURE_IMPACT_TITLE)).toBeNull();
  });

  it("asks about no tag at all when the field is emptied", async () => {
    mount([vault({ captureTag: "capture" })]);
    await waitFor(() => expect(mockImpact).toHaveBeenCalledWith("v1", "capture"));

    fireEvent.change(screen.getByLabelText("Tag every capture with"), { target: { value: "  " } });

    await waitFor(() => expect(mockImpact).toHaveBeenLastCalledWith("v1", null));
  });
});
