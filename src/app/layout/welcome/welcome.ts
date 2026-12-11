import { ChangeDetectionStrategy, Component, input, output, signal } from '@angular/core';
import { NgIcon, provideIcons } from '@ng-icons/core';
import {
  lucideAppWindow,
  lucideCloudDownload,
  lucideExternalLink,
  lucideFile,
  lucideFolderDown,
  lucideFolderOpen,
  lucidePalette,
  lucideSettings2,
  lucideSparkles,
  lucideSquarePen,
  lucideStar,
  lucideX,
} from '@ng-icons/lucide';

export interface RecentProject {
  path: string;
  /** Shown as the row title. Falls back to the last segment of the path. */
  name?: string;
}

export type WelcomeSettingsTarget = 'general' | 'appearance' | 'models';

/**
 * Launcher page shown when no folder is open. It owns no state and no navigation:
 * the parent route decides what each output does (workspace service, router, dialogs).
 *
 *   { path: 'welcome', component: Welcome }
 */
@Component({
  selector: 'app-welcome',
  templateUrl: './welcome.html',
  styleUrl: './welcome.scss',
  imports: [NgIcon],
  providers: [
    provideIcons({
      lucideAppWindow,
      lucideCloudDownload,
      lucideExternalLink,
      lucideFile,
      lucideFolderDown,
      lucideFolderOpen,
      lucidePalette,
      lucideSettings2,
      lucideSparkles,
      lucideSquarePen,
      lucideStar,
      lucideX,
    }),
  ],
  standalone: true,
  changeDetection: ChangeDetectionStrategy.OnPush,
})
export class Welcome {
  readonly stuck = signal(false);
  readonly recents = input<RecentProject[]>([]);
  readonly iconSrc = input('assets/app-icon.png');

  readonly openFolder = output<void>();
  readonly openFile = output<void>();
  readonly cloneRepository = output<void>();
  readonly newWindow = output<void>();
  readonly openRecent = output<RecentProject>();
  readonly openRecentInNewWindow = output<RecentProject>();
  readonly removeRecent = output<RecentProject>();
  readonly openSettings = output<WelcomeSettingsTarget>();

  onScroll(event: Event): void {
    const scrollTop = (event.currentTarget as HTMLElement).scrollTop;
    const wasStuck = this.stuck();
    this.stuck.set(wasStuck ? scrollTop > 8 : scrollTop > 40);
  }

  displayName(recent: RecentProject): string {
    return recent.name?.trim() || recent.path.split(/[\\/]/).filter(Boolean).pop() || recent.path;
  }

  initial(recent: RecentProject): string {
    return this.displayName(recent).charAt(0);
  }

  setDefaultWorkflow(): void {
    // Placeholder for future default workflow selection.
  }

  editGlobalWorkflow(): void {
    // Placeholder for future global workflow editing.
  }
}
