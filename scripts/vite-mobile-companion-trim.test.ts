/**
 * Reduced-artifact and shell-boundary assertions for mobile build-time exclusion of desktop-only
 * Story 3.4 companion / Ask modules (story 3.4, A3-REQ-05, A3-REQ-06).
 */
import { mkdtempSync, readdirSync, readFileSync, rmSync, statSync } from "node:fs";
import { tmpdir } from "node:os";
import path from "node:path";
import { build } from "vite";
import { describe, expect, it, vi } from "vitest";
import { canAskAbout } from "@/components/graph-journey/ask-gate";
import { accountStore } from "@/lib/stores/account";
import { accountsStore } from "@/lib/stores/accounts";
import { companionStore } from "@/lib/stores/companion";
import { shellRegistryStore } from "@/lib/stores/shell-registry";
import {
  isMobileBuildPlatform,
  MOBILE_COMPANION_STUBS,
  mobileCompanionTrim,
  mobileStubOf,
} from "./vite-mobile-companion-trim";

const ROOT = path.resolve(import.meta.dirname, "..");

/** Independent forbidden module inventory — never derived from `vite-mobile-companion-trim.ts`. */
const INDEPENDENT_FORBIDDEN_MOBILE_MODULES = [
  "src/lib/contributions/journey-companion-desktop.ts",
  "src/components/agents-inside/node-conversations.tsx",
  "src/lib/places/node-about.ts",
  "src/components/graph-journey/ask-handoff.tsx",
  "src/components/graph-journey/ask-target.ts",
  "src/components/graph-journey/ask-about.ts",
  "src/components/graph-journey/ask-gate.ts",
] as const;

/** Independent forbidden UI strings and command identifiers on mobile builds. */
const INDEPENDENT_FORBIDDEN_MOBILE_STRINGS = [
  "companion.about_node",
  "Conversations about this",
  "Ask about this…",
  "Ask about this file",
  "No linked conversations found.",
] as const;

function walkFiles(dir: string): string[] {
  const out: string[] = [];
  for (const entry of readdirSync(dir)) {
    const full = path.join(dir, entry);
    if (statSync(full).isDirectory()) out.push(...walkFiles(full));
    else out.push(full);
  }
  return out;
}

describe("mobile companion build-time trim (story 3.4)", () => {
  it("activates only on android/ios builds and stays completely inactive on desktop", () => {
    expect(isMobileBuildPlatform("android")).toBe(true);
    expect(isMobileBuildPlatform("ios")).toBe(true);
    expect(isMobileBuildPlatform("ANDROID")).toBe(true);
    expect(isMobileBuildPlatform("iOS")).toBe(true);
    expect(isMobileBuildPlatform(undefined)).toBe(false);
    expect(isMobileBuildPlatform("")).toBe(false);
    expect(isMobileBuildPlatform("linux")).toBe(false);
    expect(isMobileBuildPlatform("macos")).toBe(false);
    expect(isMobileBuildPlatform("windows")).toBe(false);

    // Every desktop-only Story 3.4 module maps to a zero-string stub with zero IPC ids or listeners.
    for (const file of INDEPENDENT_FORBIDDEN_MOBILE_MODULES) {
      const stub = mobileStubOf(`/repo/${file}`);
      expect(stub, `expected mobile stub for ${file}`).not.toBeNull();
      for (const forbidden of [
        ...INDEPENDENT_FORBIDDEN_MOBILE_STRINGS,
        "companion_inside_open",
        "keeper:drives-changed",
      ]) {
        expect(stub?.code).not.toContain(forbidden);
      }
    }
    expect(MOBILE_COMPANION_STUBS.length).toBeGreaterThanOrEqual(
      INDEPENDENT_FORBIDDEN_MOBILE_MODULES.length,
    );

    const desktopPlugin = mobileCompanionTrim({ platform: "linux" });
    expect(desktopPlugin.load).toBeDefined();
  });

  it.each([
    "android",
    "ios",
  ] as const)("emits ZERO desktop-only Story 3.4 modules or strings in a real TAURI_ENV_PLATFORM=%s Vite build", async (platform) => {
    const outDir = mkdtempSync(path.join(tmpdir(), `keeper-mobile-trim-${platform}-`));
    const prevPlatform = process.env.TAURI_ENV_PLATFORM;
    process.env.TAURI_ENV_PLATFORM = platform;
    try {
      const output = await build({
        root: ROOT,
        configFile: path.join(ROOT, "vite.config.ts"),
        logLevel: "silent",
        build: {
          outDir,
          emptyOutDir: true,
        },
      });
      const bundles = Array.isArray(output) ? output : [output];
      const leakedModules: string[] = [];
      let chunkCount = 0;
      for (const bundle of bundles) {
        if (!("output" in bundle)) continue;
        for (const item of bundle.output) {
          if (item.type !== "chunk") continue;
          chunkCount += 1;
          for (const id of Object.keys(item.modules)) {
            const norm = id.replaceAll("\\", "/");
            for (const desktopFile of INDEPENDENT_FORBIDDEN_MOBILE_MODULES) {
              if (
                norm.endsWith(`/${desktopFile}`) &&
                !norm.startsWith("\0mobile-companion-trim:")
              ) {
                leakedModules.push(`${item.fileName} › ${desktopFile}`);
              }
            }
          }
        }
      }
      expect(chunkCount).toBeGreaterThan(0);
      expect(leakedModules).toEqual([]);

      // Inspect every emitted JS, MJS, CSS, HTML, and JSON file on disk for forbidden strings.
      const leakedStrings: string[] = [];
      for (const file of walkFiles(outDir)) {
        if (!/\.(?:js|mjs|css|html|json)$/.test(file)) continue;
        const text = readFileSync(file, "utf8");
        for (const needle of INDEPENDENT_FORBIDDEN_MOBILE_STRINGS) {
          if (text.includes(needle)) {
            leakedStrings.push(`${path.relative(outDir, file)} contains ${JSON.stringify(needle)}`);
          }
        }
      }
      expect(leakedStrings).toEqual([]);
    } finally {
      if (prevPlatform === undefined) delete process.env.TAURI_ENV_PLATFORM;
      else process.env.TAURI_ENV_PLATFORM = prevPlatform;
      rmSync(outDir, { recursive: true, force: true });
    }
  }, 180_000);

  it("imports journey-shell and journey-companion-desktop without installing store subscriptions and omits desktop ports on mobile/detached shells while keeping detached saved-file actions", async () => {
    // Pre-load core app shell store so its unrelated `leaveHiddenView` listener is not counted.
    await import("@/lib/stores/home");
    const companionSub = vi.spyOn(companionStore, "subscribe");
    const accountsSub = vi.spyOn(accountsStore, "subscribe");
    const accountSub = vi.spyOn(accountStore, "subscribe");
    const registrySub = vi.spyOn(shellRegistryStore, "subscribe");
    try {
      const { detachedJourneyShell, phoneJourneyShell, tabletJourneyShell } = await import(
        "@/lib/contributions/journey-shell"
      );
      await import("@/lib/contributions/journey-companion-desktop");

      // Importing the shared shell AND desktop companion modules attaches ZERO store subscriptions.
      expect(companionSub).not.toHaveBeenCalled();
      expect(accountsSub).not.toHaveBeenCalled();
      expect(accountSub).not.toHaveBeenCalled();
      expect(registrySub).not.toHaveBeenCalled();

      expect(phoneJourneyShell.conversation).toBeUndefined();
      expect(tabletJourneyShell.conversation).toBeUndefined();
      expect(canAskAbout(phoneJourneyShell.conversation)).toBe(false);
      expect(canAskAbout(tabletJourneyShell.conversation)).toBe(false);

      // Detached shell omits all Story 3.4 main-window members while preserving saved-file actions.
      expect(detachedJourneyShell.conversation).toBeDefined();
      expect(canAskAbout(detachedJourneyShell.conversation)).toBe(false);
      expect(detachedJourneyShell.conversation?.ask).toBeUndefined();
      expect(detachedJourneyShell.conversation?.aboutSection).toBeUndefined();
      expect(detachedJourneyShell.conversation?.openAboutRow).toBeUndefined();
      expect(detachedJourneyShell.conversation?.subscribeAvailability).toBeUndefined();
      expect(detachedJourneyShell.conversation?.linuxShortcuts).toBeUndefined();
      expect(detachedJourneyShell.conversation?.afterKeysReleased).toBeUndefined();
      expect(detachedJourneyShell.conversation?.discardPendingDraft).toBeUndefined();
      expect(typeof detachedJourneyShell.conversation?.openInT3).toBe("function");
      expect(typeof detachedJourneyShell.conversation?.localEnvironment).toBe("function");
      expect(typeof detachedJourneyShell.conversation?.canChat).toBe("function");
      expect(typeof detachedJourneyShell.conversation?.chat).toBe("function");
    } finally {
      companionSub.mockRestore();
      accountsSub.mockRestore();
      accountSub.mockRestore();
      registrySub.mockRestore();
    }
  });
});
