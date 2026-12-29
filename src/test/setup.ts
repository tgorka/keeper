import "@testing-library/jest-dom/vitest";
import { configure } from "@testing-library/react";
import { beforeEach, vi } from "vitest";
import type { ShellRegistryVm } from "@/lib/ipc/client";
import { riverFailureStore, riverGroundStore } from "@/lib/room/river-state";
import { homeStore } from "@/lib/stores/hidden-views";
import { resetLeafDraftsForTest } from "@/lib/stores/leaf-drafts";
import { forgetRecordingsFilter } from "@/lib/stores/recordings-filter";
import { shellRegistryStore } from "@/lib/stores/shell-registry";
import { typedAhead } from "@/lib/typed-ahead";
import SHELL_REGISTRY_SNAPSHOT from "../../catalogue/shell-registry.json";

// The shell registry, as `App` would have fetched it before mounting the shell
// (story 124.2): the one committed snapshot `keeper-cli`'s test writes, so a
// component rendered alone sees the registry the real composition answers. The
// home is settled with none, as on a device in no organisation.
beforeEach(() => {
  typedAhead();
  resetLeafDraftsForTest();
  forgetRecordingsFilter();
  riverFailureStore.getState().setFailed(false);
  riverGroundStore.getState().setMounted(false);
  homeStore.setState({ home: null, settled: true });
  shellRegistryStore.setState({
    registry: SHELL_REGISTRY_SNAPSHOT as ShellRegistryVm,
    failed: false,
    hadRiver: false,
  });
});

// Testing Library's `findBy*` and `waitFor` default to a 1000 ms budget, which
// is a wall-clock number in a suite that runs 217 files in parallel on three
// throttled cores. A component that resolves an IPC promise and then waits for
// a React commit can exceed it purely because the box is busy — and the failure
// reads as "the element was never rendered", which sends the next reader
// looking for a logic bug in code that is correct.
//
// Measured during epic 45's wave-2 gate: five `findByTestId` assertions in
// document-viewer.test.tsx failed inside a full-suite run, and all 22 tests in
// that file passed when it ran alone, twice, with nothing changed in between.
//
// Five seconds, because this number only has to exceed the worst scheduling
// delay — a genuinely missing element still fails, five seconds later.
configure({ asyncUtilTimeout: 5000 });

// jsdom does not implement matchMedia; the shell hook and theme provider need it.
if (!window.matchMedia) {
  window.matchMedia = vi.fn().mockImplementation((query: string) => ({
    matches: false,
    media: query,
    onchange: null,
    addListener: vi.fn(),
    removeListener: vi.fn(),
    addEventListener: vi.fn(),
    removeEventListener: vi.fn(),
    dispatchEvent: vi.fn(),
  }));
}

// jsdom lacks the Pointer Capture and scrollIntoView APIs that Radix UI
// (DropdownMenu / AlertDialog and friends) touch on open. Stub them so those
// primitives can mount and open under Testing Library's `fireEvent`.
if (!Element.prototype.hasPointerCapture) {
  Element.prototype.hasPointerCapture = vi.fn(() => false);
}
if (!Element.prototype.setPointerCapture) {
  Element.prototype.setPointerCapture = vi.fn();
}
if (!Element.prototype.releasePointerCapture) {
  Element.prototype.releasePointerCapture = vi.fn();
}
if (!Element.prototype.scrollIntoView) {
  Element.prototype.scrollIntoView = vi.fn();
}

// jsdom lacks ResizeObserver, which Radix's Popper (DropdownMenu content) uses
// to position itself; without it the menu content never mounts.
if (!globalThis.ResizeObserver) {
  globalThis.ResizeObserver = class {
    observe() {}
    unobserve() {}
    disconnect() {}
  };
}

// jsdom has no `Range.getBoundingClientRect`, which the session bar reads to tell whether the
// model's name is cut (`useBarFold`). Like every element here, a range lays out as 0x0; a test
// that needs a geometry arranges its own (`use-bar-fold.test.tsx`).
if (!Range.prototype.getBoundingClientRect) {
  Range.prototype.getBoundingClientRect = () => new DOMRect();
}

// jsdom performs no layout, so every element reports a 0x0 bounding rect. A
// virtualised list asks the scroll element how tall it is and renders a window
// of that height, which means an unshimmed jsdom renders exactly zero rows and
// every assertion about the note list fails for a reason that has nothing to do
// with the component.
//
// The shim answers with one screen — and ONLY when the real answer is all
// zeros, so any test that arranges a real geometry still sees its own numbers.
//
// It also stops at the edge of a CodeMirror editor, and that exclusion is
// load-bearing rather than tidy. CodeMirror measures LINE heights with the same
// call, so an unscoped shim tells it every line is 768px tall; it then decides a
// seven-line note is taller than the screen and virtualises the middle away into
// a `<div class="cm-gap" style="height: 3840px">`. The lines are not slow to
// arrive, they are never rendered at all — so no timeout saves it, and the
// failure reads as "the link decoration was never built".
//
// It was intermittent because the measurement runs on an animation frame: a test
// that finished its assertions before that frame saw the whole document, and one
// that lost the race to a busy box saw the gap. Measured at roughly one run in
// six of `src/components/notes/` under a full-suite load; zero in eighteen after.
// jsdom's honest zeros are what CodeMirror wants — with no height to exceed, it
// renders the whole document, which is the behaviour every editor test assumes.
const VIEWPORT = { width: 1024, height: 768 };
const measure = Element.prototype.getBoundingClientRect;
Element.prototype.getBoundingClientRect = function shimmedRect(this: Element): DOMRect {
  const real = measure.call(this);
  if (real.width !== 0 || real.height !== 0 || real.x !== 0 || real.y !== 0) {
    return real;
  }
  if (this.closest(".cm-editor") !== null) {
    return real;
  }
  return {
    ...VIEWPORT,
    x: 0,
    y: 0,
    top: 0,
    left: 0,
    right: VIEWPORT.width,
    bottom: VIEWPORT.height,
    toJSON: () => ({}),
  } as DOMRect;
};
