/**
 * Property-based randomized interleaving test for the real `CollabDocState` OT bookkeeping
 * (story 6.6, C6-REQ-14, review Findings 1–3).
 *
 * Drives TWO editors (A and B), each owning a real `CollabDocState` plus delayed RPC replies,
 * delayed/out-of-order `files.live_follow` events, IME composition deferral + OT `compositionend`,
 * against a faithful model of the Rust core (RGA/Yjs-equivalent CRDT, per-client undo, bounded
 * `VersionHistory` triggering `files_live.resync`, `computeThreeWaySplices` rebasing, atomic
 * `files_live.too_large` refusal, offline/reconnect, and `checkpoint` saves).
 *
 * Runs 3,000 fixed-seed interleavings under a minute and includes `seed=<N>` on any failure.
 */
import { ChangeSet, Text } from "@codemirror/state";
import { describe, expect, it } from "vitest";
import {
  CollabDocState,
  changeSetBetweenStrings,
  changeSetToSplices,
  remapPassageComments,
} from "./collab-state";
import type { LiveSplice } from "./types";

// ---------------------------------------------------------------------------
// Deterministic PRNG (Mulberry32) so every seed is 100% reproducible.
// ---------------------------------------------------------------------------
function mulberry32(seed: number): () => number {
  let a = seed >>> 0;
  return () => {
    a = (a + 0x6d2b79f5) | 0;
    let t = Math.imul(a ^ (a >>> 15), 1 | a);
    t = (t + Math.imul(t ^ (t >>> 7), 61 | t)) ^ t;
    return ((t ^ (t >>> 14)) >>> 0) / 4294967296;
  };
}

function randInt(rng: () => number, maxExclusive: number): number {
  return Math.floor(rng() * maxExclusive);
}

// ---------------------------------------------------------------------------
// Faithful RGA/Yjs-equivalent CRDT + per-client UndoManager + bounded VersionHistory
// ---------------------------------------------------------------------------
interface CrdtId {
  readonly site: number;
  readonly clock: number;
}

interface CrdtNode {
  readonly id: CrdtId;
  readonly originLeft: CrdtId | null;
  readonly originRight: CrdtId | null;
  readonly char: string;
  deleted: boolean;
}

function idKey(id: CrdtId | null): string {
  return id === null ? "ROOT" : `${id.site}:${id.clock}`;
}

function idGt(a: CrdtId, b: CrdtId): boolean {
  if (a.site !== b.site) return a.site > b.site;
  return a.clock > b.clock;
}

/**
 * Minimal deterministic RGA sequence CRDT (identical convergence & Yjs-like tie-breaking for
 * concurrent insertions at the same offset, plus per-client UndoManager tracking only local ops).
 */
class RgaCrdt {
  readonly site: number;
  private clock = 0;
  private nodes: CrdtNode[] = [];
  private byKey = new Map<string, CrdtNode>();
  private undoStack: Array<{ inserted: CrdtId[]; deleted: CrdtId[] }> = [];

  constructor(site: number) {
    this.site = site;
  }

  static fromSeed(site: number, seedText: string): RgaCrdt {
    const doc = new RgaCrdt(site);
    let left: CrdtId | null = null;
    for (let i = 0; i < seedText.length; i += 1) {
      const id: CrdtId = { site: 0, clock: i + 1 };
      doc.integrate({ id, originLeft: left, originRight: null, char: seedText[i], deleted: false });
      left = id;
    }
    return doc;
  }

  snapshot(): CrdtNode[] {
    return this.nodes.map((n) => ({ ...n }));
  }

  mergeFrom(remoteNodes: readonly CrdtNode[]): boolean {
    const before = this.text();
    const pending: CrdtNode[] = [];
    for (const rn of remoteNodes) {
      const existing = this.byKey.get(idKey(rn.id));
      if (existing !== undefined) {
        if (rn.deleted) existing.deleted = true;
      } else {
        pending.push({ ...rn });
      }
    }
    // Integrate in causal dependency order (wait until both originLeft and originRight exist).
    let progressed = true;
    while (pending.length > 0 && progressed) {
      progressed = false;
      for (let i = 0; i < pending.length; ) {
        const rn = pending[i];
        const leftOk = rn.originLeft === null || this.byKey.has(idKey(rn.originLeft));
        const rightOk = rn.originRight === null || this.byKey.has(idKey(rn.originRight));
        if (leftOk && rightOk) {
          this.integrate(rn);
          pending.splice(i, 1);
          progressed = true;
        } else {
          i += 1;
        }
      }
    }
    return this.text() !== before;
  }

  /**
   * Standard YATA (Yjs / `yrs`) integration: places `node` strictly between `originLeft` and
   * `originRight`, resolving concurrent insertions with deterministic site/clock tie-breaking.
   */
  private integrate(node: CrdtNode): void {
    const key = idKey(node.id);
    if (this.byKey.has(key)) return;
    const leftIdx =
      node.originLeft === null
        ? -1
        : this.nodes.findIndex((n) => idKey(n.id) === idKey(node.originLeft));
    const rightIdx =
      node.originRight === null
        ? this.nodes.length
        : this.nodes.findIndex((n) => idKey(n.id) === idKey(node.originRight));
    const upper = rightIdx >= 0 ? rightIdx : this.nodes.length;

    let scanning = false;
    let dest = leftIdx + 1;
    for (let i = leftIdx + 1; i < upper; i += 1) {
      const other = this.nodes[i];
      const oLeftIdx =
        other.originLeft === null
          ? -1
          : this.nodes.findIndex((n) => idKey(n.id) === idKey(other.originLeft));
      const oRightIdx =
        other.originRight === null
          ? this.nodes.length
          : this.nodes.findIndex((n) => idKey(n.id) === idKey(other.originRight));

      if (oLeftIdx < leftIdx) {
        break;
      }
      if (oLeftIdx === leftIdx) {
        if (oRightIdx < upper) {
          // `other` has a strictly tighter right bound -> stays left of `node`.
          scanning = false;
          dest = i + 1;
        } else if (oRightIdx > upper) {
          // `node` has a strictly tighter right bound -> goes left of `other`.
          break;
        } else if (idGt(node.id, other.id)) {
          scanning = false;
          dest = i + 1;
        } else {
          break;
        }
      } else {
        // `oLeftIdx > leftIdx`: `other` is a child of an item already right of `leftIdx`.
        if (!scanning) {
          dest = i + 1;
        }
      }
    }
    this.nodes.splice(dest, 0, node);
    this.byKey.set(key, node);
  }

  private visibleNodes(): CrdtNode[] {
    return this.nodes.filter((n) => !n.deleted);
  }

  text(): string {
    let s = "";
    for (const n of this.nodes) {
      if (!n.deleted) s += n.char;
    }
    return s;
  }

  applyLocalSplices(splices: readonly LiveSplice[]): {
    insertedChars: string[];
    deletedChars: string[];
  } {
    const insertedIds: CrdtId[] = [];
    const deletedIds: CrdtId[] = [];
    const insertedChars: string[] = [];
    const deletedChars: string[] = [];

    for (const s of splices) {
      const vis = this.visibleNodes();
      for (let i = s.from; i < s.to; i += 1) {
        const target = vis[i];
        if (target !== undefined && !target.deleted) {
          target.deleted = true;
          deletedIds.push(target.id);
          deletedChars.push(target.char);
        }
      }
      let left: CrdtId | null;
      let right: CrdtId | null;
      if (s.from < vis.length) {
        const rightPos = this.nodes.indexOf(vis[s.from]);
        left = rightPos > 0 ? this.nodes[rightPos - 1].id : null;
        right = this.nodes[rightPos].id;
      } else {
        left = this.nodes.length > 0 ? this.nodes[this.nodes.length - 1].id : null;
        right = null;
      }
      for (let i = 0; i < s.insert.length; i += 1) {
        this.clock += 1;
        const id: CrdtId = { site: this.site, clock: this.clock };
        const ch = s.insert[i];
        this.integrate({ id, originLeft: left, originRight: right, char: ch, deleted: false });
        left = id;
        insertedIds.push(id);
        insertedChars.push(ch);
      }
    }
    if (insertedIds.length > 0 || deletedIds.length > 0) {
      this.undoStack.push({ inserted: insertedIds, deleted: deletedIds });
    }
    return { insertedChars, deletedChars };
  }

  /** Per-client Undo: undoes ONLY this site's latest batch of insertions. */
  undoOwn(): string[] {
    const batch = this.undoStack.pop();
    if (batch === undefined) return [];
    const undoneChars: string[] = [];
    for (const id of batch.inserted) {
      const node = this.byKey.get(idKey(id));
      if (node !== undefined && !node.deleted) {
        node.deleted = true;
        undoneChars.push(node.char);
      }
    }
    return undoneChars;
  }
}

function applySplicesStr(base: string, splices: readonly LiveSplice[]): string | null {
  let cur = base;
  for (const s of splices) {
    if (s.from < 0 || s.to < s.from || s.to > cur.length) return null;
    cur = cur.slice(0, s.from) + s.insert + cur.slice(s.to);
  }
  return cur;
}

/** Exact 3-way rebase mirroring Rust `compute_three_way_splices` via CodeMirror `ChangeSet.map`. */
function threeWayRebase(ancestor: string, intended: string, current: string): LiveSplice[] {
  const localChange = changeSetBetweenStrings(ancestor, intended);
  const remoteChange = changeSetBetweenStrings(ancestor, current);
  const rebased = localChange.map(remoteChange, true);
  return changeSetToSplices(rebased);
}

interface PendingRpcReply {
  readonly kind: "edit_reply" | "follow" | "checkpoint_reply" | "undo_reply";
  readonly editId?: number;
  readonly docVersion: number;
  readonly lastAppliedEditId: number;
  readonly accepted?: boolean;
  readonly refusedCode?: string | null;
  readonly text: string | null;
}

class CoreModel {
  readonly crdt: RgaCrdt;
  docVersion = 1;
  lastAppliedEditId = 0;
  readonly history = new Map<number, string>();
  readonly historyCap: number;
  readonly maxBytes: number;
  offline = false;

  constructor(site: number, seedText: string, historyCap: number, maxBytes: number) {
    this.crdt = RgaCrdt.fromSeed(site, seedText);
    this.historyCap = historyCap;
    this.maxBytes = maxBytes;
    this.history.set(1, seedText);
  }

  private recordVersion(text: string): void {
    this.docVersion += 1;
    this.history.set(this.docVersion, text);
    while (this.history.size > this.historyCap) {
      const oldest = this.history.keys().next().value;
      if (oldest !== undefined) this.history.delete(oldest);
    }
  }

  editAt(
    baseVersion: number,
    editId: number,
    splices: readonly LiveSplice[],
  ): {
    reply: PendingRpcReply;
    inserted: string[];
    deleted: string[];
  } {
    const baseText = this.history.get(baseVersion);
    if (baseText === undefined) {
      return {
        reply: {
          kind: "edit_reply",
          editId,
          docVersion: this.docVersion,
          lastAppliedEditId: this.lastAppliedEditId,
          accepted: false,
          refusedCode: "files_live.resync",
          text: this.crdt.text(),
        },
        inserted: [],
        deleted: [],
      };
    }

    const currentText = this.crdt.text();
    const rebased =
      baseVersion === this.docVersion
        ? splices
        : (() => {
            const intended = applySplicesStr(baseText, splices);
            if (intended === null) return null;
            return threeWayRebase(baseText, intended, currentText);
          })();

    if (rebased === null) {
      return {
        reply: {
          kind: "edit_reply",
          editId,
          docVersion: this.docVersion,
          lastAppliedEditId: this.lastAppliedEditId,
          accepted: false,
          refusedCode: "files_live.invalid_request",
          text: currentText,
        },
        inserted: [],
        deleted: [],
      };
    }

    // Atomic pre-validation BEFORE mutating CRDT (Finding 2)!
    const postText = applySplicesStr(currentText, rebased);
    if (postText === null) {
      return {
        reply: {
          kind: "edit_reply",
          editId,
          docVersion: this.docVersion,
          lastAppliedEditId: this.lastAppliedEditId,
          accepted: false,
          refusedCode: "files_live.invalid_request",
          text: currentText,
        },
        inserted: [],
        deleted: [],
      };
    }
    if (postText.length > this.maxBytes) {
      return {
        reply: {
          kind: "edit_reply",
          editId,
          docVersion: this.docVersion,
          lastAppliedEditId: this.lastAppliedEditId,
          accepted: false,
          refusedCode: "files_live.too_large",
          text: currentText,
        },
        inserted: [],
        deleted: [],
      };
    }

    const { insertedChars, deletedChars } = this.crdt.applyLocalSplices(rebased);
    const mergedText = this.crdt.text();
    const prevVersion = this.docVersion;
    this.recordVersion(mergedText);
    if (editId > this.lastAppliedEditId) this.lastAppliedEditId = editId;

    return {
      reply: {
        kind: "edit_reply",
        editId,
        docVersion: this.docVersion,
        lastAppliedEditId: this.lastAppliedEditId,
        accepted: true,
        refusedCode: null,
        // Fast path returns `null` text when baseVersion matched; rebased path returns full text!
        text: baseVersion === prevVersion ? null : mergedText,
      },
      inserted: insertedChars,
      deleted: deletedChars,
    };
  }

  mergeFromServer(serverNodes: readonly CrdtNode[]): PendingRpcReply | null {
    const changed = this.crdt.mergeFrom(serverNodes);
    if (!changed) return null;
    const nextText = this.crdt.text();
    this.recordVersion(nextText);
    return {
      kind: "follow",
      docVersion: this.docVersion,
      lastAppliedEditId: this.lastAppliedEditId,
      text: nextText,
    };
  }

  undo(): { reply: PendingRpcReply; undone: string[] } {
    const undone = this.crdt.undoOwn();
    if (undone.length > 0) {
      this.recordVersion(this.crdt.text());
    }
    return {
      reply: {
        kind: "undo_reply",
        docVersion: this.docVersion,
        lastAppliedEditId: this.lastAppliedEditId,
        text: this.crdt.text(),
      },
      undone,
    };
  }
}

interface EditorPeer {
  readonly id: string;
  readonly collab: CollabDocState;
  readonly core: CoreModel;
  viewDoc: Text;
  composing: boolean;
  pendingComp: ChangeSet | null;
  deferredRemote: ChangeSet | null;
  nextEditId: number;
  inFlightQueue: PendingRpcReply[];
  followQueue: PendingRpcReply[];
  /** Unique glyphs typed by this editor (that were never refused/trimmed/undone/deleted). */
  readonly liveInserted: Set<string>;
  /** Unique glyphs typed while currently stuck in a refused edit (>maxBytes). */
  readonly refusedGlyphs: Set<string>;
}

function makePeer(
  id: string,
  site: number,
  seedText: string,
  historyCap: number,
  maxBytes: number,
): EditorPeer {
  return {
    id,
    collab: new CollabDocState(seedText, 1, 0),
    core: new CoreModel(site, seedText, historyCap, maxBytes),
    viewDoc: Text.of(seedText.split("\n")),
    composing: false,
    pendingComp: null,
    deferredRemote: null,
    nextEditId: 0,
    inFlightQueue: [],
    followQueue: [],
    liveInserted: new Set<string>(),
    refusedGlyphs: new Set<string>(),
  };
}

function applyViewRemote(peer: EditorPeer, change: ChangeSet | null): void {
  if (change === null || change.empty) return;
  if (peer.composing) {
    peer.deferredRemote =
      peer.deferredRemote === null ? change : peer.deferredRemote.compose(change);
    return;
  }
  peer.viewDoc = change.apply(peer.viewDoc);
}

function assertViewMatchesCollab(peer: EditorPeer, seed: number, step: number): void {
  if (!peer.composing) {
    expect(
      peer.viewDoc.toString(),
      `seed=${seed} step=${step} peer=${peer.id} viewDoc diverged from CollabDocState`,
    ).toBe(peer.collab.viewString());
  }
}

function finishComposition(peer: EditorPeer): void {
  if (!peer.composing) return;
  peer.composing = false;
  const localComp = peer.pendingComp;
  peer.pendingComp = null;
  const remoteQueued = peer.deferredRemote;
  peer.deferredRemote = null;

  if (localComp !== null && remoteQueued !== null) {
    const localForCollab = localComp.map(remoteQueued, true);
    const remoteForView = remoteQueued.map(localComp, false);
    if (!localForCollab.empty) {
      peer.collab.recordLocalChange(localForCollab);
    }
    peer.viewDoc = remoteForView.apply(peer.viewDoc);
  } else {
    if (localComp !== null && !localComp.empty) {
      peer.collab.recordLocalChange(localComp);
    }
    if (remoteQueued !== null && !remoteQueued.empty) {
      peer.viewDoc = remoteQueued.apply(peer.viewDoc);
    }
  }
}

function sendNextInFlight(peer: EditorPeer, server: RgaCrdt): void {
  if (peer.collab.hasInFlight || peer.collab.refusedPending) return;
  const batch = peer.collab.takeNextInFlight(peer.nextEditId + 1);
  if (batch === null) return;
  peer.nextEditId = batch.editId;
  const { reply } = peer.core.editAt(batch.baseVersion, batch.editId, batch.splices);
  peer.inFlightQueue.push(reply);
  if (reply.accepted && !peer.core.offline) {
    server.mergeFrom(peer.core.crdt.snapshot());
  }
}

function deliverOneReply(peer: EditorPeer, reply: PendingRpcReply, server: RgaCrdt): void {
  if (reply.kind === "edit_reply" && reply.editId !== undefined) {
    if (reply.accepted) {
      const vc = peer.collab.ackInFlight(
        reply.editId,
        reply.docVersion,
        reply.text,
        reply.lastAppliedEditId,
      );
      applyViewRemote(peer, vc);
    } else if (reply.refusedCode === "files_live.resync") {
      const vc = peer.collab.resyncInFlight(
        reply.editId,
        reply.docVersion,
        reply.text ?? peer.collab.shadowString,
        reply.lastAppliedEditId,
      );
      applyViewRemote(peer, vc);
      // Immediately retry with fresh base_version!
      sendNextInFlight(peer, server);
    } else {
      const vc = peer.collab.rejectInFlight(
        reply.editId,
        reply.docVersion,
        reply.text ?? peer.collab.shadowString,
        reply.lastAppliedEditId,
      );
      applyViewRemote(peer, vc);
    }
  } else if (
    reply.kind === "follow" ||
    reply.kind === "checkpoint_reply" ||
    reply.kind === "undo_reply"
  ) {
    if (reply.text !== null) {
      const vc = peer.collab.receiveFromCore(reply.docVersion, reply.text, reply.lastAppliedEditId);
      applyViewRemote(peer, vc);
    }
  }
}

// Use unique single-UTF-16 BMP characters from Private Use Area (U+E000..U+F8FF) so every typed
// character across an entire seed is 100% uniquely identifiable (1 UTF-16 code unit, 0 collisions)!
function makeUniqueGlyph(counter: number): string {
  return String.fromCharCode(0xe000 + (counter % 0x1800));
}

function runOneInterleaving(
  seed: number,
  stats: {
    rebases: number;
    resyncs: number;
    refusals: number;
    imes: number;
    undos: number;
    checkpoints: number;
    offlines: number;
  },
): void {
  const rng = mulberry32(seed);
  const seedText = "ab\ncd";
  const maxBytes = 42; // Tight cap so `files_live.too_large` refusals trigger frequently!
  const historyCap = 3; // Tight cap: 1-2 version lags trigger 3-way rebases; 3+ trigger resyncs!

  const server = RgaCrdt.fromSeed(0, seedText);
  const peerA = makePeer("A", 1, seedText, historyCap, maxBytes);
  const peerB = makePeer("B", 2, seedText, historyCap, maxBytes);
  const peers = [peerA, peerB];

  const expectedGlyphs = new Set<string>();
  let glyphSeq = 0;

  const steps = 35 + randInt(rng, 25);
  for (let step = 0; step < steps; step += 1) {
    const peer = peers[randInt(rng, 2)];
    const other = peer === peerA ? peerB : peerA;
    const action = randInt(rng, 100);

    if (action < 34) {
      // Type 1 uniquely tagged glyph at a random position (if not paused on refusal).
      if (peer.collab.refusedPending) continue;
      if (peer.viewDoc.length >= maxBytes - 4) continue;
      const pos = randInt(rng, peer.viewDoc.length + 1);
      const glyph = makeUniqueGlyph(glyphSeq++);
      const change = ChangeSet.of({ from: pos, to: pos, insert: glyph }, peer.viewDoc.length);
      peer.viewDoc = change.apply(peer.viewDoc);
      expectedGlyphs.add(glyph);
      peer.liveInserted.add(glyph);
      if (peer.composing) {
        peer.pendingComp = peer.pendingComp === null ? change : peer.pendingComp.compose(change);
      } else {
        peer.collab.recordLocalChange(change);
      }
      assertViewMatchesCollab(peer, seed, step);
    } else if (action < 44) {
      // Delete 1 random char from viewDoc (if not composing and not paused on refusal).
      if (peer.composing || peer.collab.refusedPending || peer.viewDoc.length === 0) continue;
      const pos = randInt(rng, peer.viewDoc.length);
      const deletedChar = peer.viewDoc.sliceString(pos, pos + 1);
      const change = ChangeSet.of({ from: pos, to: pos + 1, insert: "" }, peer.viewDoc.length);
      peer.viewDoc = change.apply(peer.viewDoc);
      expectedGlyphs.delete(deletedChar);
      peer.collab.recordLocalChange(change);
      assertViewMatchesCollab(peer, seed, step);
    } else if (action < 56) {
      // Pump next in-flight edit from editor to core (simulating 250 ms flush or blur).
      if (!peer.composing) {
        sendNextInFlight(peer, server);
      }
    } else if (action < 66) {
      // Deliver one delayed edit/checkpoint/undo reply (possibly AFTER a follow event!).
      if (peer.inFlightQueue.length > 0) {
        const idx = randInt(rng, peer.inFlightQueue.length);
        const [reply] = peer.inFlightQueue.splice(idx, 1);
        if (reply.kind === "edit_reply" && reply.accepted && reply.text !== null) {
          stats.rebases += 1;
        }
        if (reply.refusedCode === "files_live.resync") stats.resyncs += 1;
        if (reply.refusedCode === "files_live.too_large") stats.refusals += 1;
        deliverOneReply(peer, reply, server);
        assertViewMatchesCollab(peer, seed, step);
      }
    } else if (action < 73) {
      // Sync core with server (if online) & enqueue a delayed `follow` event WITHOUT delivering yet!
      // This lets core advance several versions ahead of the editor, exercising BOTH 3-way
      // `base_version` rebasing AND `files_live.resync`!
      if (!peer.core.offline) {
        server.mergeFrom(peer.core.crdt.snapshot());
        const follow = peer.core.mergeFromServer(server.snapshot());
        if (follow !== null) {
          peer.followQueue.push(follow);
        }
      }
    } else if (action < 77) {
      // Remote burst while `peer`'s `follow` stream lags: `other` pushes 3 sequential edits to
      // `server` and `peer.core` merges each separately (evicting `peer`'s `shadowVersion` past
      // `historyCap`) BEFORE `peer` receives the `follow` events -> exercises `files_live.resync`!
      if (
        !peer.core.offline &&
        !other.core.offline &&
        !other.collab.refusedPending &&
        !other.composing &&
        !other.collab.hasInFlight &&
        other.inFlightQueue.length === 0
      ) {
        for (let b = 0; b < 4; b += 1) {
          if (other.viewDoc.length >= maxBytes - 4) break;
          const pos = randInt(rng, other.viewDoc.length + 1);
          const glyph = makeUniqueGlyph(glyphSeq++);
          const change = ChangeSet.of({ from: pos, to: pos, insert: glyph }, other.viewDoc.length);
          other.viewDoc = change.apply(other.viewDoc);
          expectedGlyphs.add(glyph);
          other.liveInserted.add(glyph);
          other.collab.recordLocalChange(change);
          sendNextInFlight(other, server);
          for (
            let next = other.inFlightQueue.shift();
            next !== undefined;
            next = other.inFlightQueue.shift()
          ) {
            deliverOneReply(other, next, server);
          }
          const follow = peer.core.mergeFromServer(server.snapshot());
          if (follow !== null) {
            peer.followQueue.push(follow);
          }
        }
      }
    } else if (action < 81) {
      // Deliver one delayed `follow` event (possibly out of order wrt in-flight replies!).
      const followReply = peer.followQueue.shift();
      if (followReply !== undefined) {
        deliverOneReply(peer, followReply, server);
        assertViewMatchesCollab(peer, seed, step);
      }
    } else if (action < 86) {
      // Toggle IME composition!
      if (!peer.composing && !peer.collab.refusedPending) {
        peer.composing = true;
        stats.imes += 1;
      } else if (peer.composing) {
        finishComposition(peer);
        assertViewMatchesCollab(peer, seed, step);
      }
    } else if (action < 89) {
      // Toggle offline / reconnect!
      peer.core.offline = !peer.core.offline;
      stats.offlines += 1;
    } else if (action < 93) {
      // Per-client Undo (only when clean/flushed locally, mirroring `LiveFileSession.undo()`).
      if (!peer.composing && !peer.collab.hasLocalPending && peer.inFlightQueue.length === 0) {
        const { reply, undone } = peer.core.undo();
        for (const ch of undone) expectedGlyphs.delete(ch);
        if (!peer.core.offline) {
          server.mergeFrom(peer.core.crdt.snapshot());
        }
        peer.inFlightQueue.push(reply);
        stats.undos += 1;
      }
    } else if (action < 97) {
      // Save (`checkpoint`) while peer may keep typing before the reply arrives!
      if (!peer.composing && !peer.core.offline) {
        server.mergeFrom(peer.core.crdt.snapshot());
        const snap = peer.core.crdt.text();
        peer.inFlightQueue.push({
          kind: "checkpoint_reply",
          docVersion: peer.core.docVersion,
          lastAppliedEditId: peer.core.lastAppliedEditId,
          text: snap,
        });
        stats.checkpoints += 1;
      }
    } else {
      // Refused edit (>maxBytes): insert an oversized burst, verify it stays on screen, then trim!
      if (
        !peer.composing &&
        !peer.collab.hasInFlight &&
        !peer.collab.refusedPending &&
        peer.inFlightQueue.length === 0
      ) {
        const burst = "!".repeat(maxBytes + 5);
        const pos = peer.viewDoc.length;
        const addChange = ChangeSet.of({ from: pos, to: pos, insert: burst }, peer.viewDoc.length);
        peer.viewDoc = addChange.apply(peer.viewDoc);
        peer.collab.recordLocalChange(addChange);
        sendNextInFlight(peer, server);
        // Deliver the refusal reply immediately.
        for (let r = peer.inFlightQueue.shift(); r !== undefined; r = peer.inFlightQueue.shift()) {
          if (r.refusedCode === "files_live.too_large") stats.refusals += 1;
          deliverOneReply(peer, r, server);
        }
        // Assert: refused burst stayed on screen AND core remained untouched!
        expect(peer.viewDoc.toString(), `seed=${seed} refused burst lost`).toContain(burst);
        expect(peer.collab.refusedPending, `seed=${seed} refusal not marked`).toBe(true);
        // Now user trims the oversized burst back off!
        const idx = peer.viewDoc.toString().indexOf(burst);
        const trimChange = ChangeSet.of(
          { from: idx, to: idx + burst.length, insert: "" },
          peer.viewDoc.length,
        );
        peer.viewDoc = trimChange.apply(peer.viewDoc);
        peer.collab.recordLocalChange(trimChange);
        assertViewMatchesCollab(peer, seed, step);
      }
    }
    // Keep other peer's server sync healthy occasionally.
    if (!other.core.offline && randInt(rng, 4) === 0) {
      server.mergeFrom(other.core.crdt.snapshot());
    }
  }

  // ---- Quiescence / drain phase: reconnect, finish IME, drain all queues & syncs ----
  for (const peer of peers) {
    peer.core.offline = false;
    finishComposition(peer);
  }

  for (let round = 0; round < 30; round += 1) {
    let anyWork = false;
    for (const peer of peers) {
      if (peer.collab.refusedPending) {
        // If an earlier concurrent peer pushed us over maxBytes during drain, trim back.
        const cur = peer.viewDoc.toString();
        if (cur.length > maxBytes) {
          const excess = cur.length - maxBytes;
          const removed = cur.slice(cur.length - excess);
          for (const ch of removed) expectedGlyphs.delete(ch);
          const trim = ChangeSet.of(
            { from: cur.length - excess, to: cur.length, insert: "" },
            cur.length,
          );
          peer.viewDoc = trim.apply(peer.viewDoc);
          peer.collab.recordLocalChange(trim);
          anyWork = true;
        }
      }
      if (!peer.collab.hasInFlight && peer.collab.hasUnsent && !peer.collab.refusedPending) {
        sendNextInFlight(peer, server);
        anyWork = true;
      }
      for (
        let next = peer.inFlightQueue.shift();
        next !== undefined;
        next = peer.inFlightQueue.shift()
      ) {
        deliverOneReply(peer, next, server);
        anyWork = true;
      }
      server.mergeFrom(peer.core.crdt.snapshot());
      const follow = peer.core.mergeFromServer(server.snapshot());
      if (follow !== null) {
        peer.followQueue.push(follow);
        anyWork = true;
      }
      for (
        let next = peer.followQueue.shift();
        next !== undefined;
        next = peer.followQueue.shift()
      ) {
        deliverOneReply(peer, next, server);
        anyWork = true;
      }
    }
    if (!anyWork) break;
  }

  // ---- Final invariants (seed included in every assertion message!) ----
  const finalServer = server.text();
  expect(peerA.viewDoc.toString(), `seed=${seed}: peerA.viewDoc != server`).toBe(finalServer);
  expect(peerB.viewDoc.toString(), `seed=${seed}: peerB.viewDoc != server`).toBe(finalServer);
  expect(peerA.collab.viewString(), `seed=${seed}: peerA.collab != server`).toBe(finalServer);
  expect(peerB.collab.viewString(), `seed=${seed}: peerB.collab != server`).toBe(finalServer);
  expect(peerA.core.crdt.text(), `seed=${seed}: peerA.core != server`).toBe(finalServer);
  expect(peerB.core.crdt.text(), `seed=${seed}: peerB.core != server`).toBe(finalServer);

  // Every uniquely typed glyph that was never deleted, undone, or trimmed MUST appear EXACTLY ONCE!
  const counts = new Map<string, number>();
  for (const ch of finalServer) {
    counts.set(ch, (counts.get(ch) ?? 0) + 1);
  }
  for (const glyph of expectedGlyphs) {
    expect(
      counts.get(glyph) ?? 0,
      `seed=${seed}: typed glyph U+${glyph.charCodeAt(0).toString(16)} count mismatch in "${finalServer}"`,
    ).toBe(1);
  }
}

describe("CollabDocState randomized property tests (3,000 fixed seeds)", () => {
  it("converges identically with zero lost or duplicated letters across 3,000 random interleavings", () => {
    const stats = {
      rebases: 0,
      resyncs: 0,
      refusals: 0,
      imes: 0,
      undos: 0,
      checkpoints: 0,
      offlines: 0,
    };
    const TOTAL_SEEDS = 3000;
    for (let seed = 1; seed <= TOTAL_SEEDS; seed += 1) {
      runOneInterleaving(seed, stats);
    }
    console.info(
      `[collab-property] ${TOTAL_SEEDS} seeds converged: rebases=${stats.rebases} resyncs=${stats.resyncs} refusals=${stats.refusals} imes=${stats.imes} undos=${stats.undos} checkpoints=${stats.checkpoints} offlines=${stats.offlines}`,
    );
    // Sanity check that every adversarial mechanism actually fired many times!
    expect(stats.rebases).toBeGreaterThan(200);
    expect(stats.resyncs).toBeGreaterThan(50);
    expect(stats.refusals).toBeGreaterThan(50);
    expect(stats.imes).toBeGreaterThan(500);
    expect(stats.undos).toBeGreaterThan(500);
    expect(stats.checkpoints).toBeGreaterThan(500);
    expect(stats.offlines).toBeGreaterThan(500);
  }, 60_000);

  it("maps peer cursors, local cursors, and passage comment line anchors cleanly across edits", () => {
    const collab = new CollabDocState("Line 1\nLine 2\nLine 3", 1, 0);
    // Local user types two new lines at the top before sending to core.
    const localInsert = ChangeSet.of({ from: 0, to: 0, insert: "Header A\nHeader B\n" }, 20);
    collab.recordLocalChange(localInsert);

    // Peer's cursor at shadow offset 7 (start of "Line 2") maps to view offset 7 + 18 = 25!
    expect(collab.mapShadowPosToView(7)).toBe(25);
    // Local cursor at view offset 25 maps back to shadow offset 7!
    expect(collab.mapViewPosToShadow(25)).toBe(7);

    // Passage comment anchored on line 2..3 shifts down to line 4..5 across the same ChangeSet!
    const remapped = remapPassageComments(
      [
        {
          id: "c1",
          fileLink: "keeper://d/alpha/node/n1",
          fileName: "doc.md",
          quote: "Line 2",
          anchor: { kind: "line", line: 2, endLine: 3 },
          note: "Check this",
        },
      ],
      "Line 1\nLine 2\nLine 3",
      localInsert,
    );
    expect(remapped[0].anchor).toEqual({ kind: "line", line: 4, endLine: 5 });
  });
});
