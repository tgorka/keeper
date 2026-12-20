/**
 * `@/lib/crash-report` in the keeper web extension's build (`vite.web-extension.config.ts`): the
 * same exports, written to the page's console. The page has no shell to write `keeper.log`
 * through, and reaches keeper only through its Core API client (INV-4), so nothing here calls a
 * command.
 */
import { describeFailure } from "@/lib/failure-envelope";

/** The page's console line for an error the page could not handle. */
export function reportFrontendError(
  source: string,
  error: unknown,
  componentStack: string | null,
): void {
  console.error(
    `keeper web: ${source}: ${describeFailure(error).message}`,
    ...(componentStack === null ? [] : [componentStack]),
  );
}

/** The console already is where reports go: nothing to forward. */
export function hookConsole(_target: Pick<Console, "error" | "warn"> = console): () => void {
  return () => {};
}

/** Uncaught errors and unawaited rejections, to the console. */
export function installGlobalErrorReporting(): void {
  window.addEventListener("error", (event) => {
    reportFrontendError("window.error", event.error ?? event.message, null);
  });
  window.addEventListener("unhandledrejection", (event) => {
    reportFrontendError("unhandledrejection", event.reason, null);
  });
}
