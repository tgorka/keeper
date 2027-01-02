/**
 * Compositor and raster-cost invariants for WebKitGTK on Linux:
 * - no full-screen `backdrop-filter` / `backdrop-blur` on modal scrims;
 * - no live Gaussian `filter: blur(...)` behind the writing stone's scroll area;
 * - no stacked `drop-shadow(...) drop-shadow(...)` filter chains, no double hover brightness on
 *   `.journey-plane` cutouts, and no filter on the full-stage connections SVG or live-animated
 *   Spike canvas/hearts;
 * - real cascade-verified `animation-play-state: paused` rules covering background ambient
 *   animations and paused-window spinners under dialogs, sheets, inline confirmations, open files,
 *   rooms, Places list, Connections, expanded inspector, and expanded stone waterline rings without
 *   mutating `data-ambient` (INV-16);
 * - safe `contain: layout paint` on list-only scroll containers (never wrapping CodeMirror viewers)
 *   and bounded `box-shadow` blur radii including unitless-zero offsets.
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

/**
 * Extract the blur radius (px) of every shadow layer in a `box-shadow` value.
 * Handles unitless `0` offsets (e.g. `0 24px 64px` -> `64`, `0 0 44px` -> `44`) as well as
 * `inset` layers and multiple comma-separated shadows containing `color-mix(...)`.
 */
function parseBoxShadowBlurs(value: string): number[] {
  const blurs: number[] = [];
  for (const layer of value.split(/,(?![^(]*\))/)) {
    // Strip function calls like `color-mix(...)` and `var(...)` so inner percentages/numbers
    // are never mistaken for shadow length tokens.
    let stripped = layer;
    while (/\([^()]*\)/.test(stripped)) {
      stripped = stripped.replace(/\([^()]*\)/g, "");
    }
    const lengths: number[] = [];
    for (const token of stripped.trim().split(/\s+/)) {
      if (token === "0") {
        lengths.push(0);
      } else {
        const px = /^(-?\d+(?:\.\d+)?)px$/.exec(token);
        if (px !== null) lengths.push(Number(px[1]));
      }
    }
    if (lengths.length >= 3) blurs.push(lengths[2]);
  }
  return blurs;
}

/**
 * Extract animation-related rules (`animation:` and `animation-play-state:`) from a CSS file so
 * jsdom's CSSOM evaluates the exact selectors, `:has()`/`:is()` clauses, and cascade specificity
 * without stumbling on unrelated CSS nesting blocks elsewhere in the stylesheet.
 *
 * jsdom's CSSOM does not expand the `animation` shorthand into its `animation-play-state: running`
 * longhand, so any non-`none` `animation:` declaration is paired with explicit
 * `animation-play-state: running` in the same rule. That makes specificity regressions (e.g. a
 * `(0,4,0)` pause rule losing to a `(0,5,0)` shorthand) fail immediately in jsdom as in WebKitGTK.
 */
function extractAnimationCss(css: string): string {
  const clean = stripComments(css);
  const rules: string[] = [];
  let i = 0;
  while (i < clean.length) {
    const open = clean.indexOf("{", i);
    if (open === -1) break;
    const header = clean.slice(i, open).trim();
    let depth = 1;
    let j = open + 1;
    while (j < clean.length && depth > 0) {
      if (clean[j] === "{") depth += 1;
      else if (clean[j] === "}") depth -= 1;
      j += 1;
    }
    const body = clean.slice(open + 1, j - 1);
    if (!header.startsWith("@") && /\banimation(?:-play-state)?\s*:/.test(body)) {
      const decls = body
        .split(";")
        .map((d) => d.trim())
        .filter((d) => /^animation(?:-play-state)?\s*:/.test(d));
      const hasRunningShorthand = decls.some(
        (d) => /^animation\s*:/.test(d) && !/^animation\s*:\s*none\b/.test(d),
      );
      const hasExplicitPlayState = decls.some((d) => /^animation-play-state\s*:/.test(d));
      if (hasRunningShorthand && !hasExplicitPlayState) {
        decls.push("animation-play-state: running");
      }
      if (decls.length > 0) {
        rules.push(`${header} { ${decls.join("; ")}; }`);
      }
    }
    i = j;
  }
  return rules.join("\n");
}

afterEach(() => {
  act(() => addAccountStore.getState().closeAddAccount());
  cleanup();
  for (const style of document.head.querySelectorAll("style[data-compositor-test]")) {
    style.remove();
  }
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

describe("writing-stone scrim, hover brightness, and drop-shadow filter budget", () => {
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

  it("does not apply a second picture-level brightness filter on .journey-plane stone hover", () => {
    const river = stripComments(readSrc("components/graph-journey/river.css"));
    // No unscoped `.journey-stone:hover .journey-cutout` rule may stack on top of `.journey-plane ... img`.
    expect(river).not.toMatch(/(?:^|\n)\s*\.journey-stone:hover\s+\.journey-cutout\s*\{/);
    expect(river).toMatch(
      /\.journey-stage:not\(\.journey-plane\)\s+\.journey-stone:hover\s+\.journey-cutout\s*\{/,
    );
  });

  it("keeps full-stage connections SVG and animated Spike canvas/hearts free of drop-shadow and paints shades before strokes", () => {
    const connectionsCss = stripComments(readSrc("components/graph-journey/connections.css"));
    const linesRule = /\.connections-lines\s*\{([^}]*)\}/.exec(connectionsCss)?.[1];
    expect(linesRule).toBeDefined();
    expect(linesRule).not.toContain("drop-shadow");
    expect(connectionsCss).toMatch(
      /\.connections-line-shade\s*\{[^}]*stroke:\s*var\(--river-pill\)/,
    );

    const connectionsTsx = readSrc("components/graph-journey/connections.tsx");
    const shadeIndex = connectionsTsx.indexOf('className="connections-line-shade"');
    const lineIndex = connectionsTsx.indexOf('className="connections-line"');
    expect(shadeIndex).toBeGreaterThan(-1);
    expect(lineIndex).toBeGreaterThan(shadeIndex);
    // All shade paths must be mapped in their own pass before all foreground paths.
    expect(connectionsTsx.slice(shadeIndex, lineIndex)).toContain("edgePaths.map");

    const river = stripComments(readSrc("components/graph-journey/river.css"));
    const furRule = /\.journey-spike-fur\s*\{([^}]*)\}/.exec(river)?.[1];
    const heartRule = /\.journey-spike-heart\s*\{([^}]*)\}/.exec(river)?.[1];
    expect(furRule).not.toContain("drop-shadow");
    expect(heartRule).not.toContain("drop-shadow");
    // The full-stage `.journey-spike-layer` must never carry a filter (including Dusk tint).
    for (const match of river.matchAll(/([^{}]*\.journey-spike-layer[^{}]*)\{([^}]*)\}/g)) {
      expect(match[2], match[1].trim()).not.toMatch(/\bfilter\s*:/);
    }
    expect(river).toMatch(
      /\.journey-view\[data-light="dusk"\]\s+\.journey-spike-pine\s*\{[^}]*brightness\(/,
    );
    expect(river).toMatch(
      /\.journey-view\[data-light="dusk"\]\s+\.journey-spike-heart\s+path\s*\{[^}]*color-mix\(in srgb,\s*var\(--river-edge-links-to\)\s+86%,\s*black\)/,
    );
    const spikeTsx = readSrc("components/graph-journey/spike.tsx");
    expect(spikeTsx).toContain('ctx.globalCompositeOperation = "source-atop"');
    expect(spikeTsx).toContain("const DUSK_DIM_ALPHA = 0.14;");
  });
});

describe("pure-CSS ambient animation pausing verified via computed styles", () => {
  const river = readSrc("components/graph-journey/river.css");
  const riverSearch = readSrc("components/graph-journey/river-search.css");
  const places = readSrc("components/graph-journey/places/places.css");

  function mountRiverFixture() {
    const style = document.createElement("style");
    style.dataset.compositorTest = "";
    style.textContent = [
      // Tailwind utilities present at runtime in `src/index.css`.
      ".animate-spin, .motion-safe\\:animate-spin { animation: spin 1s linear infinite; animation-play-state: running; }",
      extractAnimationCss(river),
      extractAnimationCss(riverSearch),
      extractAnimationCss(places),
    ].join("\n");
    document.head.appendChild(style);

    const { container } = render(
      <section className="journey-view" data-motion="full" data-ambient="running">
        <div className="journey-body">
          <div className="journey-map-shell">
            <div className="journey-map">
              <div className="journey-stage journey-backdrop">
                <span className="journey-lantern-glow" />
                <span className="journey-pool-ring" />
                <span className="journey-leaf" />
                <span className="journey-streak" />
                <span className="journey-glint" />
              </div>
              <div className="journey-stage journey-plane">
                <div className="journey-river-ripples">
                  <span className="journey-river-ring" />
                </div>
                <ul className="journey-stones">
                  <li className="journey-stone place-stone place-drawn">
                    <span className="journey-lamp">
                      <span className="journey-lamp-glow" />
                    </span>
                    <div className="journey-face">
                      <div className="place-stone-state" data-tone="live">
                        <span className="place-stone-state-dot" />
                      </div>
                      <span className="place-stone-act-spinner" />
                      <span className="journey-spin" />
                      <span className="journey-viewer-ring" />
                      <span className="journey-viewer-progress-bar" />
                      <span data-going="" />
                      <span className="animate-spin" />
                      <span className="motion-safe:animate-spin" />
                      <div className="stone-slot" />
                    </div>
                  </li>
                </ul>
                <div className="place-flags" data-motion="on">
                  <span className="place-cloth-sway" />
                  <span className="place-dot" />
                </div>
              </div>
            </div>
            <aside className="journey-water-inspector" data-expanded="false" />
          </div>
        </div>
      </section>,
    );

    const q = (selector: string) => {
      const el = container.querySelector<HTMLElement>(selector);
      if (el === null) throw new Error(`missing fixture node ${selector}`);
      return el;
    };

    const backdropTargets = [
      ".journey-lantern-glow",
      ".journey-pool-ring",
      ".journey-leaf",
      ".journey-streak",
      ".journey-glint",
    ];
    const allAmbientTargets = [
      ...backdropTargets,
      ".journey-river-ring",
      ".journey-lamp-glow",
      ".place-cloth-sway",
      ".place-dot",
      ".place-stone-state-dot",
    ];
    const spinnerTargets = [
      ".journey-spin",
      ".journey-viewer-ring",
      ".journey-viewer-progress-bar",
      "[data-going]",
      ".place-stone-act-spinner",
      ".animate-spin",
      ".motion-safe\\:animate-spin",
    ];

    const stateOf = (selector: string) => getComputedStyle(q(selector)).animationPlayState;
    const expectAll = (selectors: string[], expected: "running" | "paused", context: string) => {
      for (const selector of selectors) {
        expect(stateOf(selector), `${context} -> ${selector}`).toBe(expected);
      }
    };

    return {
      container,
      view: q(".journey-view"),
      plane: q(".journey-plane"),
      stone: q(".journey-stone"),
      face: q(".journey-face"),
      slot: q(".stone-slot"),
      inspector: q(".journey-water-inspector"),
      backdropTargets,
      allAmbientTargets,
      spinnerTargets,
      stateOf,
      expectAll,
    };
  }

  it("computes paused across all covering states and resumes when removed", () => {
    const f = mountRiverFixture();

    // Baseline: idle River map runs all ambient animations and waterline rings.
    f.expectAll(f.allAmbientTargets, "running", "baseline idle map");
    f.expectAll(f.spinnerTargets, "running", "baseline spinners");

    // 1. Plane attributes (`[data-filed]`, `[data-roomed]`, `[data-listing]`) pause everything,
    // including the live stone indicator (must beat its `(0,5,0)` animation shorthand).
    for (const attr of ["data-filed", "data-roomed", "data-listing"]) {
      f.plane.setAttribute(attr, "");
      f.expectAll(f.allAmbientTargets, "paused", `plane[${attr}]`);
      f.plane.removeAttribute(attr);
      f.expectAll(f.allAmbientTargets, "running", `after removing plane[${attr}]`);
    }

    // 2. Expanded/writing stone pauses the occluded `.journey-river-ring` without killing open-water ambience.
    f.plane.setAttribute("data-writing", "");
    expect(f.stateOf(".journey-river-ring")).toBe("paused");
    expect(f.stateOf(".journey-leaf")).toBe("running");
    f.plane.removeAttribute("data-writing");

    f.stone.classList.add("journey-stone-expanded");
    expect(f.stateOf(".journey-river-ring")).toBe("paused");
    expect(f.stateOf(".journey-leaf")).toBe("running");

    // 3. Nested work surfaces inside the expanded stone (`.connections`, `.folder-texts-stone`, `.place-stone-body-drilled`).
    const connections = document.createElement("div");
    connections.className = "connections";
    f.stone.appendChild(connections);
    f.expectAll(
      [...f.backdropTargets, ".place-cloth-sway", ".place-dot"],
      "paused",
      "expanded stone .connections",
    );
    connections.remove();

    for (const cls of ["folder-texts-stone", "place-stone-body-drilled"]) {
      const panel = document.createElement("div");
      panel.className = cls;
      f.face.appendChild(panel);
      f.expectAll(
        [...f.backdropTargets, ".place-cloth-sway", ".place-dot"],
        "paused",
        `expanded stone .${cls}`,
      );
      panel.remove();
    }
    f.stone.classList.remove("journey-stone-expanded");

    // 4. Expanded waterline inspector.
    f.inspector.setAttribute("data-expanded", "true");
    f.expectAll(f.allAmbientTargets, "paused", "expanded waterline inspector");
    f.inspector.setAttribute("data-expanded", "false");
    f.expectAll(f.allAmbientTargets, "running", "collapsed waterline inspector");

    // 5. Inline Companion confirmation `.stone-confirm[aria-modal="true"]`.
    const confirm = document.createElement("div");
    confirm.className = "stone-confirm";
    confirm.setAttribute("aria-modal", "true");
    f.slot.appendChild(confirm);
    f.expectAll(f.allAmbientTargets, "paused", "inline .stone-confirm modal");
    confirm.remove();
    f.expectAll(f.allAmbientTargets, "running", "after closing .stone-confirm");

    // 6. Direct-child River overlays: `.journey-file-box`, `.journey-viewer-backdrop`, `.journey-action-backdrop`, `.journey-relation`.
    for (const cls of [
      "journey-file-box",
      "journey-viewer-backdrop",
      "journey-action-backdrop",
      "journey-relation",
    ]) {
      const overlay = document.createElement("div");
      overlay.className = cls;
      f.view.appendChild(overlay);
      f.expectAll(f.allAmbientTargets, "paused", `direct child .${cls}`);
      if (cls === "journey-file-box") {
        overlay.setAttribute("data-hidden", "");
        f.expectAll(f.allAmbientTargets, "running", "hidden .journey-file-box");
      }
      overlay.remove();
    }

    // 7. Body-portaled Dialog, Sheet, AlertDialog overlays and AddAccountOverlay.
    for (const slot of ["dialog-overlay", "sheet-overlay", "alert-dialog-overlay"]) {
      const overlay = document.createElement("div");
      overlay.setAttribute("data-slot", slot);
      document.body.appendChild(overlay);
      f.expectAll(f.allAmbientTargets, "paused", `body > [data-slot="${slot}"]`);
      overlay.remove();
    }
    const addAccount = document.createElement("div");
    addAccount.setAttribute("data-over-view", "");
    addAccount.setAttribute("aria-modal", "true");
    f.container.appendChild(addAccount);
    f.expectAll(f.allAmbientTargets, "paused", "AddAccountOverlay sibling");
    addAccount.remove();
    f.expectAll(f.allAmbientTargets, "running", "after closing AddAccountOverlay");

    // 8. Window hidden/blurred (`data-ambient="paused"`) pauses every spinner including Tailwind `.animate-spin` and `.motion-safe:animate-spin`.
    f.view.setAttribute("data-ambient", "paused");
    f.expectAll(f.spinnerTargets, "paused", 'data-ambient="paused" spinners');
    f.view.setAttribute("data-ambient", "running");
    f.expectAll(f.spinnerTargets, "running", 'data-ambient="running" spinners');
  });

  it("detects shorthand specificity regressions in the test harness itself", () => {
    const style = document.createElement("style");
    style.dataset.compositorTest = "";
    style.textContent = extractAnimationCss(`
      .v[data-motion="full"] .s[data-tone="live"] .dot { animation: breathe 1s infinite; }
      .p[data-filed] .s .dot { animation-play-state: paused; }
    `);
    document.head.appendChild(style);
    const { container } = render(
      <div className="v" data-motion="full">
        <div className="p" data-filed="">
          <div className="s" data-tone="live">
            <span className="dot" />
          </div>
        </div>
      </div>,
    );
    const dot = container.querySelector<HTMLElement>(".dot");
    expect(dot).not.toBeNull();
    // Lower-specificity `(0,4,0)` pause rule must lose to `(0,5,0)` animation shorthand.
    expect(getComputedStyle(dot as HTMLElement).animationPlayState).toBe("running");
  });

  it("keeps .place-strip-part focus outline inset inside .journey-map", () => {
    const riverClean = stripComments(river);
    const placesClean = stripComments(places);
    const mapFocus =
      /\.journey-map\s+:is\(button,\s*input,\s*select\):focus-visible[^{]*\{[^}]*\}/.exec(
        riverClean,
      )?.[0];
    const stripFocus = /\.journey-map\s+\.place-strip-part:focus-visible\s*\{[^}]*\}/.exec(
      placesClean,
    )?.[0];
    expect(mapFocus).toBeDefined();
    expect(stripFocus).toBeDefined();
    const style = document.createElement("style");
    style.dataset.compositorTest = "";
    // Replace `:focus-visible` with `[data-focus]` so jsdom computes the exact cascade specificity.
    style.textContent = `${mapFocus}\n${stripFocus}`.replace(/:focus-visible/g, "[data-focus]");
    document.head.appendChild(style);
    const { container } = render(
      <div className="journey-map">
        <button type="button" className="place-strip-part" data-focus="">
          Part
        </button>
      </div>,
    );
    const btn = container.querySelector<HTMLElement>(".place-strip-part");
    expect(btn).not.toBeNull();
    expect(getComputedStyle(btn as HTMLElement).outlineOffset).toBe("-2px");
  });

  it("keeps :has() selectors inside pause rules bounded to direct child/sibling combinators", () => {
    const pausedBlocks = (css: string) =>
      [...stripComments(css).matchAll(/([^{}]+)\{\s*animation-play-state:\s*paused;\s*\}/g)].map(
        ([, sel]) => sel.trim(),
      );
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

  it("keeps CodeMirror-hosting file panes uncontained while containing the list-only folder view", () => {
    expect(readSrc("components/layout/files-pane.tsx")).not.toContain("[contain:layout_paint]");
    // Viewer-capable scroll wrapper in files-phone-pane must not contain mounted editors.
    expect(readSrc("components/files/files-phone-pane.tsx")).not.toMatch(
      /ref=\{scrollRef\}[^>]*\[contain:layout_paint\]/,
    );
    // List-only branch in read-only-root carries containment with vertical focus-ring padding,
    // and entry rows keep left padding so wrapped action buttons do not clip their focus ring.
    const readOnlyRoot = readSrc("components/files/read-only-root.tsx");
    expect(readOnlyRoot).toContain(
      'className="-my-1 flex flex-col gap-1 py-1 [contain:layout_paint] [overflow-wrap:anywhere]"',
    );
    expect(readOnlyRoot).toContain('"flex flex-wrap items-center gap-1 rounded-md pr-3 pl-1"');
  });

  it("parses unitless zero offsets and caps box-shadow blur radii to <= 32px in River stylesheets", () => {
    // Prove the parser catches oversized blur radii preceded by unitless zero offsets.
    expect(
      parseBoxShadowBlurs(
        "0 24px 64px color-mix(in oklab, var(--river-jade-deep) 70%, transparent)",
      ),
    ).toEqual([64]);
    expect(
      parseBoxShadowBlurs(
        "inset 0 0 0 1px var(--search-line), 0 0 44px color-mix(in srgb, var(--river-lantern) 13%, transparent)",
      ),
    ).toEqual([0, 44]);

    for (const rel of [
      "components/graph-journey/river.css",
      "components/graph-journey/river-search.css",
      "components/graph-journey/cypher/cypher.css",
    ]) {
      const css = stripComments(readSrc(rel));
      for (const match of css.matchAll(/box-shadow\s*:([^;]+);/g)) {
        for (const blur of parseBoxShadowBlurs(match[1])) {
          expect(blur, `${rel}: box-shadow ${match[1].trim()}`).toBeLessThanOrEqual(32);
        }
      }
    }
  });
});

describe("search bar unfold compositor and style-recalc budget", () => {
  it("scales a fixed-size GPU-composited veil instead of resizing a full-width radial gradient", () => {
    const css = stripComments(readSrc("components/graph-journey/river-search.css"));
    const veil = /(?:^|\n)\.journey-search-veil\s*\{([^}]*)\}/.exec(css)?.[1];
    expect(veil).toBeDefined();
    expect(veil).toMatch(/\bwidth:\s*320px;/);
    expect(veil).toMatch(/\bheight:\s*160px;/);
    expect(veil).toMatch(/\btransform:\s*scale\(/);
    expect(veil).toMatch(/\bwill-change:\s*opacity;/);
    expect(veil).not.toMatch(/\bbackdrop-filter\s*:/);
  });

  it("avoids universal descendant style recalcs on .journey-plane[data-sunk] and :has() on .journey-topline", () => {
    const searchCss = stripComments(readSrc("components/graph-journey/river-search.css"));
    expect(searchCss).not.toMatch(/\.journey-plane\[data-sunk\]\s*\*/);
    const sunk = /\.journey-plane\[data-sunk\]\s*\{([^}]*)\}/.exec(searchCss)?.[1];
    expect(sunk).toBeDefined();
    expect(sunk).not.toMatch(/\bpointer-events\s*:/);
    expect(searchCss).toMatch(
      /\.journey-plane\[data-sunk\]::after\s*\{[^}]*pointer-events:\s*auto;/,
    );

    const controlsCss = stripComments(readSrc("components/graph-journey/river-controls.css"));
    expect(controlsCss).not.toMatch(
      /\.journey-topline:has\(\.journey-search:not\(\[data-state="folded"\]\)\)/,
    );
    expect(controlsCss).toMatch(/\.journey-topline\[data-search\]/);
  });
});
