/**
 * A `CoreTransport` over the river fixture (journey E02 S3): the operations the River view calls —
 * `app.domains`, `accounts.domains` as far as a drive's addresses need it, `graph.river`, `graph.view_node`, `graph.find`, `graph.search`, `graph.cypher`,
 * `graph.vocabulary`, `graph.edit`, a place's rules and the `graph.watch` stream — answered from `dev/river-fixture.ts`, so the journey's tests run the real
 * `createCoreClient` over it and the browser rig (`dev/mock-shell.ts`) serves the same drive.
 *
 * `door` is the door `graph.edit` arrives through: `local` keeps an edit in this device's queue,
 * `web` answers it as a proposal (KD/AD-10, E02-REQ-31). {@link RiverTransport.accept} has the
 * server accept every queued edit and ticks every watch, as a replica commit would;
 * `acceptAfterMs` does that on its own after each kept edit (the rig). `answer` lets a test stand in
 * for one operation's answer (a refusal, a failure, markup in a title) and `calls` records what was
 * asked, in order.
 */
import type { CoreFrame, CoreTransport } from "@/lib/core";
import {
  CATALOGUE_MODULE_DIGESTS,
  type Cypher,
  type DomainsAnswer,
  type DomainsInput,
  type GraphEditInput,
  type GraphExportInput,
  type GraphFindInput,
  type GraphRiverInput,
  type GraphRulesInput,
  type GraphSearchInput,
  type GraphSetRulesInput,
  type ViewNode,
  type Vocabulary,
} from "@/lib/core/gen/operations";
import { readVocabulary, runCypher } from "./river-cypher-fixture";
import {
  acceptRiverEdits,
  bumpRiverRevision,
  editNode,
  exportPlace,
  findNodes,
  RIVER_DOMAIN,
  type RiverDoor,
  type RiverProposal,
  resetRiverFixture,
  riverEditsWaiting,
  riverFrame,
  riverRevision,
  rulesOf,
  setRules,
  viewNode,
} from "./river-fixture";
import { type SearchFixture, searchNodes } from "./river-search-fixture";

export interface RiverTransportOptions {
  /** A file with several kinds of relation and one with enough for several pages. */
  linkedFiles?: boolean;
  door?: RiverDoor;
  /** What the server makes of a proposing door's edits (`proposed` by default). */
  proposal?: RiverProposal;
  /** Accept every queued edit this long after a kept one, then tick (the browser rig). */
  acceptAfterMs?: number;
  /** The domains `app.domains` answers; the fixture's drive by default. */
  domains?: { domain: string; server: string }[];
  /** The domains whose server takes the address of a place in a program (D-93); none by default. */
  programs?: readonly string[];
  /**
   * A test's answer for `operation`: a value answers it, a thrown value rejects it, `undefined`
   * leaves it to the fixture.
   */
  answer?(operation: string, input: unknown): unknown;
  /** What the search index is like on this device; `ready` by default. */
  search?: SearchFixture;
  /** Keep the fixture as it is instead of starting from scratch. */
  keep?: boolean;
}

export interface RiverTransport extends CoreTransport {
  /** Every call, in order. */
  calls: { operation: string; input: unknown }[];
  /** The server accepts every queued edit; every watch ticks with the nodes changed. */
  accept(): string[];
  /** Tick every watch with `changed` and `more` (the next answers read the moved revision). */
  emit(changed?: string[], more?: boolean): void;
  /** How many watches are open. */
  watching(): number;
}

const UNKNOWN = {
  code: "NOT_FOUND",
  reason: "unknown_operation",
  message: "no such operation, domain or entity",
  retryable: false,
};

/** `accounts.domains`' answer: the domains the person has, `programs` those that take a program's address. */
function keptDomains(names: readonly string[], programs: readonly string[] = []): DomainsAnswer {
  const domains = names.map((name) => ({
    name,
    displayName: name,
    kind: "personal" as const,
    // Said for yes alone, as the contract has it.
    ...(programs.includes(name) ? { programLocators: true } : {}),
    members: null,
  }));
  return { state: "current", readAtMs: 0, domains, left: [] };
}

/** A transport over a fresh fixture drive (or the current one, with `keep`). */
export function riverTransport(options: RiverTransportOptions = {}): RiverTransport {
  if (options.keep !== true) resetRiverFixture();
  const door = options.door ?? "local";
  const watches = new Map<number, { onFrame(frame: CoreFrame): void; seq: number }>();
  let watchIds = 0;
  let timer: ReturnType<typeof setTimeout> | null = null;
  const calls: RiverTransport["calls"] = [];

  /** One tick to every open watch, at the replica's revision now. */
  const send = (changed: string[], more: boolean) => {
    for (const watch of watches.values()) {
      watch.seq += 1;
      watch.onFrame({
        type: "event",
        seq: watch.seq,
        output: { domain: RIVER_DOMAIN.domain, revision: riverRevision(), changed, more },
      });
    }
  };
  // A tick follows a replica commit (`graph.watch`): the revision moves first, as a commit's does.
  const emit = (changed: string[] = [], more = false) => {
    bumpRiverRevision();
    send(changed, more);
  };
  const accept = () => {
    // Accepting moves the revision itself when anything changed.
    const changed = acceptRiverEdits();
    send(changed, false);
    return changed;
  };

  const answer = (operation: string, input: unknown): unknown => {
    switch (operation) {
      case "app.domains":
        return { domains: options.domains ?? [RIVER_DOMAIN] };
      case "accounts.domains": {
        const { target } = input as DomainsInput;
        return keptDomains(
          (options.domains ?? [RIVER_DOMAIN])
            .filter(
              ({ server, domain }) =>
                target == null || (target.server === server && target.domain === domain),
            )
            .map(({ domain }) => domain),
          options.programs,
        );
      }
      case "graph.river":
        return riverFrame(input as GraphRiverInput);
      case "graph.view_node":
        return viewNode(input as ViewNode);
      case "graph.find":
        return findNodes(input as GraphFindInput);
      case "graph.search":
        return searchNodes(input as GraphSearchInput, options.search);
      case "graph.cypher":
        return runCypher(input as Cypher, options.linkedFiles);
      case "graph.vocabulary":
        return readVocabulary(input as Vocabulary, options.linkedFiles);
      case "graph.rules":
        return rulesOf(input as GraphRulesInput);
      case "graph.set_rules":
        return setRules(input as GraphSetRulesInput, door, options.proposal);
      case "graph.export":
        return exportPlace(input as GraphExportInput);
      case "graph.edit": {
        const asked = input as GraphEditInput;
        const programs = options.programs?.includes(asked.target.domain) === true;
        const out = editNode(asked, door, options.proposal, programs);
        if (options.acceptAfterMs !== undefined && riverEditsWaiting()) {
          if (timer !== null) clearTimeout(timer);
          timer = setTimeout(() => {
            timer = null;
            accept();
          }, options.acceptAfterMs);
        }
        return out;
      }
      default:
        throw UNKNOWN;
    }
  };

  return {
    calls,
    accept,
    emit,
    watching: () => watches.size,
    async call(operation, input) {
      calls.push({ operation, input });
      const override = options.answer?.(operation, input);
      if (override !== undefined) return override;
      return answer(operation, input);
    },
    async watch(operation, input, onFrame) {
      calls.push({ operation, input });
      if (operation !== "graph.watch") throw UNKNOWN;
      watchIds += 1;
      watches.set(watchIds, { onFrame, seq: 0 });
      return watchIds;
    },
    async cancel(watch) {
      watches.delete(watch);
    },
    async describe() {
      return {
        appVersion: "dev",
        catalogueDigest: "dev",
        moduleDigests: { ...CATALOGUE_MODULE_DIGESTS },
        operations: [],
      };
    },
  };
}
