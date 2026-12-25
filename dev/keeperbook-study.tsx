/**
 * The page of Keeperbook alone, to draw on: `bun run dev`, then `/dev/keeperbook-study.html`. Nothing is saved.
 * `strokes=5000` fills the page, `template=cornell` (any of the eleven) sets the paper, `dark` the night, `sample` puts words,
 * a highlight and a person on it. `dev/measure-keeperbook.ts` drives it.
 */
import "@/index.css";
import { useMemo, useRef, useState } from "react";
import { createRoot } from "react-dom/client";
import { PageSurface } from "@/components/keeperbook/canvas/page-surface";
import { MemoryModel } from "@/components/keeperbook/canvas/test/memory-model";
import { newElementId } from "@/lib/keeperbook/ink/id";
import {
  ELEMENT_ATTRIBUTE,
  type SurfaceHandle,
  type ToolId,
  type ToolState,
} from "@/lib/keeperbook/tools";
import type { PageElement, PagePeer, PageTemplate, StrokeElement } from "@/lib/keeperbook/types";

const query = new URLSearchParams(location.search);
const count = Number(query.get("strokes") ?? 0);
const template = (query.get("template") ?? "dots") as PageTemplate;
const TOOLS: readonly ToolId[] = [
  "pen",
  "marker",
  "eraser",
  "lasso",
  "text",
  "room",
  "hand",
  "pointer",
];

let seed = 173;
const random = () => {
  seed = (seed * 16807) % 2147483647;
  return seed / 2147483647;
};

/** Letters as a hand makes them: loops of about fifteen points. */
function letter(model: MemoryModel, x: number, y: number, ink: StrokeElement["ink"]): PageElement {
  const points = [0, 0];
  const pressure = [0.4];
  const n = 13 + Math.floor(random() * 5);
  const wide = 40 + random() * 40;
  const high = 60 + random() * 70;
  const turns = 1 + random() * 1.2;
  for (let i = 1; i < n; i += 1) {
    const t = (i / n) * turns * Math.PI * 2;
    points.push(Math.round(i * 5 + wide * Math.sin(t)), Math.round(high * (Math.cos(t) - 1) * 0.5));
    pressure.push(0.35 + 0.4 * Math.abs(Math.sin(t)));
  }
  return {
    type: "stroke",
    id: newElementId(),
    rev: 1,
    band: model.doc.bands[Math.floor(y / 40)].id,
    x: Math.round(x * 10) / 10,
    y: Math.round((y % 40) * 10) / 10,
    kind: "pen",
    ink,
    width: 2.4,
    points,
    pressure,
  };
}

function makePage(): MemoryModel {
  const wide = template === "board";
  // 70 letters to a row: 5,000 fill about three screens.
  const rows = Math.ceil(count / 70);
  const model = new MemoryModel({ template, width: wide ? 2400 : 1200 }, Math.max(40, rows + 12));
  const elements: PageElement[] = [];
  for (let i = 0; i < count; i += 1) {
    const ink = i % 900 > 840 ? "red" : i % 700 > 600 ? "blue" : "ink";
    elements.push(letter(model, 66 + (i % 70) * 15.2, 110 + Math.floor(i / 70) * 40, ink));
  }
  if (query.has("sample")) {
    elements.push({
      type: "stroke",
      id: newElementId(),
      rev: 1,
      band: model.doc.bands[9].id,
      x: 300,
      y: 20,
      kind: "marker",
      ink: "mark",
      width: 32,
      points: [0, 0, 1300, -10, 2600, 10, 1400, 30, 200, 0],
      pressure: null,
    });
    elements.push({
      type: "text",
      id: "sampletext",
      rev: 1,
      band: model.doc.bands[9].id,
      x: 320,
      y: 0,
      w: 300,
      ink: "ink",
      size: "body",
      html: "Words under the ink",
    });
  }
  if (elements.length > 0) {
    model.remote({ kind: "add", elements });
  }
  return model;
}

/** The design's inks and paper (§1): in the app the page's own style gives them. */
const COLOURS = `
#study { --kb-paper: #f4f2ec; --kb-guide: #d6d5cb; --kb-dot: #c8c6bb; --kb-dim: #5c655e; --kb-warn: #895912;
  --kb-ink-ink: #1a1f1c; --kb-ink-blue: #064e83; --kb-ink-red: #982431; --kb-ink-green: #00594e;
  --kb-ink-orange: #854006; --kb-ink-ochre: #735006; --kb-ink-teal: #075161; --kb-ink-grey: #58605a; --kb-ink-mark: #f4dd93 }
.dark #study { --kb-paper: #0d1210; --kb-guide: #29322e; --kb-dot: #39443e; --kb-dim: #98a49b; --kb-warn: #d9a441;
  --kb-ink-ink: #e4e9e4; --kb-ink-blue: #75bfff; --kb-ink-red: #ff9494; --kb-ink-green: #57d2bd;
  --kb-ink-orange: #ffb263; --kb-ink-ochre: #e4c065; --kb-ink-teal: #6fcbdf; --kb-ink-grey: #bcc6be; --kb-ink-mark: #493d16 }`;

const ADA: PagePeer = { actorId: "ada", clientId: "c1", name: "Ada", elementId: null };

function Study() {
  const model = useMemo(makePage, []);
  const [tools, setTools] = useState<ToolState>({
    tool: (query.get("tool") ?? "pen") as ToolId,
    pen: { ink: "ink", width: 2.4 },
    marker: { ink: "mark", width: 32 },
    eraser: { mode: query.get("eraser") === "part" ? "part" : "stroke", width: 20 },
    fingerDraws: false,
    penOnly: false,
    shapeHold: true,
    follow: true,
  });
  const [, redraw] = useState(0);
  const [peers, setPeers] = useState<readonly PagePeer[]>([ADA]);
  const surface = useRef<SurfaceHandle>(null);
  useMemo(() => model.subscribe(() => redraw((n) => n + 1)), [model]);
  Object.assign(window, {
    study: {
      model,
      surface: () => surface.current,
      tool: (tool: ToolId) => setTools((now) => ({ ...now, tool })),
      eraser: (mode: ToolState["eraser"]["mode"]) =>
        setTools((now) => ({ ...now, eraser: { ...now.eraser, mode } })),
      touch: (elementId: string) => setPeers([{ ...ADA, elementId }]),
    },
  });
  return (
    <div id="study" className="flex h-dvh flex-col bg-secondary text-foreground">
      <style>{COLOURS}</style>
      <div className="flex gap-2 border-b bg-card p-2 text-sm">
        {TOOLS.map((tool) => (
          <button
            key={tool}
            type="button"
            aria-pressed={tools.tool === tool}
            className="rounded-sm px-2 py-1 aria-pressed:bg-secondary"
            onClick={() => setTools((now) => ({ ...now, tool }))}
          >
            {tool}
          </button>
        ))}
      </div>
      <div className="min-h-0 flex-1">
        <PageSurface ref={surface} model={model} writable tools={tools} peers={peers}>
          {[...model.doc.elements.values()].map((element) => {
            if (element.type !== "text") {
              return null;
            }
            const row = model.doc.bands.findIndex((b) => b.id === element.band);
            return (
              <div
                key={element.id}
                {...{ [ELEMENT_ATTRIBUTE]: element.id }}
                style={{
                  position: "absolute",
                  left: element.x,
                  top: row * 40 + element.y,
                  width: element.w,
                  font: "400 26px/40px var(--font-sans)",
                  color: `var(--kb-ink-${element.ink})`,
                }}
              >
                {element.html}
              </div>
            );
          })}
        </PageSurface>
      </div>
    </div>
  );
}

document.documentElement.classList.toggle("dark", query.has("dark"));
const root = document.getElementById("root");
if (root) {
  createRoot(root).render(<Study />);
}
