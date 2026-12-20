/**
 * The keeper web extension's `manifest.json` (KD/AD-6): `web-extension/manifest.template.json` with
 * `version` from `package.json` and `key` from `web-extension/extension-key.txt` verbatim, so the
 * unpacked extension's id is `web-extension/extension-id`. Written by `vite.web-extension.config.ts`.
 */
import { readFileSync } from "node:fs";
import path from "node:path";

/** The manifest the template, the package's version and the pinned key make, under `root`. */
export function extensionManifest(root: string): Record<string, unknown> {
  const template = JSON.parse(
    readFileSync(path.join(root, "web-extension/manifest.template.json"), "utf8"),
  ) as Record<string, unknown>;
  const { version } = JSON.parse(readFileSync(path.join(root, "package.json"), "utf8")) as {
    version: string;
  };
  const key = readFileSync(path.join(root, "web-extension/extension-key.txt"), "utf8").trim();
  return { ...template, version, key };
}
