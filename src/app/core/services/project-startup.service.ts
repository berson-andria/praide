import { Injectable, inject } from '@angular/core';
import { EditorCommands } from '../../feature/editor/editor.commands';
import { FileSystemService } from './file-system/file-system.service';
import { NoticeManager } from './notification/notification.service';
import { ProjectHistoryService } from './project-history.service';
import { WorkspaceStateService } from './workspace-state.service';
import { handleApiError } from './tauri/api-error';
import { WorkApiService } from './tauri/work-api.service';
import { NodeStore } from '../store/node.store';
import { ProjectClaimService } from './project-claim.service';
import { getCurrentWindow } from '@tauri-apps/api/window';
import { decideStartup } from '../../shared/models/project-startup.model';

@Injectable({ providedIn: 'root' })
export class ProjectStartupService {
  private readonly api = inject(WorkApiService);
  private readonly fileSystem = inject(FileSystemService);
  private readonly history = inject(ProjectHistoryService);
  private readonly nodes = inject(NodeStore);
  private readonly editor = inject(EditorCommands);
  private readonly workspaceState = inject(WorkspaceStateService);
  private readonly notices = inject(NoticeManager);
  private readonly claims = inject(ProjectClaimService);

  async initialize(): Promise<void> {
    try {
      const [args, snapshot] = await Promise.all([
        this.api.launchArgs(),
        this.api.projectHistory(),
      ]);
      this.history.history.set({
        ...snapshot,
        projects: snapshot.projects.filter((project) => !project.missing),
      });

      const launchFolderExists = args.folder ? await this.fileSystem.pathExists(args.folder) : false;
      const lastProjectExists = snapshot.lastProject
        ? await this.fileSystem.pathExists(snapshot.lastProject)
        : false;
      const launchHolder = args.folder && launchFolderExists
        ? await this.claims.tryFocusHolder(args.folder)
        : 'free';
      let lastProjectHeld = false;
      if (args.folder === undefined && !args.newWindow && snapshot.lastProject && lastProjectExists) {
        try {
          lastProjectHeld = await this.api.projectOpenElsewhere(snapshot.lastProject);
        } catch (error) {
          console.error('Could not check saved project ownership during startup', error);
        }
      }
      const decision = decideStartup(
        args,
        snapshot.lastProject,
        launchFolderExists,
        lastProjectExists,
        launchHolder,
        lastProjectHeld,
      );
      if (decision.kind === 'focus-and-exit') {
        await getCurrentWindow().destroy();
        return;
      }
      if (decision.kind !== 'open') return;

      await this.nodes.loadFolder(decision.path, { silentFailure: true });
      const rootPath = this.nodes.rootPath();
      if (rootPath) {
        await this.workspaceState.restoreProject(rootPath, (id) => this.editor.openFile(id));
      }
    } catch (error) {
      await handleApiError(error, this.notices);
    }
  }
}
