import { expect, it, vi } from "vitest";
import { pressLink, setLinkOpener } from "./link-opener";

vi.mock("@/lib/crash-report", () => ({ reportFrontendError: vi.fn() }));

it("opens nothing in a window without a shell", async () => {
  expect(await pressLink("keeper://view/notes")).toBe(false);
});

it("asks the main window's opener once that is loaded", async () => {
  await import("./open-link");
  const { resetCoreClientForTest } = await import("@/lib/core");
  const call = vi.fn(async () => {
    throw new Error("refused");
  });
  resetCoreClientForTest({ call } as never);
  expect(await pressLink("keeper://view/notes")).toBe(false);
  expect(call).toHaveBeenCalledWith("link.resolve", { link: "keeper://view/notes" });
  resetCoreClientForTest();
  setLinkOpener(null);
});
