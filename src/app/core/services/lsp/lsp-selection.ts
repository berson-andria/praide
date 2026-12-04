import type { LspServerConfig } from './lsp-servers';
import type { LspAvailability, LspServerInfo } from './lsp.registry.service';

export interface LspPreferences {
  /** Server ids the user turned off. */
  disabled: readonly string[];
  /** Server ids to try first, in order. */
  preferred: readonly string[];
}

export type AvailabilityMap = Readonly<Record<string, LspAvailability | undefined>>;

/**
 * The server to run for a Monaco language id:
 *  1. servers the user turned off are skipped;
 *  2. the user's preferred ids come first (in the order given), then the registry order;
 *  3. the first of those that can run on this machine wins;
 *  4. if none can, the first candidate is returned anyway, so its start fails visibly
 *     (the install prompt replaces this case).
 * A server that has not been checked yet counts as not runnable.
 */
export function pickServer(
  languageId: string,
  servers: readonly LspServerInfo[],
  availability: AvailabilityMap,
  prefs: LspPreferences,
): LspServerInfo | undefined {
  const candidates = candidatesFor(languageId, servers, prefs);
  return candidates.find((s) => availability[s.id]?.state === 'available') ?? candidates[0];
}

/** The servers that may serve a language (the user's disabled ones left out): preferred first, then registry order. */
function candidatesFor(
  languageId: string,
  servers: readonly LspServerInfo[],
  prefs: LspPreferences,
): LspServerInfo[] {
  const rank = (id: string) => {
    const at = prefs.preferred.indexOf(id);
    return at === -1 ? Number.MAX_SAFE_INTEGER : at;
  };
  // `servers` arrives best-first and sort is stable, so ties keep the registry order.
  return servers
    .filter((s) => s.languages.includes(languageId) && !prefs.disabled.includes(s.id))
    .sort((a, b) => rank(a.id) - rank(b.id));
}

/**
 * The servers to offer when a file of this language opens, or null when there is nothing to ask:
 * the user turned every candidate off, one can already run, or a candidate has not been checked yet.
 */
export function candidatesToOffer(
  languageId: string,
  servers: readonly LspServerInfo[],
  availability: AvailabilityMap,
  prefs: LspPreferences,
): LspServerInfo[] | null {
  const candidates = candidatesFor(languageId, servers, prefs);
  if (candidates.length === 0) return null;
  if (candidates.some((s) => availability[s.id] === undefined)) return null;
  if (candidates.some((s) => availability[s.id]?.state === 'available')) return null;
  return candidates;
}

/** What an LspClient runs: the absolute path when the server was found, else the bare program name. */
export function toConfig(server: LspServerInfo, availability: AvailabilityMap): LspServerConfig {
  const found = availability[server.id];
  return {
    id: server.id,
    languages: server.languages,
    command: found && found.state !== 'missing' ? found.command : server.command,
    args: server.args,
  };
}

/**
 * For every language whose candidates have all been checked: which server is picked and what it runs.
 * Compare two maps to see what changed. A language not checked yet is left out: nothing runs for it.
 */
export function selectionMap(
  servers: readonly LspServerInfo[],
  availability: AvailabilityMap,
  prefs: LspPreferences,
): Map<string, { id: string; key: string }> {
  const out = new Map<string, { id: string; key: string }>();
  for (const language of new Set(servers.flatMap((s) => s.languages))) {
    const group = servers.filter((s) => s.languages.includes(language));
    if (!group.every((s) => availability[s.id] !== undefined)) continue;
    const server = pickServer(language, servers, availability, prefs);
    if (server) {
      out.set(language, { id: server.id, key: `${server.id}@${toConfig(server, availability).command}` });
    }
  }
  return out;
}
