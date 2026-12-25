import { memo, useId } from "react";
import { type PaperTone, paperLines, TEMPLATE_IDS, TEMPLATES } from "@/lib/keeperbook/templates";
import type { PageTemplate } from "@/lib/keeperbook/types";
import { cn } from "@/lib/utils";
import { ChromeButton } from "./chrome-button";

const SAMPLE = { width: 540, height: 440 };
/** Fine guides would vanish at this size, so a sample draws them darker and heavier than the paper has them. */
const LINE = 4;
const TONE: Readonly<Record<PaperTone, string>> = {
  guide: "stroke-(--kb-dim) opacity-60",
  main: "stroke-(--kb-dim)",
  label: "stroke-(--kb-dim)",
};

/** The upper left corner of the paper itself, drawn from the same description as the page. */
export const PaperSample = memo(function PaperSample({
  template,
}: {
  readonly template: PageTemplate;
}) {
  const id = useId();
  const { dots, grid, boxes, rules } = TEMPLATES[template];
  // A step of 20 units would run together into one grey: those papers are shown nearer.
  const near = grid !== undefined || dots !== undefined ? 0.4 : 1;
  const width = SAMPLE.width * near;
  const height = SAMPLE.height * near;
  const lines = paperLines(template, { width: 1200, height: 1600 }, 0, height);
  const ticks: number[] = [];
  if (boxes !== undefined && rules !== undefined) {
    for (let y = rules.start; y < height + 40; y += rules.step) ticks.push(y - boxes.above);
  }
  return (
    <svg
      aria-hidden="true"
      viewBox={`0 0 ${width} ${height}`}
      preserveAspectRatio="xMinYMin slice"
      className="size-auto h-11 w-[52px] shrink-0 rounded-[3px] border border-border bg-(--kb-paper)"
    >
      {dots !== undefined && (
        <>
          <defs>
            <pattern id={id} patternUnits="userSpaceOnUse" width={dots.step} height={dots.step}>
              <circle cx={dots.step / 2} cy={dots.step / 2} r={2.4} className="fill-(--kb-dim)" />
            </pattern>
          </defs>
          <rect width="100%" height="100%" fill={`url(#${id})`} />
        </>
      )}
      {lines.map((line) => (
        <line
          key={`${line.x1} ${line.y1} ${line.x2} ${line.y2}`}
          x1={line.x1}
          y1={line.y1}
          x2={line.x2}
          y2={line.y2}
          strokeWidth={LINE * near}
          className={TONE[line.tone]}
        />
      ))}
      {boxes !== undefined &&
        ticks.map((y) => (
          <rect
            key={y}
            x={boxes.x}
            y={y}
            width={boxes.size}
            height={boxes.size}
            fill="none"
            strokeWidth={LINE}
            className="stroke-(--kb-dim)"
          />
        ))}
    </svg>
  );
});

export function PaperPanel({
  template,
  onChoose,
}: {
  readonly template: PageTemplate;
  onChoose(template: PageTemplate): void;
}) {
  return (
    <div className="grid grid-cols-2 gap-1">
      {TEMPLATE_IDS.map((id) => (
        <ChromeButton
          key={id}
          label={TEMPLATES[id].name}
          pressed={id === template}
          className={cn(
            "min-h-14 justify-start gap-1.5 whitespace-normal p-1 text-left leading-tight",
            id === template &&
              "font-semibold outline-2 outline-muted-foreground outline-solid -outline-offset-2",
          )}
          onClick={() => onChoose(id)}
        >
          <PaperSample template={id} />
          <span className="min-w-0">{TEMPLATES[id].name}</span>
        </ChromeButton>
      ))}
    </div>
  );
}
