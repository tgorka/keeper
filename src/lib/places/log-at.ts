/** Which log a row of the Logs stone opens: what the map hands from the row to `logs-open.tsx`. */
export interface LogAt {
  /** The person's own drive it is shown for. */
  domain: string;
  /** The device's id in that drive; `null`: this device's own log. */
  device: string | null;
}

export const logId = ({ domain, device }: LogAt): string => JSON.stringify([domain, device]);

export function logAt(id: string): LogAt {
  const [domain, device] = JSON.parse(id) as [string, string | null];
  return { domain, device };
}
