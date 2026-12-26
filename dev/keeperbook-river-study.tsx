/**
 * Keeperbook's parts on the river's own stones (story 3.4), before the river mounts them: `bun run dev`, then
 * `/dev/keeperbook-river-study.html`. `shelf` begins with the shelf, `dark` with dark paper, `inspector` leaves room for the
 * Inspector and shows the facts, `many=60` fills the notebook, `on=missing|empty|new` puts the selection elsewhere. The art,
 * the layout, the classes and the rows are the river's; the notebook lies in memory.
 */
import "@/index.css";
import "@/components/graph-journey/river.css";
import "@/components/graph-journey/writing-stone.css";
import { ArrowUpRight, FolderOpen, Info, MapPin } from "lucide-react";
import { useEffect, useState } from "react";
import { createRoot } from "react-dom/client";
import { artSources } from "@/components/graph-journey/art";
import { LANDSCAPES, shortDate } from "@/components/graph-journey/layout";
import { Boulder, FaceList, FaceRow, fileType } from "@/components/graph-journey/stone-face";
import { writingLayout } from "@/components/graph-journey/writing-layout";
import { NotebookBar } from "@/components/keeperbook/river/notebook-bar";
import { NotebookShelf } from "@/components/keeperbook/river/notebook-shelf";
import { PageFacts } from "@/components/keeperbook/river/page-facts";
import { pageFileType } from "@/components/keeperbook/river/page-mark";
import { PagePreview } from "@/components/keeperbook/river/page-preview";
import { useNotebook } from "@/components/keeperbook/river/use-notebook";
import {
  FakeShelf,
  HOME,
  notebook,
  page,
  pageText,
} from "@/components/keeperbook/shelf/test/fake-shelf";
import { type CoreClient, installCoreClient } from "@/lib/core";
import { rememberView } from "@/lib/keeperbook/river/notebook-view";
import { pageRowTitle } from "@/lib/keeperbook/river/page-row";
import type { Shelf } from "@/lib/keeperbook/shelf";
import type { InkName, PageElement, PageTemplate } from "@/lib/keeperbook/types";

const query = new URLSearchParams(location.search);
document.documentElement.classList.toggle("dark", query.has("dark"));
const inspector = query.has("inspector") ? 150 : 0;

/** Handwriting to look at, when somebody put some beside this file; made-up loops without it. */
const samples = Object.values(
  import.meta.glob<{ title: string; strokes: { c: string; w: number; pts: number[][] }[] }[]>(
    "./keeperbook-river-ink.json",
    { eager: true, import: "default" },
  ),
)[0];
let ids = 0;
const id = () => {
  ids += 1;
  return `e${String(ids).padStart(9, "0")}`;
};
function stroke(pts: readonly number[][], ink: string, width: number): PageElement {
  const [x, y] = pts[0];
  const band = Math.max(0, Math.floor(y / 40));
  return {
    type: "stroke",
    kind: ink === "mark" ? "marker" : "pen",
    id: id(),
    rev: 1,
    ink: ink as InkName,
    width,
    x,
    band: `b${band}`,
    y: y - 40 * band,
    points: pts.flatMap(([a, b]) => [Math.round((a - x) * 10), Math.round((b - y) * 10)]),
    pressure: null,
  };
}
const loops = (y: number, ink: string): PageElement =>
  stroke(
    Array.from({ length: 90 }, (_, i) => [120 + i * 7, y + 14 * Math.sin(i / 1.7)]),
    ink,
    2.4,
  );
const written = (title: string, template: PageTemplate) => {
  const sample = samples?.find((one) => one.title === title);
  const ink = sample?.strokes.map(({ c, w, pts }) => stroke(pts, c, w));
  return pageText(
    template,
    ink ?? [100, 180, 260].map((y, i) => loops(y, i === 1 ? "blue" : "ink")),
  );
};

const BOOK = notebook("Field notes");
const day = (on: number) => Date.UTC(2026, 8, on, 12);
const PAGES: [title: string, template: PageTemplate, on: number, links: number][] = [
  ["North ridge", "dots", 12, 3],
  ["Lake survey", "ruled", 10, 5],
  ["Packing list", "todo", 8, 0],
  ["Weekend list", "todo", 5, 0],
];
const made = PAGES.map(([title, , on]) =>
  page(title, day(on), { notebook: BOOK, nodeId: `n-${title}` }),
);
const memory = new FakeShelf({ notebooks: [BOOK], pages: made });
PAGES.forEach(([title, template], at) => {
  memory.texts[made[at].id] = written(title, template);
});
const add = (title: string, text: string | null, on: number, nodeId: string | null) => {
  const entry = page(title, day(on), { notebook: BOOK, nodeId });
  memory.entries.push(entry);
  if (text !== null) memory.texts[entry.id] = text;
};
if (query.has("on") || query.has("many")) {
  add("Left on the train", null, 4, "n-Left on the train");
  add("Nothing yet", pageText("grid", []), 3, "n-Nothing yet");
  add("Made this moment", pageText("dots", []), 13, null);
}
for (let i = 0; i < Number(query.get("many") ?? 0); i += 1) {
  add(`Page ${i + 1}`, memory.texts[made[i % 4].id], 2, `n-Page ${i + 1}`);
}
const shelf: Shelf = Object.assign(memory, {
  pageHere: async ({ id }: { id: string }) => memory.texts[id] ?? null,
});

interface Hit {
  node: { id: string; title: string; date: string; kind: string };
  fileExtension?: string;
  links: number;
}
const iso = (on: number) => `2026-09-${String(on).padStart(2, "0")}`;
const others: Hit[] = (
  [
    ["Sketches", 11, 0, undefined],
    ["Trail conditions", 11, 2, "md"],
    ["Route details", 9, 2, "md"],
    ["Train times", 8, 1, "md"],
    ["West bank footpath", 6, 2, "md"],
    ["Birds along the shore", 3, 2, "md"],
    ["Hut reservations", 1, 1, "md"],
  ] as const
).map(([title, on, links, fileExtension]) => ({
  node: {
    id: `n-${title}`,
    title,
    date: iso(on),
    kind: fileExtension === undefined ? "Collection" : "Resource",
  },
  fileExtension,
  links,
}));
const hits: Hit[] = [
  ...memory.entries.flatMap((one) =>
    one.nodeId == null
      ? []
      : [
          {
            node: {
              id: one.nodeId,
              title: one.title,
              date: new Date(one.changedMs).toISOString().slice(0, 10),
              kind: "Resource",
            },
            fileExtension: "page",
            links: PAGES.find(([title]) => title === one.title)?.[3] ?? 0,
          },
        ],
  ),
  ...others,
].sort((a, b) => b.node.date.localeCompare(a.node.date));

const at = { server: HOME.server, domain: HOME.domain };
const FOLDER = { id: BOOK.id, name: BOOK.name, drive: BOOK.drive, path: BOOK.path, kind: "dir" };
installCoreClient({
  call: async (operation: string, input: { node?: string }) => {
    if (operation === "files.ls") return { folder: FOLDER, entries: [], flushed: [] };
    if (operation !== "graph.view_node") throw new Error(operation);
    const entry = memory.entries.find((one) => one.nodeId === input.node);
    return {
      locator: { entry_id: entry?.id ?? null },
      parent: null,
      properties: [{ key: "okf:directory", value: `files:${at.domain}/${BOOK.id}` }],
    };
  },
} as unknown as CoreClient);
rememberView(BOOK, query.has("shelf") ? "shelf" : "list");

const ON: Record<string, string> = { missing: "n-Left on the train", empty: "n-Nothing yet" };
const say = (text: string) => {
  document.title = text;
};
const noop = () => {};

function Study() {
  const [size, setSize] = useState({ width: innerWidth, height: innerHeight });
  useEffect(() => {
    const measure = () => setSize({ width: innerWidth, height: innerHeight });
    addEventListener("resize", measure);
    return () => removeEventListener("resize", measure);
  }, []);
  const [selected, select] = useState(ON[query.get("on") ?? ""] ?? "n-North ridge");
  const [refused, refuse] = useState<string | null>(null);
  const here = useNotebook(STONE, shelf);
  const layout = writingLayout(size, "bend", inspector, []);
  const art = artSources(LANDSCAPES.bend.art);
  if (layout === null || art === null) return <p>Make the window wider.</p>;
  const hit = hits.find(({ node }) => node.id === selected) ?? hits[0];
  const row = ({ node, fileExtension, links }: Hit) => {
    const type =
      pageFileType(node.title, fileExtension) ??
      fileType({
        title: node.title,
        extension: fileExtension,
        collection: node.kind === "Collection",
      });
    return (
      <FaceRow
        id={node.id}
        of={STONE.node}
        tone={type.tone}
        selected={node.id === selected}
        onPick={() => select(node.id)}
        onOpen={() => say(`open ${node.title}`)}
        action={{
          enter: node.kind === "Collection",
          label: `Open ${node.title}`,
          title: `Open ${node.title}`,
          run: () => say(`open ${node.title}`),
        }}
      >
        <type.Icon className="journey-face-row-icon" aria-hidden />
        <span className="journey-face-item">
          <span className="journey-face-line">
            <span className="journey-face-name">{node.title}</span>
            {type.badge !== null && <span className="journey-face-ext">{type.badge}</span>}
          </span>
        </span>
        <time className="journey-face-date" dateTime={node.date}>
          {shortDate(node.date)}
        </time>
        <span className="sr-only">{links} links</span>
      </FaceRow>
    );
  };
  const type = pageFileType(hit.node.title, hit.fileExtension);
  return (
    <div className="journey-view" style={{ height: "100dvh" }}>
      <div className="journey-map-shell" style={{ flex: 1, minHeight: 0, display: "grid" }}>
        <nav className="journey-map" aria-label="River">
          <div className="journey-stage journey-backdrop" aria-hidden>
            <picture className="journey-landscape">
              <source type="image/avif" srcSet={art.avif} sizes="100vw" />
              <img src={art.fallback} alt="" />
            </picture>
          </div>
          <div
            className="journey-stage journey-plane"
            data-writing=""
            data-inspecting={inspector > 0 ? "" : undefined}
          >
            <ul className="journey-stones" aria-label="Stones">
              <li
                className="journey-stone journey-stone-expanded"
                data-place="river"
                data-placed=""
                style={layout.river}
              >
                <Boulder cutout={LANDSCAPES.bend.recordsCutout} />
                <div className="journey-face">
                  <div className="journey-face-summary">
                    <div className="journey-face-topbar">
                      <p className="journey-face-kicker">
                        <MapPin className="size-3" aria-hidden />
                        <span>Notebook</span>
                        <span aria-hidden>·</span>
                        <span className="journey-face-total">
                          {here?.view === "shelf"
                            ? `${memory.entries.length} pages`
                            : `${hits.length} files`}
                        </span>
                      </p>
                    </div>
                    <div className="journey-face-location">
                      <FolderOpen className="journey-face-type-icon" aria-hidden />
                      <h3 className="journey-face-title-row">
                        <span className="journey-face-title-button truncate">{BOOK.name}</span>
                      </h3>
                      {here !== null && (
                        <NotebookBar
                          notebook={here.notebook}
                          view={here.view}
                          onView={here.setView}
                          onPress={() => ({
                            gone: () => false,
                            open: ({ title }) => say(`open ${title}`),
                          })}
                          onRefuse={refuse}
                          shelf={shelf}
                        />
                      )}
                    </div>
                  </div>
                  {refused !== null && <p role="alert">{refused}</p>}
                  {here?.view === "shelf" ? (
                    <NotebookShelf
                      notebook={here.notebook}
                      stone={STONE.node}
                      items={hits}
                      sort="date"
                      more={false}
                      onMore={noop}
                      selected={selected}
                      onPick={({ node }) => select(node.id)}
                      onOpen={({ node }) => say(`open ${node.title}`)}
                      onOpenPage={({ title }) => say(`open ${title}`)}
                      renderRow={row}
                      dateOf={shortDate}
                      shelf={shelf}
                    />
                  ) : (
                    <FaceList
                      reading
                      items={hits}
                      total={hits.length}
                      more={false}
                      failed={false}
                      label={`${BOOK.name} entries`}
                      idOf={({ node }) => node.id}
                      pitch={{ share: 0, least: 34, most: 34 }}
                      startAt={0}
                      onTop={noop}
                      onMore={noop}
                      onRetry={noop}
                      pager={{ next: "Next files", first: "Back to first file" }}
                      measure={noop}
                      renderRow={row}
                    />
                  )}
                </div>
              </li>
              <li
                key={hit.node.id}
                className="journey-stone writing-preview"
                data-place="right"
                data-placed=""
                style={layout.side}
              >
                <Boulder cutout="rock-lichen" />
                <Boulder cutout="floor-fern" />
                <div className="writing-caption">
                  {type === null ? (
                    <h3>{hit.node.title}</h3>
                  ) : (
                    <PagePreview
                      at={{ ...at, node: hit.node.id }}
                      title={pageRowTitle(hit.node.title) ?? hit.node.title}
                      date={shortDate(hit.node.date)}
                      shelf={shelf}
                    />
                  )}
                  <div className="writing-actions">
                    <button type="button" onClick={() => say(`open ${hit.node.title}`)}>
                      Open <ArrowUpRight size={14} aria-hidden />
                    </button>
                    <button type="button">
                      <Info size={14} aria-hidden /> Inspect
                    </button>
                  </div>
                </div>
              </li>
            </ul>
          </div>
          {inspector > 0 && (
            <aside className="journey-water-inspector" aria-label="Inspector">
              <div className="journey-water-inner">
                <div className="journey-water-summary">
                  <div className="journey-water-identity">
                    <h3 className="journey-water-title">{hit.node.title}</h3>
                  </div>
                  <div className="journey-water-facts">
                    {type !== null && <PageFacts at={{ ...at, node: hit.node.id }} shelf={shelf} />}
                  </div>
                </div>
              </div>
            </aside>
          )}
        </nav>
      </div>
    </div>
  );
}
const STONE = { ...at, node: "n-book" };
createRoot(document.getElementById("root") as HTMLElement).render(<Study />);
