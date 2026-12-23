/**
 * What a drive is called in the places' words (epic-journey-places). A person knows a drive by its
 * domain — `tgdrive`, `neuradrive` — and so the map draws it; the drive's own name is often `main`
 * in every one of them, so it is said only where a domain has several here: `tgdrive, archive`.
 */
export interface DriveHere {
  domain: string;
  drive: string;
}

/** `here`: the drives on this device, as far as they are known; `at` may be among them. */
export function driveName({ domain, drive }: DriveHere, here: readonly DriveHere[]): string {
  const several = here.some((other) => other.domain === domain && other.drive !== drive);
  return several ? `${domain}, ${drive}` : domain;
}
