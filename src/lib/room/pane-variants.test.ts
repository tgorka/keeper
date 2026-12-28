/**
 * jsdom lays nothing out, so what a pane looks like at a width is for a browser. What is held here is
 * what makes it follow its box: the variants break at the window's own steps, and no pane that was
 * brought over asks the window again.
 */
import { readFileSync } from "node:fs";
import { resolve } from "node:path";
import { compile } from "tailwindcss";
import { describe, expect, it } from "vitest";

const source = (path: string) => readFileSync(resolve(__dirname, "../..", path), "utf8");

describe("the pane variants", () => {
  const css = source("index.css");
  const variants = css.slice(
    css.indexOf("@custom-variant pane-sm"),
    css.indexOf("\n[data-pane-box]"),
  );

  it.each([
    ["pane-sm", 640],
    ["pane-md", 768],
    ["pane-xl", 1280],
  ])("%s asks the box, and the window only outside one, at %i px", async (variant, px) => {
    // The variants alone: the utility is enough to see what they make of it.
    const { build } = await compile(`${variants}\n@tailwind utilities;`);
    const made = build([`${variant}:hidden`]).replace(/\s+/g, " ");
    expect(made).toContain(`@container pane (width >= ${px}px) { display: none; }`);
    expect(made).toContain(
      `@media (width >= ${px / 16}rem) { &:where(:not([data-pane-box] *)) { display: none; } }`,
    );
  });

  it("names the provider's box as their container", () => {
    expect(css).toMatch(/\[data-pane-box\] \{\s*container: pane \/ inline-size;\s*\}/);
  });
});

/** Of each pane, how many of the window's breakpoints it keeps, and on what. */
const PANES: Record<string, { kept: number; on?: string }> = {
  "components/graph/graph-pane.tsx": { kept: 0 },
  "components/graph/entry-node-button.tsx": { kept: 1, on: "<DialogContent" },
  "components/settings/connection-form.tsx": { kept: 0 },
  "components/settings/left-out-section.tsx": { kept: 0 },
  "components/settings/proposed-texts.tsx": { kept: 0 },
  "components/agents/session-attachments.tsx": { kept: 1, on: "<DialogContent" },
  "components/approval/drafted-section.tsx": { kept: 0 },
  "components/ui/alert.tsx": { kept: 0 },
  // Touch sizes, which belong to the device's tier.
  "components/agents/agent-answer.tsx": { kept: 2, on: "min-h-11" },
  "components/agents/session-drives.tsx": { kept: 1, on: "min-h-11" },
  "components/agents/session-mention.tsx": { kept: 1, on: "min-h-11" },
  "components/home/home-choices.tsx": { kept: 1, on: "phone ?" },
  "components/home/home-pane.tsx": { kept: 0 },
};

it.each(Object.entries(PANES))("%s asks its box", (path, { kept, on }) => {
  const text = source(path);
  const asked = [...text.matchAll(/(?<=["'`\s:])(?:max-)?(?:sm|md|lg|xl|2xl):(?=[a-z[-])/g)];
  expect(asked.map((each) => each[0])).toHaveLength(kept);
  for (const each of asked) {
    expect(text.slice(Math.max(0, each.index - 160), each.index + 40)).toContain(on);
  }
});

/** What gives way in a narrow box alone, and stays as it is in the window. */
it.each([
  ["components/layout/chat-list-pane.tsx", "@max-[768px]/pane:max-w-60"],
  ["components/agents/agents-window.tsx", "@max-[768px]/pane:w-60"],
])("%s narrows its list in a narrow box", (path, narrow) => {
  expect(source(path)).toContain(narrow);
});

it("holds a panel and the strip around it to the box's floor", () => {
  const strip = source("components/layout/panel-strip.tsx");
  expect(strip.match(/PANEL_MIN_WIDTH_CLASS,\s*PANEL_BOX_MIN_WIDTH_CLASS/g)).toHaveLength(2);
});
