import { describe, expect, it, vi } from "vitest";
import { nodeRefResolver } from "@/components/a2ui/node-ref-resolver";
import type { WireReachVm } from "@/lib/ipc/gen/WireReachVm";
import { wireReachChanged, wireReachStore } from "@/lib/stores/wire-reach";

const SERVER = "https://hq.example";

/** A replica where every node link resolves to a note titled after its id. */
function client() {
  return {
    call: vi.fn(async (operation: string, input: Record<string, unknown>) => {
      if (operation === "link.resolve") {
        const [, domain, node] = /^keeper:\/\/d\/([^/]+)\/node\/(.+)$/.exec(
          input.link as string,
        ) ?? ["", "", ""];
        return { kind: "node", server: SERVER, domain, node };
      }
      return {
        ok: true,
        path: [{ id: "root", kind: "Collection", title: "root", link: "x", priority: "normal" }],
        focus: "root",
        selected: {
          id: input.focus,
          kind: "Note",
          title: String(input.focus),
          link: "y",
          priority: "normal",
        },
      };
    }),
  };
}

const listed = (domain: string, on: boolean): WireReachVm => ({
  server: SERVER,
  domain,
  listed: on,
  group: false,
  reason: on ? null : "not listed",
});

describe("nodeRefResolver's reach (Neon review)", () => {
  it("reads the wire's reach for every resolution, never once for its life", async () => {
    let reach: WireReachVm[] = [listed("tgdrive", true)];
    const read = vi.fn(async () => reach);
    const resolver = nodeRefResolver({ client: client() as never, reach: read });
    expect(await resolver.resolve("keeper://d/tgdrive/node/one")).not.toBeNull();
    reach = [listed("tgdrive", false)];
    expect(await resolver.resolve("keeper://d/tgdrive/node/two")).toBeNull();
    expect(read).toHaveBeenCalledTimes(2);
  });

  it("keeps no failed read: a rejected reach is read again on the next resolve", async () => {
    const read = vi
      .fn<() => Promise<readonly WireReachVm[]>>()
      .mockRejectedValueOnce(new Error("settings unreadable"))
      .mockResolvedValue([listed("tgdrive", true)]);
    const resolver = nodeRefResolver({ client: client() as never, reach: read });
    expect(await resolver.resolve("keeper://d/tgdrive/node/one")).toBeNull();
    expect(await resolver.resolve("keeper://d/tgdrive/node/one")).toMatchObject({ title: "one" });
  });

  it("counts the person's changes to the wire's settings", () => {
    const before = wireReachStore.getState().generation;
    wireReachChanged();
    expect(wireReachStore.getState().generation).toBe(before + 1);
  });
});
