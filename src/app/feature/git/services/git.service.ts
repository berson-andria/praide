import { fsEvents$ } from '../../../core/services/file-system/fs-events';
import { computed, effect, inject, Injectable, signal, untracked } from '@angular/core';
import { takeUntilDestroyed } from '@angular/core/rxjs-interop';
import { debounceTime } from 'rxjs';
// Adjust these paths to your folders.
import { TauriBridgeService } from '../../../core/services/tauri/tauri-bridge.service';
import { listen } from '@tauri-apps/api/event';

import { OutputService } from '../../output/output.service';
import { describeRun, type GitLogLevel, type GitRun } from './git-output';
import { GitChangeKind } from '../parser/git-types';
import { GitFileStatus, GitStatus, parseStatusV2, STATUS_ARGS } from '../parser/status.parser';
import { BRANCH_FORMAT, GitBranch, parseBranches } from '../parser/branch.parser';
import { FileBlame, parseBlame } from '../parser/blame.parser';
import {
  COMMIT_DETAILS_FORMAT,
  CommitDetails,
  CommitFile,
  GitCommit,
  GitStash,
  GRAPH_FORMAT,
  GraphCommit,
  LOG_FORMAT,
  parseCommitDetails,
  parseGraphLog,
  parseLog,
  parseStashFiles,
  parseStashes,
  STASH_FORMAT,
} from '../parser/log.parser';
import { normalizePath } from '../../../core/services/file-system/external-watcher.utils';
import { parseCheckIgnore } from '../parser/check-ignore.parser';

export interface GitCommandOutput {
  stdout: string;
  stderr: string;
  /** camelCase: that is what the Rust side serializes. (`exit_code` here would always be undefined.) */
  exitCode: number | null;
  success: boolean;
}

/** What every action returns. `error` is git's own message, ready to show. */
export interface GitResult {
  ok: boolean;
  output: string;
  error: string;
  /** True when git could not be run at all (not installed, refused by the allowlist, timed out). */
  unavailable?: boolean;
  /** Set when the failure has a known remedy: 'identity' = git doesn't know the user's name/email yet. */
  code?: 'identity' | 'auth' | 'ssh' | 'overwrite';
}

/** The name and email git puts on a commit. */
export interface GitIdentity {
  name: string;
  email: string;
}
export type StashScope = 'all' | 'staged';

export const ok = (output = ''): GitResult => ({ ok: true, output, error: '' });
export const fail = (error: string): GitResult => ({ ok: false, output: '', error });

/** What git says when user.name / user.email aren't configured (wording varies by version and platform). */
const IDENTITY_ERROR =
  /Please tell me who you are|Author identity unknown|unable to auto-detect email address/i;
const AUTH_ERROR =
  /Authentication failed|could not read (Username|Password)|terminal prompts disabled|Invalid username or password|HTTP Basic: Access denied|returned error: 40[13]|password authentication was removed/i;
const SSH_ERROR = /Permission denied \(publickey|Host key verification failed/i;
const OVERWRITE_ERROR =
  /would be overwritten by (checkout|switch)|commit your changes or stash them before you switch/i;

/** What the explorer shows next to a file. */
export interface GitBadge {
  letter: string;
  kind: GitChangeKind;
  staged: boolean;
}

export const LETTERS: Record<GitChangeKind, string> = {
  modified: 'M',
  added: 'A',
  deleted: 'D',
  renamed: 'R',
  copied: 'C',
  typechange: 'T',
  untracked: 'U',
  conflicted: '!',
};

export type GitUnavailableReason = 'no-folder' | 'no-repo' | 'error';

const NETWORK_TIMEOUT = 300; // seconds: fetch/pull/push
const SLOW_TIMEOUT = 120; // commit hooks can take a while

/** Paths from git and from the explorer are compared in one normal form (backslashes, lower case). */
const keyOf = (path: string) => normalizePath(path).toLowerCase();

/** Without this, git reads "a*.ts" or "[id].ts" as a pattern and touches the wrong files. */

@Injectable({ providedIn: 'root' })
export class GitService {
  private readonly tauri = inject(TauriBridgeService);
  private readonly output = inject(OutputService);
  rootPath = signal<string | null>(null);

  /** Top of the repository, or null when the open folder is not inside one. */
  readonly repoRoot = signal<string | null>(null);
  readonly status = signal<GitStatus | null>(null);
  /** Set when git itself can't be used (not installed), as opposed to "this folder is not a repo". */
  readonly error = signal<string | null>(null);
  readonly isRepo = computed(() => this.repoRoot() !== null);
  /** True while a change to the repository is running (to disable buttons). */
  readonly busy = signal(false);

  private readonly _branches = signal<GitBranch[]>([]);
  /** Cached list. Filled by loadBranches(); never read git by itself. */
  readonly branchList = this._branches.asReadonly();
  private branchesRun = 0;

  /** Bumps after every successful status load. The diff editor watches it to reload the git-side text. */
  readonly statusVersion = signal(0);

  readonly staged = computed(() => this.status()?.files.filter((f) => f.staged) ?? []);
  readonly unstaged = computed(
    () => this.status()?.files.filter((f) => f.unstaged && f.kind !== 'conflicted') ?? [],
  );
  /** Files with an unresolved merge conflict. */
  readonly conflicts = computed(
    () => this.status()?.files.filter((f) => f.kind === 'conflicted') ?? [],
  );

  /** absolute path -> its status, for O(1) lookups while the explorer renders. */
  readonly byPath = computed(() => {
    const map = new Map<string, GitFileStatus>();
    const root = this.repoRoot();
    for (const file of this.status()?.files ?? []) {
      if (root) map.set(keyOf(`${root}/${file.path}`), file);
    }
    return map;
  });

  /** Every folder that has a change somewhere inside it (to mark parents in the tree). */
  readonly changedFolders = computed(() => {
    const folders = new Set<string>();
    const root = this.repoRoot();
    if (!root) return folders;
    for (const file of this.status()?.files ?? []) {
      const parts = file.path.split('/').slice(0, -1);
      let current = normalizePath(root);
      for (const part of parts) {
        current += `\\${part}`;
        folders.add(current.toLowerCase());
      }
    }
    return folders;
  });

  /** null = a repository is open and usable. */
  readonly unavailable = computed<GitUnavailableReason | null>(() => {
    if (this.isRepo()) return null;
    if (!this.rootPath()) return 'no-folder';
    if (this.error()) return 'error';
    return 'no-repo';
  });

  private running?: Promise<void>;
  private refreshAgain = false;
  private mutations: Promise<unknown> = Promise.resolve();

  // ───────────── ignore-state signals ─────────────

  /**
   * Absolute paths that git has confirmed as ignored.
   * Directories are stored with a trailing slash so the same normalisation is used for
   * ancestor look-ups in `isIgnored`.
   */
  readonly ignoredPaths = signal<Set<string>>(new Set());

  /**
   * Absolute paths whose ignore status has already been queried (and whose answer is therefore
   * in `ignoredPaths` or absent from it).  Used by `ensureIgnoredChecked` to skip re-queries.
   */
  readonly checkedPaths = signal<Set<string>>(new Set());

  /**
   * Bumped after every `checkIgnored` call that actually reaches git, and after invalidation.
   * Consumers (e.g. the explorer) can watch this to re-render decorated icons.
   */
  readonly ignoreVersion = signal(0);

  /** Paths that are currently being queried; keyed by the joined sorted path string. */
  private readonly _inFlight = new Map<string, Promise<void>>();

  constructor() {
    // The open folder changed: look for a repository again, and clear ignore state.
    effect(() => {
      this.rootPath();
      untracked(() => {
        this._clearIgnoreState();
        void this.refresh();
      });
    });
    // Any file-system activity (including .git/index changing after a terminal `git add`).
    fsEvents$.pipe(debounceTime(500), takeUntilDestroyed()).subscribe(() => void this.refresh());
    // When a .gitignore / .git/info/exclude / .git/config file changes, the ignore state is stale.
    // We register a second listener on `fs:changed` (WorkspaceWatcherService has the first) so we
    // can inspect the changed paths without touching that service or the void fsEvents$ Subject.
    this._watchIgnoreFiles();
    (window as any).__git = () => ({
      repoRoot: this.repoRoot(),
      error: this.error(),
      status: this.status(),
    });
  }

  setup(rootPath: string | null) {
    this.rootPath.set(rootPath);
  }

  /**
   * Subscribe to raw `fs:changed` Tauri events to detect changes to .gitignore,
   * .git/info/exclude, or .git/config.  When one is found, clear the ignore cache.
   *
   * We call `listen` from `@tauri-apps/api/event` directly (WorkspaceWatcherService does the
   * same) so we can read the event paths.  Tauri supports multiple listeners on the same event.
   * The unlisten function is called when the service is destroyed via a cleanup effect.
   */
  private _watchIgnoreFiles(): void {
    listen<{ events: { kind: string; paths: string[] }[]; overflow: boolean }>(
      'fs:changed',
      ({ payload }) => {
        const allPaths = payload.events.flatMap((e) => e.paths);
        const relevant = allPaths.some((p) => {
          const norm = normalizePath(p).replace(/\//g, '\\').toLowerCase();
          return (
            norm.endsWith('\\.gitignore') ||
            norm.endsWith('\\info\\exclude') ||
            norm.endsWith('\\.git\\config')
          );
        });
        if (relevant) this._clearIgnoreState();
      },
    )
      .then((unlisten) => {
        // Clean up the listener when the service's injector is destroyed.
        effect(() => () => unlisten());
      })
      .catch(() => {
        /* watcher not available */
      });
  }

  private _clearIgnoreState(): void {
    this.ignoredPaths.set(new Set());
    this.checkedPaths.set(new Set());
    this.ignoreVersion.update((v) => v + 1);
  }

  // ───────────── running git ─────────────

  /** Raw access (your original method), for anything not covered below. Throws if git can't run. */
  runGitCommand(path: string, args: string[], timeoutSecs?: number, stdin?: string) {
    return this.tauri.invokeCommand<GitCommandOutput>('git_run', {
      cwd: path,
      args,
      timeoutSecs: timeoutSecs ?? null,
      stdin: stdin ?? null, // only accepted by the Rust side for `blame --contents -`
    });
  }

  /**
   * Runs one git command and never throws. Default working directory is the repository ROOT:
   * paths in `git status` are relative to it, so path arguments only mean the right thing there.
   */
  private async exec(
    args: string[],
    options: { cwd?: string; timeoutSecs?: number; stdin?: string; level?: GitLogLevel } = {},
  ): Promise<GitResult> {
    const cwd = options.cwd ?? this.repoRoot() ?? this.rootPath();
    if (!cwd) return fail('No folder is open.');
    const level = options.level ?? 'debug';
    const started = performance.now();
    try {
      const out = await this.runGitCommand(cwd, args, options.timeoutSecs, options.stdin);
      this.logRun(args, level, started, out);
      return { ok: out.success, output: out.stdout, error: (out.stderr || out.stdout).trim() };
    } catch (err) {
      const error = typeof err === 'string' ? err : 'Git could not be run.';
      this.logRun(args, level, started, { unavailable: error });
      return { ...fail(error), unavailable: true };
    }
  }

  private logRun(args: string[], level: GitLogLevel, started: number, run: GitRun): void {
    const entry = describeRun(args, level, performance.now() - started, run);
    this.output.append('git', entry.level, entry.message);
  }

  /**
   * Anything that changes the repository goes through here: one at a time (two commands touching
   * the index at once fail with "index.lock exists"), then the status is refreshed.
   */
  private mutate(
    args: string[],
    options: { cwd?: string; timeoutSecs?: number } = {},
  ): Promise<GitResult> {
    const job = this.mutations.then(async () => {
      this.busy.set(true);
      try {
        return await this.exec(args, { ...options, level: 'info' });
      } finally {
        this.busy.set(false);
      }
    });
    this.mutations = job.catch(() => undefined);
    return job.then(async (result) => {
      await this.refresh();
      return result;
    });
  }

  // ───────────── status ─────────────

  /** Safe to call as often as you like: overlapping calls collapse into one follow-up run. */
  refresh(): Promise<void> {
    if (this.running) {
      this.refreshAgain = true;
      return this.running;
    }

    this.running = this.load().finally(() => {
      this.running = undefined;
      if (this.refreshAgain) {
        this.refreshAgain = false;
        void this.refresh();
      }
    });
    return this.running;
  }

  private async load(): Promise<void> {
    const workspace = this.rootPath();
    if (!workspace) return this.clear(null);

    const top = await this.exec(['rev-parse', '--show-toplevel'], {
      cwd: workspace,
      level: 'trace',
    });
    if (top.unavailable) return this.clear(top.error); // git missing or refused
    if (!top.ok) return this.clear(null); // a plain folder, not a repository

    const status = await this.exec(STATUS_ARGS, { cwd: workspace, level: 'trace' });
    if (!status.ok) return this.clear(`git status failed: ${status.error}`);

    this.repoRoot.set(normalizePath(top.output.trim()));
    this.status.set(parseStatusV2(status.output));
    this.error.set(null);
    this.statusVersion.update((v) => v + 1);
  }

  private clear(error: string | null) {
    this.repoRoot.set(null);
    this.status.set(null);
    this.error.set(error);
    this._branches.set([]);
    this._clearIgnoreState();
  }

  // ───────────── explorer helpers ─────────────
  private readonly sortedKeys = computed(() => [...this.byPath().keys()].sort());

  private firstKeyInside(absoluteFolderPath: string): string | null {
    let prefix = keyOf(absoluteFolderPath);
    if (!prefix.endsWith('\\')) prefix += '\\';

    const keys = this.sortedKeys();
    let lo = 0;
    let hi = keys.length;
    while (lo < hi) {
      const mid = (lo + hi) >>> 1;
      if (keys[mid] < prefix) lo = mid + 1;
      else hi = mid;
    }
    return lo < keys.length && keys[lo].startsWith(prefix) ? keys[lo] : null;
  }

  private toBadge(file: GitFileStatus): GitBadge {
    // GitFile: whatever type byPath() holds
    return { letter: LETTERS[file.kind], kind: file.kind, staged: file.staged && !file.unstaged };
  }

  badgeFor(absolutePath: string): GitBadge | null {
    const file = this.byPath().get(keyOf(absolutePath));
    return file ? this.toBadge(file) : null;
  }

  /** Badge of the first changed file inside the folder, or null when nothing in it changed. */
  folderBadge(absoluteFolderPath: string): GitBadge | null {
    const key = this.firstKeyInside(absoluteFolderPath);
    const file = key ? this.byPath().get(key) : undefined;
    return file ? this.toBadge(file) : null;
  }

  hasChangesInside(absoluteFolderPath: string): boolean {
    return this.changedFolders().has(keyOf(absoluteFolderPath));
  }

  /** "src/a.ts" (as git reports it) -> the absolute path the explorer and editor use. */
  absolutePathOf(repoRelativePath: string): string | null {
    const root = this.repoRoot();
    return root ? normalizePath(`${root}/${repoRelativePath}`) : null;
  }

  /** "C:\proj\src\a.ts" -> "src/a.ts" (what git calls it), or null if it is outside the repository. */
  repoPathOf(absolutePath: string): string | null {
    const root = this.repoRoot();
    if (!root) return null;
    const abs = normalizePath(absolutePath);
    const prefix = normalizePath(root) + '\\';
    if (!abs.toLowerCase().startsWith(prefix.toLowerCase())) return null;
    return abs.slice(prefix.length).replace(/\\/g, '/');
  }

  // ───────────── ignore checking ─────────────

  /**
   * Maximum paths per `git check-ignore` invocation.  Keeps stdin small and allows parallelism
   * when the caller supplies more than CHUNK_SIZE entries.
   */
  private static readonly IGNORE_CHUNK_SIZE = 500;

  /**
   * Ask git which of the given paths are ignored.  Paths go to git through stdin (NUL-separated)
   * so they are never misread as option flags, even on Windows.
   *
   * Input:   `{ path: string; isDirectory: boolean }[]`
   *   – `path` is the ABSOLUTE path in the caller's preferred form (backslashes or forward slashes).
   *   – `isDirectory: true` causes a trailing slash to be appended when the repo-relative form is
   *     sent to git, which is required for directory-level ignore rules.
   *
   * Returns: a `Set` of the ABSOLUTE paths (in the caller's original form) that git reports as
   *          ignored.
   *
   * Error handling:
   *   – exit 1 + empty stdout → nothing is ignored; returns empty set, **marks paths as checked**.
   *   – exit 128 or invocation error → git unavailable; returns empty set, does **not** mark as
   *     checked (so the next call retries).
   *   – not a repository → returns empty set without spawning git.
   *
   * Known limitation: changes to the global excludes file (core.excludesFile) are not detected.
   */
  async checkIgnored(entries: { path: string; isDirectory: boolean }[]): Promise<Set<string>> {
    if (!this.isRepo() || entries.length === 0) return new Set();

    const root = this.repoRoot()!;
    const result = new Set<string>();

    // Process in chunks of IGNORE_CHUNK_SIZE.
    for (let i = 0; i < entries.length; i += GitService.IGNORE_CHUNK_SIZE) {
      const chunk = entries.slice(i, i + GitService.IGNORE_CHUNK_SIZE);

      // Build the mapping from repo-relative path → original absolute path so we can return
      // absolute paths while only sending relative paths to git.
      const relToAbs = new Map<string, string>();
      const relPaths: string[] = [];

      for (const entry of chunk) {
        const rel = this.repoPathOf(entry.path);
        if (!rel) continue; // outside the repo
        const sent = entry.isDirectory ? `${rel}/` : rel;
        relToAbs.set(sent, entry.path);
        relPaths.push(sent);
      }

      if (relPaths.length === 0) continue;

      // git check-ignore reads paths from stdin, one per line, NUL-terminated when -z is used.
      const stdin = relPaths.join('\0') + '\0';

      let raw: GitCommandOutput;
      try {
        raw = await this.runGitCommand(root, ['check-ignore', '-z', '--stdin'], undefined, stdin);
      } catch {
        // Invocation failure (allowlist rejection, git not found, etc.) – treat as unavailable.
        // Do NOT mark these paths as checked.
        continue;
      }

      // exit 128 → error (not a repo, bad git install, etc.)
      if (raw.exitCode === 128 || (!raw.success && raw.exitCode !== 1)) {
        // Do NOT mark paths as checked; return empty for this chunk.
        continue;
      }

      // exit 0 or exit 1: both are "valid" answers.
      //   exit 0 → stdout lists the ignored paths
      //   exit 1 → nothing ignored, stdout is empty
      const ignored = parseCheckIgnore(raw.stdout);
      for (const rel of ignored) {
        const abs = relToAbs.get(rel);
        if (abs) result.add(abs);
      }

      // Mark all queried absolute paths as checked (regardless of whether they are ignored).
      const checked = new Set(this.checkedPaths());
      for (const entry of chunk) {
        if (this.repoPathOf(entry.path) !== null) checked.add(entry.path);
      }
      this.checkedPaths.set(checked);
    }

    // Merge newly ignored paths into the signal.
    if (result.size > 0) {
      const existing = new Set(this.ignoredPaths());
      for (const p of result) existing.add(p);
      this.ignoredPaths.set(existing);
      this.ignoreVersion.update((v) => v + 1);
    }

    return result;
  }

  /**
   * Returns true if `absolutePath` is git-ignored, based on the signal cache.
   *
   * A path is considered ignored if:
   *   1. It appears directly in `ignoredPaths`, OR
   *   2. Any ancestor folder (with a trailing slash in its canonical form) appears in `ignoredPaths`.
   *
   * This means once a directory is known-ignored, all of its descendants are ignored without any
   * additional git calls.
   *
   * `.git` itself is never reported as ignored by this method (git itself does not ignore it, and
   * the directory is excluded from file reads by other means).
   */
  isIgnored(absolutePath: string): boolean {
    const ignored = this.ignoredPaths();
    if (ignored.size === 0) return false;

    // Exact match (the path itself was sent to git, e.g. a file).
    if (ignored.has(absolutePath)) return true;

    // Ancestor check: walk up the path, appending a trailing slash to match directory entries.
    const norm = normalizePath(absolutePath);
    // Start from the second-to-last separator so we don't check the path against itself.
    let sep = norm.lastIndexOf('\\');
    while (sep > 0) {
      const ancestor = norm.slice(0, sep);
      if (ignored.has(ancestor) || ignored.has(ancestor + '\\')) return true;
      // Also check forward-slash variant in case the caller stored it that way.
      const ancestorFwd = ancestor.replace(/\\/g, '/');
      if (ignored.has(ancestorFwd) || ignored.has(ancestorFwd + '/')) return true;
      sep = norm.lastIndexOf('\\', sep - 1);
    }

    return false;
  }

  /**
   * Checks the ignore status of a list of children (from a folder expansion) in one batch, then
   * updates the ignore signals.
   *
   * Skips:
   *   - paths already in `checkedPaths`
   *   - paths whose ancestor is already in `ignoredPaths` (inheritance: no git call needed)
   *
   * De-duplicates concurrent in-flight calls for the same path set.
   */
  async ensureIgnoredChecked(children: { path: string; isDirectory: boolean }[]): Promise<void> {
    if (!this.isRepo() || children.length === 0) return;

    const checked = this.checkedPaths();
    const toQuery = children.filter((c) => !checked.has(c.path) && !this.isIgnored(c.path));
    if (toQuery.length === 0) return;
    // De-duplicate: produce a stable key from the sorted paths.
    const key = toQuery
      .map((c) => c.path)
      .sort()
      .join('\0');

    const existing = this._inFlight.get(key);
    if (existing) return existing;

    const job = this.checkIgnored(toQuery).then(() => {
      this._inFlight.delete(key);
    });
    this._inFlight.set(key, job);
    return job;
  }

  // ───────────── staging ─────────────
  // `paths` are the repository-relative paths from the status (GitFileStatus.path).

  stage(paths: string[]): Promise<GitResult> {
    return paths.length ? this.mutate(['add', '--', ...paths]) : Promise.resolve(ok());
  }

  stageAll(): Promise<GitResult> {
    return this.mutate(['add', '-A']);
  }

  /** `reset`, not `restore --staged`: the latter fails in a repository that has no commits yet. */
  unstage(paths: string[]): Promise<GitResult> {
    return paths.length ? this.mutate(['reset', '-q', '--', ...paths]) : Promise.resolve(ok());
  }

  unstageAll(): Promise<GitResult> {
    return this.mutate(['reset', '-q']);
  }

  /**
   * Throws away UNSTAGED changes (the caller should confirm first; this cannot be undone):
   *  - tracked files go back to their staged/committed content,
   *  - untracked files are deleted. `git clean` only ever touches untracked files, so a tracked
   *    file can't be removed this way.
   * Staged changes are left alone: unstage them first to discard those too.
   */
  async discard(files: GitFileStatus[]): Promise<GitResult> {
    const tracked = files.filter(
      (f) => f.unstaged && f.kind !== 'untracked' && f.kind !== 'conflicted',
    );
    const untracked = files.filter((f) => f.kind === 'untracked');

    if (tracked.length) {
      const restored = await this.mutate(['restore', '--', ...tracked.map((f) => f.path)]);
      if (!restored.ok) return restored;
    }
    if (untracked.length) {
      return this.mutate(['clean', '-f', '--', ...untracked.map((f) => f.path)]);
    }
    return ok();
  }

  // ───────────── commits ─────────────

  commit(message: string, options: { all?: boolean; amend?: boolean } = {}): Promise<GitResult> {
    const text = message.trim();
    if (!text && !options.amend) return Promise.resolve(fail('Enter a commit message.'));

    const args = ['commit'];
    if (options.all) args.push('-a');
    if (options.amend) args.push('--amend');
    if (text) args.push('-m', text);
    else args.push('--no-edit');
    return this.mutate(args, { timeoutSecs: SLOW_TIMEOUT }).then((result) =>
      !result.ok && IDENTITY_ERROR.test(result.error)
        ? { ...result, code: 'identity' as const }
        : result,
    );
  }

  /** Undo the last commit but keep its changes staged. Nothing is lost. */
  undoLastCommit(): Promise<GitResult> {
    return this.mutate(['reset', '--soft', 'HEAD~1']);
  }

  /** For pre-filling the box when amending. */
  async lastCommitMessage(): Promise<string> {
    const result = await this.exec(['log', '-1', '--format=%B']);
    return result.ok ? result.output.trim() : '';
  }

  async history(limit = 50, absolutePath?: string, skip: number = 0): Promise<GitCommit[]> {
    const args = [
      'log',
      `-n${Math.max(1, Math.floor(limit))}`,
      `--skip=${Math.max(0, skip)}`,
      LOG_FORMAT,
    ];
    if (absolutePath) {
      const relative = this.repoPathOf(absolutePath);
      if (!relative) return [];
      args.push('--follow', '--', relative);
    }
    const result = await this.exec(args);
    return result.ok ? parseLog(result.output) : [];
  }
  /** Accepts only hex hashes, so a ref can never be read as an option. */
  private isCommitHash(hash: string): boolean {
    return /^[0-9a-f]{4,40}$/i.test(hash);
  }

  /** Message, date, hash and the files a commit changed. null if the hash is invalid or unknown. */
  async commitDetails(hash: string): Promise<CommitDetails | null> {
    if (!this.isCommitHash(hash)) return null;
    const result = await this.exec([
      'show',
      '-z',
      '--name-status',
      '-M', // detect renames
      '-m', // merge commits: diff against the first parent
      '--first-parent',
      COMMIT_DETAILS_FORMAT,
      hash,
    ]);

    return result.ok ? parseCommitDetails(result.output) : null;
  }

  /**
   * A file as it was in a commit. `repoRelativePath` is CommitFile.path (not an absolute path).
   * null if the file doesn't exist there (e.g. the left side of an added file).
   */
  async readAtCommit(hash: string, repoRelativePath: string): Promise<string | null> {
    if (!/^[0-9a-f]{4,40}\^?$/i.test(hash) || !repoRelativePath) return null;
    const result = await this.exec(['show', `${hash}:${repoRelativePath}`]);
    return result.ok ? result.output : null;
  }

  /**
   * Both sides of a commit's change to one file, ready for a diff editor.
   * Uses origPath for renames; the parent side is null for added files and for the root commit.
   */
  async readCommitDiff(
    hash: string,
    file: CommitFile,
  ): Promise<{ before: string | null; after: string | null }> {
    const before =
      file.status === 'added'
        ? null
        : await this.readAtCommit(`${hash}^`, file.origPath ?? file.path);
    const after = file.status === 'deleted' ? null : await this.readAtCommit(hash, file.path);
    return { before, after };
  }

  /** Pull, then push. Stops at the first failure. */
  async sync(): Promise<GitResult> {
    const pulled = await this.pull();
    return pulled.ok ? this.push() : pulled;
  }

  renameBranch(oldName: string, newName: string): Promise<GitResult> {
    if (!oldName || !newName || oldName.startsWith('-') || newName.startsWith('-'))
      return Promise.resolve(fail('Invalid branch name.'));
    return this.mutate(['branch', '-m', oldName, newName]);
  }

  checkoutDetached(ref: string): Promise<GitResult> {
    if (!ref || ref.startsWith('-')) return Promise.resolve(fail('Invalid branch or commit.'));
    return this.mutate(['switch', '--detach', ref]);
  }

  rebase(branch: string): Promise<GitResult> {
    if (!branch || branch.startsWith('-')) return Promise.resolve(fail('Invalid branch name.'));
    return this.mutate(['rebase', branch]); // on conflicts ok=false and conflicts() lists the files
  }
  rebaseAbort() {
    return this.mutate(['rebase', '--abort']);
  }

  stashDropAll() {
    return this.mutate(['stash', 'clear']);
  }

  // ───────────── branches ─────────────

  async loadBranches(): Promise<void> {
    if (!this.repoRoot()) return this._branches.set([]);
    const run = ++this.branchesRun;
    const result = await this.exec(['branch', '-a', BRANCH_FORMAT]);
    if (run === this.branchesRun && result.ok) {
      this._branches.set(parseBranches(result.output));
    }
  }

  /** null = valid; otherwise git's reason. Use it while the user types a new branch name. */
  async checkBranchName(name: string): Promise<string | null> {
    if (!name.trim() || name.startsWith('-')) return 'Enter a branch name.';
    const result = await this.exec(['check-ref-format', '--branch', name]);
    return result.ok ? null : `"${name}" is not a valid branch name.`;
  }
  /**
   * Switch to a local branch by name.
   * `force` throws away local changes that stand in the way (`--discard-changes`).
   * A refusal because local changes would be overwritten comes back with code 'overwrite'.
   */
  switchBranch(name: string, options: { force?: boolean } = {}): Promise<GitResult> {
    if (!name || name.startsWith('-')) return Promise.resolve(fail('Invalid branch name.'));
    return this.runSwitch(['switch', ...(options.force ? ['--discard-changes'] : []), name]);
  }

  /**
   * Switch to a branch as listed by `branches()`. A remote-only branch ("origin/feature") needs
   * `--track`: a plain `git switch origin/feature` fails with "a branch is expected, got remote branch".
   */
  switchTo(branch: GitBranch, options: { force?: boolean } = {}): Promise<GitResult> {
    if (branch.current) return Promise.resolve(ok());
    if (!branch.remote) return this.switchBranch(branch.name, options);
    if (branch.name.startsWith('-')) return Promise.resolve(fail('Invalid branch name.'));
    return this.runSwitch([
      'switch',
      ...(options.force ? ['--discard-changes'] : []),
      '--track',
      branch.name,
    ]);
  }

  private async runSwitch(args: string[]): Promise<GitResult> {
    const result = await this.mutate(args);
    return !result.ok && OVERWRITE_ERROR.test(result.error)
      ? { ...result, code: 'overwrite' }
      : result;
  }

  createBranch(
    name: string,
    options: { from?: string; switchTo?: boolean } = {},
  ): Promise<GitResult> {
    if (!name || name.startsWith('-')) return Promise.resolve(fail('Invalid branch name.'));
    const switchTo = options.switchTo ?? true;
    const args = switchTo ? ['switch', '-c', name] : ['branch', name];
    if (options.from) args.push(options.from);
    return this.mutate(args);
  }

  /** `force` deletes even if the branch isn't merged (its commits may become unreachable). */
  deleteBranch(name: string, force = false): Promise<GitResult> {
    if (!name || name.startsWith('-')) return Promise.resolve(fail('Invalid branch name.'));
    return this.mutate(['branch', force ? '-D' : '-d', name]);
  }

  merge(branch: string): Promise<GitResult> {
    if (!branch || branch.startsWith('-')) return Promise.resolve(fail('Invalid branch name.'));
    // On conflicts this returns ok=false; `conflicts()` then lists the files to resolve.
    return this.mutate(['merge', '--no-edit', branch]);
  }

  mergeAbort(): Promise<GitResult> {
    return this.mutate(['merge', '--abort']);
  }

  // ───────────── identity ─────────────

  /** What git would put on a commit; empty strings when not configured. */
  async getIdentity(): Promise<GitIdentity> {
    const [name, email] = await Promise.all([
      this.exec(['config', '--get', 'user.name']),
      this.exec(['config', '--get', 'user.email']),
    ]);
    return { name: name.ok ? name.output.trim() : '', email: email.ok ? email.output.trim() : '' };
  }

  /** `global` = for every repository on this machine (the usual choice); `local` = this repository only. */
  async setIdentity(
    name: string,
    email: string,
    scope: 'global' | 'local' = 'global',
  ): Promise<GitResult> {
    const n = name.trim();
    const e = email.trim();
    if (!n || !e) return fail('Both a name and an email are required.');
    if (n.startsWith('-') || e.startsWith('-')) return fail('That name or email is not valid.');
    const nameResult = await this.exec(['config', `--${scope}`, 'user.name', n]);
    if (!nameResult.ok) return nameResult;
    return this.exec(['config', `--${scope}`, 'user.email', e]);
  }
  // -- credentials
  /** The URL of a remote ("origin" or the first one when omitted). */
  async remoteUrl(remote?: string): Promise<string | null> {
    const name = remote ?? (await this.defaultRemote());
    if (!name) return null;
    const result = await this.exec(['remote', 'get-url', name]);
    return result.ok ? result.output.trim() : null;
  }

  /** What a credential helper keys a login on. null for SSH or local remotes: they have no password to type. */
  async credentialTarget(
    remote?: string,
  ): Promise<{ protocol: string; host: string; username: string } | null> {
    const url = await this.remoteUrl(remote);
    if (!url) return null;
    try {
      const u = new URL(url); // "git@github.com:a/b.git" is not a URL: throws, so SSH ends up null
      if (u.protocol !== 'https:' && u.protocol !== 'http:') return null;
      return {
        protocol: u.protocol.slice(0, -1),
        host: u.host,
        username: decodeURIComponent(u.username),
      };
    } catch {
      return null;
    }
  }

  /** The configured helper ("manager", "osxkeychain"...), or null: then nothing can remember a password. */
  async credentialHelper(): Promise<string | null> {
    const result = await this.exec(['config', '--get', 'credential.helper']);
    return result.ok && result.output.trim() ? result.output.trim() : null;
  }

  /**
   * Hands a login to the user's credential helper (Windows Credential Manager through Git Credential
   * Manager, macOS Keychain, libsecret...). The app never keeps it: the password goes to git's stdin
   * and nowhere else. The old entry is forgotten first so the new one replaces it.
   */
  async saveCredentials(
    target: { protocol: string; host: string },
    username: string,
    secret: string,
  ): Promise<GitResult> {
    if (!username || !secret || /[\r\n\0]/.test(username + secret))
      return fail('Enter a username and a token.');
    const base = `protocol=${target.protocol}\nhost=${target.host}\n`;
    await this.exec(['credential', 'reject'], { stdin: `${base}username=${username}\n\n` });
    return this.exec(['credential', 'approve'], {
      stdin: `${base}username=${username}\npassword=${secret}\n\n`,
    });
  }

  // ───────────── remotes ─────────────
  private async network(args: string[]): Promise<GitResult> {
    const result = await this.mutate(args, { timeoutSecs: NETWORK_TIMEOUT });
    if (result.ok) return result;
    if (AUTH_ERROR.test(result.error)) return { ...result, code: 'auth' };
    if (SSH_ERROR.test(result.error)) return { ...result, code: 'ssh' };
    return result;
  }

  fetch() {
    return this.network(['fetch', '--prune']);
  }

  /**
   * Fast-forward only: if both sides have new commits this fails instead of silently creating a merge
   * commit. Merge or rebase yourself in that case.
   */

  pull() {
    return this.network(['pull', '--ff-only']);
  }

  async push(options: { force?: boolean } = {}): Promise<GitResult> {
    const status = this.status();
    const args = ['push'];
    if (options.force) args.push('--force-with-lease'); // refuses if someone else pushed meanwhile

    // A new branch has no upstream yet and a plain `git push` refuses.
    if (status && !status.upstream) {
      if (!status.branch)
        return fail('You are not on a branch (detached HEAD), so there is nothing to push.');
      const remote = await this.defaultRemote();
      if (!remote)
        return fail(
          'This repository has no remote yet. In the terminal: git remote add origin <url>',
        );
      args.push('--set-upstream', remote, status.branch);
    }
    return this.network(args);
  }

  // GitService: replaces the earlier pullRebase()
  pullRebase(autostash = false) {
    return this.network(['pull', '--rebase', ...(autostash ? ['--autostash'] : [])]);
  }

  pullFrom(remote: string, branch: string): Promise<GitResult> {
    if (!remote || !branch || remote.startsWith('-') || branch.startsWith('-'))
      return Promise.resolve(fail('Invalid remote or branch.'));
    return this.network(['pull', '--ff-only', remote, branch]);
  }

  /** Pushes the current branch to `remote` and makes it the upstream. Also "Publish Branch". */
  pushTo(remote: string): Promise<GitResult> {
    const branch = this.status()?.branch;
    if (!branch) return Promise.resolve(fail('You are not on a branch (detached HEAD).'));
    if (!remote || remote.startsWith('-')) return Promise.resolve(fail('Invalid remote.'));
    return this.network(['push', '--set-upstream', remote, branch]);
  }

  async remotes(): Promise<string[]> {
    const result = await this.exec(['remote']);
    return result.ok ? result.output.split(/\r?\n/).filter(Boolean) : [];
  }

  addRemote(name: string, url: string): Promise<GitResult> {
    const n = name.trim();
    const u = url.trim();
    if (!n || !u || n.startsWith('-') || u.startsWith('-'))
      return Promise.resolve(fail('Invalid remote name or URL.'));
    return this.mutate(['remote', 'add', n, u]);
  }

  removeRemote(name: string): Promise<GitResult> {
    if (!name || name.startsWith('-')) return Promise.resolve(fail('Invalid remote name.'));
    return this.mutate(['remote', 'remove', name]);
  }

  deleteRemoteBranch(remote: string, branch: string): Promise<GitResult> {
    if (!remote || !branch || remote.startsWith('-') || branch.startsWith('-'))
      return Promise.resolve(fail('Invalid remote or branch.'));
    return this.network(['push', remote, '--delete', branch]);
  }

  async defaultRemote(): Promise<string | null> {
    const result = await this.exec(['remote']);
    const remotes = result.ok ? result.output.split(/\r?\n/).filter(Boolean) : [];
    return remotes.includes('origin') ? 'origin' : (remotes[0] ?? null);
  }

  // ───────────── stash ─────────────
  // ───────────── stash ─────────────

  async stash(
    opts: {
      message?: string;
      scope?: StashScope;
      includeUntracked?: boolean;
      keepIndex?: boolean;
    } = {},
  ): Promise<GitResult> {
    const { message = '', scope = 'all', includeUntracked = false, keepIndex = false } = opts;
    const args = ['stash', 'push'];
    if (scope === 'staged') {
      args.push('--staged'); // can't be combined with --include-untracked or --keep-index
    } else {
      if (includeUntracked) args.push('--include-untracked');
      if (keepIndex) args.push('--keep-index');
    }
    if (message.trim()) args.push('-m', message.trim());

    const result = await this.mutate(args);
    return !result.ok && /unknown option.*staged/i.test(result.error)
      ? { ...result, error: 'Stashing staged changes needs Git 2.35 or newer.' }
      : result;
  }

  async stashes(): Promise<GitStash[]> {
    const result = await this.exec(['stash', 'list', STASH_FORMAT]);
    return result.ok ? parseStashes(result.output) : [];
  }

  /** `stash show` accepts the commit hash directly, so no index lookup is needed. */
  async stashFiles(hash: string): Promise<CommitFile[]> {
    if (!/^[0-9a-f]{40,64}$/i.test(hash)) return [];
    const base = ['stash', 'show', '--name-status', '-z'];
    let result = await this.exec([...base, '--include-untracked', hash]);
    if (!result.ok) result = await this.exec([...base, hash]); // Git < 2.32
    return result.ok ? parseStashFiles(result.output) : [];
  }

  /** Apply and remove. If applying conflicts, git keeps the stash so nothing is lost. */
  stashPop(hash: string): Promise<GitResult> {
    return this.stashRun('pop', hash);
  }

  stashApply(hash: string): Promise<GitResult> {
    return this.stashRun('apply', hash);
  }

  stashDrop(hash: string): Promise<GitResult> {
    return this.stashRun('drop', hash);
  }

  /**
   * pop and drop only accept a stash@{n} ref, and n shifts whenever a stash is pushed or
   * dropped (also from a terminal). So the hash is turned into today's ref right before running.
   */
  private async stashRun(verb: 'pop' | 'apply' | 'drop', hash: string): Promise<GitResult> {
    const ref = (await this.stashes()).find((s) => s.hash === hash)?.ref;
    if (!ref) return fail('That stash no longer exists. Refresh the list.');
    return this.mutate(['stash', verb, ref]);
  }
  // ───────────── repositories ─────────────

  /** Turns the open folder into a repository. */
  init(): Promise<GitResult> {
    return this.mutate(['init'], { cwd: this.rootPath() ?? undefined });
  }

  /**
   * Clones into `<parentDir>/<folderName>` (the name defaults to the one in the URL).
   * On success `path` is the new folder, ready to open. This does not touch the current repository.
   */
  async clone(
    url: string,
    parentDir: string,
    folderName?: string,
  ): Promise<GitResult & { path?: string }> {
    const target = url.trim();
    if (!target || target.startsWith('-')) return fail('Enter a repository URL.');

    const name = folderName?.trim() || this.folderNameFromUrl(target);
    if (!name || name === '..' || /[\\/]/.test(name))
      return fail('Could not work out a folder name for the clone.');

    // `--` so a URL can never be read as an option.
    const result = await this.exec(['clone', '--', target, name], {
      cwd: parentDir,
      timeoutSecs: 900,
      level: 'info',
    });
    return { ...result, path: result.ok ? `${normalizePath(parentDir)}\\${name}` : undefined };
  }

  /** "https://host/a/repo.git", "git@host:a/repo.git", "https://host/a/repo/" -> "repo" */
  private folderNameFromUrl(url: string): string {
    return (
      url
        .replace(/[\\/]+$/, '')
        .split(/[\\/:]/)
        .pop()
        ?.replace(/\.git$/, '') ?? ''
    );
  }

  // ───────────── blame ─────────────

  /** git's record for one file (by absolute path), or undefined when it has no changes. */
  fileStatusFor(absolutePath: string): GitFileStatus | undefined {
    return this.byPath().get(keyOf(absolutePath));
  }

  /**
   * Who last changed each line. `contents` is the editor's CURRENT text: git then blames that instead of the file on
   * disk, so unsaved edits shift the answers correctly (new lines come back as uncommitted). null = no blame possible
   * (not in the repository, never committed, binary...).
   */
  async blame(absolutePath: string, contents?: string): Promise<FileBlame | null> {
    const relative = this.repoPathOf(absolutePath);
    if (!relative) return null;
    const args = ['blame', '--porcelain'];
    if (contents !== undefined) args.push('--contents', '-');
    args.push('--', relative);
    const result = await this.exec(args, { stdin: contents, timeoutSecs: 30 });
    return result.ok ? parseBlame(result.output) : null;
  }

  // ───────────── file contents, for diffs ─────────────

  /** The committed version: the left side of a diff. null for new/untracked files or an empty repository. */
  readAtHead(absolutePath: string): Promise<string | null> {
    return this.readAt('HEAD', absolutePath);
  }

  /** The staged version: for diffing staged changes against the committed ones. */
  readFromIndex(absolutePath: string): Promise<string | null> {
    return this.readAt('', absolutePath);
  }

  private async readAt(ref: string, absolutePath: string): Promise<string | null> {
    const relative = this.repoPathOf(absolutePath);
    if (!relative) return null;
    const result = await this.exec(['show', `${ref}:${relative}`]);
    return result.ok ? result.output : null;
  }
  // 1) Add GRAPH_FORMAT, GraphCommit and parseGraphLog to your existing import from '../parser/log.parser'.

  // 2) Add inside GitService, next to history():

  /**
   * A page of commits for the graph, newest first, children before parents (--topo-order is
   * what the lane layout needs). `all` = every branch, `head` = only what the current branch reaches.
   * refs/stash is excluded so stash commits don't appear as stray branches.
   */
  async graphLog(scope: 'all' | 'head', limit: number, skip = 0): Promise<GraphCommit[]> {
    const args = [
      'log',
      '--topo-order',
      '--decorate=full',
      GRAPH_FORMAT,
      `-n${Math.max(1, Math.floor(limit))}`,
      `--skip=${Math.max(0, Math.floor(skip))}`,
      ...(scope === 'all' ? ['--exclude=refs/stash', '--all'] : ['HEAD']),
    ];
    const result = await this.exec(args);
    return result.ok ? parseGraphLog(result.output) : [];
  }

  /**
   * One cheap string that changes whenever any branch, tag or HEAD moves. The graph compares it
   * before reloading, so editing files (which bumps statusVersion) doesn't re-run `git log`.
   */
  async refsSignature(): Promise<string> {
    const result = await this.exec(['rev-parse', '--all', 'HEAD']);
    return result.ok ? result.output : '';
  }

  // ───────────── primary branch detection ─────────────

  /**
   * Resolve the repository's "primary" branch without hardcoding names.
   *
   * Tries in order:
   *   1. `git symbolic-ref --quiet --short refs/remotes/<remote>/HEAD`
   *      (gives e.g. "origin/main"; the remote prefix is stripped).
   *      Uses the current branch's upstream remote, or the first listed remote.
   *   2. `git config --get init.defaultBranch`, accepted only if that branch
   *      actually exists locally (`git show-ref --verify --quiet refs/heads/<name>`).
   *   3. The current branch (`git symbolic-ref --short HEAD`).
   *   4. null (detached HEAD, empty repo, or no remote).
   *
   * Never modifies the repository (no `git remote set-head`).
   * Result is cached per refs-signature; recomputed when refs change.
   */
  async primaryBranch(): Promise<string | null> {
    // ── 1. symbolic-ref for <remote>/HEAD ──
    const remote = await this.defaultRemote();
    if (remote) {
      const symref = await this.exec([
        'symbolic-ref',
        '--quiet',
        '--short',
        `refs/remotes/${remote}/HEAD`,
      ]);
      if (symref.ok) {
        const full = symref.output.trim(); // e.g. "origin/main"
        const slash = full.indexOf('/');
        if (slash !== -1) return full.slice(slash + 1); // "main"
      }
    }

    // ── 2. init.defaultBranch (only if the branch exists) ──
    const defBranch = await this.exec(['config', '--get', 'init.defaultBranch']);
    if (defBranch.ok) {
      const name = defBranch.output.trim();
      if (name) {
        const exists = await this.exec(['show-ref', '--verify', '--quiet', `refs/heads/${name}`]);
        if (exists.ok) return name;
      }
    }

    // ── 3. Current branch ──
    const head = await this.exec(['symbolic-ref', '--short', 'HEAD']);
    if (head.ok) {
      const name = head.output.trim();
      if (name) return name;
    }

    return null;
  }
}
