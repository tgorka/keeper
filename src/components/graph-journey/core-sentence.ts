import { isCoreError } from "@/lib/core";

/** The sentence a failed read or call shows. */
export function sentenceOf(error: unknown, fallback: string): string {
  if (isCoreError(error) && error.message.trim() !== "") return error.message;
  return fallback;
}
