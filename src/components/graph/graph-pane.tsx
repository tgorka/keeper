/**
 * The Graph view: one held domain's knowledge graph, read from this device's
 * replica, so it works offline. A domain picker and a node search on top; the
 * collections outline, the structure view around the focused node and that
 * node's panel side by side (stacked on a narrow window).
 *
 * An edit made here is kept on this device and sent when the server can be
 * reached; the header says how many wait. Everything shown is Rust's view
 * model; this file only arranges it.
 */
import { useCallback, useEffect, useMemo, useState } from "react";
import { PaneHeader } from "@/components/layout/pane-header";
import { Button } from "@/components/ui/button";
import { Input } from "@/components/ui/input";
import { logFailure } from "@/lib/failure";
import {
  graphDomains,
  graphEdit,
  graphNeighbourhood,
  graphNode,
  graphPending,
  graphSuggest,
} from "@/lib/ipc/client";
import type { GraphDomainsVm } from "@/lib/ipc/gen/GraphDomainsVm";
import type { GraphNeighbourhoodVm } from "@/lib/ipc/gen/GraphNeighbourhoodVm";
import type { GraphPendingVm } from "@/lib/ipc/gen/GraphPendingVm";
import { syncErrorMessage } from "@/lib/stores/sync";
import { CollectionsOutline } from "./collections-outline";
import { GraphCombobox } from "./graph-combobox";
import { NODE_KINDS, NodePanel, WAITING_POLL_MS } from "./node-panel";
import { StructureView } from "./structure-view";

/** The most nodes the structure view asks for. */
export const STRUCTURE_LIMIT = 200;

/** The view's title. */
export const GRAPH_PANE_TITLE = "Graph";

/** The neighbourhood of `focus`, read again when `refreshKey` moves. */
function useNeighbourhood(
  domain: string | null,
  focus: string | null,
  depth: number,
  refreshKey: string,
): GraphNeighbourhoodVm | null {
  const [vm, setVm] = useState<GraphNeighbourhoodVm | null>(null);
  // biome-ignore lint/correctness/useExhaustiveDependencies: `refreshKey` asks again after an edit.
  useEffect(() => {
    if (domain === null || focus === null) {
      setVm(null);
      return;
    }
    let live = true;
    graphNeighbourhood(domain, focus, depth, STRUCTURE_LIMIT)
      .then((next) => {
        if (live) setVm(next);
      })
      .catch(logFailure("graph.neighbourhood"));
    return () => {
      live = false;
    };
  }, [domain, focus, depth, refreshKey]);
  return vm;
}

export function GraphPane() {
  const [domains, setDomains] = useState<GraphDomainsVm | null>(null);
  const [failed, setFailed] = useState<string | null>(null);
  const [domain, setDomain] = useState<string | null>(null);
  const [focus, setFocus] = useState<string | null>(null);
  const [depth, setDepth] = useState(1);
  const [refreshKey, setRefreshKey] = useState(0);
  const [pending, setPending] = useState<GraphPendingVm | null>(null);
  const [creating, setCreating] = useState<string | null>(null);
  const [kind, setKind] = useState(NODE_KINDS[0]);
  const [said, setSaid] = useState<string | null>(null);

  useEffect(() => {
    graphDomains()
      .then((vm) => {
        setDomains(vm);
        const first = vm.domains.find((d) => d.ready) ?? vm.domains[0];
        setDomain((current) => current ?? first?.domain ?? null);
      })
      .catch((raw: unknown) => {
        logFailure("graph.domains")(raw);
        setFailed(syncErrorMessage(raw, "The graph could not be read here."));
      });
  }, []);

  // A first focus: the first node the domain offers, once the domain is picked.
  useEffect(() => {
    if (domain === null) return;
    setFocus(null);
    graphSuggest(domain, "nodes", "", ["Collection"], 1)
      .then((vm) => (vm.nodes.length > 0 ? vm : graphSuggest(domain, "nodes", "", [], 1)))
      .then((vm) => setFocus((current) => current ?? vm.nodes[0]?.id ?? null))
      .catch(logFailure("graph.first"));
  }, [domain]);

  // How many edits wait; read again while any does.
  // biome-ignore lint/correctness/useExhaustiveDependencies: `refreshKey` asks again after an edit.
  useEffect(() => {
    if (domain === null) return;
    let live = true;
    const read = () =>
      graphPending(domain)
        .then((vm) => {
          if (live) setPending(vm);
        })
        .catch(logFailure("graph.pending"));
    void read();
    const timer = window.setInterval(read, WAITING_POLL_MS * 2);
    return () => {
      live = false;
      window.clearInterval(timer);
    };
  }, [domain, refreshKey]);

  // An edit resolving changes what is near: read again when the waiting count moves.
  const structure = useNeighbourhood(
    domain,
    focus,
    depth,
    `${refreshKey}/${pending?.waiting ?? 0}`,
  );
  const changed = useCallback(() => setRefreshKey((k) => k + 1), []);
  const load = useMemo(
    () => (domain !== null && focus !== null ? () => graphNode(domain, focus) : null),
    [domain, focus],
  );
  const current = domains?.domains.find((d) => d.domain === domain) ?? null;

  const create = (title: string) => {
    if (domain === null) return;
    graphEdit(domain, { kind: "create_node", title, node_kind: kind })
      .then((result) => {
        setSaid(result.sentence);
        if (result.kept) {
          setCreating(null);
          if (result.createdNode) setFocus(result.createdNode);
          changed();
        }
      })
      .catch(logFailure("graph.create"));
  };

  return (
    <section
      aria-label={GRAPH_PANE_TITLE}
      className="flex min-w-0 flex-1 flex-col border-border border-r bg-background last:border-r-0"
    >
      <PaneHeader
        identity={<h1 className="truncate font-heading text-title">{GRAPH_PANE_TITLE}</h1>}
        status={pending?.caption ? { sizers: [], caption: pending.caption } : null}
        actions={
          domains && domains.domains.length > 1 ? (
            <select
              aria-label="Domain"
              className="h-8 rounded-md border bg-background px-1 text-sm"
              value={domain ?? ""}
              onChange={(e) => setDomain(e.target.value)}
            >
              {domains.domains.map((d) => (
                <option key={d.domain} value={d.domain}>
                  {d.domain}
                </option>
              ))}
            </select>
          ) : null
        }
      />
      {failed !== null ? (
        <p className="p-4 text-muted-foreground text-sm">{failed}</p>
      ) : domains === null ? (
        <p className="p-4 text-muted-foreground text-sm">Reading the graph…</p>
      ) : domain === null ? (
        <p className="p-4 text-muted-foreground text-sm">
          {domains.sentence ?? "This device holds no domain yet."}
        </p>
      ) : (
        <div className="flex min-h-0 flex-1 flex-col gap-2 p-3">
          {pending?.sentence ? (
            <p role="alert" className="rounded-md border border-destructive px-2 py-1 text-meta">
              {pending.sentence}
            </p>
          ) : null}
          <div className="flex flex-wrap items-start gap-2">
            <GraphCombobox
              domain={domain}
              field="nodes"
              label="Find a node"
              placeholder="Find a node"
              createLabel="New node"
              onPick={(pick) => {
                if (pick.kind === "node") setFocus(pick.node.id);
                if (pick.kind === "create") setCreating(pick.text);
              }}
              className="w-full max-w-sm"
            />
            {current ? (
              <span className="self-center text-meta text-muted-foreground">
                {current.link} · {current.nodes} nodes
              </span>
            ) : null}
          </div>
          {creating !== null ? (
            <form
              className="flex flex-wrap items-center gap-2"
              onSubmit={(event) => {
                event.preventDefault();
                create(creating);
              }}
            >
              <Input
                aria-label="New node title"
                value={creating}
                onChange={(e) => setCreating(e.target.value)}
                className="w-56"
              />
              <select
                aria-label="New node kind"
                className="h-8 rounded-md border bg-background px-1 text-sm"
                value={kind}
                onChange={(e) => setKind(e.target.value)}
              >
                {NODE_KINDS.map((k) => (
                  <option key={k} value={k}>
                    {k}
                  </option>
                ))}
              </select>
              <Button type="submit" size="sm">
                Create node
              </Button>
              <Button type="button" size="sm" variant="ghost" onClick={() => setCreating(null)}>
                Cancel
              </Button>
            </form>
          ) : null}
          {said ? (
            <p role="status" className="text-meta text-muted-foreground">
              {said}
            </p>
          ) : null}
          {current?.sentence ? (
            <p className="text-muted-foreground text-sm">{current.sentence}</p>
          ) : null}
          <div className="grid min-h-0 flex-1 grid-cols-1 gap-3 overflow-y-auto pane-md:grid-cols-[minmax(0,1fr)_minmax(280px,360px)] pane-md:overflow-hidden pane-xl:grid-cols-[200px_minmax(0,1fr)_minmax(300px,380px)]">
            <div className="hidden min-h-0 border-r pr-2 last:border-r-0 pane-xl:block">
              <CollectionsOutline
                domain={domain}
                focus={focus}
                onFocus={setFocus}
                refreshKey={refreshKey}
              />
            </div>
            <div className="flex min-h-0 min-w-0 flex-col gap-2">
              <details className="pane-xl:hidden">
                <summary className="cursor-pointer text-meta text-muted-foreground">
                  Collections
                </summary>
                <CollectionsOutline
                  domain={domain}
                  focus={focus}
                  onFocus={setFocus}
                  refreshKey={refreshKey}
                />
              </details>
              {structure ? (
                <StructureView vm={structure} onFocus={setFocus} onDepth={setDepth} />
              ) : (
                <p className="text-muted-foreground text-sm">
                  Find a node or pick a collection to see its connections.
                </p>
              )}
            </div>
            {load !== null ? (
              <NodePanel
                load={load}
                loadKey={`${domain}/${focus}`}
                onFocusNode={setFocus}
                onChanged={changed}
                queueShown={Boolean(pending?.sentence)}
                className="min-h-0 rounded-md border pane-md:overflow-y-auto"
              />
            ) : null}
          </div>
        </div>
      )}
    </section>
  );
}
