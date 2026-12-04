import type { LspAvailability, LspServerInfo } from './lsp.registry.service';

const LABELS: Record<string, string> = {
  css: 'CSS',
  dockerfile: 'Dockerfile',
  html: 'HTML',
  javascript: 'JavaScript',
  json: 'JSON',
  typescript: 'TypeScript',
  yaml: 'YAML',
};

/** A Monaco language id as people say it: `typescript` -> `TypeScript`. */
export function languageLabel(id: string): string {
  return LABELS[id] ?? id.charAt(0).toUpperCase() + id.slice(1);
}

/** One line about whether a server can run here. `undefined`: not checked yet. */
export function availabilityLabel(a: LspAvailability | undefined): string {
  if (!a) return 'Checking…';
  switch (a.state) {
    case 'available':
      return a.source === 'managed' ? 'Installed by Praide' : 'Installed';
    case 'broken':
      return `Found, but not working (${a.reason})`;
    default:
      return 'Not installed';
  }
}

/** What an install needs on the machine, in words. Empty when it needs nothing. */
export function installNeeds(s: LspServerInfo): string {
  const install = s.install;
  if (!install?.requires) return '';
  const node = install.minNode ? ` and Node.js ${install.minNode} or newer` : '';
  return `needs ${install.requires}${node}`;
}
