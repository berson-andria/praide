/**
 * Parser for `git check-ignore -z --stdin` output.
 *
 * Git writes the ignored paths back on stdout, NUL-separated (because of `-z`), one per
 * matched path.  Input paths that are NOT ignored simply don't appear in the output — there
 * is no negative record.
 *
 * Exit codes:
 *   0   – at least one path is ignored
 *   1   – no paths are ignored (stdout is empty)
 *   128 – error (not in a repository, bad args, …)
 */

/**
 * Parse the NUL-separated stdout of `git check-ignore -z --stdin`.
 *
 * Returns the set of repo-relative paths git reported as ignored.  Trailing slashes on
 * directory entries are preserved exactly as git wrote them so the caller can round-trip
 * them back to absolute paths.
 */
export function parseCheckIgnore(stdout: string): Set<string> {
  if (!stdout) return new Set();
  // Split on NUL; filter out empty tokens that appear after a trailing NUL.
  const paths = stdout.split('\0').filter((p) => p.length > 0);
  return new Set(paths);
}
