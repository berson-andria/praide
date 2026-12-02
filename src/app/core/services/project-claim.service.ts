import { Injectable, inject } from '@angular/core';
import { WorkApiService } from './tauri/work-api.service';
import { NoticeManager } from './notification/notification.service';
import { tryFocusHolder, type HolderResult } from '../../shared/models/project-claim.model';

export function folderName(path: string): string {
  return path.replace(/[\\/]+$/, '').split(/[\\/]/).at(-1) || path;
}

@Injectable({ providedIn: 'root' })
export class ProjectClaimService {
  private readonly api = inject(WorkApiService);
  private readonly notices = inject(NoticeManager);

  async tryFocusHolder(path: string): Promise<HolderResult> {
    return tryFocusHolder(path, this.api, (folder) => {
      this.notices.error(`${folderName(folder)} is open in another Praide window that is not responding`);
    }, (error) => console.error('Could not check whether another Praide window holds the project', error));
  }
}
