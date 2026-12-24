/**
 * Whole-name, Unicode-aware, longest-first `@mention` extraction for rooms
 * (C6-REQ-08, CV/AD-10).
 *
 * Rules:
 * - Match whole names only: no word character (`[\p{L}\p{N}_]`) immediately
 *   before `@` or immediately after the matched name.
 *   - `@Benedict` never matches `Ben`.
 *   - `mail a@ana.org` never matches `Ana`.
 *   - `@helper_bot` and `@ben2` never match `Helper` or `Ben`.
 * - Match longest candidate first and consume its span so `@Ana Kowalska`
 *   does not also address `Ana`.
 * - Normalize with NFC and fold case so names with spaces and Polish letters
 *   (`@Żółć Kowalski`, composed or decomposed) match reliably.
 * - Ambiguous display names (two or more other members sharing a display name)
 *   are never matched from free text; the person chooses explicitly via chip.
 */

export interface MentionCandidateMember {
  actorId: string;
  displayName: string;
  me: boolean;
}

const WORD_CHAR = /[\p{L}\p{N}_]/u;

function normalizeText(value: string): string {
  return value.normalize("NFC").toLowerCase();
}

function charBefore(text: string, index: number): string | null {
  if (index <= 0) return null;
  const prev = text.charCodeAt(index - 1);
  // Handle UTF-16 surrogate pairs.
  if (prev >= 0xdc00 && prev <= 0xdfff && index >= 2) {
    const lead = text.charCodeAt(index - 2);
    if (lead >= 0xd800 && lead <= 0xdbff) {
      return text.slice(index - 2, index);
    }
  }
  return text.charAt(index - 1);
}

function charAt(text: string, index: number): string | null {
  if (index >= text.length) return null;
  const cp = text.codePointAt(index);
  return cp === undefined ? null : String.fromCodePoint(cp);
}

/**
 * Returns the set of normalized display names shared by two or more other
 * members in the room (used both to skip ambiguous text mentions and to
 * disambiguate chips in the UI).
 */
export function ambiguousDisplayNames(members: readonly MentionCandidateMember[]): Set<string> {
  const counts = new Map<string, number>();
  for (const member of members) {
    if (member.me) continue;
    const norm = normalizeText(member.displayName).trim();
    if (norm === "") continue;
    counts.set(norm, (counts.get(norm) ?? 0) + 1);
  }
  const dupes = new Set<string>();
  for (const [name, count] of counts) {
    if (count > 1) dupes.add(name);
  }
  return dupes;
}

interface Candidate {
  token: string;
  actorId: string;
}

/**
 * Extract member actor ids explicitly referenced via `@displayName` (or an
 * unambiguous `@actorId`) in `body`, merged with `pinnedMentions` chosen via
 * chips. Addressee resolution itself runs in Rust (`rooms.preview_addressees`).
 */
export function extractMentionIds(
  body: string,
  pinnedMentions: readonly string[],
  members: readonly MentionCandidateMember[],
): string[] {
  const otherIds = new Set<string>();
  const tokenToActors = new Map<string, Set<string>>();

  const register = (rawToken: string, actorId: string) => {
    const token = normalizeText(rawToken).trim();
    if (token === "") return;
    let actors = tokenToActors.get(token);
    if (!actors) {
      actors = new Set<string>();
      tokenToActors.set(token, actors);
    }
    actors.add(actorId);
  };

  for (const member of members) {
    if (member.me) continue;
    otherIds.add(member.actorId);
    register(member.displayName, member.actorId);
    register(member.actorId, member.actorId);
  }

  // Keep only unambiguous tokens (unique across all other members' names & ids),
  // sorted longest-first so multi-word names win before shorter prefixes.
  const candidates: Candidate[] = [];
  for (const [token, actors] of tokenToActors) {
    if (actors.size !== 1) continue;
    const [actorId] = actors;
    if (actorId !== undefined) {
      candidates.push({ token, actorId });
    }
  }
  candidates.sort((a, b) => b.token.length - a.token.length || a.token.localeCompare(b.token));

  const found = new Set<string>();
  for (const id of pinnedMentions) {
    if (otherIds.has(id)) found.add(id);
  }

  if (candidates.length > 0 && body.includes("@")) {
    const normalized = normalizeText(body);
    let i = 0;
    while (i < normalized.length) {
      if (normalized.charAt(i) !== "@") {
        i += 1;
        continue;
      }
      const before = charBefore(normalized, i);
      if (before !== null && WORD_CHAR.test(before)) {
        i += 1;
        continue;
      }

      let matchedEnd = -1;
      for (const candidate of candidates) {
        const start = i + 1;
        if (!normalized.startsWith(candidate.token, start)) continue;
        const end = start + candidate.token.length;
        const after = charAt(normalized, end);
        if (after !== null && WORD_CHAR.test(after)) continue;
        found.add(candidate.actorId);
        matchedEnd = end;
        break;
      }

      i = matchedEnd > i ? matchedEnd : i + 1;
    }
  }

  return [...found].sort();
}
