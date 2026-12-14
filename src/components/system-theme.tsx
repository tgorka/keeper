/**
 * The one way a keeper document follows the system's light/dark appearance.
 *
 * Every window that draws the app's surfaces (main, quick capture, the voice
 * pill) mounts this, and nothing else decides the theme: `.dark` on the root is
 * what `src/index.css`'s tokens and Tailwind's `dark:` variant key off, and
 * next-themes keeps it in step with `prefers-color-scheme` live — the OS flips,
 * the class flips, no reload. There is no in-app override, so the theme is
 * always "system". `index.html` applies the same answer before the first paint
 * (see the script there); keep its storage key and attribute in step with these.
 *
 * The print window is deliberately not themed: it is paper, and its colours are
 * the PDF's.
 */
import { ThemeProvider } from "next-themes";
import type { ReactNode } from "react";

export function SystemTheme({ children }: { children: ReactNode }) {
  return (
    <ThemeProvider attribute="class" defaultTheme="system" enableSystem disableTransitionOnChange>
      {children}
    </ThemeProvider>
  );
}
