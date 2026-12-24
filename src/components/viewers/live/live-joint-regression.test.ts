/**
 * Regression & joint tests proving Findings 1-3 of the 6.6 review against the REAL
 * `LiveFileSession` + `createLiveCodeMirrorController` + CodeMirror `EditorView`.
 *
 * Written first (TDD) to reproduce:
 * 1. Buffered edits (within 250 ms) and in-flight edits lost or shifted when a remote update
 *    arrives via `files.live_follow` (using the exact Rust `LiveFollowEvent` wire shape).
 * 2. Edits typed while `checkpoint` (Save) is in flight overwritten by `res.text`.
 */
import { EditorState } from "@codemirror/state";
import { EditorView } from "@codemirror/view";
import { afterEach, describe, expect, it } from "vitest";
import type { CoreClient } from "@/lib/core";
import { LiveFileSession } from "./live-session";
import { createLiveCodeMirrorController } from "./remote-cursors";
import type { LiveEditorBridge } from "./types";

const hosts: HTMLElement[] = [];
afterEach(() => {
  for (const h of hosts.splice(0)) {
    h.remove();
  }
});

describe("LiveFileSession + CodeMirror joint regressions (Findings 1 & 3)", () => {
  it("preserves buffered 250 ms edits and maps offsets when remote update arrives via files.live_follow", async () => {
    const host = document.createElement("div");
    document.body.appendChild(host);
    hosts.push(host);

    let coreText = "Hello world";
    let coreVersion = 1;
    let lastEditId = 0;
    const emitFollowRef: { current: ((ev: Record<string, unknown>) => void) | null } = {
      current: null,
    };
    const history = new Map<number, string>([[1, coreText]]);

    const client = {
      async call(op: string, rawInput: unknown) {
        const input = (rawInput ?? {}) as Record<string, unknown>;
        if (op === "files.live_join") {
          return {
            status: "live",
            role: "editor",
            live_key: "alpha/e1",
            text: coreText,
            base_revision: "1",
            dirty: false,
            can_undo: false,
            can_redo: false,
            no_eligible_writer: false,
            link_state: "connected",
            peers: [],
            doc_version: coreVersion,
            message: null,
          };
        }
        if (op === "files.live_edit") {
          const splices = (input.splices ?? []) as Array<{
            from: number;
            to: number;
            insert: string;
          }>;
          const baseVersion = (input.base_version as number | undefined) ?? coreVersion;
          const baseText = history.get(baseVersion) ?? coreText;
          // Apply splices to baseText, then rebase onto coreText if needed.
          let intended = baseText;
          for (const s of splices) {
            intended = intended.slice(0, s.from) + s.insert + intended.slice(s.to);
          }
          if (baseVersion === coreVersion) {
            coreText = intended;
          } else {
            // Simple prefix-shift rebase for this regression (coreText prefixed "Peer: ").
            const shift = coreText.length - baseText.length;
            let rebased = coreText;
            for (const s of splices) {
              rebased = rebased.slice(0, s.from + shift) + s.insert + rebased.slice(s.to + shift);
            }
            coreText = rebased;
          }
          coreVersion += 1;
          lastEditId = (input.client_edit_id as number | undefined) ?? lastEditId + 1;
          history.set(coreVersion, coreText);
          return {
            doc_version: coreVersion,
            last_applied_edit_id: lastEditId,
            text: coreText,
            dirty: true,
            can_undo: true,
            can_redo: false,
            flushed: Boolean(input.flush),
            outbox_pending: 0,
            refused_code: null,
            message: null,
          };
        }
        if (op === "files.live_presence") return { published: true };
        if (op === "files.live_leave") {
          return {
            text: coreText,
            saved_text: coreText,
            dirty: false,
            closed: true,
            message: null,
          };
        }
        throw new Error(`unexpected op ${op}`);
      },
      watch(
        op: string,
        _input: unknown,
        handlers: { onEvent: (ev: Record<string, unknown>) => void },
      ) {
        if (op === "files.live_follow") {
          emitFollowRef.current = handlers.onEvent;
        }
        return { started: Promise.resolve(), stop() {} };
      },
      describe: () => Promise.reject(new Error("unused")),
    } as unknown as CoreClient;

    let session: LiveFileSession | null = null;
    let bridge: LiveEditorBridge | null = null;
    let view: EditorView | null = null;

    const ctrl = createLiveCodeMirrorController(() => bridge);
    const joined = await LiveFileSession.join(
      client,
      { server: "https://hq.example", domain: "alpha" },
      "e1",
      null,
      {
        onState: () => {
          bridge = session?.bridge() ?? null;
        },
        onRemoteText: (nextText) => {
          if (view !== null) ctrl.applyRemoteText(view, nextText);
        },
        onRemoteChange: (change) => {
          if (view !== null) ctrl.applyRemoteChange(view, change);
        },
      } as Parameters<typeof LiveFileSession.join>[4],
    );
    session = joined.session;
    bridge = session?.bridge() ?? null;
    expect(session).not.toBeNull();

    view = new EditorView({
      parent: host,
      state: EditorState.create({
        doc: joined.text ?? "",
        extensions: [ctrl.extension],
      }),
    });

    // 1. User A types "!" at the end ("Hello world!") — still buffered inside 250 ms!
    view.dispatch({ changes: { from: 11, to: 11, insert: "!" } });
    expect(view.state.doc.toString()).toBe("Hello world!");

    // 2. Before A's 250 ms buffer flushes, peer B prepends "Peer: " on core -> v2!
    coreText = "Peer: Hello world";
    coreVersion = 2;
    history.set(2, coreText);
    // Emit using the REAL Rust LiveFollowEvent shape (kind: "sync", text: coreText, no text_changed!).
    emitFollowRef.current?.({
      kind: "sync",
      entry_id: "e1",
      doc_version: coreVersion,
      last_applied_edit_id: lastEditId,
      text: coreText,
      base_revision: "1",
      dirty: true,
      role: "editor",
      can_undo: false,
      can_redo: false,
      no_eligible_writer: false,
      link_state: "connected",
      outbox_pending: 0,
      peers: [],
      refused_code: null,
      message: null,
    });

    // Editor A MUST immediately show BOTH "Peer: " AND its buffered "!" (not overwritten!).
    expect(view.state.doc.toString()).toBe("Peer: Hello world!");

    // 3. Flushing A's edit sends it with exact mapped offsets so core converges cleanly too!
    await session?.flushNow();
    expect(view.state.doc.toString()).toBe("Peer: Hello world!");
    expect(coreText).toBe("Peer: Hello world!");

    view.destroy();
    await session?.leave(true);
  });

  it("preserves letters typed while checkpoint (Save) is in flight", async () => {
    const host = document.createElement("div");
    document.body.appendChild(host);
    hosts.push(host);

    let coreText = "Hello";
    let coreVersion = 1;
    let lastEditId = 0;
    const resolveCheckpointRef: { current: (() => void) | null } = { current: null };
    let markCheckpointEntered: (() => void) | null = null;
    const checkpointEntered = new Promise<void>((r) => {
      markCheckpointEntered = r;
    });

    const client = {
      async call(op: string, rawInput: unknown) {
        const input = (rawInput ?? {}) as Record<string, unknown>;
        if (op === "files.live_join") {
          return {
            status: "live",
            role: "editor",
            live_key: "alpha/e2",
            text: coreText,
            base_revision: "1",
            dirty: false,
            can_undo: false,
            can_redo: false,
            no_eligible_writer: false,
            link_state: "connected",
            peers: [],
            doc_version: coreVersion,
            message: null,
          };
        }
        if (op === "files.live_edit") {
          const splices = (input.splices ?? []) as Array<{
            from: number;
            to: number;
            insert: string;
          }>;
          for (const s of splices) {
            coreText = coreText.slice(0, s.from) + s.insert + coreText.slice(s.to);
          }
          coreVersion += 1;
          lastEditId = (input.client_edit_id as number | undefined) ?? lastEditId + 1;
          return {
            doc_version: coreVersion,
            last_applied_edit_id: lastEditId,
            text: coreText,
            dirty: true,
            can_undo: true,
            can_redo: false,
            flushed: Boolean(input.flush),
            outbox_pending: 0,
            refused_code: null,
            message: null,
          };
        }
        if (op === "files.live_checkpoint") {
          const snapText = coreText;
          const snapVer = coreVersion;
          const snapEditId = lastEditId;
          markCheckpointEntered?.();
          await new Promise<void>((r) => {
            resolveCheckpointRef.current = r;
          });
          return {
            checkpointed: true,
            merged_outside: false,
            base_revision: "2",
            text: snapText,
            doc_version: snapVer,
            last_applied_edit_id: snapEditId,
            dirty: false,
            no_eligible_writer: false,
            message: null,
          };
        }
        if (op === "files.live_presence") return { published: true };
        if (op === "files.live_leave") {
          return {
            text: coreText,
            saved_text: coreText,
            dirty: false,
            closed: true,
            message: null,
          };
        }
        throw new Error(`unexpected op ${op}`);
      },
      watch() {
        return { started: Promise.resolve(), stop() {} };
      },
      describe: () => Promise.reject(new Error("unused")),
    } as unknown as CoreClient;

    let session: LiveFileSession | null = null;
    let bridge: LiveEditorBridge | null = null;
    let view: EditorView | null = null;
    const ctrl = createLiveCodeMirrorController(() => bridge);

    const joined = await LiveFileSession.join(
      client,
      { server: "https://hq.example", domain: "alpha" },
      "e2",
      null,
      {
        onState: () => {
          bridge = session?.bridge() ?? null;
        },
        onRemoteText: (nextText) => {
          if (view !== null) ctrl.applyRemoteText(view, nextText);
        },
        onRemoteChange: (change) => {
          if (view !== null) ctrl.applyRemoteChange(view, change);
        },
      } as Parameters<typeof LiveFileSession.join>[4],
    );
    session = joined.session;
    bridge = session?.bridge() ?? null;

    view = new EditorView({
      parent: host,
      state: EditorState.create({
        doc: joined.text ?? "",
        extensions: [ctrl.extension],
      }),
    });

    // Start Save (checkpoint).
    const savePromise = session?.checkpoint();
    // Wait until checkpoint RPC is actually in flight, then user types " world"!
    await checkpointEntered;
    view.dispatch({ changes: { from: 5, to: 5, insert: " world" } });
    expect(view.state.doc.toString()).toBe("Hello world");

    // Checkpoint resolves with the pre-typing text "Hello".
    resolveCheckpointRef.current?.();
    await savePromise;

    // Letters typed during Save MUST NOT vanish!
    expect(view.state.doc.toString()).toBe("Hello world");
    await session?.flushNow();
    expect(coreText).toBe("Hello world");

    view.destroy();
    await session?.leave(true);
  });
});
