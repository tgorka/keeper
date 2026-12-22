/**
 * The Cypher panel alone in the browser (epic-journey-search, story 5.5): over the River's art and
 * a veil, in a box that clips what leaves it, with `dev/river-cypher-fixture.ts` behind it and its
 * answer as plain text under it. Served by `bun run dev` only: no build has this page as an input.
 *
 *   http://127.0.0.1:<port>/dev/river-cypher.html?width=760&query=…&light&fail&slow
 */
import { Search, X } from "lucide-react";
import { StrictMode, useMemo, useState } from "react";
import { createRoot } from "react-dom/client";
import type { CypherTitle, CypherVocabulary } from "@/components/graph-journey/cypher/contract";
import CypherPanel from "@/components/graph-journey/cypher/cypher-panel";
import type { GraphCypherOutput } from "@/lib/core/gen/operations";
import "@/index.css";
import "@/components/graph-journey/river.css";
import { readVocabulary, runCypher } from "./river-cypher-fixture";
import { findNodes, RIVER_DOMAIN } from "./river-fixture";

const asked = new URLSearchParams(location.search);
const width = Number(asked.get("width") ?? 760);
const target = RIVER_DOMAIN;
document.documentElement.classList.toggle("dark", !asked.has("light"));

async function titles(text: string, collection?: boolean): Promise<CypherTitle[]> {
  const kind = collection === undefined ? null : collection ? "Collection" : "Resource";
  const words = text.trim() === "" ? {} : { text };
  const all = { priorities: ["high" as const, "normal" as const, "low" as const] };
  const page = findNodes({ target, ...words, ...all, kind, limit: 10 });
  return page.groups.flatMap(({ path, hits }) =>
    hits.map(({ node }) => ({
      title: node.title,
      where: path.map(({ title }) => title).join(" › "),
      collection: node.kind === "Collection",
    })),
  );
}

/** The bar as it lays the panel out: the field, the tabs under it, the help under them. */
const RIG = `
.rig-bar { position: relative; display: flex; flex-direction: column; color: var(--journey-ink); }
.rig-bar > .journey-cypher { display: contents; }
.rig-bar > .journey-cypher > * { order: 2; }
.rig-bar > .journey-cypher > :first-child { order: 0; }
.rig-bar > svg { position: absolute; z-index: 1; top: 14px; left: 17px; width: 17px; color: var(--river-lantern); height: 17px; }
.rig-bar > button { position: absolute; z-index: 1; top: 10px; right: 10px; display: grid; place-items: center; width: 26px; height: 26px; }
.rig-bar > button svg { width: 16px; }
.rig-tabs { order: 1; display: flex; gap: 22px; padding: 6px 18px 0; font-size: 14px; font-weight: 550; }
.rig-tabs span { padding-bottom: 6px; border-bottom: 2px solid transparent; }
.rig-tabs span:last-child { border-color: var(--river-lantern); font-weight: 680; }
`;

function Page() {
  const [query, setQuery] = useState(asked.get("query") ?? "");
  const [answer, setAnswer] = useState<{ sentence: string | null; out: GraphCypherOutput }>();
  const [left, setLeft] = useState("");
  const [names, setNames] = useState<CypherVocabulary | null>(null);
  useMemo(() => {
    setTimeout(() => setNames(readVocabulary({ target })), asked.has("slow") ? 2500 : 0);
  }, []);
  const problem = answer?.out.problem ?? null;
  const clear = () => {
    setQuery("");
    setAnswer(undefined);
    document.querySelector<HTMLElement>(".journey-cypher .cm-content")?.focus();
  };
  return (
    <main
      className="journey-view"
      data-layout="journey"
      style={{
        minHeight: "100vh",
        background:
          "radial-gradient(70% 90% at 50% 0, color-mix(in srgb, var(--river-pill) 92%, transparent) 38%, color-mix(in srgb, var(--river-pill) 58%, transparent) 66%, transparent), url(/src/assets/graph-journey/bend.1672.webp) center / cover",
      }}
    >
      <div
        className="rig-bar"
        style={{ width: `min(${width}px, 100%)`, margin: "14px auto", overflow: "hidden" }}
      >
        <style>{RIG}</style>
        <Search aria-hidden />
        {query !== "" && (
          <button type="button" aria-label="Clear search" onClick={clear}>
            <X aria-hidden />
          </button>
        )}
        <div className="rig-tabs">
          {["Best match", "Exact words", "Meaning", "Cypher"].map((mode) => (
            <span key={mode}>{mode}</span>
          ))}
        </div>
        <CypherPanel
          query={query}
          onChange={(next) => {
            setQuery(next);
            setAnswer(undefined);
          }}
          onRun={(text, sentence) =>
            setAnswer({ sentence, out: runCypher({ target, query: text }) })
          }
          running={null}
          onEverywhere={() => {}}
          problem={problem}
          vocabulary={names}
          check={async (text) => runCypher({ target, query: text, check: true }).problem ?? null}
          titles={titles}
          onLeave={(to) => setLeft(to)}
        />
      </div>
      <output
        id="answer"
        data-left={left}
        style={{ margin: "0 auto", width: `min(${width}px, 100%)`, color: "var(--journey-ink)" }}
      >
        {answer && problem === null && (
          <>
            <p>{`${answer.sentence ?? "By hand"} · ${answer.out.rows.length} rows`}</p>
            {answer.out.rows.slice(0, 8).map((row) => (
              <div key={row.map(({ text }) => text).join()}>
                {row.map(({ text }) => text).join("  |  ")}
              </div>
            ))}
          </>
        )}
      </output>
    </main>
  );
}

const root = document.getElementById("cypher-root");
if (root !== null) {
  createRoot(root).render(
    <StrictMode>
      <Page />
    </StrictMode>,
  );
}
