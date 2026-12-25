import { readdirSync, readFileSync } from "node:fs";
import { resolve } from "node:path";

export interface CatalogueOperation {
  id: string;
  kind: string;
  effect: string;
  input?: unknown;
  output?: { required?: string[]; [key: string]: unknown };
  [key: string]: unknown;
}

/** Loads and merges every sharded module snapshot under `catalogue/modules/*.json`, sorted by id. */
export function loadCatalogueOperations(root = process.cwd()): CatalogueOperation[] {
  const dir = resolve(root, "catalogue/modules");
  const files = readdirSync(dir)
    .filter((name) => name.endsWith(".json"))
    .sort();
  const operations: CatalogueOperation[] = [];
  for (const name of files) {
    const doc = JSON.parse(readFileSync(resolve(dir, name), "utf8")) as {
      operations: CatalogueOperation[];
    };
    operations.push(...doc.operations);
  }
  operations.sort((a, b) => (a.id < b.id ? -1 : a.id > b.id ? 1 : 0));
  return operations;
}
