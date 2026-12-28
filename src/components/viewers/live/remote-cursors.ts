/**
 * CodeMirror 6 live collaborative extension (story 6.6, C6-REQ-14, review Findings 1–3):
 * - Remote peer carets with directory names (`aria-hidden="true"` so screen readers stay quiet)
 *   and translucent selection highlights, high-contrast in both light & dark themes.
 * - Reports exact CodeMirror `ChangeSet`s into `CollabDocState` (no stale raw offsets).
 * - Applies incoming mapped remote `ChangeSet`s directly with `remoteApplyAnnotation`.
 * - IME / dead-key composition guard (`view.composing`): defers incoming remote `ChangeSet`s
 *   until `compositionend`, then OT-maps deferred remote changes against the finished composition
 *   so BOTH the composed text AND remote edits converge cleanly without losing a single letter.
 * - Per-client Undo / Redo (`Mod-z`, `Mod-Shift-z`, `Mod-y`) delegated to Rust's `yrs::UndoManager`.
 * - Immediate flush + unfocused presence on blur.
 *
 * Loaded ONLY behind a dynamic `import()` when a file actually enters live mode.
 */
import "./live-cursors.css";
import {
  Annotation,
  ChangeSet,
  type Extension,
  Prec,
  type Range,
  StateEffect,
  StateField,
} from "@codemirror/state";
import { Decoration, type DecorationSet, EditorView, keymap, WidgetType } from "@codemirror/view";
import { minimalTextChange } from "../minimal-change";
import { peerColorFor } from "./live-colors";
import type { LiveEditorBridge, LivePeerCursor, LiveSplice } from "./types";

export type { LiveEditorBridge, LivePeerCursor, LiveSplice };

const remoteApplyAnnotation = Annotation.define<boolean>();
export const setRemotePeersEffect = StateEffect.define<readonly LivePeerCursor[]>();

class RemoteCaretWidget extends WidgetType {
  constructor(
    readonly actorId: string,
    readonly displayName: string,
  ) {
    super();
  }

  eq(other: RemoteCaretWidget): boolean {
    return this.actorId === other.actorId && this.displayName === other.displayName;
  }

  toDOM(): HTMLElement {
    const color = peerColorFor(this.actorId);
    const caret = document.createElement("span");
    caret.className = "live-cursor-caret";
    caret.setAttribute("aria-hidden", "true");
    caret.dataset.testid = "live-remote-caret";
    caret.dataset.actorId = this.actorId;
    caret.style.setProperty("--live-peer-caret", color.caret);

    const label = document.createElement("span");
    label.className = "live-cursor-label";
    label.setAttribute("aria-hidden", "true");
    label.dataset.testid = "live-remote-label";
    label.style.setProperty("--live-peer-bg", color.bg);
    label.style.setProperty("--live-peer-fg", color.fg);
    label.textContent = this.displayName;
    caret.appendChild(label);
    return caret;
  }

  ignoreEvent(): boolean {
    return true;
  }
}

function buildPeerDecorations(peers: readonly LivePeerCursor[], docLength: number): DecorationSet {
  const ranges: Range<Decoration>[] = [];
  for (const peer of peers) {
    if (peer.head === null) continue;
    const head = Math.max(0, Math.min(docLength, peer.head));
    const anchor = peer.anchor === null ? head : Math.max(0, Math.min(docLength, peer.anchor));
    const color = peerColorFor(peer.actorId);

    if (anchor !== head) {
      const from = Math.min(anchor, head);
      const to = Math.max(anchor, head);
      ranges.push(
        Decoration.mark({
          class: "live-cursor-selection",
          attributes: {
            "data-testid": "live-remote-selection",
            "data-actor-id": peer.actorId,
            style: `--live-peer-sel: ${color.selection};`,
          },
        }).range(from, to),
      );
    }

    ranges.push(
      Decoration.widget({
        widget: new RemoteCaretWidget(peer.actorId, peer.displayName),
        side: 1,
      }).range(head),
    );
  }
  return Decoration.set(ranges, true);
}

const remotePeersField = StateField.define<{
  peers: readonly LivePeerCursor[];
  decorations: DecorationSet;
}>({
  create() {
    return { peers: [], decorations: Decoration.none };
  },
  update(value, tr) {
    let peers = value.peers;
    let rebuild = tr.docChanged;
    for (const effect of tr.effects) {
      if (effect.is(setRemotePeersEffect)) {
        peers = effect.value;
        rebuild = true;
      }
    }
    if (!rebuild) return value;
    return {
      peers,
      decorations: buildPeerDecorations(peers, tr.state.doc.length),
    };
  },
  provide: (field) => EditorView.decorations.from(field, (value) => value.decorations),
});

export interface LiveCodeMirrorController {
  readonly extension: Extension;
  setPeers(view: EditorView, peers: readonly LivePeerCursor[]): void;
  /** Applies an exact mapped remote `ChangeSet`, deferring & OT-mapping if IME is composing. */
  applyRemoteChange(view: EditorView, change: ChangeSet): void;
  /** Applies incoming remote text safely, deferring while IME composition is active. */
  applyRemoteText(view: EditorView, next: string): void;
  /** Attaches the view to `bridge.subscribeRemoteChange` if provided; returns an unsubscribe fn. */
  attachView(view: EditorView): () => void;
}

/**
 * Builds the CodeMirror 6 live collaborative extension + controller for one mounted `EditorView`.
 */
export function createLiveCodeMirrorController(
  getBridge: () => LiveEditorBridge | null,
): LiveCodeMirrorController {
  let deferredRemoteChange: ChangeSet | null = null;
  let deferredRemoteText: string | null = null;
  let pendingCompositionChange: ChangeSet | null = null;

  const dispatchRemoteChange = (view: EditorView, change: ChangeSet): void => {
    if (change.empty) return;
    if (change.length !== view.state.doc.length) {
      // Defensive guard: only dispatch when length matches the current view doc.
      return;
    }
    const scroller = view.scrollDOM;
    const scrollTop = scroller.scrollTop;
    const scrollLeft = scroller.scrollLeft;
    view.dispatch({
      changes: change,
      annotations: remoteApplyAnnotation.of(true),
    });
    scroller.scrollTop = scrollTop;
    scroller.scrollLeft = scrollLeft;
  };

  const applyRemoteChange = (view: EditorView, change: ChangeSet): void => {
    if (change.empty) return;
    if (view.composing) {
      // Queue remote ChangeSets while IME/dead-key composition is active.
      deferredRemoteChange =
        deferredRemoteChange === null ? change : deferredRemoteChange.compose(change);
      return;
    }
    deferredRemoteText = null;
    dispatchRemoteChange(view, change);
  };

  const applyRemoteText = (view: EditorView, next: string): void => {
    if (view.state.doc.toString() === next) {
      deferredRemoteText = null;
      return;
    }
    if (view.composing) {
      deferredRemoteText = next;
      return;
    }
    deferredRemoteText = null;
    const prev = view.state.doc.toString();
    const change = minimalTextChange(prev, next);
    if (change === null) return;
    dispatchRemoteChange(view, ChangeSet.of(change, prev.length));
  };

  const extension: Extension = [
    remotePeersField,
    Prec.highest(
      keymap.of([
        {
          key: "Mod-z",
          preventDefault: true,
          run: () => {
            const bridge = getBridge();
            if (bridge === null || !bridge.canWrite) return false;
            bridge.onUndo();
            return true;
          },
        },
        {
          key: "Mod-Shift-z",
          preventDefault: true,
          run: () => {
            const bridge = getBridge();
            if (bridge === null || !bridge.canWrite) return false;
            bridge.onRedo();
            return true;
          },
        },
        {
          key: "Mod-y",
          preventDefault: true,
          run: () => {
            const bridge = getBridge();
            if (bridge === null || !bridge.canWrite) return false;
            bridge.onRedo();
            return true;
          },
        },
      ]),
    ),
    EditorView.updateListener.of((update) => {
      const bridge = getBridge();
      if (bridge === null) return;
      const isRemote = update.transactions.some((tr) => tr.annotation(remoteApplyAnnotation));
      if (update.docChanged && !isRemote && bridge.canWrite) {
        if (update.view.composing) {
          bridge.onComposing();
          pendingCompositionChange =
            pendingCompositionChange === null
              ? update.changes
              : pendingCompositionChange.compose(update.changes);
        } else {
          bridge.onEditChange(update.changes);
        }
      }
      if (update.selectionSet || update.focusChanged) {
        if (update.view.hasFocus) {
          const sel = update.state.selection.main;
          bridge.onCursor(sel.anchor, sel.head);
        } else {
          bridge.onCursor(null, null);
        }
      }
    }),
    EditorView.domEventHandlers({
      compositionend: (_event, view) => {
        const bridge = getBridge();
        const localComp = pendingCompositionChange;
        pendingCompositionChange = null;
        const remoteQueued = deferredRemoteChange;
        deferredRemoteChange = null;
        const textQueued = deferredRemoteText;
        deferredRemoteText = null;

        if (localComp !== null && remoteQueued !== null) {
          // Exact OT convergence: CollabDocState already applied `remoteQueued` to D0;
          // EditorView already applied `localComp` to D0.
          const localForCollab = localComp.map(remoteQueued, true);
          const remoteForView = remoteQueued.map(localComp, false);
          if (bridge?.canWrite && !localForCollab.empty) {
            bridge.onEditChange(localForCollab);
          }
          queueMicrotask(() => dispatchRemoteChange(view, remoteForView));
        } else {
          if (localComp !== null && bridge?.canWrite && !localComp.empty) {
            bridge.onEditChange(localComp);
          }
          if (remoteQueued !== null) {
            queueMicrotask(() => dispatchRemoteChange(view, remoteQueued));
          } else if (textQueued !== null) {
            queueMicrotask(() => applyRemoteText(view, textQueued));
          }
        }
        return false;
      },
      blur: () => {
        const bridge = getBridge();
        if (bridge !== null) {
          bridge.onCursor(null, null);
          bridge.onBlur();
        }
        return false;
      },
    }),
  ];

  return {
    extension,
    setPeers(view, peers) {
      view.dispatch({ effects: setRemotePeersEffect.of(peers) });
    },
    applyRemoteChange,
    applyRemoteText,
    attachView(view) {
      const bridge = getBridge();
      if (bridge?.subscribeRemoteChange === undefined) return () => {};
      return bridge.subscribeRemoteChange((change) => {
        applyRemoteChange(view, change);
      });
    },
  };
}
