/** The conversation on the map as the map holds it: the line that opens it, and what it is about. */
import { act, fireEvent, render, renderHook, screen, waitFor } from "@testing-library/react";
import { beforeEach, describe, expect, it, vi } from "vitest";
import { AskLine } from "./ask-line";
import { useTalk } from "./use-talk";

// Node 25+ defines a global `localStorage` that shadows jsdom's.
const jsdomWindow = (globalThis as { jsdom?: { window: Window } }).jsdom?.window;
if (
  typeof window !== "undefined" &&
  typeof window.localStorage?.getItem !== "function" &&
  jsdomWindow?.localStorage
) {
  Object.defineProperty(window, "localStorage", {
    configurable: true,
    value: jsdomWindow.localStorage,
  });
}

const BOX = { left: 0, top: 0, width: 340, height: 46 };
const WALK = { title: "Harbor walk", link: "keeper://d/tgdrive/node/f-1" };
const NOTES = { title: "Notes", link: "keeper://d/tgdrive/node/n-1" };

beforeEach(() => window.localStorage.clear());

describe("the line on the bank", () => {
  it("asks by name, to write and to speak", () => {
    const [onAsk, onSpeak] = [vi.fn(), vi.fn()];
    render(<AskLine bounds={BOX} name="Nixi" onAsk={onAsk} onSpeak={onSpeak} />);
    fireEvent.click(screen.getByRole("button", { name: "Ask Nixi" }));
    fireEvent.click(screen.getByRole("button", { name: "Dictate to Nixi" }));
    expect([onAsk.mock.calls.length, onSpeak.mock.calls.length]).toEqual([1, 1]);
  });

  it("offers no microphone where nothing hears one", () => {
    render(<AskLine bounds={BOX} name="Nixi" onAsk={() => {}} />);
    expect(screen.queryByRole("button", { name: "Dictate to Nixi" })).toBeNull();
  });
});

describe("what the map holds of it", () => {
  it("calls whom it asks by the pinned conversation's name", async () => {
    const pinned = async () => ({ label: "Nixi", threadId: "t-nixi", environmentId: null });
    const { result } = renderHook(() => useTalk(true, null, pinned));
    expect(result.current.name).toBe("your agent");
    await waitFor(() => expect(result.current.name).toBe("Nixi"));
  });

  it("stays as it was left, and never where nobody can be talked to", () => {
    const first = renderHook(({ here }) => useTalk(here, WALK), { initialProps: { here: true } });
    expect(first.result.current).toMatchObject({ open: false, subject: WALK });
    act(() => first.result.current.ask());
    expect(first.result.current.open).toBe(true);
    first.rerender({ here: false });
    expect(first.result.current.open).toBe(false);
    first.unmount();
    expect(renderHook(() => useTalk(true, null)).result.current.open).toBe(true);
  });

  it("starts the microphone for a press alone: folded and opened again it is quiet", () => {
    const { result } = renderHook(() => useTalk(true, null));
    act(() => result.current.speak());
    expect(result.current).toMatchObject({ open: true, dictate: 1 });
    act(() => result.current.fold());
    act(() => result.current.ask());
    expect(result.current).toMatchObject({ open: true, dictate: 0 });
  });

  it("quiets dictation and asked focus without changing open state or storage", () => {
    const { result } = renderHook(() => useTalk(true, null));
    act(() => {
      result.current.ask();
      result.current.speak();
    });
    expect(result.current).toMatchObject({ open: true, dictate: 1, asked: 1 });
    expect(window.localStorage.getItem("keeper:river-talk-open")).toBe("1");
    act(() => result.current.quiet());
    expect(result.current).toMatchObject({ open: true, dictate: 0, asked: 0 });
    expect(window.localStorage.getItem("keeper:river-talk-open")).toBe("1");
  });

  it("leaves out a subject taken off until something else is before the person", () => {
    const { result, rerender } = renderHook(({ about }) => useTalk(true, about), {
      initialProps: { about: WALK },
    });
    act(() => result.current.removeSubject());
    expect(result.current.subject).toBeNull();
    rerender({ about: NOTES });
    expect(result.current.subject).toEqual(NOTES);
    rerender({ about: WALK });
    expect(result.current.subject).toEqual(WALK);
  });
});
