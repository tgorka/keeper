/** Test-only: an open page over the stand-in surface, and the hands of a person. */
import { act, fireEvent, render, screen } from "@testing-library/react";
import { ThemeProvider } from "next-themes";
import { StrictMode } from "react";
import { vi } from "vitest";
import { writeCookie } from "@/components/ui/cookie-writer";
import type { PageElement, PagePeer } from "@/lib/keeperbook/types";
import { forgetPreferencesForTest } from "@/lib/keeperbook/ui/preferences";
import { forgetPenOnlyForTest } from "@/lib/pen-only";
import { KeeperbookPage, type KeeperbookPageProps } from "../index";
import { type FakeSession, fakeSession } from "./fake-session";
import { callsOf, resetSurface, surface } from "./fake-surface";

export const ADA: PagePeer = { actorId: "ada", clientId: "c1", name: "Ada North", elementId: null };
export const LEO: PagePeer = { actorId: "leo", clientId: "c2", name: "Leo West", elementId: null };

export function open(
  elements: readonly PageElement[] = [],
  props: Partial<KeeperbookPageProps> = {},
  session: FakeSession = fakeSession(elements),
) {
  const onClose = vi.fn();
  const onNewPage = vi.fn();
  const view = render(
    <StrictMode>
      <ThemeProvider attribute="class" defaultTheme="light" enableSystem={false}>
        <KeeperbookPage
          session={session}
          notebookName="Field notes"
          onClose={onClose}
          onNewPage={onNewPage}
          {...props}
        />
      </ThemeProvider>
    </StrictMode>,
  );
  act(() => surface.props?.onView?.({ scale: 1, x: 0, y: 0, fit: 1 }));
  return { session, onClose, onNewPage, ...view };
}
export const lastCall = (name: string) => callsOf(name).slice(-1)[0];
export const press = (name: string | RegExp) =>
  fireEvent.click(screen.getByRole("button", { name }));
export const key = (name: string, more: object = {}) =>
  fireEvent.keyDown(document.body, { key: name, ...more });
export const texts = (session: FakeSession) =>
  [...session.model.doc.elements.values()].flatMap((one) =>
    one.type === "text" ? [one.html] : [],
  );

export function atWidth(width: number) {
  vi.spyOn(HTMLElement.prototype, "clientWidth", "get").mockReturnValue(width);
}
/** What a keyboard does in an editable element, which jsdom has none of. */
export function type(box: HTMLElement, text: string) {
  const selection = document.getSelection();
  if (!selection || selection.rangeCount === 0) throw new Error("no caret");
  const range = selection.getRangeAt(0);
  const { startContainer: node, startOffset: offset } = range;
  if (node.nodeType === Node.TEXT_NODE) {
    const value = node.nodeValue ?? "";
    node.nodeValue = value.slice(0, offset) + text + value.slice(offset);
    selection.collapse(node, offset + text.length);
  } else {
    const letters = document.createTextNode(text);
    range.insertNode(letters);
    selection.collapse(letters, text.length);
  }
  fireEvent.input(box);
}

/** A device that remembers nothing yet. */
export function freshDevice(): void {
  resetSurface();
  for (const pair of document.cookie.split(";")) {
    writeCookie(`${pair.split("=")[0].trim()}=; path=/; max-age=0`);
  }
  forgetPenOnlyForTest();
  forgetPreferencesForTest();
}
