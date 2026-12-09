/**
 * The layout probe: the real shell, at a real width, in a real browser.
 *
 * Query parameters:
 * - `view` — `files` (default), `notes`, `sessions`.
 */
import { ThemeProvider } from "next-themes";
import React from "react";
import ReactDOM from "react-dom/client";
import App from "../../src/App";
import "../../src/index.css";
import { PANEL_STRIP_LABEL } from "@/components/layout/panel-strip";
import { type PrimaryView, primaryViewStore } from "@/lib/stores/primary-view";
import { installMockShell } from "../mock-shell";

const params = new URLSearchParams(window.location.search);
const view = (params.get("view") ?? "files") as PrimaryView;
const act = params.get("act") ?? "measure";

installMockShell();

const out: string[] = [];
const sink = document.createElement("pre");
sink.id = "PROBE";
sink.style.cssText = "position:fixed;left:0;top:0;visibility:hidden;margin:0";
document.body.appendChild(sink);

function emit(key: string, value: string | number): void {
  out.push(`PROBE ${key}=${value}`);
  sink.textContent = out.join("\n");
}

function report(): void {
  const label = params.get("label") ?? "run";
  navigator.sendBeacon(
    `http://127.0.0.1:8134/${encodeURIComponent(label)}`,
    new Blob([`${out.join("\n")}\n`], { type: "text/plain" }),
  );
}

function sleep(ms: number): Promise<void> {
  return new Promise((resolve) => setTimeout(resolve, ms));
}

async function waitFor<T>(what: string, probe: () => T | null | undefined): Promise<T | null> {
  for (let tries = 0; tries < 120; tries += 1) {
    const found = probe();
    if (found !== null && found !== undefined && found !== false) {
      return found;
    }
    await sleep(50);
  }
  emit(`missing.${what}`, "true");
  return null;
}

const width = (el: Element | null | undefined): number =>
  el ? Math.round(el.getBoundingClientRect().width) : -1;

function q(selector: string): Element | null {
  return document.querySelector(selector);
}

function measure(phase: string): void {
  const strip = q(`section[aria-label="${PANEL_STRIP_LABEL}"]`);
  emit(`${phase}.window`, window.innerWidth);
  emit(`${phase}.strip`, width(strip));
  emit(`${phase}.strip_present`, strip === null ? "no" : "yes");
  emit(`${phase}.list`, width(q("#column-files-tree") ?? q("#column-notes-list")));
  emit(`${phase}.rail`, width(q("#column-notes-rail")));
  emit(`${phase}.pane`, width(strip?.previousElementSibling ?? null));
}

async function drive(): Promise<void> {
  await waitFor("shell", () => q("nav") ?? q("aside"));
  primaryViewStore.getState().setView(view);
  await sleep(600);
  measure("rest");
  emit("scenario", `${view}/${act}`);
}

ReactDOM.createRoot(document.getElementById("root") as HTMLElement).render(
  <React.StrictMode>
    <ThemeProvider attribute="class" defaultTheme="light" enableSystem={false}>
      <App />
    </ThemeProvider>
  </React.StrictMode>,
);

void drive()
  .catch((error) => {
    emit("error", String(error).slice(0, 200));
  })
  .finally(() => {
    emit("done", "true");
    report();
  });
