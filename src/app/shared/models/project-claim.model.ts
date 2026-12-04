export type HolderResult = 'free' | 'focused' | 'unresponsive';
export type FocusOutcome = 'focused' | 'notHeld' | 'unresponsive';

export function closeRejectedProject(
  closeTabs: () => void,
  closeFolder: () => void,
  showNotice: () => void,
): void {
  closeTabs();
  closeFolder();
  showNotice();
}

export function mapFocusOutcome(outcome: FocusOutcome): HolderResult {
  if (outcome === 'focused') return 'focused';
  if (outcome === 'notHeld') return 'free';
  return 'unresponsive';
}

export async function tryFocusHolder(
  path: string,
  api: {
    projectOpenElsewhere(path: string): Promise<boolean>;
    projectFocusExisting(path: string): Promise<FocusOutcome>;
  },
  showUnresponsive: (path: string) => void,
  logError: (error: unknown) => void = (error) => console.error('Project ownership probe failed', error),
): Promise<HolderResult> {
  try {
    if (!(await api.projectOpenElsewhere(path))) return 'free';
    const result = mapFocusOutcome(await api.projectFocusExisting(path));
    if (result === 'unresponsive') showUnresponsive(path);
    return result;
  } catch (error) {
    logError(error);
    return 'free';
  }
}

export async function runIfProjectFree(
  path: string,
  tryFocus: (path: string) => Promise<HolderResult>,
  action: () => Promise<void>,
): Promise<boolean> {
  if ((await tryFocus(path)) !== 'free') return false;
  await action();
  return true;
}

export async function spawnWindowIfAvailable(
  path: string | undefined,
  currentPath: string | null,
  samePath: (left: string, right: string) => boolean,
  tryFocus: (path: string) => Promise<HolderResult>,
  spawn: () => Promise<void>,
): Promise<boolean> {
  if (path && currentPath && samePath(path, currentPath)) return false;
  if (path && (await tryFocus(path)) !== 'free') return false;
  await spawn();
  return true;
}
