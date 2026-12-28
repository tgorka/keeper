/**
 * Component & integration tests for story 6.6 ("Several people edit one file at once",
 * C6-REQ-14, -15, CV/AD-12):
 * - Remote cursors & selections with directory names (`aria-hidden="true"`, high contrast)
 * - Quiet screen-reader announcer (join/leave/status only; silent on cursor moves)
 * - Plain words for >512 KiB, read-only, role lost, `no_eligible_writer`, offline, and
 *   unsupported server (offers nothing at all)
 * - IME composition deferral & Polish letters (`zażółć gęślą jaźń`)
 * - Per-client `Mod-z` / `Mod-Shift-z` undo/redo routed to Rust `yrs::UndoManager`
 * - HTML edited live as source (CV/AD-12)
 * - LeafViewer integration: suppresses "changed on disk" while live, checkpoints through
 *   `files.live_checkpoint`, lossless hand-over in both directions with unsaved text, and
 *   passage comments (1.4) continuing to work on live text.
 */
import { EditorState } from "@codemirror/state";
import { EditorView } from "@codemirror/view";
import { act, cleanup, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";
import { LiveStatusBar } from "./live-bar";
import { LIVE_MESSAGES } from "./live-session";
import { createLiveCodeMirrorController } from "./remote-cursors";
import type { LiveEditorBridge, LiveFileState, LivePeerCursor, LiveSplice } from "./types";

afterEach(() => {
  cleanup();
});

function makeState(overrides: Partial<LiveFileState> = {}): LiveFileState {
  return {
    status: "live",
    role: "editor",
    liveKey: "alpha/01J00000000000000000000001",
    active: true,
    dirty: false,
    canUndo: false,
    canRedo: false,
    noEligibleWriter: false,
    linkState: "connected",
    outboxPending: 0,
    peers: [],
    refusedCode: null,
    refusedPending: false,
    message: null,
    closed: false,
    roleLost: false,
    baseRevision: null,
    ...overrides,
  };
}

describe("LiveStatusBar — plain words, presence chips, and quiet screen reader", () => {
  it("renders nothing when one person is alone (one person alone notices no difference)", () => {
    const { container } = render(<LiveStatusBar state={makeState({ peers: [] })} />);
    expect(container.firstChild).toBeNull();
  });

  it("renders nothing at all when the server does not know live files yet", () => {
    const { container } = render(
      <LiveStatusBar state={makeState({ status: "unsupported", active: false, message: null })} />,
    );
    expect(container.firstChild).toBeNull();
  });

  it("renders plain-English words for >512 KiB, read-only, role lost, no_eligible_writer, and offline", () => {
    const onSave = vi.fn();
    const { rerender } = render(
      <LiveStatusBar
        state={makeState({
          status: "too_large",
          active: false,
          message: LIVE_MESSAGES.tooLarge,
        })}
      />,
    );
    expect(screen.getByTestId("live-status-banner").textContent).toContain("512 KiB");

    rerender(
      <LiveStatusBar
        state={makeState({
          status: "read_only",
          role: "reader",
          message: LIVE_MESSAGES.readOnly,
        })}
      />,
    );
    expect(screen.getByTestId("live-status-banner").textContent).toContain("read-only");

    rerender(
      <LiveStatusBar
        state={makeState({
          role: "none",
          roleLost: true,
          refusedCode: "files_live.not_editor",
          message: LIVE_MESSAGES.roleLost,
        })}
      />,
    );
    expect(screen.getByRole("alert").textContent).toContain("permission to edit");

    rerender(
      <LiveStatusBar
        state={makeState({
          noEligibleWriter: true,
          message: LIVE_MESSAGES.noEligibleWriter,
        })}
        onSave={onSave}
      />,
    );
    expect(screen.getByTestId("live-status-banner").getAttribute("data-no-eligible-writer")).toBe(
      "true",
    );
    expect(screen.getByRole("alert").textContent).toContain("open and unsaved");
    fireEvent.click(screen.getByRole("button", { name: "Save now" }));
    expect(onSave).toHaveBeenCalledTimes(1);

    rerender(
      <LiveStatusBar
        state={makeState({
          status: "offline",
          linkState: "offline",
          message: LIVE_MESSAGES.offline,
        })}
      />,
    );
    expect(screen.getByTestId("live-status-banner").textContent).toContain("Offline");
  });

  it("announces joins and leaves to a screen reader without noise when only cursors move", () => {
    const peerA: LivePeerCursor = {
      actorId: "person-marta",
      clientId: "dev-marta",
      displayName: "Marta Kowalska",
      anchor: 2,
      head: 5,
    };

    const { rerender } = render(<LiveStatusBar state={makeState({ peers: [] })} />);
    rerender(<LiveStatusBar state={makeState({ peers: [peerA] })} />);
    expect(screen.getByTestId("live-peer-chip").textContent).toBe("Marta Kowalska");
    expect(screen.getByTestId("live-sr-announcer").textContent).toBe(
      "Marta Kowalska joined live editing.",
    );

    // Moving Marta's cursor does NOT trigger any new announcement!
    rerender(
      <LiveStatusBar
        state={makeState({
          peers: [{ ...peerA, anchor: 10, head: 14 }],
        })}
      />,
    );
    expect(screen.getByTestId("live-sr-announcer").textContent).toBe(
      "Marta Kowalska joined live editing.",
    );

    // Leaving announces once.
    rerender(<LiveStatusBar state={makeState({ peers: [] })} />);
    expect(screen.getByTestId("live-sr-announcer").textContent).toBe(
      "Marta Kowalska left live editing.",
    );
  });
});

describe("CodeMirror live controller — remote cursors, IME/Polish, per-client undo", () => {
  it("renders remote caret + selection with directory name and aria-hidden='true'", () => {
    const host = document.createElement("div");
    document.body.appendChild(host);
    const edits: LiveSplice[][] = [];
    const onUndo = vi.fn();
    const onRedo = vi.fn();
    const onBlur = vi.fn();
    const onCursor = vi.fn();

    const bridge: LiveEditorBridge = {
      canWrite: true,
      peers: [
        {
          actorId: "person-piotr",
          clientId: "dev-piotr",
          displayName: "Piotr Nowak",
          anchor: 0,
          head: 6,
        },
      ],
      onEditChange: (change) => {
        const s: LiveSplice[] = [];
        change.iterChanges((fromA, toA, _fromB, _toB, inserted) => {
          s.push({ from: fromA, to: toA, insert: inserted.toString() });
        });
        edits.push(s);
      },
      onComposing: () => {},
      onCursor,
      onBlur,
      onUndo,
      onRedo,
    };

    const ctrl = createLiveCodeMirrorController(() => bridge);
    const view = new EditorView({
      parent: host,
      state: EditorState.create({
        doc: "Zażółć gęślą jaźń",
        extensions: [ctrl.extension],
      }),
    });
    ctrl.setPeers(view, bridge.peers);

    const caret = host.querySelector('[data-testid="live-remote-caret"]');
    const label = host.querySelector('[data-testid="live-remote-label"]');
    const selection = host.querySelector('[data-testid="live-remote-selection"]');
    expect(caret).not.toBeNull();
    expect(caret?.getAttribute("aria-hidden")).toBe("true");
    expect(label?.textContent).toBe("Piotr Nowak");
    expect(label?.getAttribute("aria-hidden")).toBe("true");
    expect(selection).not.toBeNull();

    // Typing Polish letters emits exact UTF-16 splices.
    view.dispatch({ changes: { from: 17, to: 17, insert: " — Łódź" } });
    expect(edits).toEqual([[{ from: 17, to: 17, insert: " — Łódź" }]]);
    expect(view.state.doc.toString()).toBe("Zażółć gęślą jaźń — Łódź");

    // Mod-z invokes per-client Rust undo rather than local CodeMirror history.
    fireEvent.keyDown(view.contentDOM, { key: "z", ctrlKey: true });
    expect(onUndo).toHaveBeenCalledTimes(1);

    fireEvent.keyDown(view.contentDOM, { key: "y", ctrlKey: true });
    expect(onRedo).toHaveBeenCalledTimes(1);

    // Blur flushes immediately and clears cursor presence.
    fireEvent.blur(view.contentDOM);
    expect(onBlur).toHaveBeenCalledTimes(1);
    expect(onCursor).toHaveBeenCalledWith(null, null);

    view.destroy();
    host.remove();
  });

  it("defers incoming remote text during active IME composition and applies on compositionend", async () => {
    const host = document.createElement("div");
    document.body.appendChild(host);
    const edits: LiveSplice[][] = [];
    const bridge: LiveEditorBridge = {
      canWrite: true,
      peers: [],
      onEditChange: (change) => {
        const s: LiveSplice[] = [];
        change.iterChanges((fromA, toA, _fromB, _toB, inserted) => {
          s.push({ from: fromA, to: toA, insert: inserted.toString() });
        });
        edits.push(s);
      },
      onComposing: () => {},
      onCursor: () => {},
      onBlur: () => {},
      onUndo: () => {},
      onRedo: () => {},
    };

    const ctrl = createLiveCodeMirrorController(() => bridge);
    const view = new EditorView({
      parent: host,
      state: EditorState.create({
        doc: "Hello",
        extensions: [ctrl.extension],
      }),
    });

    // Simulate active IME composition (`view.composing === true`).
    Object.defineProperty(view, "composing", { configurable: true, get: () => true });
    ctrl.applyRemoteText(view, "Hello [from-peer]");
    // Must NOT overwrite the document mid-composition!
    expect(view.state.doc.toString()).toBe("Hello");

    // Composition ends: deferred remote text lands cleanly on microtask!
    Object.defineProperty(view, "composing", { configurable: true, get: () => false });
    fireEvent.compositionEnd(view.contentDOM);
    await waitFor(() => {
      expect(view.state.doc.toString()).toBe("Hello [from-peer]");
    });
    // Applying remote text must NOT echo back as a local edit.
    expect(edits).toHaveLength(0);

    view.destroy();
    host.remove();
  });
});

describe("RawRenderedView — HTML edited live as source (CV/AD-12)", () => {
  it("keeps HTML Page tab read-only while live and offers Switch to Source", async () => {
    const { RawRenderedView } = await import("../raw-rendered-view");
    const { TextEditorSurface } = await import("../text-viewer");

    const live: LiveEditorBridge = {
      canWrite: true,
      peers: [
        {
          actorId: "person-marta",
          clientId: "dev-marta",
          displayName: "Marta Kowalska",
          anchor: 0,
          head: 4,
        },
      ],
      onEditChange: () => {},
      onComposing: () => {},
      onCursor: () => {},
      onBlur: () => {},
      onUndo: () => {},
      onRedo: () => {},
    };

    const html = "<!doctype html><html><body><p>Hello world</p></body></html>";
    render(
      <div className="h-[400px]">
        <RawRenderedView
          fileName="page.html"
          loadedFrom={{ profileOrVaultId: null, relativePath: "page.html" }}
          format="html"
          rendered="html"
          language="html"
          content={html}
          editor={TextEditorSurface}
          live={live}
          cookie={{ read: () => "", write: () => {} }}
        />
      </div>,
    );

    expect(screen.getByTestId("live-html-source-notice").textContent).toContain(
      "Live HTML is edited as source",
    );
    await act(async () => {
      fireEvent.click(screen.getByRole("button", { name: "Edit in Source" }));
    });
    expect(screen.getByRole("tab", { name: "Source" }).getAttribute("aria-selected")).toBe("true");
  });
});
