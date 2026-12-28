/** Looking for the node of a file that was opened by its entry: when it is asked for, and that it is told once. */
import { expect, it, vi } from "vitest";
import type { Located } from "../places/links";
import { followEntry } from "./follow-entry";

vi.mock("@/lib/crash-report", () => ({ reportFrontendError: vi.fn() }));

const drive = { server: "https://hq.example", domain: "tgdrive" };
const located = { hit: { node: { id: "n-1", title: "Plan" }, path: [] } } as unknown as Located;

const moment = () => new Promise((done) => setTimeout(done, 10));
function follow(node: () => Promise<string | null>, link = async () => located) {
  const nodeOfEntry = vi.fn(node);
  const onNode = vi.fn();
  const entryId = async () => "e-1";
  return {
    nodeOfEntry,
    onNode,
    ...followEntry({ drive, entryId, nodeOfEntry, onLink: link, onNode }),
  };
}

it("looks when it is told to and by no clock, and tells of the node once", async () => {
  let node: string | null = null;
  const { look, nodeOfEntry, onNode } = follow(async () => node);
  look();
  await moment();
  await moment();
  expect(nodeOfEntry).toHaveBeenCalledExactlyOnceWith("tgdrive", "e-1");
  node = "n-1";
  look();
  await vi.waitFor(() => expect(onNode).toHaveBeenCalledExactlyOnceWith(located.hit, "n-1"));
  look();
  await moment();
  expect(nodeOfEntry).toHaveBeenCalledTimes(2);
  expect(onNode).toHaveBeenCalledOnce();
});

it("looks once more for what moved while it looked", async () => {
  const answers: ((node: string | null) => void)[] = [];
  const { look, onNode } = follow(() => new Promise((resolve) => answers.push(resolve)));
  look();
  await moment();
  look();
  look();
  answers[0](null);
  await vi.waitFor(() => expect(answers).toHaveLength(2));
  answers[1]("n-1");
  await vi.waitFor(() => expect(onNode).toHaveBeenCalledOnce());
  await moment();
  expect(answers).toHaveLength(2);
});

it("goes on after a question that failed, and while the map does not show the node yet", async () => {
  let link: Located | "gone" = "gone";
  const { look, nodeOfEntry, onNode } = follow(
    async () => "n-1",
    async () => link as Located,
  );
  look();
  await moment();
  expect(onNode).not.toHaveBeenCalled();
  nodeOfEntry.mockRejectedValueOnce(new Error("offline"));
  look();
  await moment();
  link = located;
  look();
  await vi.waitFor(() => expect(onNode).toHaveBeenCalledOnce());
});

it("tells nobody once the file is closed", async () => {
  let answer = (_: string) => {};
  const { look, onNode, stop } = follow(
    () =>
      new Promise((resolve) => {
        answer = resolve;
      }),
  );
  look();
  await moment();
  stop();
  answer("n-1");
  await moment();
  expect(onNode).not.toHaveBeenCalled();
});
