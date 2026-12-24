/**
 * CodeMirror 6 live collaborative extension (story 6.6, C6-REQ-14):
 * - Remote peer carets with directory names (`aria-hidden="true"` so screen readers stay quiet)
 *   and translucent selection highlights, high-contrast in both light & dark themes.
 * - Incremental UTF-16 splice reporting (`from`, `to`, `insert`) matching Yjs `OffsetKind::Utf16`.
 * - IME / dead-key composition guard (`view.composing`): defers incoming remote text patches until
 *   `compositionend` so IME, dead keys, and Polish diacritics are never broken mid-composition.
 * - Per-client Undo / Redo (`Mod-z`, `Mod-Shift-z`, `Mod-y`) delegated to Rust's `yrs::UndoManager`.
 * - Immediate flush + unfocused presence on blur.
 *
 * Loaded ONLY behind a dynamic `import()` when a file actually enters live mode.
 */
import "./live-cursors.css";
import {
  Annotation,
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
    caret.style.setProperty("--live-peer-caret-light", color.caretLight);
    caret.style.setProperty("--live-peer-caret-dark", color.caretDark);

    const label = document.createElement("span");
    label.className = "live-cursor-label";
    label.setAttribute("aria-hidden", "true");
    label.dataset.testid = "live-remote-label";
    label.style.setProperty("--live-peer-bg-light", color.bgLight);
    label.style.setProperty("--live-peer-fg-light", color.fgLight);
    label.style.setProperty("--live-peer-bg-dark", color.bgDark);
    label.style.setProperty("--live-peer-fg-dark", color.fgDark);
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
            style: `--live-peer-sel-light: ${color.selectionLight}; --live-peer-sel-dark: ${color.selectionDark};`,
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
  /** Applies incoming remote text safely, deferring while IME composition is active. */
  applyRemoteText(view: EditorView, next: string): void;
}

/**
 * Builds the CodeMirror 6 live collaborative extension + controller for one mounted `EditorView`.
 */
export function createLiveCodeMirrorController(
  getBridge: () => LiveEditorBridge | null,
): LiveCodeMirrorController {
  let deferredRemoteText: string | null = null;
  let pendingCompositionSplices: LiveSplice[] = [];

  const applyRemoteText = (view: EditorView, next: string): void => {
    if (view.state.doc.toString() === next) {
      deferredRemoteText = null;
      return;
    }
    if (view.composing) {
      // Never break an in-flight IME or dead-key composition; apply as soon as it ends.
      deferredRemoteText = next;
      return;
    }
    deferredRemoteText = null;
    const prev = view.state.doc.toString();
    const change = minimalTextChange(prev, next);
    if (change === null) return;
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
        const splices: LiveSplice[] = [];
        let offsetShift = 0;
        update.changes.iterChanges((fromA, toA, _fromB, _toB, inserted) => {
          const text = inserted.toString();
          const from = fromA + offsetShift;
          const to = toA + offsetShift;
          splices.push({ from, to, insert: text });
          offsetShift += text.length - (toA - fromA);
        });
        if (splices.length > 0) {
          if (update.view.composing) {
            pendingCompositionSplices.push(...splices);
          } else {
            bridge.onEdit(splices);
          }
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
        if (bridge?.canWrite && pendingCompositionSplices.length > 0) {
          const batch = pendingCompositionSplices;
          pendingCompositionSplices = [];
          bridge.onEdit(batch);
        }
        if (deferredRemoteText !== null) {
          const next = deferredRemoteText;
          deferredRemoteText = null;
          queueMicrotask(() => applyRemoteText(view, next));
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
    setPeers: (view, peers) => {
      view.dispatch({ effects: setRemotePeersEffect.of(peers) });
    },
    applyRemoteText,
  };
}
