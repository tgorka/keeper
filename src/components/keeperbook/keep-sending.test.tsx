/** What goes on beside the screen: begun once, whatever view is shown, and the word of a window that was outrun. */
import { act, cleanup, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { afterEach, beforeEach, expect, it, vi } from "vitest";

const session = vi.hoisted(() => ({
  createSender: vi.fn(),
  outrun: null as null | (() => void),
  mayGo: true,
}));
vi.mock("@/lib/crash-report", () => ({ reportFrontendError: vi.fn() }));
vi.mock("@/lib/core", () => ({ coreClient: () => ({}) }));
vi.mock("@/lib/keeperbook/session", () => ({
  createSender: session.createSender,
  mayGo: () => session.mayGo,
  onOutrun: (listener: () => void) => {
    session.outrun = listener;
  },
}));
const waits = vi.hoisted(() => ({ now: false }));
vi.mock("@/lib/keeperbook/waits", () => ({ somethingWaits: async () => waits.now }));

beforeEach(() => {
  vi.resetModules();
  session.createSender.mockClear();
  session.outrun = null;
});
afterEach(cleanup);

it("begins once in a window, however often Keeperbook is opened", async () => {
  const { keepSending } = await import("./keep-sending");
  keepSending();
  keepSending();
  expect(session.createSender).toHaveBeenCalledTimes(1);
});

it.each([true, false])("at the start of keeper only where something waits (%s)", async (now) => {
  waits.now = now;
  const { useKeeperbookWaiting } = await import("@/hooks/use-keeperbook-waiting");
  const App = () => {
    useKeeperbookWaiting();
    return null;
  };
  render(<App />);
  if (now) await waitFor(() => expect(session.createSender).toHaveBeenCalledTimes(1));
  else {
    await act(() => new Promise((resolve) => setTimeout(resolve, 50)));
    expect(session.createSender).not.toHaveBeenCalled();
  }
});

it("a window that a newer keeper outran asks to be reloaded, and not before its pages are safe", async () => {
  const { Toaster } = await import("@/components/ui/sonner");
  const { keepSending, NOT_YET_SENTENCE, OUTRUN_SENTENCE } = await import("./keep-sending");
  const reload = vi.fn();
  render(<Toaster />);
  keepSending(reload);
  expect(screen.queryByText(OUTRUN_SENTENCE)).toBeNull();
  act(() => session.outrun?.());
  expect(await screen.findByText(OUTRUN_SENTENCE)).toBeInTheDocument();
  session.mayGo = false;
  fireEvent.click(screen.getByRole("button", { name: "Reload" }));
  expect(await screen.findByText(NOT_YET_SENTENCE)).toBeInTheDocument();
  expect(reload).not.toHaveBeenCalled();
  expect(screen.getByText(OUTRUN_SENTENCE)).toBeInTheDocument();
  session.mayGo = true;
  fireEvent.click(screen.getByRole("button", { name: "Reload" }));
  expect(reload).toHaveBeenCalledTimes(1);
});
