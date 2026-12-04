import type { LaunchArgs } from '../../core/services/tauri/work-api.service';

export function selectStartupFolder(
  args: LaunchArgs,
  lastProject: string | null,
  launchFolderExists: boolean,
  lastProjectExists: boolean,
): string | null {
  if (args.folder !== undefined) return launchFolderExists ? args.folder : null;
  if (!args.newWindow && lastProject) return lastProjectExists ? lastProject : null;
  return null;
}

export type StartupDecision = { kind: 'empty' } | { kind: 'open'; path: string } | { kind: 'focus-and-exit' };

export function decideStartup(
  args: LaunchArgs,
  lastProject: string | null,
  launchFolderExists: boolean,
  lastProjectExists: boolean,
  launchFolderHolder: 'free' | 'focused' | 'unresponsive',
  lastProjectHeld: boolean,
): StartupDecision {
  if (args.folder !== undefined) {
    if (!launchFolderExists) return { kind: 'empty' };
    if (launchFolderHolder === 'focused') return { kind: 'focus-and-exit' };
    if (launchFolderHolder === 'unresponsive') return { kind: 'empty' };
    return { kind: 'open', path: args.folder };
  }
  if (args.newWindow || !lastProject || !lastProjectExists || lastProjectHeld)
    return { kind: 'empty' };
  return { kind: 'open', path: lastProject };
}
