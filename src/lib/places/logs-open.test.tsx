/**
 * A log opened over the map (graph-modules E05 S5, D-94): read at the press, shown as text and as nothing
 * else, and refused in Rust's words.
 */
import { fireEvent, render, screen, waitFor } from "@testing-library/react";
import { beforeEach, describe, expect, it, vi } from "vitest";

vi.mock("@/lib/ipc/client", async (original) => ({
  ...(await original<typeof import("@/lib/ipc/client")>()),
  logRead: vi.fn(),
  frontendErrorReport: vi.fn(async () => undefined),
}));

import { openerFor } from "@/lib/contributions/node-open";
import { logRead } from "@/lib/ipc/client";
import type { LogVm } from "@/lib/ipc/gen/LogVm";
import { type LogAt, logId } from "./log-at";
import { LogsOpen } from "./logs-open";

const DAY = 24 * 60 * 60_000;
const OWN: LogAt = { domain: "alpha", device: null };
const DESK: LogAt = { domain: "alpha", device: "id-desk" };
const LINES = [
  "10:00 WARN sent Authorization: Bearer ***",
  "10:01 WARN see https://evil.example/x and <a href='https://evil.example'>this</a>",
  "10:02 WARN <script>document.title = 'taken'</script>",
];
const log = (over: Partial<LogVm> = {}): LogVm => ({
  lines: LINES,
  more: false,
  atMs: Date.now() - DAY,
  ...over,
});
const opened = (at: LogAt, title = "Log of desk") => ({ module: "logs", id: logId(at), title });
const show = (at: LogAt) =>
  render(<LogsOpen module="logs" space="viewer" settings={[]} at={[]} opened={opened(at)} />);
const lines = () => screen.findByRole("region", { name: "Lines of the log" });

beforeEach(() => vi.mocked(logRead).mockReset().mockResolvedValue(log()));

describe("a log on the map", () => {
  it("shows another device's newest lines with their age, fetched at the press (E05-REQ-15)", async () => {
    vi.mocked(logRead).mockResolvedValue(log({ more: true }));
    show(DESK);
    expect(screen.getByRole("status")).toHaveTextContent("Fetching the log.");
    expect((await lines()).textContent).toBe(LINES.join("\n"));
    expect(screen.getByText(/^The newest 3 lines/)).toHaveTextContent(
      "The newest 3 lines, sent 1 day ago",
    );
    expect(vi.mocked(logRead).mock.calls).toEqual([["alpha", "id-desk"]]);
  });

  it("shows this device's own, and reads it again when asked", async () => {
    show(OWN);
    expect(screen.getByRole("status")).toHaveTextContent("Reading the log.");
    await lines();
    expect(screen.getByText(/^3 lines/)).toHaveTextContent("3 lines, last line 1 day ago");
    vi.mocked(logRead).mockResolvedValue(log({ lines: [...LINES, "10:03 INFO newer"] }));
    fireEvent.click(screen.getByRole("button", { name: "Read again" }));
    await waitFor(async () => expect((await lines()).textContent).toContain("newer"));
    expect(vi.mocked(logRead).mock.calls).toEqual([
      ["alpha", null],
      ["alpha", null],
    ]);
  });

  it("is text alone: no link is one and nothing in it is run", async () => {
    show(DESK);
    const { innerHTML } = await lines();
    expect((await lines()).querySelectorAll("a, script, img, iframe, button")).toHaveLength(0);
    expect(innerHTML).toContain("&lt;script&gt;");
    expect(document.title).not.toBe("taken");
  });

  it("says why it cannot be shown, and that a log is empty", async () => {
    const refusal = { code: "internal", accountId: null, retriable: false };
    vi.mocked(logRead).mockRejectedValueOnce({
      ...refusal,
      message: "Logs are shown in your own drive alone.",
    });
    const view = show(DESK);
    expect(await screen.findByRole("alert")).toHaveTextContent(
      "Logs are shown in your own drive alone.",
    );
    view.unmount();
    vi.mocked(logRead).mockResolvedValue(log({ lines: [], atMs: null }));
    show(OWN);
    expect(await screen.findByText("There is no line in this log.")).toBeInTheDocument();
  });

  it("opens in the frame of every module, by the fill the registry names", async () => {
    const NodeOpen = await openerFor("logs");
    render(<NodeOpen opened={opened(DESK)} onClose={() => {}} />);
    expect(screen.getByRole("dialog", { name: "Log of desk" })).toBeInTheDocument();
    expect((await lines()).textContent).toContain("Bearer ***");
  });
});
