import { inject, Injectable, InjectionToken, isDevMode } from '@angular/core';
import type { DownloadEvent } from '@tauri-apps/plugin-updater';
import { NoticeManager } from './notification/notification.service';
import { OutputService } from '../../feature/output/output.service';
import { RunStore } from '../store/run.store';
import { WorkspaceStateService } from './workspace-state.service';
import { SettingsService } from '../../feature/setting/settings.service';

export interface UpdateRelease {
  version: string;
  body?: string;
  download(onEvent?: (event: DownloadEvent) => void): Promise<void>;
  install(): Promise<void>;
}

export interface UpdateClient {
  check(): Promise<UpdateRelease | null>;
  relaunch(): Promise<void>;
}

export function createUpdateClient(): UpdateClient {
  return {
    async check() {
      const { check } = await import('@tauri-apps/plugin-updater');
      return check();
    },
    async relaunch() {
      const { relaunch } = await import('@tauri-apps/plugin-process');
      await relaunch();
    },
  };
}

export const UPDATE_CLIENT = new InjectionToken<UpdateClient>('UPDATE_CLIENT', {
  factory: createUpdateClient,
});

export const IS_DEV_MODE = new InjectionToken<boolean>('IS_DEV_MODE', {
  factory: () => isDevMode(),
});

type CheckSource = 'startup' | 'manual';

@Injectable({ providedIn: 'root' })
export class UpdateService {
  private readonly client = inject(UPDATE_CLIENT);
  private readonly devMode = inject(IS_DEV_MODE);
  private readonly notices = inject(NoticeManager);
  private readonly output = inject(OutputService);
  private readonly runs = inject(RunStore);
  private readonly settings = inject(SettingsService);
  private readonly workspaceState = inject(WorkspaceStateService);
  private startupCheckStarted = false;
  private checking = false;
  private downloading?: Promise<void>;

  async checkForUpdates(source: CheckSource): Promise<void> {
    if (source === 'startup') {
      if (this.startupCheckStarted) return;
      this.startupCheckStarted = true;
    }
    if (this.devMode) {
      if (source === 'manual') {
        this.notices.info('Update checks are available only in the packaged app.');
      }
      return;
    }
    if (this.checking) {
      if (source === 'manual') this.notices.info('An update check is already running.');
      return;
    }

    this.checking = true;
    try {
      const release = await this.client.check();
      if (!release) {
        if (source === 'manual') this.notices.info('Praide is up to date.');
        return;
      }
      if (this.settings.get<boolean>('updates.autoInstall')()) {
        await this.downloadUpdate(release, true);
      } else {
        this.showAvailable(release);
      }
    } catch (error) {
      const detail = String(error);
      this.logError(`Update check failed: ${detail}`);
      if (source === 'manual') {
        this.notices.error(`Could not check for updates: ${detail}`);
      }
    } finally {
      this.checking = false;
    }
  }

  private showAvailable(release: UpdateRelease): void {
    this.notices.info(updateDetails(release), {
      title: 'Update available',
      persistent: true,
      action: {
        label: 'Update',
        run: () => void this.downloadUpdate(release, false),
      },
    });
  }

  private downloadUpdate(release: UpdateRelease, automatic: boolean): Promise<void> {
    if (this.downloading) return this.downloading;

    const task = this.notices.task({
      title: `Downloading update ${release.version}`,
      text: 'Preparing download...',
    });
    let downloaded = 0;
    let contentLength: number | undefined;
    const request = (async () => {
      try {
        await release.download((event) => {
          if (event.event === 'Started') {
            contentLength = event.data.contentLength;
            task.update({ text: `Downloaded 0 of ${formatBytes(contentLength)}.` });
          } else if (event.event === 'Progress') {
            downloaded += event.data.chunkLength;
            task.update({
              progress:
                contentLength && contentLength > 0 ? downloaded / contentLength : null,
              text: `Downloaded ${formatBytes(downloaded)} of ${formatBytes(contentLength)}.`,
            });
          } else {
            task.update({ progress: 1, text: 'Download complete.' });
          }
        });
        task.done(`Version ${release.version} is ready to install.`);
        this.showReady(release, automatic);
      } catch (error) {
        const detail = String(error);
        this.logError(`Update download failed: ${detail}`);
        task.fail(`Could not download update ${release.version}: ${detail}`, {
          label: 'Retry',
          run: () => void this.downloadUpdate(release, automatic),
        });
      } finally {
        this.downloading = undefined;
      }
    })();
    this.downloading = request;
    return request;
  }

  private showReady(release: UpdateRelease, automatic: boolean): void {
    this.notices.info(updateDetails(release), {
      title: 'Update ready',
      persistent: true,
      action: {
        label: automatic ? 'Restart now' : 'Restart to update',
        keepOpen: true,
        run: () => void this.applyUpdate(release, automatic),
      },
    });
  }

  private async applyUpdate(release: UpdateRelease, automatic: boolean): Promise<void> {
    const actionLabel = automatic ? 'Restart now' : 'Restart to update';
    if (this.isRunActive()) {
      this.postponeForRun();
      return;
    }
    try {
      await this.workspaceState.closeWithAction(async () => {
        if (this.isRunActive()) {
          this.postponeForRun();
          return false;
        }
        try {
          await release.install();
          await this.client.relaunch();
          return true;
        } catch (error) {
          const detail = String(error);
          this.logError(`Update installation failed: ${detail}`);
          this.notices.error(`Could not install update ${release.version}: ${detail}`, {
            action: {
              label: actionLabel,
              keepOpen: true,
              run: () => void this.applyUpdate(release, automatic),
            },
          });
          return false;
        }
      });
    } catch (error) {
      const detail = String(error);
      this.logError(`Could not start update restart: ${detail}`);
      this.notices.error(`Could not restart to install update ${release.version}: ${detail}`);
    }
  }

  private isRunActive(): boolean {
    const current = this.runs.current();
    return !!current && !current.endedAt && !current.outcome;
  }

  private postponeForRun(): void {
    this.notices.info('A workflow run is active. The update will wait until it finishes.', {
      title: 'Update postponed',
    });
  }

  private logError(message: string): void {
    this.output.append('updates', 'error', message);
  }
}

function updateDetails(release: UpdateRelease): string {
  const notes = release.body?.trim();
  return [`Version ${release.version} is available.`, notes].filter(Boolean).join('\n\n');
}

function formatBytes(bytes: number | undefined): string {
  if (bytes === undefined) return 'an unknown amount';
  if (bytes < 1024) return `${bytes} bytes`;
  return `${(bytes / 1024).toFixed(1)} KB`;
}
