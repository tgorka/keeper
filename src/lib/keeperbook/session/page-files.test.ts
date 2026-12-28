/** Which text of its file a page reads while a save of it waits on this device. */
import { expect, it, vi } from "vitest";
import type { CoreClient } from "@/lib/core";
import { type CacheReads, pageFiles } from "./page-files";

const TARGET = { server: "https://hq.example.org", domain: "alpha" };
const ENTRY = { id: "p1", name: "a.page.html", drive: "notes", path: "a.page.html", kind: "file" };

function world(unsent: unknown) {
  const entry = { ...ENTRY, revision: "7", content_id: "sha256:drive" };
  const call = vi.fn(async () => ({ entry, ...(unsent === null ? {} : { unsent }) }));
  const reads: CacheReads = {
    get: vi.fn(async () => undefined),
    text: vi.fn(async (_domain: string, _entry: string, content?: string) => ({
      text: content === "sha256:drive" ? "the drive's" : "the newest here",
    })),
    bytes: vi.fn(async () => new ArrayBuffer(0)),
  };
  const files = pageFiles({ call } as unknown as Pick<CoreClient, "call">, TARGET, reads);
  return { files, reads, call };
}

// Its journal does again what it gave to the drive: read out of the file, that would be taken for arrived.
it("reads the version it was told of, and not what waits beside it", async () => {
  const { files, reads, call } = world({ content_id: "sha256:mine", size: 4 });
  const { revision, contentId } = await files.stat("p1");
  expect([revision, contentId]).toEqual(["7", "sha256:drive"]);
  expect(reads.get).toHaveBeenCalledWith("alpha", "p1", "7");
  expect(await files.text("p1")).toBe("the drive's");

  // It was sent: the file as it is again.
  call.mockResolvedValueOnce({
    entry: { ...ENTRY, revision: "8", content_id: "sha256:mine" },
  });
  await files.stat("p1");
  await files.text("p1");
  expect(reads.text).toHaveBeenLastCalledWith("alpha", "p1", undefined);
});

it("asks for no version where nothing waits", async () => {
  const { files, reads } = world(null);
  await files.stat("p1");
  await files.text("p1");
  expect(reads.get).not.toHaveBeenCalled();
  expect(reads.text).toHaveBeenCalledWith("alpha", "p1", undefined);
});
