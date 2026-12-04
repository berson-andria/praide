import type { OutputLevel } from '../../output/output.model';

/** Level of a command that ran fine: trace = polling, debug = reads, info = changes. */
export type GitLogLevel = Extract<OutputLevel, 'trace' | 'debug' | 'info'>;

/** Same shape as GitCommandOutput, or "git could not run at all". */
export type GitRun =
  | { success: boolean; exitCode: number | null; stdout: string; stderr: string }
  | { unavailable: string };

/** `https://user:token@host/x` -> `https://***@host/x` */
const URL_USERINFO = /([a-z][a-z0-9+.-]*:\/\/)[^/\s@]+@/gi;

export function redact(text: string): string {
  return text.replace(URL_USERINFO, '$1***@');
}

export function clip(text: string, max: number): string {
  return text.length > max ? `${text.slice(0, max)}… (+${text.length - max} chars)` : text;
}

/** `git commit -m "fix: x"`. Long arguments (commit messages) are clipped, newlines flattened. */
export function commandLine(args: string[]): string {
  const shown = args.map((a) => {
    const one = clip(redact(a).replace(/\s*\r?\n\s*/g, ' '), 120);
    return /\s/.test(one) ? JSON.stringify(one) : one;
  });
  return `git ${shown.join(' ')}`;
}

/**
 * Level and text for one finished command. stdin is never part of it (it can hold a password).
 * stdout is only shown for changes (info); a failed read logs a short stderr at its own level,
 * because reads fail normally (rev-parse outside a repo, config --get of an unset key).
 */
export function describeRun(
  args: string[],
  base: GitLogLevel,
  ms: number,
  run: GitRun,
): { level: OutputLevel; message: string } {
  const change = base === 'info';
  const head = commandLine(args);
  const time = `${Math.round(ms)} ms`;

  if ('unavailable' in run) {
    return {
      level: change ? 'error' : 'warn',
      message: `${head} → could not run (${time})\n${clip(redact(run.unavailable), 500)}`,
    };
  }

  const parts = change ? [run.stdout, run.stderr] : run.success ? [] : [run.stderr];
  const detail = clip(
    parts
      .map((s) => redact(s).trim())
      .filter(Boolean)
      .join('\n'),
    change ? 2000 : 500,
  );
  const status = run.success ? 'ok' : `exit ${run.exitCode ?? '?'}`;
  return {
    level: run.success ? base : change ? 'error' : base,
    message: `${head} → ${status} (${time})${detail ? `\n${detail}` : ''}`,
  };
}
