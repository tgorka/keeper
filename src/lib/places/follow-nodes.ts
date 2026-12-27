/**
 * How `useModuleNodes` (`module-nodes.ts`) reads: a chunk of its own, which comes once the map has drawn.
 *
 * Each drive's graph is asked once, and again when it moves, as the folders of a role are
 * (`drive-folders.ts`). A drive is never asked about another one: what they have in common is put
 * together here, in the window, as the map does it (D-47). One that cannot be read keeps what it said
 * before and is asked again, ever more rarely: just after keeper starts, its graph may not be here yet.
 */
import { type CoreWatch, coreClient } from "@/lib/core";
import type { DomainVm } from "@/lib/core/gen/operations";
import { logFailure } from "@/lib/failure";
import { afterQuiet } from "@/lib/quiet";
import { AGAIN_MS, CHANGED_WAIT_MS } from "./drive-folders";
import { type ModuleNodes, NO_NODES, type NodeAt, type SettingsNode } from "./module-nodes";

/** The relation from a settings node to the node of the module it belongs to. */
const CONFIGURES = "keeper:configures";

interface Drive extends DomainVm {
  /** By module, as the drive answered last. */
  nodes: ReadonlyMap<string, string>;
  watch: CoreWatch | null;
  /** The read that counts: what an earlier one brings is out of date. */
  turn: number;
  /** Reads asked for because something failed, since the drive was last read with a watch open. */
  tries: number;
  /** It moved, and the read for that is set. */
  moved: boolean;
  timer: ReturnType<typeof setTimeout> | undefined;
  /** Its time came while it was quiet: takes the read back that waits for the end of that. */
  held(): void;
}

const waitAfter = (tries: number) => AGAIN_MS[Math.min(tries, AGAIN_MS.length - 1)];

/**
 * The node of each of `modules` in one drive. Where a drive has several of one module it is the first
 * in the map's order, as only one of them can be the stone the other drives' are part of.
 */
async function nodesIn(
  { server, domain }: DomainVm,
  modules: readonly string[],
): Promise<ReadonlyMap<string, string>> {
  const nodes = new Map<string, string>();
  await Promise.all(
    modules.map(async (module) => {
      const { groups } = await coreClient().call("graph.find", {
        target: { server, domain },
        kind: "Collection",
        properties: [`keeper:module=${module}`],
        limit: 1,
      });
      const found = groups[0]?.hits[0]?.node.id;
      if (found !== undefined) nodes.set(module, found);
    }),
  );
  return nodes;
}

/** The nodes that say they configure one of `at`, each read in its own drive. */
export async function settingsNodes(at: readonly NodeAt[]): Promise<SettingsNode[]> {
  const found = await Promise.all(
    at.map(async ({ domain, server, node }) => {
      const target = { server, domain };
      // A drive that cannot be read has no settings node to offer; the settings stand without one.
      const seen = await coreClient()
        .call("graph.view_node", { target, node })
        .catch((raw: unknown) => {
          logFailure("places.modules.settings")(raw);
          return null;
        });
      return (seen?.incoming ?? [])
        .filter(({ relation }) => relation === CONFIGURES)
        .map(({ source }) => ({ domain, server, node: source.id, title: source.title }));
    }),
  );
  return found.flat();
}

/** Says the nodes of `modules` whenever they are others, until what it answers is called. */
export function followNodes(
  modules: readonly string[],
  say: (nodes: ModuleNodes) => void,
): () => void {
  let live = true;
  let drives: Drive[] = [];
  let listing: ReturnType<typeof setTimeout> | undefined;
  let said = NO_NODES;

  const tell = () => {
    const next = new Map(said);
    for (const module of modules) {
      const at = drives.flatMap(({ domain, server, nodes }): NodeAt[] => {
        const node = nodes.get(module);
        return node === undefined ? [] : [{ domain, server, node }];
      });
      // What did not change is the same value: its view has nothing to say again.
      if (JSON.stringify(at) !== JSON.stringify(said.get(module) ?? [])) next.set(module, at);
    }
    if (modules.every((module) => next.get(module) === said.get(module))) return;
    said = next;
    say(said);
  };

  const readIn = (drive: Drive, ms: number) => {
    clearTimeout(drive.timer);
    drive.held();
    // Until it is read it stays set, so whatever comes while it is quiet is one read after it.
    drive.timer = setTimeout(() => {
      drive.held = afterQuiet(() => void read(drive));
    }, ms);
  };
  /** Something failed: ask again, unless that is set already. */
  const again = (drive: Drive) => {
    if (drive.timer !== undefined) return;
    readIn(drive, waitAfter(drive.tries));
    drive.tries += 1;
  };

  const listen = async (drive: Drive) => {
    const lost = (raw: unknown) => {
      if (!live) return;
      if (raw !== null) logFailure("places.modules.watch")(raw);
      // The next read opens another: what changed until then is in its answer.
      drive.watch = null;
      again(drive);
    };
    drive.watch = coreClient().watch(
      "graph.watch",
      { target: { server: drive.server, domain: drive.domain } },
      {
        onEvent: () => {
          // A burst of changes is one read.
          if (drive.moved) return;
          drive.moved = true;
          readIn(drive, CHANGED_WAIT_MS);
        },
        onEnd: lost,
      },
    );
    await drive.watch.started.catch(lost);
  };

  const read = async (drive: Drive) => {
    clearTimeout(drive.timer);
    drive.timer = undefined;
    drive.moved = false;
    drive.turn += 1;
    const { turn } = drive;
    const current = () => live && turn === drive.turn;
    // First the ear, then the read: what changes between them is heard.
    if (drive.watch === null) await listen(drive);
    if (!current()) return;
    try {
      const nodes = await nodesIn(drive, modules);
      if (!current()) return;
      drive.nodes = nodes;
      if (drive.watch !== null) drive.tries = 0;
      tell();
    } catch (raw) {
      if (!current()) return;
      logFailure("places.modules")(raw);
      again(drive);
    }
  };

  // The drives are those of the map, which asks for them as it opens too. None: they may still come.
  const list = (tries: number) => {
    const later = () => {
      listing = setTimeout(() => list(tries + 1), waitAfter(tries));
    };
    coreClient()
      .call("app.domains", {})
      .then(
        ({ domains }) => {
          if (!live) return;
          drives = domains.map(({ domain, server }) => ({
            domain,
            server,
            nodes: new Map(),
            watch: null,
            turn: 0,
            tries: 0,
            moved: false,
            timer: undefined,
            held: () => {},
          }));
          for (const drive of drives) void read(drive);
          if (drives.length === 0) later();
        },
        (raw: unknown) => {
          if (!live) return;
          logFailure("places.modules")(raw);
          later();
        },
      );
  };
  list(0);

  return () => {
    live = false;
    clearTimeout(listing);
    for (const drive of drives) {
      clearTimeout(drive.timer);
      drive.held();
      drive.watch?.stop();
    }
  };
}
