/**
 * The drawing of a saved state, to read (D-125): the panel's own components over its saved `/state`, by the
 * renderer a live panel has, with every field as its value and every button as its label.
 *
 * It has a processor of its own and no door: no mirror, no action and no stream reaches it. What the closed
 * catalog refuses is not drawn, and the caller shows the values as a list instead.
 */
import type { ReactCatalogComponent } from "@a2ui/react";
import { A2uiSurface } from "@a2ui/react";
import {
  MessageProcessor,
  type ProcessableMessage,
  STRICT_VALIDATION,
  type SurfaceModel,
} from "@a2ui/web_core";
import { type ReactNode, useContext, useEffect, useMemo, useState } from "react";
import { A2uiReadOnlyContext } from "@/components/a2ui/catalog";
import { NodeRefContext } from "@/components/a2ui/node-ref-context";
import { SurfaceErrorBoundary } from "@/components/a2ui/surface-error-boundary";
import { ALLOWED_MESSAGES, catalogFor } from "@/components/a2ui/surface-session";
import type { SavedPanel } from "@/lib/core/gen/modules/a2ui";
import { logSaved } from "@/lib/stores/a2ui/saved-states";
import {
  draftContainerKindsOf,
  mixedDraftContainersOf,
  secretDraftPathsOf,
  typedToDraft,
} from "@/lib/stores/a2ui-mirror";

/** The surface it is drawn as; it exists in this processor alone. */
const SURFACE = "saved_state";

const isRecord = (value: unknown): value is Record<string, unknown> =>
  typeof value === "object" && value !== null && !Array.isArray(value);

type Model = SurfaceModel<ReactCatalogComponent>;

/** Processes `saved` once; `model` is `null` where the catalog refused any of it. */
function processed(saved: SavedPanel): { model: Model | null; dispose: () => void } {
  let refused = false;
  const processor = new MessageProcessor<ReactCatalogComponent>(
    [catalogFor(saved.catalog_id)],
    undefined,
    {
      version: "v1.0",
      validationConfig: {
        ...STRICT_VALIDATION,
        targetVersion: "v1.0",
        allowedMessages: ALLOWED_MESSAGES,
      },
      reportErrorsOnly: true,
      unifiedOutbound: true,
      outboundListener: (message: unknown) => {
        if (isRecord(message) && isRecord(message.error)) refused = true;
      },
    },
  );
  const { components } = saved;
  const draft = typedToDraft(
    saved.typed ?? {},
    secretDraftPathsOf(components),
    mixedDraftContainersOf(components),
    draftContainerKindsOf(components),
  );
  const write = (path: string, value: unknown) => ({
    version: "1.0",
    updateDataModel: { surfaceId: SURFACE, path, value },
  });
  const messages = [
    { version: "1.0", createSurface: { surfaceId: SURFACE, catalogId: saved.catalog_id } },
    { version: "1.0", updateComponents: { surfaceId: SURFACE, components } },
    write("/state", saved.state),
    ...(draft === undefined ? [] : [write("/draft", draft)]),
  ];
  try {
    processor.processMessages(messages as unknown as ProcessableMessage[]);
  } catch (error: unknown) {
    logSaved("a2ui.saved_drawing", error);
    refused = true;
  }
  const model = refused ? null : (processor.getSurface(SURFACE) ?? null);
  return { model, dispose: () => processor.dispose() };
}

export default function SavedDrawing({
  saved,
  otherwise,
}: {
  saved: SavedPanel;
  /** What stands there where it cannot be drawn. */
  otherwise: ReactNode;
}) {
  const [model, setModel] = useState<Model | null | "drawing">("drawing");
  useEffect(() => {
    const made = processed(saved);
    setModel(made.model);
    return made.dispose;
  }, [saved]);
  // A reference is told with keeper's own title of its node, and moves nothing here.
  const above = useContext(NodeRefContext);
  const resolver = useMemo(
    () => (above === null ? null : { resolve: above.resolve.bind(above) }),
    [above],
  );
  if (model === "drawing") return null;
  if (model === null) return otherwise;
  return (
    <NodeRefContext.Provider value={resolver}>
      <A2uiReadOnlyContext.Provider value={true}>
        <SurfaceErrorBoundary
          surfaceId={SURFACE}
          revision={0}
          onRenderError={(error) => logSaved("a2ui.saved_drawing", error)}
        >
          <A2uiSurface surface={model} />
        </SurfaceErrorBoundary>
      </A2uiReadOnlyContext.Provider>
    </NodeRefContext.Provider>
  );
}
