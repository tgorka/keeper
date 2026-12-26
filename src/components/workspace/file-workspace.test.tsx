import { fireEvent, render, screen } from "@testing-library/react";
import { useState } from "react";
import { afterEach, beforeEach, describe, expect, it } from "vitest";
import { platformStore } from "@/lib/stores/platform";
import { FileWorkspace } from "./file-workspace";
import {
  DEFAULT_ASIDE_WIDTH,
  KEYBOARD_RESIZE_LARGE_STEP,
  KEYBOARD_RESIZE_STEP,
  MIN_ASIDE_WIDTH,
  resetWorkspacePrefsForTest,
} from "./workspace-prefs";

const originalInnerWidth = window.innerWidth;

function setWindowWidth(width: number) {
  Object.defineProperty(window, "innerWidth", {
    configurable: true,
    writable: true,
    value: width,
  });
  fireEvent(window, new Event("resize"));
}

beforeEach(() => {
  resetWorkspacePrefsForTest();
  setWindowWidth(1280);
  platformStore.setState({ desktop: null });
});

afterEach(() => {
  resetWorkspacePrefsForTest();
  setWindowWidth(originalInnerWidth);
  platformStore.setState({ desktop: null });
});

describe("FileWorkspace (stories 1.3 & 1.5, C1-REQ-16, C1-REQ-19, CV/AD-8)", () => {
  it("renders a full-frame region with no aside slot when no chat panel is docked", () => {
    render(
      <FileWorkspace label="Harbor walk">
        <div>File contents</div>
      </FileWorkspace>,
    );
    const workspace = screen.getByRole("region", { name: "Harbor walk" });
    expect(workspace).toHaveAttribute("data-slot", "file-workspace");
    expect(workspace).not.toHaveAttribute("data-has-aside");
    expect(workspace.querySelector('[data-slot="file-workspace-main"]')).toHaveTextContent(
      "File contents",
    );
    expect(workspace.querySelector('[data-slot="file-workspace-aside"]')).toBeNull();
  });

  it("shows only one quiet line and opens no panel when no companion is available", () => {
    render(
      <FileWorkspace
        label="Harbor walk"
        aside={null}
        asideQuiet={<span>Connect T3 Code in Settings › Companion to talk beside this file.</span>}
      >
        <div>File contents</div>
      </FileWorkspace>,
    );
    const workspace = screen.getByTestId("file-workspace");
    expect(workspace.querySelector('[data-slot="file-workspace-aside"]')).toBeNull();
    expect(screen.queryByRole("separator")).toBeNull();
    expect(screen.getByRole("note")).toHaveTextContent(/Settings › Companion/);
  });

  it("renders the right-hand docked aside slot beside the file pane", () => {
    render(
      <FileWorkspace label="Harbor walk" aside={<aside aria-label="Chat">Docked chat</aside>}>
        <div>File contents</div>
      </FileWorkspace>,
    );
    const workspace = screen.getByTestId("file-workspace");
    expect(workspace).toHaveAttribute("data-layout", "wide");
    expect(workspace).toHaveAttribute("data-has-aside", "");
    expect(workspace.querySelector('[data-slot="file-workspace-main"]')).toHaveTextContent(
      "File contents",
    );
    expect(workspace.querySelector('[data-slot="file-workspace-aside"]')).toHaveTextContent(
      "Docked chat",
    );
  });

  it("resizes the docked aside with mouse drag and keyboard and remembers width per device", () => {
    const { unmount } = render(
      <FileWorkspace label="Harbor walk" aside={<div>Docked chat</div>}>
        <div>File contents</div>
      </FileWorkspace>,
    );
    const separator = screen.getByRole("separator", { name: "Resize Conversation panel" });
    expect(separator).toHaveAttribute("aria-valuenow", String(DEFAULT_ASIDE_WIDTH));

    // Keyboard resize: ArrowLeft widens the right-hand aside, ArrowRight narrows it.
    fireEvent.keyDown(separator, { key: "ArrowLeft" });
    expect(separator).toHaveAttribute(
      "aria-valuenow",
      String(DEFAULT_ASIDE_WIDTH + KEYBOARD_RESIZE_STEP),
    );
    fireEvent.keyDown(separator, { key: "ArrowLeft", shiftKey: true });
    const afterKeyboard = DEFAULT_ASIDE_WIDTH + KEYBOARD_RESIZE_STEP + KEYBOARD_RESIZE_LARGE_STEP;
    expect(separator).toHaveAttribute("aria-valuenow", String(afterKeyboard));
    fireEvent.keyDown(separator, { key: "Home" });
    expect(separator).toHaveAttribute("aria-valuenow", String(MIN_ASIDE_WIDTH));

    // Mouse drag left by 100px widens the right-hand aside by 100px.
    fireEvent.mouseDown(separator, { button: 0, clientX: 800 });
    fireEvent.mouseMove(window, { clientX: 700 });
    fireEvent.mouseUp(window);
    const afterDrag = MIN_ASIDE_WIDTH + 100;
    expect(separator).toHaveAttribute("aria-valuenow", String(afterDrag));

    // Remounting remembers the device width.
    unmount();
    render(
      <FileWorkspace label="Harbor walk" aside={<div>Docked chat</div>}>
        <div>File contents</div>
      </FileWorkspace>,
    );
    expect(screen.getByRole("separator", { name: "Resize Conversation panel" })).toHaveAttribute(
      "aria-valuenow",
      String(afterDrag),
    );
  });

  it("folds and unfolds with one key (and shows the shortcut) and remembers folded state", () => {
    const { unmount } = render(
      <FileWorkspace label="Harbor walk" aside={<div>Docked chat</div>}>
        <div>File contents</div>
      </FileWorkspace>,
    );
    const foldBtn = screen.getByTestId("file-workspace-fold");
    expect(foldBtn).toHaveTextContent("⌘\\");

    // Press Meta+\ to fold.
    fireEvent.keyDown(window, { key: "\\", code: "Backslash", metaKey: true });
    expect(screen.getByTestId("file-workspace")).toHaveAttribute("data-aside-folded", "true");
    expect(screen.queryByRole("separator")).toBeNull();
    const unfoldBtn = screen.getByTestId("file-workspace-unfold");
    expect(unfoldBtn).toHaveTextContent("⌘\\");

    // Remount remembers folded state.
    unmount();
    render(
      <FileWorkspace label="Harbor walk" aside={<div>Docked chat</div>}>
        <div>File contents</div>
      </FileWorkspace>,
    );
    expect(screen.getByTestId("file-workspace")).toHaveAttribute("data-aside-folded", "true");

    // Press Ctrl+\ to unfold back.
    fireEvent.keyDown(window, { key: "\\", code: "Backslash", ctrlKey: true });
    expect(screen.getByTestId("file-workspace")).toHaveAttribute("data-aside-folded", "false");
    expect(screen.getByRole("separator")).toBeInTheDocument();
  });

  it("shows Alt \\ on Linux chord builds and toggles on Alt+\\", () => {
    platformStore.setState({
      desktop: {
        os: "linux",
        chord: "linux",
        hotkeyAvailable: false,
        hotkeyReason: null,
        recordingSupported: false,
      } as never,
    });
    render(
      <FileWorkspace label="Harbor walk" aside={<div>Docked chat</div>}>
        <div>File contents</div>
      </FileWorkspace>,
    );
    expect(screen.getByTestId("file-workspace-fold")).toHaveTextContent("Alt \\");
    fireEvent.keyDown(window, { key: "\\", code: "Backslash", altKey: true });
    expect(screen.getByTestId("file-workspace")).toHaveAttribute("data-aside-folded", "true");
  });

  it("switches between file and chat on narrow windows while keeping both mounted with state (C1-REQ-19)", () => {
    setWindowWidth(700);

    function StatefulPair() {
      const [fileNote, setFileNote] = useState("Unsaved file edit");
      const [chatDraft, setChatDraft] = useState("Draft question");
      return (
        <FileWorkspace
          label="Harbor walk"
          aside={
            <textarea
              aria-label="Chat draft"
              value={chatDraft}
              onChange={(e) => setChatDraft(e.target.value)}
            />
          }
        >
          <textarea
            aria-label="File editor"
            value={fileNote}
            onChange={(e) => setFileNote(e.target.value)}
          />
        </FileWorkspace>
      );
    }

    render(<StatefulPair />);
    const workspace = screen.getByTestId("file-workspace");
    expect(workspace).toHaveAttribute("data-layout", "narrow");

    const fileTab = screen.getByRole("tab", { name: "File" });
    const chatTab = screen.getByRole("tab", { name: /Chat/ });
    expect(fileTab).toHaveAttribute("aria-selected", "true");
    expect(chatTab).toHaveAttribute("aria-selected", "false");

    // Edit file state, then switch to Chat.
    const fileInput = screen.getByLabelText("File editor");
    fireEvent.change(fileInput, { target: { value: "Edited while narrow" } });

    fireEvent.click(chatTab);
    expect(chatTab).toHaveAttribute("aria-selected", "true");
    expect(workspace.querySelector('[data-slot="file-workspace-main"]')).toHaveAttribute(
      "aria-hidden",
      "true",
    );
    expect(workspace.querySelector('[data-slot="file-workspace-aside"]')).not.toHaveAttribute(
      "aria-hidden",
      "true",
    );

    // Edit chat draft, then switch back to File.
    const chatInput = screen.getByLabelText("Chat draft");
    fireEvent.change(chatInput, { target: { value: "Updated chat draft" } });

    fireEvent.click(fileTab);
    expect(screen.getByLabelText("File editor")).toHaveValue("Edited while narrow");

    // Switch back to Chat via keyboard shortcut: chat state is still intact.
    fireEvent.keyDown(window, { key: "\\", code: "Backslash", metaKey: true });
    expect(screen.getByLabelText("Chat draft")).toHaveValue("Updated chat draft");
  });

  it("clears data-has-aside while the docked aside is held away", () => {
    render(
      <FileWorkspace label="Harbor walk" aside={<div>Docked chat</div>} asideAway>
        <div>File contents</div>
      </FileWorkspace>,
    );
    expect(screen.getByTestId("file-workspace")).not.toHaveAttribute("data-has-aside");
  });

  it("ignores the fold shortcut under a dialog or inside an inert ancestor", () => {
    const view = render(
      <>
        <FileWorkspace label="Harbor walk" aside={<div>Docked chat</div>}>
          <div>File contents</div>
        </FileWorkspace>
        <div role="dialog" aria-label="Confirm" />
      </>,
    );
    fireEvent.keyDown(window, { key: "\\", code: "Backslash", metaKey: true });
    expect(screen.getByTestId("file-workspace")).toHaveAttribute("data-aside-folded", "false");

    view.rerender(
      <div inert>
        <FileWorkspace label="Harbor walk" aside={<div>Docked chat</div>}>
          <div>File contents</div>
        </FileWorkspace>
      </div>,
    );
    fireEvent.keyDown(window, { key: "\\", code: "Backslash", metaKey: true });
    expect(screen.getByTestId("file-workspace")).toHaveAttribute("data-aside-folded", "false");
  });

  it("still toggles from outside the workspace when map Ask/Talk sits under an inert or hidden map", () => {
    render(
      <>
        <div inert aria-hidden="true">
          <div className="journey-ask" />
        </div>
        <button type="button">File bar</button>
        <FileWorkspace label="Harbor walk" aside={<div>Docked chat</div>}>
          <div>File contents</div>
        </FileWorkspace>
      </>,
    );
    const bar = screen.getByRole("button", { name: "File bar" });
    fireEvent.keyDown(bar, { key: "\\", code: "Backslash", metaKey: true });
    expect(screen.getByTestId("file-workspace")).toHaveAttribute("data-aside-folded", "true");
  });
});
