/**
 * Safe link checks and remote T3 workflow link parsing (story 5.4, C5-REQ-10, C5-REQ-11).
 *
 * Text coming from a job note, a T3 question or a job result is data, never HTML.
 * Only links with an allowed prefix (`/`, `https://`, `http://`, `keeper://`) and no
 * ASCII control characters are accepted, and links are only followed on a person's press.
 */

const SAFE_PREFIXES = ["/", "https://", "http://", "keeper://"] as const;
const MAX_ID_LEN = 128;
const SAFE_ID_RE = /^[A-Za-z0-9._-]+$/;

function hasControlChar(text: string): boolean {
  for (let i = 0; i < text.length; i += 1) {
    const code = text.charCodeAt(i);
    if (code < 0x20 || code === 0x7f) return true;
  }
  return false;
}

/** Whether `raw` is a safe link per `keeper-hq/docs/jobs.md`. */
export function isSafeWorkflowLink(raw: string | null | undefined): raw is string {
  if (typeof raw !== "string") return false;
  if (raw.length === 0 || raw.trim() !== raw || hasControlChar(raw)) return false;
  if (raw.startsWith("//")) return false;
  return SAFE_PREFIXES.some((prefix) => raw.startsWith(prefix));
}

/** Whether `raw` is a safe `http://` or `https://` web link. */
export function isSafeWebLink(raw: string | null | undefined): raw is string {
  if (!isSafeWorkflowLink(raw)) return false;
  return raw.startsWith("https://") || raw.startsWith("http://");
}

function validId(value: string | null | undefined): value is string {
  if (typeof value !== "string") return false;
  if (value.length === 0 || value.length > MAX_ID_LEN) return false;
  if (value === "." || value === ".." || value.includes("..")) return false;
  return SAFE_ID_RE.test(value);
}

/** Parsed target for opening a remote machine's workflow run through the local loopback T3. */
export interface RemoteWorkflowTarget {
  environmentId: string;
  runId: string;
  questionId?: string;
}

function decodeSegment(segment: string): string | null {
  try {
    return decodeURIComponent(segment);
  } catch {
    return null;
  }
}

/**
 * Parse a remote T3 workflow link from `jobs.note` (`url` or `question.url`) or `jobs.result`
 * (`links[].href`). Any origin/host is discarded so keeper only contacts the local loopback T3
 * (CO/AD-2, matching 2.3's linked conversation rule).
 *
 * Accepted forms:
 * - `/linked/<via>/<environment>/<runId>[?question=<questionId>]`
 * - `/workflows?env=<environment>&run=<runId>[&question=<questionId>]`
 * - `http(s)://<host>/linked/<via>/<environment>/<runId>[?question=<questionId>]`
 * - `http(s)://<host>/workflows?env=<environment>&run=<runId>[&question=<questionId>]`
 */
export function parseRemoteWorkflowLink(
  raw: string | null | undefined,
): RemoteWorkflowTarget | null {
  if (!isSafeWorkflowLink(raw)) return null;
  if (raw.startsWith("keeper://")) return null;

  let pathname: string;
  let search: string;
  if (raw.startsWith("/")) {
    const hashAt = raw.indexOf("#");
    const withoutHash = hashAt < 0 ? raw : raw.slice(0, hashAt);
    const queryAt = withoutHash.indexOf("?");
    pathname = queryAt < 0 ? withoutHash : withoutHash.slice(0, queryAt);
    search = queryAt < 0 ? "" : withoutHash.slice(queryAt + 1);
  } else {
    try {
      const parsed = new URL(raw);
      if (parsed.protocol !== "http:" && parsed.protocol !== "https:") return null;
      pathname = parsed.pathname;
      search = parsed.search.startsWith("?") ? parsed.search.slice(1) : parsed.search;
    } catch {
      return null;
    }
  }

  const params = new URLSearchParams(search);
  const rawQuestion = params.get("question")?.trim() || undefined;
  const questionId =
    rawQuestion !== undefined && rawQuestion.length <= MAX_ID_LEN && !hasControlChar(rawQuestion)
      ? rawQuestion
      : undefined;

  const segments = pathname
    .split("/")
    .filter((segment) => segment.length > 0)
    .map(decodeSegment);
  if (segments.some((segment) => segment === null)) return null;
  const parts = segments as string[];

  // `/linked/<via>/<environment>/<runId>`
  if (parts.length === 4 && parts[0] === "linked") {
    const [, via, environmentId, runId] = parts;
    if (!validId(via) || !validId(environmentId) || !validId(runId)) return null;
    return questionId === undefined
      ? { environmentId, runId }
      : { environmentId, runId, questionId };
  }

  // `/workflows?env=<environment>&run=<runId>`
  if (parts.length === 1 && parts[0] === "workflows") {
    const environmentId = params.get("env")?.trim();
    const runId = params.get("run")?.trim();
    if (!validId(environmentId) || !validId(runId)) return null;
    return questionId === undefined
      ? { environmentId, runId }
      : { environmentId, runId, questionId };
  }

  return null;
}
