/** Waiting for the node of a file that was opened by its entry: when it is looked for, and that it is told once. */
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { createCoreClient, resetCoreClientForTest } from "@/lib/core";
import { type RiverTransport, riverTransport } from "../../../../dev/river-transport";
import type { Located } from "../places/links";
import { followEntry } from "./follow-entry";

vi.mock("@/lib/crash-report", () => ({ reportFrontendError: vi.fn() }));

const drive = { server: "https://hq.example", domain: "tgdrive" };
const located = { hit: { node: { id: "n-1", title: "Plan" }, path: [] } } as unknown as Located;
let transport: RiverTransport;
beforeEach(() => {
  transport = riverTransport();
  resetCoreClientForTest(createCoreClient(transport));
});
afterEach(() => resetCoreClientForTest());

const moment = () => new Promise((done) => setTimeout(done, 10));
function follow(node: () => Promise<string | null>, link = async () => located) {
  const nodeOfEntry = vi.fn(node);
  const onNode = vi.fn();
  const stop = followEntry({
    drive,
    entryId: async () => "e-1",
    nodeOfEntry,
    onLink: link,
    onNode,
  });
  return { nodeOfEntry, onNode, stop };
}

it("looks at once and whenever the graph moved, and tells of the node once", async () => {
  let node: string | null = null;
  const { nodeOfEntry, onNode } = follow(async () => node);
  await moment();
  expect(nodeOfEntry).toHaveBeenCalledExactlyOnceWith("tgdrive", "e-1");
  await moment();
  // By no clock.
  expect(nodeOfEntry).toHaveBeenCalledOnce();
  node = "n-1";
  transport.emit();
  await vi.waitFor(() => expect(onNode).toHaveBeenCalledExactlyOnceWith(located.hit, "n-1"));
  expect(transport.watching()).toBe(0);
  transport.emit();
  await moment();
  expect(onNode).toHaveBeenCalledOnce();
});

it("looks once more for what moved while it looked", async () => {
  const answers: ((node: string | null) => void)[] = [];
  const { onNode } = follow(() => new Promise((resolve) => answers.push(resolve)));
  await moment();
  transport.emit();
  transport.emit();
  answers[0](null);
  await vi.waitFor(() => expect(answers).toHaveLength(2));
  answers[1]("n-1");
  await vi.waitFor(() => expect(onNode).toHaveBeenCalledOnce());
});

it("goes on after a question that failed, and while the map does not show the node yet", async () => {
  let link: Located | "gone" = "gone";
  const { nodeOfEntry, onNode } = follow(
    async () => "n-1",
    async () => link as Located,
  );
  await moment();
  expect(onNode).not.toHaveBeenCalled();
  nodeOfEntry.mockRejectedValueOnce(new Error("offline"));
  transport.emit();
  await moment();
  link = located;
  transport.emit();
  await vi.waitFor(() => expect(onNode).toHaveBeenCalledOnce());
});

it("tells nobody once the file is closed", async () => {
  let answer = (_: string) => {};
  const { onNode, stop } = follow(
    () =>
      new Promise((resolve) => {
        answer = resolve;
      }),
  );
  await moment();
  stop();
  answer("n-1");
  await moment();
  expect(onNode).not.toHaveBeenCalled();
  expect(transport.watching()).toBe(0);
});
