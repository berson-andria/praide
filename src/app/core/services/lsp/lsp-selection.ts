import type { LspServerConfig } from './lsp-servers';
import type { LspServerInfo } from './lsp.registry.service';

export interface LspPreferences {
  /** Server ids the user turned off. */
  disabled: readonly string[];
  /** Server ids to try first, in order. */
  preferred: readonly string[];
}

/**
 * The server to run for a Monaco language id:
 *  1. servers the user turned off are skipped;
 *  2. the user's preferred ids come first (in the order given), then the registry order;
 *  3. the first of those that can run on this machine wins;
 *  4. if none can, the first candidate is returned anyway, so its start fails visibly
 *     (a later slice replaces this case with an install prompt).
 */
export function pickServer(
  languageId: string,
  servers: readonly LspServerInfo[],
  prefs: LspPreferences,
): LspServerInfo | undefined {
  const rank = (id: string) => {
    const at = prefs.preferred.indexOf(id);
    return at === -1 ? Number.MAX_SAFE_INTEGER : at;
  };
  // `servers` arrives best-first and sort is stable, so ties keep the registry order.
  const candidates = servers
    .filter((s) => s.languages.includes(languageId) && !prefs.disabled.includes(s.id))
    .sort((a, b) => rank(a.id) - rank(b.id));
  return candidates.find((s) => s.availability.state === 'available') ?? candidates[0];
}

export function toConfig(server: LspServerInfo): LspServerConfig {
  const a = server.availability;
  return {
    id: server.id,
    languages: server.languages,
    command: a.state === 'missing' ? server.command : a.command,
    args: server.args,
  };
}

/** For every language: which server is picked and what it runs. Compare two maps to see what changed. */
export function selectionMap(
  servers: readonly LspServerInfo[],
  prefs: LspPreferences,
): Map<string, { id: string; key: string }> {
  const out = new Map<string, { id: string; key: string }>();
  for (const language of new Set(servers.flatMap((s) => s.languages))) {
    const server = pickServer(language, servers, prefs);
    if (server)
      out.set(language, { id: server.id, key: `${server.id}@${toConfig(server).command}` });
  }
  return out;
}
