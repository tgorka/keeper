/**
 * `inert` as a browser has it. jsdom gives the focus to what is `inert`, and leaves it with what becomes so: a test of who has the
 * keyboard would then be green where a person has lost it.
 */
import { beforeEach, vi } from "vitest";

const outOfReach = (element: Element | null) => element?.closest("[inert]") != null;

/** For each test of a file. `vi.restoreAllMocks` takes it back. */
export function focusAsInABrowser(): void {
  beforeEach(() => {
    const { focus } = HTMLElement.prototype;
    vi.spyOn(HTMLElement.prototype, "focus").mockImplementation(function (this: HTMLElement, how) {
      if (!outOfReach(this)) focus.call(this, how);
    });
    // What had it when it became so loses it, once the page is drawn.
    const page = new MutationObserver(() =>
      requestAnimationFrame(() => {
        const { activeElement } = document;
        if (outOfReach(activeElement)) (activeElement as HTMLElement).blur();
      }),
    );
    page.observe(document, { subtree: true, attributes: true, attributeFilter: ["inert"] });
    return () => page.disconnect();
  });
}

/** The same once, for a test that wants it by itself. Answers what takes it away again. */
export function refuseInertFocus(): () => void {
  const { focus } = HTMLElement.prototype;
  HTMLElement.prototype.focus = function (options) {
    if (this.closest("[inert]") === null) focus.call(this, options);
  };
  return () => {
    HTMLElement.prototype.focus = focus;
  };
}
