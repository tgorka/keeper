/**
 * A first page told in part ({@link usePages}, E05-REQ-23): when it stands, and when it does not.
 */
import { act, renderHook } from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";
import { type Page, usePages } from "./use-pages";

interface Hit {
  id: string;
}
type Question = { text: string; after?: string | null };

const OPTIONS = { pause: 0, quiet: true, idOf: (hit: Hit) => hit.id, failure: "It failed." };
const page = (ids: string, more: Partial<Page<Hit>> = {}): Page<Hit> => ({
  hits: [...ids].map((id) => ({ id })),
  count: ids.length,
  next: null,
  failed: [],
  ...more,
});

/** A source whose every asking is answered by hand. */
function open() {
  const asked: {
    question: Question;
    soFar?: (part: Page<Hit>) => void;
    land: (whole: Page<Hit>) => void;
    fail: (why: unknown) => void;
  }[] = [];
  const ask = vi.fn(
    (question: Question, soFar?: (part: Page<Hit>) => void) =>
      new Promise<Page<Hit>>((land, fail) => asked.push({ question, soFar, land, fail })),
  );
  const hook = renderHook(
    ({ text, refresh }) => usePages(ask, text === null ? null : { text }, { ...OPTIONS, refresh }),
    { initialProps: { text: "a" as string | null, refresh: 0 } },
  );
  const now = () => {
    const { status, hits, slow, partial, next } = hook.result.current.results;
    return { status, ids: hits.map(({ id }) => id).join(""), slow, partial, next };
  };
  return { asked, hook, now };
}

const PART = page("bd", { slow: ["team"] });

describe("a page told in part", () => {
  afterEach(() => vi.restoreAllMocks());

  it("stands until the whole takes its place, and nothing is read after it before", async () => {
    const { asked, hook, now } = open();
    act(() => asked[0].soFar?.(PART));
    expect(now()).toEqual({
      status: "ready",
      ids: "bd",
      slow: ["team"],
      partial: null,
      next: null,
    });
    act(() => hook.result.current.loadMore());
    // A tick waits for the whole, and is read behind it, with no part.
    hook.rerender({ text: "a", refresh: 1 });
    expect(asked).toHaveLength(1);
    await act(async () => asked[0].land(page("abcd", { next: "4", count: 9 })));
    expect(now()).toEqual({ status: "ready", ids: "abcd", slow: [], partial: null, next: "4" });
    expect(asked).toHaveLength(2);
    expect(asked[1].question.after).toBeUndefined();
    expect(asked[1].soFar).toBeUndefined();
    await act(async () => asked[1].land(page("abcd", { next: "4", count: 9 })));
    act(() => hook.result.current.loadMore());
    expect(asked[2].question.after).toBe("4");
    expect(asked[2].soFar).toBeUndefined();
  });

  it("is dropped once something else is asked, or the whole is there", async () => {
    const { asked, hook, now } = open();
    hook.rerender({ text: "b", refresh: 0 });
    act(() => asked[0].soFar?.(PART));
    expect(now()).toMatchObject({ status: "loading", ids: "" });
    await act(async () => asked[1].land(page("xyz")));
    act(() => asked[1].soFar?.(PART));
    expect(now()).toMatchObject({ ids: "xyz", slow: [] });
  });

  it("stays when the whole fails, and waits for nothing any more", async () => {
    const { asked, now } = open();
    act(() => asked[0].soFar?.(PART));
    await act(async () => asked[0].fail(new Error("no")));
    expect(now()).toEqual({
      status: "ready",
      ids: "bd",
      slow: [],
      partial: "It failed.",
      next: null,
    });
  });

  it("is no news behind a whole answer whose next page failed", async () => {
    const { asked, hook, now } = open();
    await act(async () => asked[0].land(page("ab", { next: "2", count: 4 })));
    act(() => hook.result.current.loadMore());
    await act(async () => asked[1].fail(new Error("no")));
    expect(now()).toMatchObject({ status: "failed", ids: "ab" });
    hook.rerender({ text: "a", refresh: 1 });
    expect(asked).toHaveLength(3);
    expect(asked[2].soFar).toBeUndefined();
  });

  it("is no news behind an answer that found nothing", async () => {
    const { asked, hook } = open();
    await act(async () => asked[0].land(page("")));
    hook.rerender({ text: "a", refresh: 1 });
    expect(asked).toHaveLength(2);
    expect(asked[1].soFar).toBeUndefined();
  });

  it("drops retired transition partials and finals behind a quiet refresh", async () => {
    const asked: {
      question: Question;
      soFar?: (part: Page<Hit>) => void;
      land: (whole: Page<Hit>) => void;
    }[] = [];
    const ask = vi.fn(
      (question: Question, soFar?: (part: Page<Hit>) => void) =>
        new Promise<Page<Hit>>((land) => asked.push({ question, soFar, land })),
    );
    const hook = renderHook(
      ({ text, refresh }) =>
        usePages(ask, text === null ? null : { text }, {
          ...OPTIONS,
          transition: true,
          refresh,
        }),
      { initialProps: { text: "a" as string | null, refresh: 0 } },
    );
    await act(async () => asked[0].land(page("ab")));
    expect(hook.result.current.results.hits.map(({ id }) => id).join("")).toBe("ab");

    // Start refresh gen 2, then supersede it with question "b" (gen 3) and verify stale gen 2
    // partial/final transition commits cannot overwrite gen 3.
    hook.rerender({ text: "a", refresh: 1 });
    expect(asked).toHaveLength(2);
    hook.rerender({ text: "b", refresh: 1 });
    expect(asked).toHaveLength(3);
    act(() => asked[1].soFar?.(PART));
    await act(async () => asked[1].land(page("stale")));
    await act(async () => asked[2].land(page("fresh")));
    expect(hook.result.current.results.hits.map(({ id }) => id).join("")).toBe("fresh");
    expect(hook.result.current.results.slow).toEqual([]);
  });

  it("does not re-request the same next cursor while a transition page commit is still pending", async () => {
    const asked: {
      question: Question;
      land: (whole: Page<Hit>) => void;
    }[] = [];
    const ask = vi.fn(
      (question: Question) => new Promise<Page<Hit>>((land) => asked.push({ question, land })),
    );
    const hook = renderHook(() =>
      usePages(ask, { text: "a" }, { ...OPTIONS, transition: true, refresh: 0 }),
    );
    await act(async () => asked[0].land(page("ab", { next: "2", count: 6 })));
    expect(asked).toHaveLength(1);

    act(() => hook.result.current.loadMore());
    expect(asked).toHaveLength(2);
    expect(asked[1].question.after).toBe("2");

    // Resolve page 2 and flush only the async continuation (before React commits the transition):
    // `pending` is false, `results.next` is still "2", yet another `loadMore()` must not re-ask "2".
    asked[1].land(page("cd", { next: "4", count: 6 }));
    await Promise.resolve();
    await Promise.resolve();
    hook.result.current.loadMore();
    expect(asked).toHaveLength(2);

    // Once the transition commits, the new cursor "4" is requested normally.
    await act(async () => {});
    expect(hook.result.current.results.next).toBe("4");
    act(() => hook.result.current.loadMore());
    expect(asked).toHaveLength(3);
    expect(asked[2].question.after).toBe("4");
  });
});
