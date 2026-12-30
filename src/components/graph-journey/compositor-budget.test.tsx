/**
 * Compositor and raster-cost invariants for WebKitGTK on Linux:
 * - no full-screen `backdrop-filter` / `backdrop-blur` on modal scrims;
 * - no live Gaussian `filter: blur(...)` behind the writing stone's scroll area;
 * - no stacked `drop-shadow(...) drop-shadow(...)` filter chains and no filter on the full-stage
 *   connections SVG or live-animated Spike canvas/hearts;
 * - pure-CSS `animation-play-state: paused` rules covering background ambient animations under
 *   dialogs, sheets, open files, rooms, Places list, Connections, expanded inspector, and expanded
 *   stone waterline rings without mutating `data-ambient` (INV-16);
 * - safe `contain: layout paint` on scrollable lists and bounded `box-shadow` blur radii.
 */
import { readdirSync, readFileSync } from "node:fs";
import { resolve } from "node:path";
import { act, cleanup, render } from "@testing-library/react";
import { afterEach, describe, expect, it } from "vitest";
import { AddAccountOverlay } from "@/components/auth/add-account-overlay";
import {
  AlertDialog,
  AlertDialogContent,
  AlertDialogDescription,
  AlertDialogTitle,
} from "@/components/ui/alert-dialog";
import { Dialog, DialogContent, DialogDescription, DialogTitle } from "@/components/ui/dialog";
import { Sheet, SheetContent, SheetDescription, SheetTitle } from "@/components/ui/sheet";
import { addAccountStore } from "@/lib/stores/add-account";

const SRC = resolve(__dirname, "../..");
const readSrc = (rel: string) => readFileSync(resolve(SRC, rel), "utf8");
const stripComments = (css: string) => css.replace(/\/\*[\s\S]*?\*\//g, "");

/** Collect all `.css` files under a directory relative to `src/`. */
function cssFilesUnder(relDir: string): string[] {
  const base = resolve(SRC, relDir);
  return readdirSync(base, { recursive: true, encoding: "utf8" })
    .filter((entry) => entry.endsWith(".css"))
    .map((entry) => `${relDir}/${entry}`);
}

afterEach(() => {
  act(() => addAccountStore.getState().closeAddAccount());
  cleanup();
});

describe("modal overlay scrims avoid full-screen backdrop-blur", () => {
  const OVERLAY_SOURCES = [
    "components/ui/dialog.tsx",
    "components/ui/sheet.tsx",
    "components/ui/alert-dialog.tsx",
    "components/auth/add-account-overlay.tsx",
  ];

  it.each(OVERLAY_SOURCES)("%s has no backdrop-blur or backdrop-filter", (rel) => {
    const source = readSrc(rel);
    expect(source).not.toMatch(/backdrop-blur|backdrop-filter/);
  });

  it("renders Dialog, Sheet, AlertDialog, and AddAccountOverlay scrims without backdrop-blur", () => {
    render(
      <Dialog open>
        <DialogContent>
          <DialogTitle>Dialog title</DialogTitle>
          <DialogDescription>Dialog body</DialogDescription>
        </DialogContent>
      </Dialog>,
    );
    const dialogOverlay = document.querySelector<HTMLElement>('[data-slot="dialog-overlay"]');
    expect(dialogOverlay).not.toBeNull();
    expect(dialogOverlay?.className).not.toMatch(/backdrop-blur/);
    expect(dialogOverlay?.className).toContain("bg-black/40");
    cleanup();

    render(
      <Sheet open>
        <SheetContent>
          <SheetTitle>Sheet title</SheetTitle>
          <SheetDescription>Sheet body</SheetDescription>
        </SheetContent>
      </Sheet>,
    );
    const sheetOverlay = document.querySelector<HTMLElement>('[data-slot="sheet-overlay"]');
    expect(sheetOverlay).not.toBeNull();
    expect(sheetOverlay?.className).not.toMatch(/backdrop-blur/);
    expect(sheetOverlay?.className).toContain("bg-black/40");
    cleanup();

    render(
      <AlertDialog open>
        <AlertDialogContent>
          <AlertDialogTitle>Alert title</AlertDialogTitle>
          <AlertDialogDescription>Alert body</AlertDialogDescription>
        </AlertDialogContent>
      </AlertDialog>,
    );
    const alertOverlay = document.querySelector<HTMLElement>('[data-slot="alert-dialog-overlay"]');
    expect(alertOverlay).not.toBeNull();
    expect(alertOverlay?.className).not.toMatch(/backdrop-blur/);
    expect(alertOverlay?.className).toContain("bg-black/40");
    cleanup();

    act(() => addAccountStore.getState().openAddAccount());
    render(<AddAccountOverlay />);
    const addAccount = document.querySelector<HTMLElement>('[aria-label="Add account"]');
    expect(addAccount).not.toBeNull();
    expect(addAccount?.className).not.toMatch(/backdrop-blur/);
    expect(addAccount?.className).toContain("bg-background/95");
  });
});

describe("writing-stone scrim and drop-shadow filter budget", () => {
  it("feathers [data-writing] .journey-face::before with a mask instead of filter: blur()", () => {
    const css = stripComments(readSrc("components/graph-journey/writing-stone.css"));
    expect(css).not.toMatch(/filter:\s*blur\(/);
    const faceBefore = /\[data-writing\]\s+\.journey-face::before\s*\{([^}]*)\}/.exec(css)?.[1];
    expect(faceBefore).toBeDefined();
    expect(faceBefore).toContain("mask-image:");
  });

  it("never chains multiple drop-shadow() calls in a single filter declaration", () => {
    for (const rel of cssFilesUnder("components/graph-journey")) {
      const css = stripComments(readSrc(rel));
      for (const match of css.matchAll(/filter\s*:([^;]+);/g)) {
        const count = (match[1].match(/drop-shadow\(/g) ?? []).length;
        expect(count, `${rel}: ${match[0]}`).toBeLessThanOrEqual(1);
      }
    }
  });

  it("keeps full-stage connections SVG and animated Spike canvas/hearts free of drop-shadow", () => {
    const connections = stripComments(readSrc("components/graph-journey/connections.css"));
    const linesRule = /\.connections-lines\s*\{([^}]*)\}/.exec(connections)?.[1];
    expect(linesRule).toBeDefined();
    expect(linesRule).not.toContain("drop-shadow");
    expect(connections).toMatch(/\.connections-line-shade\s*\{[^}]*stroke:\s*var\(--river-pill\)/);

    const river = stripComments(readSrc("components/graph-journey/river.css"));
    const furRule = /\.journey-spike-fur\s*\{([^}]*)\}/.exec(river)?.[1];
    const heartRule = /\.journey-spike-heart\s*\{([^}]*)\}/.exec(river)?.[1];
    expect(furRule).not.toContain("drop-shadow");
    expect(heartRule).not.toContain("drop-shadow");
  });
});

describe("pure-CSS ambient animation pausing under overlays and open surfaces", () => {
  const river = stripComments(readSrc("components/graph-journey/river.css"));
  const places = stripComments(readSrc("components/graph-journey/places/places.css"));

  const pausedBlocks = (css: string) =>
    [...css.matchAll(/([^{}]+)\{\s*animation-play-state:\s*paused;\s*\}/g)].map(([, sel]) =>
      sel.trim(),
    );

  it("pauses River background ambience under modals, files, rooms, Places, and expanded stones", () => {
    const combined = pausedBlocks(river).join("\n");
    for (const trigger of [
      '[data-slot="dialog-overlay"]',
      '[data-slot="sheet-overlay"]',
      '[data-slot="alert-dialog-overlay"]',
      '[data-over-view][aria-modal="true"]',
      ".journey-file-box:not([data-hidden])",
      ".journey-viewer-backdrop",
      ".journey-file-workspace",
      ".journey-action-backdrop",
      "[data-filed]",
      "[data-roomed]",
      "[data-listing]",
      '[data-expanded="true"]',
      "[data-writing]",
      ".journey-stone-expanded",
    ]) {
      expect(combined, `river.css missing pause trigger ${trigger}`).toContain(trigger);
    }
    for (const animTarget of [
      ".journey-lantern-glow",
      ".journey-pool-ring",
      ".journey-leaf",
      ".journey-streak",
      ".journey-glint",
      ".journey-river-ring",
      ".journey-lamp-glow",
    ]) {
      expect(combined, `river.css missing paused target ${animTarget}`).toContain(animTarget);
    }
  });

  it("pauses Places flag and stone-status animations under modals, files, rooms, and Places", () => {
    const combined = pausedBlocks(places).join("\n");
    for (const trigger of [
      '[data-slot="dialog-overlay"]',
      '[data-slot="sheet-overlay"]',
      '[data-slot="alert-dialog-overlay"]',
      '[data-over-view][aria-modal="true"]',
      ".journey-file-box:not([data-hidden])",
      "[data-filed]",
      "[data-roomed]",
      "[data-listing]",
      '[data-expanded="true"]',
    ]) {
      expect(combined, `places.css missing pause trigger ${trigger}`).toContain(trigger);
    }
    for (const animTarget of [".place-cloth-sway", ".place-dot", ".place-stone-state-dot"]) {
      expect(combined, `places.css missing paused target ${animTarget}`).toContain(animTarget);
    }
  });

  it("keeps :has() selectors inside pause rules scoped to direct child/sibling combinators", () => {
    for (const [name, css] of [
      ["river.css", river],
      ["places.css", places],
    ] as const) {
      for (const selector of pausedBlocks(css)) {
        for (const chunk of selector.split(":has(").slice(1)) {
          let depth = 1;
          let end = 0;
          for (; end < chunk.length && depth > 0; end += 1) {
            if (chunk[end] === "(") depth += 1;
            if (chunk[end] === ")") depth -= 1;
          }
          const inner = chunk.slice(0, end - 1);
          expect(inner, `${name} :has(${inner})`).not.toContain(":hover");
          // Each relative selector branch inside `:has(...)` begins with `>` or `+` so WebKit
          // never registers an unbounded descendant invalidation scope over virtualized lists.
          for (const branch of inner.split(",")) {
            expect(branch.trim(), `${name} branch in :has()`).toMatch(/^[>+]/);
          }
        }
      }
    }
  });
});

describe("scroll containment and bounded box-shadow radii", () => {
  it("applies contain: layout paint to major River scroll containers", () => {
    const checks: [string, RegExp][] = [
      [
        "components/graph-journey/river.css",
        /\.journey-face-scroller\s*\{[^}]*contain:\s*layout paint;/,
      ],
      [
        "components/graph-journey/river.css",
        /\.journey-water-inner\s*\{[^}]*contain:\s*layout paint;/,
      ],
      [
        "components/graph-journey/river.css",
        /\.journey-comments-body\s*\{[^}]*contain:\s*layout paint;/,
      ],
      ["components/graph-journey/river.css", /\.journey-vlist\s*\{[^}]*contain:\s*layout paint;/],
      [
        "components/graph-journey/places/places.css",
        /\.place-stone-body\s*\{[^}]*contain:\s*layout paint;/,
      ],
      [
        "components/graph-journey/places/places-list.css",
        /\.places-rows\s*\{[^}]*contain:\s*layout paint;/,
      ],
      [
        "components/graph-journey/connections.css",
        /\.connections-list,\s*\.connections-members\s*\{[^}]*contain:\s*layout paint;/,
      ],
      [
        "components/graph-journey/river-search.css",
        /\.journey-search-sheet\s*\{[^}]*contain:\s*layout paint;/,
      ],
    ];
    for (const [rel, pattern] of checks) {
      expect(stripComments(readSrc(rel)), `${rel} -> ${pattern}`).toMatch(pattern);
    }
  });

  it("caps box-shadow blur radii to <= 32px in River stylesheets", () => {
    for (const rel of [
      "components/graph-journey/river.css",
      "components/graph-journey/river-search.css",
      "components/graph-journey/cypher/cypher.css",
    ]) {
      const css = stripComments(readSrc(rel));
      for (const match of css.matchAll(/box-shadow\s*:([^;]+);/g)) {
        // Parse the 3rd px length (blur radius) of each shadow layer.
        for (const layer of match[1].split(/,(?![^(]*\))/)) {
          const px = [...layer.matchAll(/(?:^|\s)(-?\d+(?:\.\d+)?)px\b/g)].map((m) => Number(m[1]));
          if (px.length >= 3) {
            expect(px[2], `${rel}: box-shadow layer "${layer.trim()}"`).toBeLessThanOrEqual(32);
          }
        }
      }
    }
  });
});
