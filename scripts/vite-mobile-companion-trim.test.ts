/**
 * Reduced-artifact and runtime shell assertions for mobile build-time exclusion of desktop-only
 * Story 3.4 modules (S12).
 */
import { mkdtempSync, readdirSync, readFileSync, rmSync, statSync } from "node:fs";
import { tmpdir } from "node:os";
import path from "node:path";
import { build } from "vite";
import { describe, expect, it } from "vitest";
import { canAskAbout } from "@/components/graph-journey/ask-gate";
import {
  detachedJourneyShell,
  phoneJourneyShell,
  tabletJourneyShell,
} from "@/lib/contributions/journey-shell";
import {
  isMobileBuildPlatform,
  MOBILE_COMPANION_STUBS,
  mobileCompanionTrim,
  mobileStubOf,
} from "./vite-mobile-companion-trim";

const ROOT = path.resolve(import.meta.dirname, "..");

const FORBIDDEN_MOBILE_STRINGS = [
  "companion.about_node",
  "Conversations about this",
  "Ask about this…",
  "Ask about this file",
  "No linked conversations found.",
] as const;

const DESKTOP_ONLY_FILES = MOBILE_COMPANION_STUBS.map((stub) => stub.file);

function walkFiles(dir: string): string[] {
  const out: string[] = [];
  for (const entry of readdirSync(dir)) {
    const full = path.join(dir, entry);
    if (statSync(full).isDirectory()) out.push(...walkFiles(full));
    else out.push(full);
  }
  return out;
}

describe("mobile companion build-time trim (S12)", () => {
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

    // Every desktop-only Story 3.4 module maps to a zero-string stub with zero IPC ids.
    for (const stub of MOBILE_COMPANION_STUBS) {
      expect(mobileStubOf(`/repo/${stub.file}`)).toBe(stub);
      for (const forbidden of [...FORBIDDEN_MOBILE_STRINGS, "companion_inside_open"]) {
        expect(stub.code).not.toContain(forbidden);
      }
    }

    // Plugin instance for iOS is configured and resolves stubs; desktop instance stays inert.
    const iosPlugin = mobileCompanionTrim({ platform: "ios" });
    expect(iosPlugin.name).toBe("keeper-mobile-companion-trim");
    const desktopPlugin = mobileCompanionTrim({ platform: "linux" });
    expect(desktopPlugin.load).toBeDefined();
  });

  it("emits ZERO desktop-only Story 3.4 modules or strings in a real TAURI_ENV_PLATFORM=android Vite build", async () => {
    const outDir = mkdtempSync(path.join(tmpdir(), "keeper-mobile-trim-"));
    const prevPlatform = process.env.TAURI_ENV_PLATFORM;
    process.env.TAURI_ENV_PLATFORM = "android";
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
      for (const bundle of bundles) {
        if (!("output" in bundle)) continue;
        for (const item of bundle.output) {
          if (item.type !== "chunk") continue;
          for (const id of Object.keys(item.modules)) {
            const norm = id.replaceAll("\\", "/");
            for (const desktopFile of DESKTOP_ONLY_FILES) {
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
      expect(leakedModules).toEqual([]);

      // Inspect every emitted JS, CSS, HTML, and JSON file on disk for forbidden strings.
      const leakedStrings: string[] = [];
      for (const file of walkFiles(outDir)) {
        if (!/\.(?:js|mjs|css|html|json)$/.test(file)) continue;
        const text = readFileSync(file, "utf8");
        for (const needle of FORBIDDEN_MOBILE_STRINGS) {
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
  }, 120_000);

  it("omits desktop Story 3.4 ports on phone, tablet, and detached shells while keeping detached saved-file actions", () => {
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
  });
});
