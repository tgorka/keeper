/** On a phone or a tablet a page takes Keeperbook's whole screen (K3-REQ-04, KB/AD-8). */
import { afterEach, expect, it, vi } from "vitest";
import { type CoreClient, resetCoreClientForTest } from "@/lib/core";
import { capabilitiesStore, DEFAULT_CAPABILITIES } from "@/lib/stores/capabilities";
import { homeStore } from "@/lib/stores/home";
import { keeperbookStore } from "@/lib/stores/keeperbook";
import { primaryViewStore } from "@/lib/stores/primary-view";
import { homeVm } from "@/test/home-vm";
import { openInKeeperbook } from "./open-in-keeperbook";

vi.mock("@/lib/crash-report", () => ({ reportFrontendError: vi.fn() }));

const holding = (...domains: string[]) =>
  resetCoreClientForTest({
    call: async () => ({
      domains: domains.map((domain) => ({ domain, server: "https://hq.example" })),
    }),
  } as unknown as CoreClient);
const open = () => openInKeeperbook("alpha", "e1", "Tuesday.page.html");

afterEach(() => {
  resetCoreClientForTest();
  keeperbookStore.getState().closePage();
  primaryViewStore.getState().setView("inbox");
  homeStore.getState().reset();
  capabilitiesStore.setState({ capabilities: DEFAULT_CAPABILITIES });
});

it("opens the page there", async () => {
  holding("alpha");
  capabilitiesStore.setState({ capabilities: { ...DEFAULT_CAPABILITIES, notes: true } });
  expect(await open()).toBe(true);
  expect(primaryViewStore.getState().view).toBe("keeperbook");
  expect(keeperbookStore.getState().page).toEqual({
    server: "https://hq.example",
    domain: "alpha",
    entryId: "e1",
    title: "Tuesday",
  });
});

it("leaves it to the viewer where Keeperbook is not shown, or the domain is not here", async () => {
  holding("alpha");
  expect(await open()).toBe(false);
  capabilitiesStore.setState({ capabilities: { ...DEFAULT_CAPABILITIES, notes: true } });
  homeStore.getState().applyHome(homeVm({ hiddenViews: ["notes", "keeperbook"] }));
  expect(await open()).toBe(false);
  homeStore.getState().reset();
  holding("beta");
  expect(await open()).toBe(false);
  expect(keeperbookStore.getState().page).toBeNull();
  expect(primaryViewStore.getState().view).toBe("inbox");
});
