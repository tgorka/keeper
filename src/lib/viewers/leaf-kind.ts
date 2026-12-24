/**
 * What kind of viewer a file of a drive needs, by its name, its format and its media type: for the viewers
 * that open one by its entry, where nothing else says it.
 */
import { extensionOf } from "./registry";
import type { ViewerFile } from "./types";

const IMAGE_EXTS = new Set(["png", "jpg", "jpeg", "webp", "gif", "avif", "bmp", "heic", "heif"]);
const VIDEO_EXTS = new Set(["mp4", "webm", "mov", "m4v", "mkv", "ogv"]);
const AUDIO_EXTS = new Set(["mp3", "wav", "ogg", "m4a", "flac", "aac", "opus"]);

/**
 * The viewer `kind` for a leaf file: images, videos and audio MUST carry their media kind so
 * `resolveViewer` routes them to `MediaViewer` (registry.ts never matches media extensions under
 * `kind: "file"`).
 */
export function leafViewerKind(
  name: string,
  format: string | null | undefined,
  mediaType?: string | null,
): ViewerFile["kind"] {
  const mime = (mediaType ?? "").trim().toLowerCase();
  if (mime.startsWith("image/") && mime !== "image/svg+xml") return "image";
  if (mime.startsWith("video/")) return "video";
  if (mime.startsWith("audio/")) return "audio";

  const fmt = (format ?? "").trim().toLowerCase();
  if (fmt === "image" || (fmt.startsWith("image/") && fmt !== "image/svg+xml")) return "image";
  if (fmt === "video" || fmt.startsWith("video/")) return "video";
  if (fmt === "audio" || fmt.startsWith("audio/")) return "audio";

  const ext = extensionOf(name);
  if (ext !== null) {
    if (IMAGE_EXTS.has(ext)) return "image";
    if (VIDEO_EXTS.has(ext)) return "video";
    if (AUDIO_EXTS.has(ext)) return "audio";
  }
  return "file";
}
