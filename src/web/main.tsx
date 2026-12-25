/**
 * The keeper web extension's page (KD/AD-6): keeper's Core API over native messaging, the bundled
 * registry's web views, no agent surface.
 *
 * Before anything renders it installs the document's one Core API client over the native port
 * (INV-4), so every view's `coreClient()` is that one. The theme class is set here, not by an inline
 * script as `index.html` does: the extension's content security policy runs no inline script.
 */
import React from "react";
import ReactDOM from "react-dom/client";
import { createCoreClient } from "@/lib/core/client";
import { CATALOGUE_MODULE_DIGESTS } from "@/lib/core/gen/operations";
import { coreClient, installCoreClient } from "@/lib/core/index";
import { chromeConnect, createNativePortTransport } from "@/lib/core/native-transport";
import type { ShellRegistryVm } from "@/lib/ipc/gen/ShellRegistryVm";
import SHELL_REGISTRY from "../../catalogue/shell-registry.json";
import { version } from "../../package.json";
import { WebApp } from "./app";
import { createConnection } from "./connection";
import { WEB_VIEWS } from "./views";
import "./web.css";

/** Follow the system's light or dark appearance, live (`.dark` is what the theme keys off). */
function followSystemTheme(): void {
  const dark = window.matchMedia("(prefers-color-scheme: dark)");
  const apply = () => {
    const scheme = dark.matches ? "dark" : "light";
    document.documentElement.classList.toggle("dark", scheme === "dark");
    document.documentElement.classList.toggle("light", scheme === "light");
    document.documentElement.style.colorScheme = scheme;
  };
  apply();
  dark.addEventListener("change", apply);
}

followSystemTheme();

const { connection, onState } = createConnection();
installCoreClient(createCoreClient(createNativePortTransport({ connect: chromeConnect, onState })));

const root = document.getElementById("root");
if (root === null) {
  throw new Error("keeper web's page has no #root");
}
ReactDOM.createRoot(root).render(
  <React.StrictMode>
    <WebApp
      client={coreClient()}
      connection={connection}
      registry={SHELL_REGISTRY as ShellRegistryVm}
      views={WEB_VIEWS}
      moduleDigests={CATALOGUE_MODULE_DIGESTS}
      version={version}
    />
  </React.StrictMode>,
);
