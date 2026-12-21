/** The desktop host owns the route. A local row identifier is never a file reference. */
export type Target = {
  pair: string;
  device: string;
  window: string;
  surface: "journey" | "notes" | "atlas";
};

export type Ref = { entry_id: string; revision: string };
export type Intent = {
  request_id: string;
  revision: string;
  entry_id: string;
  expires_at_ms: number;
};

type Failure = { status: "stale" | "closed" | "expired" | "offline" | "declined" };
export type Selection =
  | Failure
  | { status: "ready"; target: Target; revision: string; items: Ref[]; expires_at_ms: number };
export type Presentation =
  | Failure
  | {
      status: "highlighted";
      target: Target;
      revision: string;
      request_id: string;
      entry_id: string;
    };

type Options = {
  target: Target;
  allowed: Ref[];
  expires_at_ms: number;
  clock: () => number;
  highlight: (ref: Ref) => boolean;
};

export const MAX_SELECTION = 16;
const MAX_REQUESTS = 256;
const MAX_INTENT_MS = 15_000;

function exact<K extends string>(value: unknown, keys: K[]): value is Record<K, unknown> {
  if (!value || typeof value !== "object" || Array.isArray(value)) return false;
  return (
    Reflect.ownKeys(value).length === keys.length &&
    keys.every((key) => {
      const field = Object.getOwnPropertyDescriptor(value, key);
      return field?.enumerable && "value" in field;
    })
  );
}

function id(value: unknown): value is string {
  return (
    typeof value === "string" &&
    /^[0-9a-f]{8}-[0-9a-f]{4}-4[0-9a-f]{3}-[89ab][0-9a-f]{3}-[0-9a-f]{12}$/.test(value)
  );
}

function file(value: unknown): value is string {
  return typeof value === "string" && /^[0-7][0-9A-HJKMNP-TV-Z]{25}$/.test(value);
}

export function validRef(ref: unknown): ref is Ref {
  return (
    exact(ref, ["entry_id", "revision"]) &&
    file(ref.entry_id) &&
    typeof ref.revision === "string" &&
    /^[0-9]{1,64}$/.test(ref.revision)
  );
}

export function validTarget(target: unknown): target is Target {
  return (
    exact(target, ["pair", "device", "window", "surface"]) &&
    id(target.pair) &&
    id(target.device) &&
    id(target.window) &&
    (target.surface === "journey" || target.surface === "notes" || target.surface === "atlas")
  );
}

function validIntent(intent: Intent): boolean {
  return (
    exact(intent, ["request_id", "revision", "entry_id", "expires_at_ms"]) &&
    id(intent.request_id) &&
    id(intent.revision) &&
    file(intent.entry_id) &&
    Number.isSafeInteger(intent.expires_at_ms)
  );
}

function uniqueRefs(items: Ref[]): boolean {
  if (!Array.isArray(items)) return false;
  const seen = new Set<string>();
  for (const ref of items) {
    if (!validRef(ref) || seen.has(ref.entry_id)) return false;
    seen.add(ref.entry_id);
  }
  return true;
}

/** One temporary grant. A terminal instance cannot be reopened, even by share(). */
export class PairedView {
  private readonly target: Target;
  private readonly allowed = new Map<string, string>();
  private readonly expiry: number;
  private readonly clock: () => number;
  private readonly highlight: Options["highlight"];
  private sample = performance.now();
  private latest: number;
  private ended: Failure["status"] | null = null;
  private revision: string | null = null;
  private items: Ref[] = [];
  private canHighlight = false;
  private readonly requests = new Map<string, { intent: Intent; accepted: boolean }>();

  constructor({ target, allowed, expires_at_ms, clock, highlight }: Options) {
    this.clock = clock;
    this.latest = clock();
    this.expiry = expires_at_ms;
    this.highlight = highlight;
    this.target = { ...target };
    if (!validTarget(target) || !uniqueRefs(allowed) || !Number.isSafeInteger(this.expiry)) {
      this.end("declined");
      return;
    }
    for (const ref of allowed) this.allowed.set(ref.entry_id, ref.revision);
  }

  private now(): number {
    // Anchor every forward wall-clock jump so rolling back cannot revive an intent.
    const sample = performance.now();
    this.latest = Math.max(this.clock(), this.latest + Math.max(0, sample - this.sample));
    this.sample = sample;
    return this.latest;
  }

  private unavailable(now: number): Failure | null {
    if (!Number.isFinite(now) || now >= this.expiry) this.expire();
    return this.ended ? { status: this.ended } : null;
  }

  private end(status: Failure["status"]): void {
    this.ended ??= status;
    this.items = [];
    this.requests.clear();
    this.allowed.clear();
  }

  stop(): void {
    this.end("closed");
  }
  close(): void {
    this.end("closed");
  }
  expire(): void {
    this.end("expired");
  }
  disconnect(): void {
    this.end("offline");
  }

  /** Called by the consent control only. Empty selections are valid. */
  share(items: Ref[], allowHighlight: boolean): void {
    if (this.unavailable(this.now())) return;
    if (
      typeof allowHighlight !== "boolean" ||
      !Array.isArray(items) ||
      items.length > MAX_SELECTION ||
      !uniqueRefs(items) ||
      items.some((ref) => this.allowed.get(ref.entry_id) !== ref.revision)
    ) {
      this.end("declined");
      return;
    }
    this.items = items.map((ref) => ({ ...ref }));
    this.canHighlight = allowHighlight;
    this.revision = crypto.randomUUID();
  }

  /** Also rotates evidence when eligibility changes but the pinned subset stays the same. */
  update(items: Ref[]): void {
    if (this.revision !== null) this.share(items, this.canHighlight);
  }

  read(expected: string | null): Selection {
    const failure = this.unavailable(this.now());
    if (failure) return failure;
    if (this.revision === null || (expected !== null && !id(expected)))
      return { status: "declined" };
    if (expected !== null && expected !== this.revision) return { status: "stale" };
    return {
      status: "ready",
      target: { ...this.target },
      revision: this.revision,
      items: this.items.map((ref) => ({ ...ref })),
      expires_at_ms: this.expiry,
    };
  }

  present(target: Target, intent: Intent): Presentation {
    const now = this.now();
    const failure = this.unavailable(now);
    if (failure) return failure;
    if (
      !this.canHighlight ||
      !validTarget(target) ||
      target.device !== this.target.device ||
      target.pair !== this.target.pair ||
      target.window !== this.target.window ||
      target.surface !== this.target.surface ||
      !validIntent(intent)
    )
      return { status: "declined" };

    const { request_id, revision, entry_id, expires_at_ms } = intent;
    const prior = this.requests.get(request_id);
    if (
      prior &&
      (prior.intent.entry_id !== entry_id ||
        prior.intent.revision !== revision ||
        prior.intent.expires_at_ms !== expires_at_ms)
    )
      return { status: "declined" };
    // Reserve the id even for refused payloads on this authorized route. Never
    // evict an earlier id into reusability or retry a failed renderer callback.
    if (!prior && this.requests.size >= MAX_REQUESTS) return { status: "declined" };
    const record = prior ?? { intent: { ...intent }, accepted: false };
    if (!prior) this.requests.set(request_id, record);
    if (revision !== this.revision) return { status: "stale" };
    if (expires_at_ms <= now) return { status: "expired" };
    if (expires_at_ms > now + MAX_INTENT_MS) return { status: "declined" };
    const item = this.items.find((ref) => ref.entry_id === entry_id);
    if (!item) return { status: "declined" };

    if (!prior) {
      try {
        record.accepted = this.highlight({ ...item }) === true;
      } catch {
        return { status: "declined" };
      }
      const after = this.now();
      const revoked = this.unavailable(after);
      if (revoked) return revoked;
      if (this.revision !== revision) return { status: "stale" };
      if (expires_at_ms <= after) return { status: "expired" };
    }
    if (!record.accepted) return { status: "declined" };

    return { status: "highlighted", target: { ...this.target }, revision, request_id, entry_id };
  }
}
