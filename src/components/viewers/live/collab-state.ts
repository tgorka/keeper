/**
 * Pure CodeMirror collab-style OT bookkeeping between the editor view and the Rust live core
 * (story 6.6, C6-REQ-14, review Findings 1–3).
 *
 * Zero DOM dependencies: directly drives `LiveFileSession` + `remote-cursors.ts` in production
 * AND is hammered by thousands of randomized interleavings in `collab-property.test.ts`.
 *
 * Invariants maintained after every transition:
 * - `shadow` is the exact text confirmed by the core at `shadowVersion`.
 * - At most ONE edit batch (`inFlight`) is ever in flight to the core, based on `shadow`
 *   (`inFlight.length === shadow.length`).
 * - `unsent` holds all local edits not yet sent (`unsent.length === (inFlight ?? shadow).newLength`).
 * - `viewText() === unsent.apply(inFlight ? inFlight.apply(shadow) : shadow)`.
 */
import { ChangeSet, type ChangeSpec, Text } from "@codemirror/state";
import type { PassageComment } from "@/lib/viewers/comment-types";
import { minimalTextChange } from "../minimal-change";
import type { LivePeerCursor, LiveSplice } from "./types";

function isHighSurrogate(code: number): boolean {
  return code >= 0xd800 && code <= 0xdbff;
}

function isLowSurrogate(code: number): boolean {
  return code >= 0xdc00 && code <= 0xdfff;
}

function textFromString(s: string): Text {
  // Split ONLY on "\n" matching `EditorState.lineSeparator.of("\n")` in `text-editor-host.ts`
  // and `markdown-preview.ts`, preserving "\r" bytes verbatim.
  return Text.of(s.split("\n"));
}

/**
 * Splits a string into `\n`-terminated lines (preserving `\r` verbatim).
 */
function splitLines(s: string): string[] {
  if (s.length === 0) return [];
  const out: string[] = [];
  let start = 0;
  for (let i = 0; i < s.length; i += 1) {
    if (s.charCodeAt(i) === 10) {
      out.push(s.slice(start, i + 1));
      start = i + 1;
    }
  }
  if (start < s.length) {
    out.push(s.slice(start));
  }
  return out;
}

type LineOp = { kind: "eq" | "del" | "ins"; text: string };

const MAX_MYERS_D = 128;

/**
 * Bounded Myers diff over lines (mirrors Rust's `myers_diff_lines` in `live_editor.rs`), returning
 * `null` when edit distance exceeds `MAX_MYERS_D` so callers fall back cleanly to minimal span.
 */
function myersDiffLines(a: readonly string[], b: readonly string[]): LineOp[] | null {
  const n = a.length;
  const m = b.length;
  const maxD = Math.min(n + m, MAX_MYERS_D);
  const offset = maxD;
  const v = new Int32Array(2 * maxD + 1);
  const trace: Int32Array[] = [];

  for (let d = 0; d <= maxD; d += 1) {
    trace.push(v.slice());
    for (let k = -d; k <= d; k += 2) {
      let x: number;
      if (k === -d || (k !== d && v[offset + k - 1] < v[offset + k + 1])) {
        x = v[offset + k + 1];
      } else {
        x = v[offset + k - 1] + 1;
      }
      let y = x - k;
      while (x < n && y < m && a[x] === b[y]) {
        x += 1;
        y += 1;
      }
      v[offset + k] = x;
      if (x >= n && y >= m) {
        const ops: LineOp[] = [];
        let cx = n;
        let cy = m;
        for (let step = d; step > 0; step -= 1) {
          const prev = trace[step];
          const ck = cx - cy;
          const prevK =
            ck === -step || (ck !== step && prev[offset + ck - 1] < prev[offset + ck + 1])
              ? ck + 1
              : ck - 1;
          const prevX = prev[offset + prevK];
          const prevY = prevX - prevK;
          while (cx > prevX && cy > prevY) {
            ops.push({ kind: "eq", text: a[cx - 1] });
            cx -= 1;
            cy -= 1;
          }
          if (cx === prevX) {
            ops.push({ kind: "ins", text: b[cy - 1] });
            cy -= 1;
          } else {
            ops.push({ kind: "del", text: a[cx - 1] });
            cx -= 1;
          }
        }
        while (cx > 0 && cy > 0) {
          ops.push({ kind: "eq", text: a[cx - 1] });
          cx -= 1;
          cy -= 1;
        }
        ops.reverse();
        return ops;
      }
    }
  }
  return null;
}

/**
 * Bounded character-level Myers diff over two strings (surrogate-safe) so two disjoint edits on
 * the SAME line never collapse into one giant delete+insert spanning untouched middle characters.
 */
function myersDiffChars(a: string, b: string, baseOffset: number): ChangeSpec[] | null {
  const n = a.length;
  const m = b.length;
  if (n + m > 2048) return null;
  const maxD = Math.min(n + m, 256);
  const offset = maxD;
  const v = new Int32Array(2 * maxD + 1);
  const trace: Int32Array[] = [];

  for (let d = 0; d <= maxD; d += 1) {
    trace.push(v.slice());
    for (let k = -d; k <= d; k += 2) {
      let x: number;
      if (k === -d || (k !== d && v[offset + k - 1] < v[offset + k + 1])) {
        x = v[offset + k + 1];
      } else {
        x = v[offset + k - 1] + 1;
      }
      let y = x - k;
      while (x < n && y < m && a.charCodeAt(x) === b.charCodeAt(y)) {
        x += 1;
        y += 1;
      }
      v[offset + k] = x;
      if (x >= n && y >= m) {
        const ops: Array<{ kind: "eq" | "del" | "ins"; ch: number }> = [];
        let cx = n;
        let cy = m;
        for (let step = d; step > 0; step -= 1) {
          const prev = trace[step];
          const ck = cx - cy;
          const prevK =
            ck === -step || (ck !== step && prev[offset + ck - 1] < prev[offset + ck + 1])
              ? ck + 1
              : ck - 1;
          const prevX = prev[offset + prevK];
          const prevY = prevX - prevK;
          while (cx > prevX && cy > prevY) {
            ops.push({ kind: "eq", ch: a.charCodeAt(cx - 1) });
            cx -= 1;
            cy -= 1;
          }
          if (cx === prevX) {
            ops.push({ kind: "ins", ch: b.charCodeAt(cy - 1) });
            cy -= 1;
          } else {
            ops.push({ kind: "del", ch: a.charCodeAt(cx - 1) });
            cx -= 1;
          }
        }
        while (cx > 0 && cy > 0) {
          ops.push({ kind: "eq", ch: a.charCodeAt(cx - 1) });
          cx -= 1;
          cy -= 1;
        }
        ops.reverse();

        // Coalesce contiguous del/ins runs into ChangeSpecs.
        const specs: ChangeSpec[] = [];
        let pos = 0;
        let idx = 0;
        while (idx < ops.length) {
          if (ops[idx].kind === "eq") {
            pos += 1;
            idx += 1;
            continue;
          }
          let delLen = 0;
          let ins = "";
          while (idx < ops.length && ops[idx].kind !== "eq") {
            if (ops[idx].kind === "del") {
              delLen += 1;
            } else {
              ins += String.fromCharCode(ops[idx].ch);
            }
            idx += 1;
          }
          // Reject surrogate splits cleanly by falling back to caller's single span.
          if (
            (pos > 0 &&
              pos < n &&
              isHighSurrogate(a.charCodeAt(pos - 1)) &&
              isLowSurrogate(a.charCodeAt(pos))) ||
            (pos + delLen > 0 &&
              pos + delLen < n &&
              isHighSurrogate(a.charCodeAt(pos + delLen - 1)) &&
              isLowSurrogate(a.charCodeAt(pos + delLen)))
          ) {
            return null;
          }
          specs.push({ from: baseOffset + pos, to: baseOffset + pos + delLen, insert: ins });
          pos += delLen;
        }
        return specs;
      }
    }
  }
  return null;
}

/**
 * Computes a fine-grained, UTF-16 surrogate-safe CodeMirror `ChangeSet` turning `prev` into `next`.
 * Uses Myers line diff + bounded character-level Myers refinement so concurrent edits on separate
 * lines OR at separate positions on the same line map independently without duplicating middle text.
 */
export function changeSetBetweenStrings(prev: string, next: string): ChangeSet {
  if (prev === next) {
    return ChangeSet.empty(prev.length);
  }
  const single = minimalTextChange(prev, next);
  if (single === null) {
    return ChangeSet.empty(prev.length);
  }

  const prevMid = prev.slice(single.from, single.to);
  const nextMid = single.insert;
  if (prevMid.length === 0 || nextMid.length === 0) {
    return ChangeSet.of(single, prev.length);
  }

  const prevLines = splitLines(prevMid);
  const nextLines = splitLines(nextMid);
  if (prevLines.length <= 1 && nextLines.length <= 1) {
    const charSpecs = myersDiffChars(prevMid, nextMid, single.from);
    if (charSpecs !== null) {
      return charSpecs.length === 0
        ? ChangeSet.empty(prev.length)
        : ChangeSet.of(charSpecs, prev.length);
    }
    return ChangeSet.of(single, prev.length);
  }

  const lineOps = myersDiffLines(prevLines, nextLines);
  if (lineOps === null) {
    return ChangeSet.of(single, prev.length);
  }

  const specs: ChangeSpec[] = [];
  let pos = single.from;
  let i = 0;
  while (i < lineOps.length) {
    if (lineOps[i].kind === "eq") {
      pos += lineOps[i].text.length;
      i += 1;
      continue;
    }
    let delBuf = "";
    let insBuf = "";
    while (i < lineOps.length && lineOps[i].kind !== "eq") {
      if (lineOps[i].kind === "del") {
        delBuf += lineOps[i].text;
      } else {
        insBuf += lineOps[i].text;
      }
      i += 1;
    }
    const charSpecs = myersDiffChars(delBuf, insBuf, pos);
    if (charSpecs !== null) {
      specs.push(...charSpecs);
    } else {
      const refined = minimalTextChange(delBuf, insBuf);
      if (refined !== null) {
        let from = pos + refined.from;
        let to = pos + refined.to;
        if (
          from > 0 &&
          isHighSurrogate(prev.charCodeAt(from - 1)) &&
          isLowSurrogate(prev.charCodeAt(from))
        ) {
          from -= 1;
        }
        if (
          to > from &&
          to < prev.length &&
          isHighSurrogate(prev.charCodeAt(to - 1)) &&
          isLowSurrogate(prev.charCodeAt(to))
        ) {
          to += 1;
        }
        specs.push({
          from,
          to,
          insert:
            prev.slice(from, pos + refined.from) +
            refined.insert +
            prev.slice(pos + refined.to, to),
        });
      }
    }
    pos += delBuf.length;
  }

  return specs.length === 0 ? ChangeSet.empty(prev.length) : ChangeSet.of(specs, prev.length);
}

/**
 * Extracts sequential UTF-16 `LiveSplice[]` from a CodeMirror `ChangeSet`, ready for Rust's
 * `files.live_edit` (`apply_local_splices`).
 */
export function changeSetToSplices(change: ChangeSet): LiveSplice[] {
  const splices: LiveSplice[] = [];
  let offsetShift = 0;
  change.iterChanges((fromA, toA, _fromB, _toB, inserted) => {
    const insert = inserted.toString();
    const from = fromA + offsetShift;
    const to = toA + offsetShift;
    splices.push({ from, to, insert });
    offsetShift += insert.length - (toA - fromA);
  });
  return splices;
}

/**
 * Applies sequential `LiveSplice[]` to a CodeMirror `Text` document, returning the combined
 * `ChangeSet` (used when building changes from discrete splice lists).
 */
export function splicesToChangeSet(docLength: number, splices: readonly LiveSplice[]): ChangeSet {
  let acc = ChangeSet.empty(docLength);
  for (const s of splices) {
    const step = ChangeSet.of({ from: s.from, to: s.to, insert: s.insert }, acc.newLength);
    acc = acc.compose(step);
  }
  return acc;
}

export interface InFlightBatch {
  readonly editId: number;
  readonly baseVersion: number;
  readonly splices: readonly LiveSplice[];
}

/** How the change between two whole texts is told: letter by letter unless a host knows better. */
export type TextDiff = (prev: string, next: string) => ChangeSet;

export class CollabDocState {
  private readonly diff: TextDiff;
  /** Told each time `shadow` becomes another text: whoever keeps places in it moves them along. */
  onShadowChange: ((change: ChangeSet) => void) | null = null;
  private _shadow: Text;
  private _shadowVersion: number;
  private _lastAppliedEditId: number;
  private _inFlight: ChangeSet | null = null;
  private _inFlightEditId: number | null = null;
  private _inFlightBaseVersion: number | null = null;
  private _unsent: ChangeSet;
  private _refusedPending = false;

  constructor(
    initialText: string,
    initialVersion: number,
    initialEditId = 0,
    diff: TextDiff = changeSetBetweenStrings,
  ) {
    this.diff = diff;
    this._shadow = textFromString(initialText);
    this._shadowVersion = initialVersion;
    this._lastAppliedEditId = initialEditId;
    this._unsent = ChangeSet.empty(this._shadow.length);
  }

  /**
   * Reconciles letters typed while `files.live_join` was in flight (Finding 3):
   * maps `(typedBase -> currentViewText)` over `(typedBase -> serverText)` so neither local
   * keystrokes typed during join nor peer edits already on the server are lost.
   */
  static fromJoin(
    typedBase: string,
    currentViewText: string,
    serverText: string,
    serverVersion: number,
    serverLastEditId = 0,
    diff: TextDiff = changeSetBetweenStrings,
  ): { state: CollabDocState; viewChange: ChangeSet | null } {
    const state = new CollabDocState(serverText, serverVersion, serverLastEditId, diff);
    if (typedBase === currentViewText) {
      const viewChange = diff(currentViewText, serverText);
      return { state, viewChange: viewChange.empty ? null : viewChange };
    }
    const remoteFromBase = diff(typedBase, serverText);
    const localDuringJoin = diff(typedBase, currentViewText);
    const mappedLocal = localDuringJoin.map(remoteFromBase, true);
    const viewChange = remoteFromBase.map(localDuringJoin, false);
    state._unsent = mappedLocal;
    return { state, viewChange: viewChange.empty ? null : viewChange };
  }

  get shadow(): Text {
    return this._shadow;
  }

  get shadowString(): string {
    return this._shadow.toString();
  }

  get shadowVersion(): number {
    return this._shadowVersion;
  }

  get lastAppliedEditId(): number {
    return this._lastAppliedEditId;
  }

  get hasInFlight(): boolean {
    return this._inFlight !== null;
  }

  get hasUnsent(): boolean {
    return !this._unsent.empty;
  }

  get hasLocalPending(): boolean {
    return this._inFlight !== null || !this._unsent.empty;
  }

  get refusedPending(): boolean {
    return this._refusedPending;
  }

  /** Expected editor document text: `apply(apply(shadow, inFlight), unsent)`. */
  viewText(): Text {
    const afterInFlight =
      this._inFlight !== null ? this._inFlight.apply(this._shadow) : this._shadow;
    return this._unsent.apply(afterInFlight);
  }

  viewString(): string {
    return this.viewText().toString();
  }

  /** Records a local editor transaction `ChangeSet` into `unsent`. */
  recordLocalChange(change: ChangeSet): void {
    if (change.empty) return;
    this._unsent = this._unsent.compose(change);
    this._refusedPending = false;
  }

  /** Records local splices into `unsent` (convenience wrapper over `recordLocalChange`). */
  recordLocalSplices(splices: readonly LiveSplice[]): void {
    if (splices.length === 0) return;
    const change = splicesToChangeSet(this._unsent.newLength, splices);
    this.recordLocalChange(change);
  }

  /**
   * Promotes `unsent` into `inFlight` if no call is already in flight and we are not paused on a
   * hard refusal. Returns the exact `baseVersion`, `editId`, and UTF-16 `splices` to send.
   */
  takeNextInFlight(nextEditId: number): InFlightBatch | null {
    if (this._inFlight !== null || this._unsent.empty || this._refusedPending) {
      return null;
    }
    this._inFlight = this._unsent;
    this._inFlightEditId = nextEditId;
    this._inFlightBaseVersion = this._shadowVersion;
    this._unsent = ChangeSet.empty(this._inFlight.newLength);
    return {
      editId: nextEditId,
      baseVersion: this._inFlightBaseVersion,
      splices: changeSetToSplices(this._inFlight),
    };
  }

  /**
   * Integrates a text snapshot emitted by the core (`files.live_follow`, `files.live_checkpoint`,
   * `files.live_undo`, `files.live_redo`).
   *
   * Returns the minimal `ChangeSet` to dispatch into the live CodeMirror view (or `null` when
   * nothing in the view needs to change), preserving all `inFlight` and `unsent` local letters.
   */
  receiveFromCore(
    docVersion: number,
    coreText: string,
    coreLastAppliedEditId: number,
  ): ChangeSet | null {
    if (docVersion < this._shadowVersion) {
      return null;
    }
    const newShadow = textFromString(coreText);
    const includesInFlight =
      this._inFlight !== null &&
      this._inFlightEditId !== null &&
      coreLastAppliedEditId >= this._inFlightEditId;

    if (includesInFlight && this._inFlight !== null) {
      const expectedAfterInFlight = this._inFlight.apply(this._shadow);
      const correction = this.diff(expectedAfterInFlight.toString(), coreText);
      const viewChange = correction.map(this._unsent, false);
      this._unsent = this._unsent.map(correction, true);
      this.onShadowChange?.(this._inFlight.compose(correction));
      this._shadow = newShadow;
      this._shadowVersion = docVersion;
      this._lastAppliedEditId = Math.max(this._lastAppliedEditId, coreLastAppliedEditId);
      this._inFlight = null;
      this._inFlightEditId = null;
      this._inFlightBaseVersion = null;
      return viewChange.empty ? null : viewChange;
    }

    if (docVersion === this._shadowVersion && coreText === this._shadow.toString()) {
      this._lastAppliedEditId = Math.max(this._lastAppliedEditId, coreLastAppliedEditId);
      return null;
    }

    const remote = this.diff(this._shadow.toString(), coreText);
    let viewChange: ChangeSet;
    if (this._inFlight !== null) {
      const mappedInFlight = this._inFlight.map(remote, true);
      const remoteOverInFlight = remote.map(this._inFlight, false);
      viewChange = remoteOverInFlight.map(this._unsent, false);
      this._unsent = this._unsent.map(remoteOverInFlight, true);
      this._inFlight = mappedInFlight;
    } else {
      viewChange = remote.map(this._unsent, false);
      this._unsent = this._unsent.map(remote, true);
    }
    this.onShadowChange?.(remote);
    this._shadow = newShadow;
    this._shadowVersion = docVersion;
    this._lastAppliedEditId = Math.max(this._lastAppliedEditId, coreLastAppliedEditId);
    return viewChange.empty ? null : viewChange;
  }

  /**
   * Handles a successful `files.live_edit` reply (`accepted: true`).
   * - Fast path (`ackText === null`): core applied `inFlight` directly onto `shadow`, so `shadow`
   *   advances locally with zero full-text IPC transfer and zero view dispatch!
   * - Rebased path (`ackText !== null`): core rebased `inFlight` over a concurrent remote change;
   *   reconciles `expected` against `ackText` and maps `unsent` cleanly.
   */
  ackInFlight(
    editId: number,
    docVersion: number,
    ackText: string | null,
    lastAppliedEditId: number,
  ): ChangeSet | null {
    if (this._inFlight === null || this._inFlightEditId !== editId) {
      // Already acknowledged by an earlier out-of-order `files.live_follow` event!
      if (ackText !== null && docVersion > this._shadowVersion) {
        return this.receiveFromCore(docVersion, ackText, lastAppliedEditId);
      }
      return null;
    }
    if (ackText === null) {
      this.onShadowChange?.(this._inFlight);
      this._shadow = this._inFlight.apply(this._shadow);
      this._shadowVersion = Math.max(this._shadowVersion, docVersion);
      this._lastAppliedEditId = Math.max(this._lastAppliedEditId, lastAppliedEditId, editId);
      this._inFlight = null;
      this._inFlightEditId = null;
      this._inFlightBaseVersion = null;
      return null;
    }
    return this.receiveFromCore(docVersion, ackText, Math.max(lastAppliedEditId, editId));
  }

  /**
   * Handles `files_live.resync` (the core evicted `inFlightBaseVersion` from its bounded version
   * history): reconciles `shadow` to `coreText`, folds `inFlight` back onto the front of `unsent`
   * so ZERO letters are lost, and leaves `inFlight === null` ready for immediate resend!
   */
  resyncInFlight(
    editId: number,
    docVersion: number,
    coreText: string,
    lastAppliedEditId: number,
  ): ChangeSet | null {
    return this.rollbackInFlight(editId, docVersion, coreText, lastAppliedEditId, false);
  }

  /**
   * Handles a hard refusal (`files_live.too_large`, `files_live.not_editor`,
   * `files_live.invalid_request`): reconciles `shadow` to `coreText`, folds `inFlight` back onto
   * `unsent` so the person's letters stay on screen, and sets `refusedPending = true` so the
   * editor stops re-sending until the person changes the text (e.g. trims under 512 KiB).
   */
  rejectInFlight(
    editId: number,
    docVersion: number,
    coreText: string,
    lastAppliedEditId: number,
  ): ChangeSet | null {
    return this.rollbackInFlight(editId, docVersion, coreText, lastAppliedEditId, true);
  }

  private rollbackInFlight(
    editId: number,
    docVersion: number,
    coreText: string,
    lastAppliedEditId: number,
    markRefused: boolean,
  ): ChangeSet | null {
    if (this._inFlight === null || this._inFlightEditId !== editId) {
      if (docVersion > this._shadowVersion) {
        return this.receiveFromCore(docVersion, coreText, lastAppliedEditId);
      }
      return null;
    }
    const viewChange =
      docVersion > this._shadowVersion || coreText !== this._shadow.toString()
        ? this.receiveFromCore(docVersion, coreText, lastAppliedEditId)
        : null;
    // Note: if `receiveFromCore` saw `lastAppliedEditId >= editId`, `this._inFlight` was already
    // cleared (already accepted). Otherwise fold `inFlight` back in front of `unsent`.
    if (this._inFlight !== null) {
      this._unsent = this._inFlight.compose(this._unsent);
      this._inFlight = null;
      this._inFlightEditId = null;
      this._inFlightBaseVersion = null;
      this._refusedPending = markRefused;
    }
    return viewChange;
  }

  /** Maps a cursor/selection position from core `shadow` coordinates into local `view` coordinates. */
  mapShadowPosToView(pos: number, assoc = 1): number {
    let mapped = Math.max(0, Math.min(this._shadow.length, pos));
    if (this._inFlight !== null) {
      mapped = this._inFlight.mapPos(mapped, assoc);
    }
    mapped = this._unsent.mapPos(mapped, assoc);
    return mapped;
  }

  /** Maps a list of remote peers' cursor offsets from core `shadow` into local `view` coordinates. */
  mapPeersToView(peers: readonly LivePeerCursor[]): LivePeerCursor[] {
    if (peers.length === 0 || (!this._inFlight && this._unsent.empty)) {
      return [...peers];
    }
    return peers.map((peer) => ({
      ...peer,
      anchor: peer.anchor === null ? null : this.mapShadowPosToView(peer.anchor, 1),
      head: peer.head === null ? null : this.mapShadowPosToView(peer.head, 1),
    }));
  }

  /** Maps a local cursor/selection position from `view` coordinates back into core `shadow` coordinates. */
  mapViewPosToShadow(pos: number, assoc = 1): number {
    const afterInFlight =
      this._inFlight !== null ? this._inFlight.apply(this._shadow) : this._shadow;
    let mapped = Math.max(0, Math.min(this._unsent.newLength, pos));
    if (!this._unsent.empty) {
      mapped = this._unsent.invert(afterInFlight).mapPos(mapped, assoc);
    }
    if (this._inFlight !== null) {
      mapped = this._inFlight.invert(this._shadow).mapPos(mapped, assoc);
    }
    return Math.max(0, Math.min(this._shadow.length, mapped));
  }
}

/**
 * Remaps 1-based line passage-comment anchors (`PassageAnchor` with `kind: "line"`) across a
 * live document `ChangeSet` so comments stay attached to their lines as peers type above them.
 */
export function remapPassageComments(
  comments: readonly PassageComment[],
  prevTextStr: string,
  change: ChangeSet,
): readonly PassageComment[] {
  if (comments.length === 0 || change.empty) return comments;
  const prevDoc = textFromString(prevTextStr);
  const nextDoc = change.apply(prevDoc);
  let anyChanged = false;
  const remapped = comments.map((comment) => {
    if (comment.anchor.kind !== "line") return comment;
    const startLineNum = Math.max(1, Math.min(prevDoc.lines, comment.anchor.line));
    const startOffset = prevDoc.line(startLineNum).from;
    const newStartLine = nextDoc.lineAt(change.mapPos(startOffset, 1)).number;

    let newEndLine: number | undefined;
    if (comment.anchor.endLine !== undefined) {
      const endLineNum = Math.max(startLineNum, Math.min(prevDoc.lines, comment.anchor.endLine));
      const endOffset = prevDoc.line(endLineNum).to;
      newEndLine = Math.max(newStartLine, nextDoc.lineAt(change.mapPos(endOffset, -1)).number);
    }

    if (newStartLine === comment.anchor.line && newEndLine === comment.anchor.endLine) {
      return comment;
    }
    anyChanged = true;
    return {
      ...comment,
      anchor: {
        kind: "line" as const,
        line: newStartLine,
        ...(newEndLine !== undefined ? { endLine: newEndLine } : {}),
      },
    };
  });
  return anyChanged ? remapped : comments;
}
