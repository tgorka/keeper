/**
 * The address of a place in a program, `obsidian://open?vault=a`, as a person gives it (graph-modules E07 S5,
 * D-93). What a node may have for one, and what may leave keeper, is Rust's to say (`source_edits.rs`,
 * `keeper_core::platform::open_source`); here is what comes before that: whether what was typed or pasted is
 * one, and its signs written the way the contract keeps them.
 */
import { asciiAddress, oneWebAddress } from "./address";

/**
 * The schemes no program's address may have, as the contract lists them (`program_refused_schemes` of
 * `syncular/knowledge-graph.vectors.json`, which `program.test.ts` holds this to).
 */
export const REFUSED_SCHEMES: ReadonlySet<string> = new Set(
  (
    "javascript data vbscript blob about view-source file filesystem http https ws wss ftp keeper tauri ipc " +
    "asset chrome resource shell cmd powershell ms-settings ms-msdt applescript ms-officecmd " +
    "ms-appinstaller search chrome-extension moz-extension search-ms x-apple.systempreferences tel sms git " +
    "ssh sftp s3 postgres postgresql files"
  ).split(" "),
);

/** keeper's own second scheme, by which a sign-in comes back to it (`OWN_SCHEME` of `locator.rs`). */
const OWN_SCHEME = "dev.tgorka.keeper";

/** The scheme by which `text` is a program's address, right or not; `null` for any other text. */
export function programScheme(text: string): string | null {
  const scheme = /^\s*([a-z][a-z\d+.-]{1,31}):/i.exec(text)?.[1];
  const small = scheme?.toLowerCase() ?? OWN_SCHEME;
  return small === OWN_SCHEME || REFUSED_SCHEMES.has(small) ? null : (scheme ?? null);
}

/** `text`, when it is one address and nothing else: a web page's, or `scheme://…` of a program. */
export function oneAddress(text: string): string | null {
  const only = text.trim();
  const program = /^[a-z\d+.-]+:\/\/\S[^\r\n]*$/.test(only) && programScheme(only) !== null;
  return program ? only : oneWebAddress(only);
}

/** The signs a program's address may have in its text and not in the graph: a space, `"`, `'`, `\` and `@`. */
const written = (sign: string) => `%${sign.charCodeAt(0).toString(16).toUpperCase()}`;

/**
 * `text` as keeper will keep it. In a program's address the signs the contract does not take are written
 * encoded, and nothing that is encoded is decoded: the program gets it as it is shown here. A web address
 * goes by {@link asciiAddress} alone.
 */
export function keptAddress(text: string): string {
  const kept = asciiAddress(text);
  return programScheme(kept) === null ? kept : kept.replace(/[ "'\\@]/g, written);
}
