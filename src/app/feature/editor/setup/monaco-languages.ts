import type * as Monaco from 'monaco-editor';

const tomlConf: Monaco.languages.LanguageConfiguration = {
  comments: { lineComment: '#' },
  brackets: [
    ['{', '}'],
    ['[', ']'],
  ],
  autoClosingPairs: [
    { open: '{', close: '}' },
    { open: '[', close: ']' },
    { open: '"', close: '"', notIn: ['string'] },
    { open: "'", close: "'", notIn: ['string'] },
  ],
  surroundingPairs: [
    { open: '{', close: '}' },
    { open: '[', close: ']' },
    { open: '"', close: '"' },
    { open: "'", close: "'" },
  ],
};

const tomlTokens: Monaco.languages.IMonarchLanguage = {
  defaultToken: '',
  tokenPostfix: '.toml',
  brackets: [
    { open: '{', close: '}', token: 'delimiter.curly' },
    { open: '[', close: ']', token: 'delimiter.square' },
  ],
  tokenizer: {
    root: [
      [/#.*$/, 'comment'],
      [/^\s*\[\[[^\]]*\]\]/, 'type'], // [[array.of.tables]]
      [/^\s*\[[^\]]*\]/, 'type'], //     [table.header]
      [/[A-Za-z0-9_-]+(?=\s*=)/, 'key'],
      [/"""/, 'string', '@multiBasic'],
      [/'''/, 'string', '@multiLiteral'],
      [/"/, 'string', '@basic'],
      [/'[^']*'/, 'string'],
      [/\b(?:true|false)\b/, 'keyword'],
      [/\d{4}-\d{2}-\d{2}(?:[T ]\d{2}:\d{2}:\d{2}(?:\.\d+)?(?:Z|[+-]\d{2}:\d{2})?)?/, 'number'],
      [/[+-]?(?:0x[0-9a-fA-F_]+|0o[0-7_]+|0b[01_]+)/, 'number'],
      [/[+-]?\d[\d_]*(?:\.\d[\d_]*)?(?:[eE][+-]?\d+)?/, 'number'],
      [/[+-]?(?:inf|nan)\b/, 'number'],
      [/[=,.]/, 'delimiter'],
      [/[{}[\]]/, '@brackets'],
    ],
    basic: [
      [/[^"\\]+/, 'string'],
      [/\\./, 'string.escape'],
      [/"/, 'string', '@pop'],
    ],
    multiBasic: [
      [/[^"\\]+/, 'string'],
      [/\\./, 'string.escape'],
      [/"""/, 'string', '@pop'],
      [/"/, 'string'],
    ],
    multiLiteral: [
      [/[^']+/, 'string'],
      [/'''/, 'string', '@pop'],
      [/'/, 'string'],
    ],
  },
};

/**
 * Languages Monaco doesn't ship a tokenizer for.
 * Must run before any model is created with these language ids.
 */
export async function registerExtraLanguages(monaco: typeof Monaco): Promise<void> {
  monaco.languages.register({ id: 'toml', extensions: ['.toml'], aliases: ['TOML'] });
  monaco.languages.setMonarchTokensProvider('toml', tomlTokens);
  monaco.languages.setLanguageConfiguration('toml', tomlConf);

  // Vue / Svelte / Astro: borrow Monaco's HTML tokenizer (tags, attributes, embedded <script>/<style>).
  // @ts-ignore - deep import into basic-languages; resolved by the package's exports map
  const html = await import('monaco-editor/languages/definitions/html/html');
  for (const id of ['vue', 'svelte', 'astro']) {
    monaco.languages.register({ id, extensions: [`.${id}`], aliases: [id] });
    monaco.languages.setMonarchTokensProvider(id, html.language);
    monaco.languages.setLanguageConfiguration(id, html.conf);
  }
}
export const LOG_LANGUAGE_ID = 'praide-log';

/**
 * Colors the line format written by formatEntry (output.format.ts):  HH:mm:ss.SSS [level] message
 * Continuation lines of a multi-line message start with spaces and keep the default color.
 * The level word decides the colors; the rest of the line takes the level's color for warn/error.
 */
const logTokens: Monaco.languages.IMonarchLanguage = {
  defaultToken: '',
  tokenPostfix: '.praidelog',
  tokenizer: {
    root: [
      [/^\d{2}:\d{2}:\d{2}\.\d{3}/, 'log.time'],
      [/\[trace\]/, { token: 'log.trace', next: '@afterTrace' }],
      [/\[debug\]/, { token: 'log.debug', next: '@afterDebug' }],
      [/\[info\]/, { token: 'log.info', next: '@afterInfo' }],
      [/\[warn\]/, { token: 'log.warn', next: '@afterWarn' }],
      [/\[error\]/, { token: 'log.error', next: '@afterError' }],
    ],
    afterTrace: [[/.*$/, { token: 'log.trace.text', next: '@pop' }]],
    afterDebug: [[/.*$/, { token: 'log.debug.text', next: '@pop' }]],
    afterInfo: [[/.*$/, { token: 'log.info.text', next: '@pop' }]],
    afterWarn: [[/.*$/, { token: 'log.warn.text', next: '@pop' }]],
    afterError: [[/.*$/, { token: 'log.error.text', next: '@pop' }]],
  },
};

/** Safe to call any number of times. */
export function registerLogLanguage(monaco: typeof Monaco): void {
  if (monaco.languages.getLanguages().some((l) => l.id === LOG_LANGUAGE_ID)) return;
  monaco.languages.register({ id: LOG_LANGUAGE_ID });
  monaco.languages.setMonarchTokensProvider(LOG_LANGUAGE_ID, logTokens);
}
