/** Test-only: the surface's contract without its canvas. It records what it is asked and tells what a test wants told. */
import { type Ref, useImperativeHandle, useRef } from "react";
import type { PageSurfaceProps, SurfaceHandle } from "@/lib/keeperbook/tools";

export const surfaceCalls: { name: string; args: readonly unknown[] }[] = [];
export const surface: { props: PageSurfaceProps | null; gesture: boolean; pen: boolean } = {
  props: null,
  gesture: false,
  pen: false,
};

export function resetSurface(): void {
  surfaceCalls.length = 0;
  surface.props = null;
  surface.gesture = false;
  surface.pen = false;
}

export const callsOf = (name: string) =>
  surfaceCalls.filter((call) => call.name === name).map((call) => call.args);

export function PageSurface(props: PageSurfaceProps & { readonly ref?: Ref<SurfaceHandle> }) {
  surface.props = props;
  const latest = useRef(props);
  latest.current = props;
  useImperativeHandle(props.ref, (): SurfaceHandle => {
    const record =
      (name: string) =>
      (...args: unknown[]) => {
        surfaceCalls.push({ name, args });
      };
    return {
      fitWidth: record("fitWidth"),
      zoomTo: record("zoomTo"),
      scrollBy: record("scrollBy"),
      scrollToElement: record("scrollToElement"),
      select: (ids) => {
        record("select")(ids);
        latest.current.onSelection?.(ids);
      },
      duplicateSelection: record("duplicateSelection"),
      deleteSelection: record("deleteSelection"),
      recolourSelection: record("recolourSelection"),
      changeRows: (rows) => {
        record("changeRows")(rows);
        return rows > 0 ? rows : 0;
      },
      finishGesture: record("finishGesture"),
      cancelGesture: () => {
        const was = surface.gesture;
        surface.gesture = false;
        return was;
      },
      penIsDown: () => surface.pen,
      toPage: (x, y) => ({ x, y }),
    };
  }, []);
  return (
    <section aria-label="Writing area" tabIndex={-1} data-testid="surface">
      {props.children}
      {props.front}
    </section>
  );
}
