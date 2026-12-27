/**
 * The companion view beside keeper's own rail for its tests: the real stores, menu and toasts, with
 * `dev/companion-inside-fixture.ts` in the shell's place and boxes for what jsdom does not lay out.
 */
import { emit } from "@tauri-apps/api/event";
import { clearMocks, mockIPC } from "@tauri-apps/api/mocks";
import { cleanup, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import type { ReactNode } from "react";
import { toast } from "sonner";
import { afterEach, beforeEach, expect, vi } from "vitest";
import CompanionView from "@/components/agents-inside/companion-view";
import { notice } from "@/components/agents-inside/sidebar/acts";
import { resetListForTest } from "@/components/agents-inside/sidebar/list-state";
import { AppToaster } from "@/components/layout/app-toaster";
import { SidebarPane } from "@/components/layout/sidebar-pane";
import { SystemHints, TooltipProvider } from "@/components/ui/tooltip";
import { useCompanionInsideHere } from "@/hooks/use-companion-inside";
import { type CoreClient, resetCoreClientForTest } from "@/lib/core";
import type { ThreadRowVm } from "@/lib/ipc/gen/ThreadRowVm";
import { resetConversationNeighboursForTest } from "@/lib/places/conversation-neighbours";
import { capabilitiesStore, DEFAULT_CAPABILITIES } from "@/lib/stores/capabilities";
import { resetCompanionForTest } from "@/lib/stores/companion";
import { COMPANION_VIEW, resetCompanionInsideForTest } from "@/lib/stores/companion-inside";
import { platformStore } from "@/lib/stores/platform";
import { primaryViewStore, usePrimaryView } from "@/lib/stores/primary-view";
import { companionFake, type companionLinked } from "../../dev/companion-fixture";
import { type InsideFake, insideFake, manyThreads } from "../../dev/companion-inside-fixture";
import { MOCK_LINUX_FACTS } from "../../dev/mock-desktop";

export let inside: InsideFake;
export let asked: { operation: string; input: Record<string, unknown> }[];
let width = 1416;
/** Before {@link draw}: how wide the window is. */
export const setWidth = (px: number): void => {
  width = px;
};

export const last = <T,>(all: readonly T[]): T | undefined => all[all.length - 1];
export const lastCall = (name: string) =>
  last(inside.calls.filter(({ command }) => command === name));
export const SLOT = () => screen.getByRole("region", { name: "Conversation in T3 Code" });
export const shown = () => inside.place()?.shown;
export const list = () => screen.getByRole("navigation", { name: "Conversations" });
export const row = (name: RegExp, within_ = "Projects") =>
  within(screen.getByRole("tree", { name: within_ })).getByRole("treeitem", { name });
const TOAST_PX = 60;
/** Where sonner puts the newest toast, by what the toaster was told. */
function toastBox(one: Element): DOMRect {
  const toaster = one.closest<HTMLElement>("[data-sonner-toaster]");
  const px = (name: string) => Number.parseFloat(toaster?.style.getPropertyValue(name) ?? "0") || 0;
  const wide = px("--width");
  const left =
    toaster?.dataset.xPosition === "left"
      ? px("--offset-left")
      : width - px("--offset-right") - wide;
  return new DOMRect(left, 910 - px("--offset-bottom") - TOAST_PX, wide, TOAST_PX);
}
/** The slot, less what the list and the toasts' band take. */
function slotBox(): DOMRect {
  const listed = document.querySelector("[data-slot='agents-sidebar']") !== null && width > 1315;
  const band = document.querySelector<HTMLElement>("[data-slot='toast-band']");
  const left = listed ? 336 : 48;
  const taken = band === null ? 0 : Number.parseFloat(band.style.height);
  return new DOMRect(left, 40, width - left, 870 - taken);
}

/** What one of keeper's own keys is, with Alt held as Linux sends it. */
export const alt = (key: string, more: KeyboardEventInit = {}) =>
  fireEvent.keyDown(document.activeElement ?? document.body, { key, altKey: true, ...more });
export const key = (name: string, more: KeyboardEventInit = {}) => {
  const target = document.activeElement ?? document.body;
  const init = { key: name, code: name, ...more };
  const kept = fireEvent.keyDown(target, init);
  // A button is pressed by Enter in the browser itself.
  if (kept && name === "Enter" && target instanceof HTMLButtonElement) {
    fireEvent.click(target, { detail: 0 });
  }
  fireEvent.keyUp(document.activeElement ?? document.body, init);
};
export const press = (element: HTMLElement) => fireEvent.click(element, { detail: 1 });

function Shell({ children }: { children?: ReactNode }) {
  useCompanionInsideHere();
  const here = usePrimaryView() === COMPANION_VIEW;
  return (
    <TooltipProvider>
      <AppToaster />
      <SystemHints.Provider value={here}>
        <SidebarPane collapsed onToggleFold={null} />
      </SystemHints.Provider>
      {here && <CompanionView />}
      {children}
    </TooltipProvider>
  );
}

export async function draw({
  scene = "on",
  children,
  threads = manyThreads(Date.now()),
  linked,
  others = true,
}: {
  scene?: string;
  children?: ReactNode;
  threads?: ThreadRowVm[];
  /** The machines linked in the companion, and whether their list is switched on. */
  linked?: ReturnType<typeof companionLinked>;
  others?: boolean;
} = {}) {
  const companion = companionFake(scene, Date.now(), threads, linked);
  if (linked !== undefined && others)
    await companion.call("companion.other_machines", { on: true });
  resetCoreClientForTest({
    call: async (operation: string, input: unknown) => {
      if (operation === "app.domains") return { domains: [] };
      asked.push({ operation, input: (input ?? {}) as Record<string, unknown> });
      return await companion.call(operation, input);
    },
    watch: () => ({ started: Promise.resolve(), stop() {} }),
  } as unknown as CoreClient);
  const root = document.createElement("div");
  root.id = "root";
  document.body.append(root);
  render(<Shell>{children}</Shell>, { container: root });
  if (primaryViewStore.getState().view !== COMPANION_VIEW) return;
  await screen.findByRole("region", { name: "Conversation in T3 Code" });
}
export const ready = async () => {
  await screen.findByRole("tree", { name: "Projects" });
  await waitFor(() => expect(shown()).toBe(true));
};

beforeEach(() => {
  asked = [];
  width = 1416;
  resetCompanionForTest(true);
  resetCompanionInsideForTest();
  resetConversationNeighboursForTest();
  resetListForTest();
  notice(null);
  // biome-ignore lint/suspicious/noDocumentCookie: the jar is a test's own.
  document.cookie = "keeper_companion_view=; path=/; max-age=0";
  platformStore.getState().applySnapshot(MOCK_LINUX_FACTS);
  capabilitiesStore.setState({
    hydrated: true,
    capabilities: { ...DEFAULT_CAPABILITIES, trayIcon: true, companionInside: true },
  });
  primaryViewStore.setState({ view: COMPANION_VIEW });
  inside = insideFake((event, payload) => void emit(event, payload));
  mockIPC(
    (command, payload) =>
      command in inside.handlers
        ? inside.handlers[command]((payload ?? {}) as Record<string, unknown>)
        : command === "palette_query"
          ? { chats: [], contacts: [], actions: [] }
          : command === "cheat_sheet_sections"
            ? []
            : command === "wire_settings_get"
              ? { companion: true, lockHolder: null }
              : null,
    { shouldMockEvents: true },
  );
  // A toast is as high as it is drawn; the band under the client asks.
  vi.spyOn(HTMLElement.prototype, "offsetHeight", "get").mockImplementation(function (
    this: HTMLElement,
  ) {
    return this.matches("[data-sonner-toast]") ? TOAST_PX : 0;
  });
  vi.stubGlobal("matchMedia", (query: string) => {
    const most = Number(/max-width: (\d+)px/.exec(query)?.[1] ?? Number.NaN);
    return {
      matches: width <= most,
      media: query,
      addEventListener() {},
      removeEventListener() {},
    };
  });
  // jsdom lays nothing out: each thing has the box its own classes and settings give it in a window.
  vi.spyOn(Element.prototype, "getBoundingClientRect").mockImplementation(function (this: Element) {
    if (this.matches("[data-sonner-toast]")) return toastBox(this);
    const fills = this.classList.contains("fixed") && this.classList.contains("inset-0");
    if (fills || this.closest("#root") === null) return new DOMRect(0, 0, width, 910);
    if (this.matches("[data-over-view]")) return new DOMRect(48, 40, width - 48, 870);
    if (this.matches("[data-slot='companion-inside']")) return slotBox();
    return new DOMRect(0, 0, 0, 0);
  });
});
afterEach(() => {
  toast.dismiss();
  cleanup();
  document.body.innerHTML = "";
  clearMocks();
  vi.unstubAllGlobals();
  vi.restoreAllMocks();
});
