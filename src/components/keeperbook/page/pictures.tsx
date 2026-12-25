import { memo, useCallback, useEffect, useState } from "react";
import { logFailure } from "@/lib/failure";
import { safeImageSrc } from "@/lib/keeperbook/sanitize";
import { ELEMENT_ATTRIBUTE } from "@/lib/keeperbook/tools";
import type { ImageElement, PageSession } from "@/lib/keeperbook/types";
import { ChromeButton } from "./chrome-button";
import type { PageBox } from "./page-geometry";

export const PICTURE_TYPES = ["image/png", "image/jpeg", "image/webp"] as const;
/** Widest a picture is when it comes to the page. */
const WIDEST = 600;

export const isPicture = (file: Blob): boolean =>
  (PICTURE_TYPES as readonly string[]).includes(file.type);

/** A picture the browser could decode: its address in this window and its size, turned as it says itself. */
export interface OpenedPicture {
  readonly url: string;
  readonly width: number;
  readonly height: number;
}

export function openPicture(file: Blob): Promise<OpenedPicture> {
  const url = URL.createObjectURL(file);
  return new Promise((resolve, reject) => {
    const image = new Image();
    image.onload = () => {
      const { naturalWidth: width, naturalHeight: height } = image;
      if (width > 0 && height > 0) resolve({ url, width, height });
      else image.onerror?.("empty");
    };
    image.onerror = () => {
      URL.revokeObjectURL(url);
      reject(new Error("The picture could not be decoded."));
    };
    image.src = url;
  });
}

/** Where a new picture stands: centred on `at`, never enlarged, inside the page. */
export function pictureBox(
  natural: { readonly width: number; readonly height: number },
  at: { readonly x: number; readonly y: number },
  pageWidth: number,
): PageBox {
  const w = Math.min(natural.width, WIDEST, pageWidth);
  const h = Math.round((w * natural.height * 10) / natural.width) / 10;
  return {
    x: Math.round(Math.max(0, Math.min(pageWidth - w, at.x - w / 2))),
    y: Math.round(Math.max(0, at.y - h / 2)),
    w,
    h,
  };
}

type PictureState =
  | { readonly kind: "asked" }
  | { readonly kind: "shown"; readonly url: string }
  | { readonly kind: "missing" }
  | { readonly kind: "broken" };

export interface PictureTrouble {
  readonly id: string;
  readonly words: string;
  retry(): void;
}

export interface PictureProps {
  readonly element: ImageElement;
  readonly top: number;
  readonly session: PageSession;
  /** The address of a picture this window has just added. */
  readonly opened: string | undefined;
  /** Changes when it is worth asking for a missing picture again. */
  readonly asking: unknown;
  onTrouble(id: string, trouble: PictureTrouble | null): void;
}

/** One file: another `src` is another picture and is mounted anew (`key`). Only ever the copy this device has from the page's own folder; no other address is followed. */
export const Picture = memo(function Picture({
  element,
  top,
  session,
  opened,
  asking,
  onTrouble,
}: PictureProps) {
  const { id, src, alt } = element;
  const [state, setState] = useState<PictureState>({ kind: "asked" });
  const [attempt, setAttempt] = useState(0);
  const retry = useCallback(() => setAttempt((n) => n + 1), []);

  // biome-ignore lint/correctness/useExhaustiveDependencies: `attempt` and `asking` are why it asks again
  useEffect(() => {
    if (opened !== undefined) {
      setState({ kind: "shown", url: opened });
      return;
    }
    let current = true;
    const safe = safeImageSrc(src);
    if (safe === null) {
      setState({ kind: "missing" });
      return;
    }
    session.imageUrl(safe).then(
      (url) => {
        if (!current) return;
        setState((present) => {
          if (url === null) return present.kind === "shown" ? present : { kind: "missing" };
          return present.kind === "shown" && present.url === url ? present : { kind: "shown", url };
        });
      },
      (error: unknown) => {
        logFailure("keeperbook.picture")(error);
        if (current) setState({ kind: "missing" });
      },
    );
    return () => {
      current = false;
    };
  }, [session, src, opened, attempt, asking]);

  const words =
    state.kind === "missing"
      ? "Picture unavailable on this device."
      : state.kind === "broken"
        ? "Couldn’t open this picture."
        : null;
  useEffect(() => {
    onTrouble(id, words === null ? null : { id, words, retry });
    return () => onTrouble(id, null);
  }, [id, words, retry, onTrouble]);

  return (
    <div
      {...{ [ELEMENT_ATTRIBUTE]: id }}
      className="pointer-events-none absolute"
      style={{ left: element.x, top, width: element.w, height: element.h }}
    >
      {state.kind === "shown" ? (
        <img
          src={state.url}
          alt={alt === "" ? "Picture" : alt}
          draggable={false}
          className="size-full select-none"
          onError={() => setState({ kind: "broken" })}
        />
      ) : (
        <div className="size-full border border-(--kb-dim) border-dashed" />
      )}
    </div>
  );
});

/** Smaller than this, only the button fits; its words are then for assistive technology and the tooltip. */
const ROOM_FOR_WORDS = { width: 180, height: 110 };

/** Said in the picture's own place, above the ink so that it can be pressed, and without a ground that hides ink. */
export function TroubleBox({
  box,
  scale,
  alt,
  trouble,
}: {
  readonly box: PageBox;
  readonly scale: number;
  readonly alt: string;
  readonly trouble: PictureTrouble;
}) {
  const width = box.w * scale;
  const height = box.h * scale;
  const tight = width < ROOM_FOR_WORDS.width || height < ROOM_FOR_WORDS.height;
  return (
    <div
      className="pointer-events-none absolute flex flex-col items-center justify-center gap-1 text-center text-(--kb-ink-ink) text-sm"
      title={tight ? trouble.words : undefined}
      // The words stay as large as the rest of the interface at any zoom.
      style={{
        left: box.x,
        top: box.y,
        width,
        height,
        transform: `scale(${1 / scale})`,
        transformOrigin: "0 0",
      }}
    >
      <div className={tight ? "sr-only" : "px-2"}>
        {alt !== "" && <p className="font-medium">{alt}</p>}
        <p>{trouble.words}</p>
      </div>
      <ChromeButton
        label="Try again"
        className="pointer-events-auto border border-border bg-card"
        onClick={trouble.retry}
      >
        Try again
      </ChromeButton>
    </div>
  );
}

export function PendingPicture({ box }: { readonly box: PageBox }) {
  return (
    <div
      role="status"
      className="absolute flex items-center justify-center border border-(--kb-dim) border-dashed text-(--kb-dim) text-sm"
      style={{ left: box.x, top: box.y, width: box.w, height: box.h }}
    >
      Adding picture…
    </div>
  );
}
