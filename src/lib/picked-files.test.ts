/** An iPhone's picked copies go to Rust at once; a computer's own files never do. */
import { beforeEach, expect, it, vi } from "vitest";
import { pickedFiles } from "./picked-files";

const take = vi.hoisted(() => vi.fn());
vi.mock("@/lib/ipc/client", () => ({ pickedTake: take }));

beforeEach(() => take.mockReset().mockResolvedValue(["/data/picked/01/a b.pdf"]));

it("lets Rust take what an iPhone's chooser copied, and goes on with where it is now", async () => {
  const picked = "file:///private/var/tmp/x-Inbox/a%20b.pdf";
  expect(await pickedFiles([picked])).toEqual(["/data/picked/01/a b.pdf"]);
  expect(take).toHaveBeenCalledExactlyOnceWith([picked]);
});

it("answers a computer's paths as they came, and nothing for nothing", async () => {
  expect(await pickedFiles("/home/ana/a.pdf")).toEqual(["/home/ana/a.pdf"]);
  expect(await pickedFiles(["/home/ana/a.pdf", "/home/ana/b"])).toHaveLength(2);
  expect(await pickedFiles(null)).toBeNull();
  expect(await pickedFiles([])).toBeNull();
  expect(take).not.toHaveBeenCalled();
});
