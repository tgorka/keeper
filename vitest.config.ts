import os from "node:os";
import path from "node:path";
import react from "@vitejs/plugin-react";
import { configDefaults, defineConfig } from "vitest/config";

// `git push` runs the hooks with the repository's own address in the environment, and from a linked
// worktree that address is absolute. A test that makes a repository of its own would then commit to,
// and reconfigure, the one that is being pushed. The workers take their environment from here.
for (const name of Object.keys(process.env)) {
  if (/^GIT_(DIR|WORK_TREE|INDEX_FILE|OBJECT_DIRECTORY|COMMON_DIR|PREFIX|NAMESPACE)$/.test(name)) {
    delete process.env[name];
  }
}

// Vitest 4 does not read `VITEST_MAX_WORKERS` natively; honor it here and cap the
// default below raw core count so high-core machines do not spawn dozens of heavy
// jsdom workers concurrently.
const parsedMaxWorkers = Number(process.env.VITEST_MAX_WORKERS);
const maxWorkers =
  Number.isInteger(parsedMaxWorkers) && parsedMaxWorkers > 0
    ? parsedMaxWorkers
    : Math.min(Math.max(os.availableParallelism() - 1, 1), 4);

// Pure Node test suites that never touch DOM APIs or `src/test/setup.ts`.
// Running them in a dedicated `node` project skips jsdom + Testing Library boot.
const NODE_PROJECT_INCLUDE = [
  "scripts/**/*.test.ts",
  "dev/**/*.test.ts",
  "src/test/**/*.test.ts",
  "src/lib/core/**/*.test.ts",
  "src/lib/emoji/**/*.test.ts",
  "src/lib/export/**/*.test.ts",
  "src/lib/notes/**/*.test.ts",
  "src/lib/vault-link/**/*.test.ts",
  "src/lib/viewers/**/*.test.ts",
  "src/components/graph-journey/cypher/**/*.test.ts",
];

// Files inside `NODE_PROJECT_INCLUDE` that use browser/DOM APIs (e.g. DOMParser,
// Testing Library) and must stay in the `dom` project.
const NODE_PROJECT_EXCLUDE = [
  "scripts/check-atlas-card.test.ts",
  "src/test/hidden-features.test.ts",
  "src/test/mock-shell-*.test.ts",
];

// Derived configs (e.g. `vitest.a2ui-trim.config.ts`) import this base config and
// override `test.include`; omit `projects` when Vitest is invoked with another
// `--config` / `-c` so their custom `include` takes effect.
let explicitConfigPath: string | undefined;
for (let i = 0; i < process.argv.length; i++) {
  const arg = process.argv[i];
  if (arg.startsWith("--config=")) {
    explicitConfigPath = arg.slice("--config=".length);
  } else if (arg.startsWith("-c=")) {
    explicitConfigPath = arg.slice("-c=".length);
  } else if ((arg === "--config" || arg === "-c") && i + 1 < process.argv.length) {
    explicitConfigPath = process.argv[i + 1];
  }
}
const isDerivedConfig =
  explicitConfigPath !== undefined && path.basename(explicitConfigPath) !== "vitest.config.ts";

// Derive `dom`'s extra includes and `src/test/` exclusions directly from
// `NODE_PROJECT_EXCLUDE` so the two projects partition all tests without
// silently skipping or double-running files.
const DOM_SRC_EXCLUDES = NODE_PROJECT_INCLUDE.filter(
  (p) => p.startsWith("src/") && p !== "src/test/**/*.test.ts",
);
const SRC_TEST_DOM_FILES = NODE_PROJECT_EXCLUDE.filter((p) => p.startsWith("src/test/"));
const NON_SRC_DOM_FILES = NODE_PROJECT_EXCLUDE.filter((p) => !p.startsWith("src/"));

for (const entry of NODE_PROJECT_EXCLUDE) {
  if (entry.startsWith("src/") && !entry.startsWith("src/test/")) {
    throw new Error(
      `vitest.config.ts: ${entry} is under a src/ node-only glob; update DOM_SRC_EXCLUDES so dom does not skip it`,
    );
  }
  if (entry.startsWith("src/test/") && entry.slice("src/test/".length).includes("/")) {
    throw new Error(
      `vitest.config.ts: nested src/test exclusion ${entry} needs explicit dom exclude handling`,
    );
  }
}

const SRC_TEST_DOM_STEMS = SRC_TEST_DOM_FILES.map((p) =>
  p.slice("src/test/".length).replace(/\.test\.ts$/, ""),
);

const ALL_INCLUDE = ["src/**/*.test.{ts,tsx}", "scripts/**/*.test.ts", "dev/**/*.test.ts"];

// This exists to keep the two budgets ordered, not to buy time. Vitest's
// default test timeout is 5 s and `src/test/setup.ts` gives Testing Library
// a 5 s `asyncUtilTimeout` — the same number, so a `waitFor` that spends its
// whole budget is killed at the instant it would have reported which
// element it could not find. The test dies with someone else's message, or
// none. A per-test budget must exceed the per-wait budget for a wait to be
// able to fail on its own terms.
//
// Three times the wait budget, and it weakens no assertion: it only
// lengthens the worst case for a test that was going to fail anyway.
const TEST_TIMEOUT = 15_000;

export default defineConfig({
  plugins: [react()],
  resolve: {
    alias: {
      "@": path.resolve(__dirname, "./src"),
    },
  },
  test: {
    environment: "jsdom",
    globals: true,
    maxWorkers,
    testTimeout: TEST_TIMEOUT,
    ...(isDerivedConfig
      ? {
          setupFiles: ["./src/test/setup.ts"],
          include: ALL_INCLUDE,
        }
      : {
          projects: [
            {
              extends: true,
              test: {
                name: "node",
                environment: "node",
                setupFiles: [],
                include: NODE_PROJECT_INCLUDE,
                exclude: [...configDefaults.exclude, ...NODE_PROJECT_EXCLUDE],
              },
            },
            {
              extends: true,
              test: {
                name: "dom",
                environment: "jsdom",
                setupFiles: ["./src/test/setup.ts"],
                include: ["src/**/*.test.{ts,tsx}", ...NON_SRC_DOM_FILES],
                exclude: [
                  ...configDefaults.exclude,
                  ...DOM_SRC_EXCLUDES,
                  `src/test/!(${SRC_TEST_DOM_STEMS.join("|")}).test.ts`,
                  "src/test/*/**/*.test.ts",
                ],
              },
            },
          ],
        }),
    coverage: {
      provider: "v8",
      include: ["src/**"],
      exclude: ["src/components/ui/**", "src/test/**"],
    },
  },
});
