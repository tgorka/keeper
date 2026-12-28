/**
 * `bun run trial:keeperbook` (OKR-2): Keeperbook's pages on real cores of keeper against a real keeper-hq. The ordinary run
 * does not collect these files (`*.trial.ts`), those of an agent's saved panels among them; without a server every one of them is skipped, with the reason.
 * `src/lib/keeperbook/real/real-core.ts` says what the trial wants.
 */
import { mergeConfig } from "vitest/config";
import base from "./vitest.config";

const config = mergeConfig(base, { test: { reporters: ["verbose"] } });

// `mergeConfig` concatenates arrays; this run replaces the include list.
export default {
  ...config,
  test: {
    ...config.test,
    include: ["src/lib/keeperbook/real/*.trial.ts", "src/lib/stores/a2ui/*.trial.ts"],
  },
};
