import { describe, expect, it, vi } from "vitest";
import type { CoreClient } from "@/lib/core";
import { inboxOf, readInbox } from "./drive-inbox";
import { notifyInboxChanged, onInboxChanged } from "./inbox-signal";

const DRIVE = { server: "https://hq.example", domain: "alpha" };

describe("drive-inbox web-page items and nodeId", () => {
  it("carries inbox/new nodeId in inboxOf and lists external web-page nodes in readInbox", async () => {
    const call = vi.fn(async (op: string, args: Record<string, unknown>) => {
      if (op === "graph.find" && args.kind === "Collection") {
        return {
          count: 1,
          groups: [
            { collection: null, path: [], hits: [{ node: { id: "n-inbox", title: "Inbox" } }] },
          ],
        };
      }
      if (op === "graph.find" && args.kind === "Vocabulary") {
        return { count: 1, groups: [] };
      }
      if (op === "graph.view_node" && args.node === "n-inbox") {
        return {
          properties: [{ key: "okf:directory", value: "files:alpha/e-inbox" }],
        };
      }
      if (op === "files.ls" && args.entry === "e-inbox") {
        return {
          folder: { id: "e-inbox", drive: "main", path: "inbox", name: "inbox", kind: "dir" },
          entries: [
            {
              id: "e-new",
              drive: "main",
              path: "inbox/new",
              name: "new",
              kind: "dir",
              node: { id: "n-new", title: "new", lifecycle: "active" },
            },
          ],
        };
      }
      if (op === "files.ls" && args.entry === "e-new") {
        return {
          folder: {
            id: "e-new",
            drive: "main",
            path: "inbox/new",
            name: "new",
            kind: "dir",
            node: { id: "n-new", title: "new", lifecycle: "active" },
          },
          entries: [
            {
              id: "e-doc",
              drive: "main",
              path: "inbox/new/note.md",
              name: "note.md",
              kind: "file",
              size: 42,
              mtime_ms: 100,
              node: { id: "n-doc", title: "Note", lifecycle: "active" },
            },
          ],
        };
      }
      if (op === "graph.cypher") {
        return {
          rows: [
            [
              { nodes: [{ node: { id: "n-web", title: "Spec page" } }] },
              { nodes: [{ node: { id: "n-proj", title: "Projects" } }] },
            ],
          ],
        };
      }
      if (op === "graph.find" && args.collection === "n-inbox") {
        return {
          count: 2,
          groups: [
            {
              collection: { id: "n-new", title: "new" },
              path: [],
              hits: [
                { node: { id: "n-doc", title: "Note", kind: "Resource" } },
                {
                  node: {
                    id: "n-web",
                    title: "Spec page",
                    kind: "Resource",
                    source: "web",
                  },
                },
              ],
            },
          ],
        };
      }
      throw new Error(`unexpected ${op}`);
    });
    const client = { call } as unknown as CoreClient;

    const inbox = await inboxOf(client, DRIVE, null);
    expect(inbox?.nodeId).toBe("n-inbox");
    expect(inbox?.lists.new.nodeId).toBe("n-new");

    const { items, left } = await readInbox(client, DRIVE, "n-inbox");
    expect(left).toEqual([]);
    expect(items).toHaveLength(2);
    const web = items.find((i) => i.nodeId === "n-web");
    expect(web).toMatchObject({
      list: "new",
      title: "Spec page",
      source: "web",
      entryId: "",
      target: { nodeId: "n-proj", title: "Projects" },
    });
  });

  it("delivers notifyInboxChanged signals to subscribers and stops after unsubscribe", () => {
    const heard = vi.fn();
    const stop = onInboxChanged(heard);
    notifyInboxChanged(DRIVE);
    expect(heard).toHaveBeenCalledWith(DRIVE);
    stop();
    notifyInboxChanged(DRIVE);
    expect(heard).toHaveBeenCalledTimes(1);
  });
});
