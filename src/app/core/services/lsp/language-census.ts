/** What Rust's `workspace_census` returns: how many files of each kind the open folder holds. */
export interface WorkspaceCensus {
  /** By extension, lowercase, without the dot. */
  extensions: Record<string, number>;
  /** By exact name: files with no extension (`Dockerfile`) and files named like one (`Dockerfile.dev`). */
  filenames: Record<string, number>;
  files: number;
  /** The folder was too big to read completely: the counts are partial. */
  truncated: boolean;
}

/** The part of Monaco's language registry this needs (`monaco.languages.getLanguages()` fits). */
export interface LanguageInfo {
  id: string;
  /** With the dot: `.ts`. */
  extensions?: readonly string[];
  filenames?: readonly string[];
}

/** A file name to the Monaco language id of that kind of file, or undefined when it is not code we know. */
export type LanguageResolver = (fileName: string) => string | undefined;

/**
 * Builds the resolver from Monaco's registered languages. The first language that claims an
 * extension or a file name wins, as in Monaco.
 */
export function buildResolver(languages: readonly LanguageInfo[]): LanguageResolver {
  const byExtension = new Map<string, string>();
  const byName = new Map<string, string>();
  for (const language of languages) {
    for (const ext of language.extensions ?? []) {
      const key = ext.toLowerCase();
      if (!byExtension.has(key)) byExtension.set(key, language.id);
    }
    for (const name of language.filenames ?? []) {
      const key = name.toLowerCase();
      if (!byName.has(key)) byName.set(key, language.id);
    }
  }
  return (fileName) => {
    const name = fileName.toLowerCase();
    const exact = byName.get(name);
    if (exact) return exact;
    // Dockerfile.dev, Dockerfile.prod: a Dockerfile with a suffix.
    if (name.startsWith('dockerfile.')) return byName.get('dockerfile');
    const dot = name.lastIndexOf('.');
    return dot >= 0 ? byExtension.get(name.slice(dot)) : undefined;
  };
}

/** Monaco language id -> number of files, for the kinds of file `languageOf` recognizes. */
export function countLanguages(
  census: WorkspaceCensus,
  languageOf: LanguageResolver,
): Record<string, number> {
  const counts: Record<string, number> = {};
  const add = (language: string | undefined, files: number) => {
    if (language) counts[language] = (counts[language] ?? 0) + files;
  };
  for (const [extension, files] of Object.entries(census.extensions)) {
    add(languageOf(`file.${extension}`), files);
  }
  for (const [name, files] of Object.entries(census.filenames)) add(languageOf(name), files);
  return counts;
}
