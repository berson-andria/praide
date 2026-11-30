import { Injectable, inject, signal } from '@angular/core';
import { invoke } from '@tauri-apps/api/core';
import { EditorService } from '../../../feature/editor/services/editor.service';
import { buildResolver, countLanguages, WorkspaceCensus } from './language-census';

/**
 * Which languages the open folder uses. Rust reads the folder (`workspace_census`, quick, honors
 * .gitignore) and this maps what it found to Monaco language ids. Nothing is cached: it is a single
 * short walk, run when a page that needs it opens.
 */
@Injectable({ providedIn: 'root' })
export class WorkspaceLanguages {
  private readonly editor = inject(EditorService);
  private run = 0;

  /** Monaco language id -> number of files. null: no folder is open, or nothing was scanned. */
  readonly counts = signal<Record<string, number> | null>(null);
  readonly scanning = signal(false);
  /** The folder was too big to read completely: the counts are partial. */
  readonly truncated = signal(false);

  /** Reads `root` (null: no folder open). A newer call replaces an older one that is still running. */
  async scan(root: string | null): Promise<void> {
    const mine = ++this.run;
    if (!root) {
      this.counts.set(null);
      this.truncated.set(false);
      this.scanning.set(false);
      return;
    }
    this.scanning.set(true);
    try {
      const [census, monaco] = await Promise.all([
        invoke<WorkspaceCensus>('workspace_census', { root }),
        this.editor.load(),
      ]);
      if (mine !== this.run) return;
      this.counts.set(countLanguages(census, buildResolver(monaco.languages.getLanguages())));
      this.truncated.set(census.truncated);
    } catch (error) {
      if (mine !== this.run) return;
      console.error('Could not read the languages of this folder:', error);
      this.counts.set(null); // unknown: callers show everything
      this.truncated.set(false);
    } finally {
      if (mine === this.run) this.scanning.set(false);
    }
  }
}
