import { WorkflowService } from './../../core/services/runs/workflow.service';
import {
  afterNextRender,
  ChangeDetectionStrategy,
  Component,
  computed,
  DestroyRef,
  effect,
  inject,
  isDevMode,
  NgZone,
  signal,
  untracked,
} from '@angular/core';
import { MainPanel } from '../panels/main/main';
import { LeftPanel } from '../panels/left-panel/left-panel';
import { NodeStore } from '../../core/store/node.store';
import { WorkspaceWatcherService } from '../../core/services/file-system/workspace-watcher.service';
import { getCurrentWindow, Window } from '@tauri-apps/api/window';

import { EditorCommands } from '../../feature/editor/editor.commands';
import { EditorService } from '../../feature/editor/services/editor.service';
import { LayoutService, Toolkit } from '../../core/services/layout.service';
import { NgIcon, provideIcons } from '@ng-icons/core';
import {
  lucideAlertTriangle,
  lucideBell,
  lucideBraces,
  lucideChevronDown,
  lucideChevronRight,
  lucideCloudUpload,
  lucideFolderRoot,
  lucideFolderTree,
  lucideGitBranch,
  lucideGitCommitHorizontal,
  lucideGitGraph,
  lucideHighlighter,
  lucideLock,
  lucideMessagesSquare,
  lucideOctagonX,
  lucidePanelLeft,
  lucidePlus,
  lucideRefreshCcw,
  lucideSettings2,
  lucideTextAlignJustify,
  lucideWorkflow,
  lucideX,
} from '@ng-icons/lucide';
import { DiagnosticsService } from '../../core/services/diagnostics.service';
import { GitService } from '../../feature/git/services/git.service';
import { MonitoringService } from '../../core/services/monitoring.service';
import { CommonModule, TitleCasePipe, UpperCasePipe } from '@angular/common';
import { loadIconSprite } from '../../shared/utils/icon-sprite';
import { MenuDirective } from '../../shared/directives/menu.directive';
import { Tab, TabStore } from '../../core/store/tab.store';
import { GitClient } from '../../feature/git/services/git-client.service';
import { ChatService } from '../../feature/chat/chat.service';
import { ChatHistory } from '../../feature/chat/component/history/chat-history';
import { NoticeList } from '../../core/services/notification/notification-list';
import { ProjectHistoryService } from '../../core/services/project-history.service';
import { DialogService } from '../../core/services/dialog/dialog.service';
import { TrustSetting } from '../../shared/components/trust-setting/trust';
import { NoEntry, NoEntryResult } from '../../shared/components/no-entry/no-entry';
import { findNodeByPath } from '../../core/services/file-system/external-watcher.utils';
import { LspBridgeService } from '../../core/services/lsp/lsp-bridge.service';
import { NavigationService } from '../../core/services/navigation/navigation.service';
import { UpdateService } from '../../core/services/update.service';
import { WorkspaceStateService } from '../../core/services/workspace-state.service';
import { CommandService } from '../../core/services/command/command.service';
import { WindowLayoutService } from '../../core/services/window-layout.service';
import { Welcome } from '../welcome/welcome';
import type { WelcomeSettingsTarget } from '../welcome/welcome';
import { FileSystemService } from '../../core/services/file-system/file-system.service';

@Component({
  selector: 'app-shell',
  standalone: true,
  imports: [
    LeftPanel,
    MainPanel,
    ChatHistory,
    NgIcon,
    UpperCasePipe,
    TitleCasePipe,
    MenuDirective,
    NoticeList,
    Welcome,
  ],
  templateUrl: './app-shell.html',
  styleUrl: './app-shell.scss',
  changeDetection: ChangeDetectionStrategy.OnPush,
  host: { '[class.windowed]': '!isMaximized()' },
  providers: [
    provideIcons({
      lucideTextAlignJustify,
      lucidePanelLeft,
      lucidePlus,
      lucideChevronDown,
      lucideChevronRight,
      lucideFolderRoot,
      lucideGitBranch,
      lucideGitCommitHorizontal,
      lucideCloudUpload,
      lucideRefreshCcw,
      lucideGitGraph,
      lucideOctagonX,
      lucideAlertTriangle,
      lucideBraces,
      lucideFolderTree,
      lucideSettings2,
      lucideHighlighter,
      lucideLock,
      lucideX,
      lucideWorkflow,
      lucideMessagesSquare,
      lucideBell,
    }),
  ],
})
export class AppShell {
  readonly layoutService = inject(LayoutService);
  readonly nodeStore = inject(NodeStore);
  readonly watcher = inject(WorkspaceWatcherService);
  readonly commands = inject(EditorCommands);
  readonly editorService = inject(EditorService);
  readonly git = inject(GitService);
  readonly gitClient = inject(GitClient);
  readonly ngZone = inject(NgZone);
  protected tabStore = inject(TabStore);
  protected readonly navigation = inject(NavigationService);
  readonly monitoring = inject(MonitoringService);
  readonly chatService = inject(ChatService);
  readonly projectHistory = inject(ProjectHistoryService);
  readonly workflowService = inject(WorkflowService);
  readonly dialogService = inject(DialogService);
  readonly appCommands = inject(CommandService);
  protected readonly updateService = inject(UpdateService);
  private readonly workspaceState = inject(WorkspaceStateService);
  private readonly windowLayout = inject(WindowLayoutService);
  private readonly destroyRef = inject(DestroyRef);
  private readonly fileSystem = inject(FileSystemService);

  private readonly lsp = inject(LspBridgeService);

  protected readonly project = computed(() => {
    return this.nodeStore.rootName() ? this.nodeStore.rootName() : 'praide-ide';
  });
  protected readonly nextReview = 'Retry once on network failure';
  protected readonly model = 'qwen-local';
  protected readonly counts = inject(DiagnosticsService).counts;

  currentWindow: Window;
  hasActiveProject = false;
  private needChoice = signal<boolean | null>(null);
  private pendingWorkflowEntry = signal<string | null>(null);
  private openingWorkflowEntry = false;

  protected hideWarning = signal(false);

  isMonacoLoading = signal(true);
  isMaximized = signal(false);
  currentBranch = computed(() => {
    const status = this.git.status();
    return status?.branch ?? (status?.detached ? 'detached HEAD' : 'no branch');
  });
  gitChangesCount = computed(() => {
    const staged = this.git.staged();
    const unstaged = this.git.unstaged();
    return staged.length + unstaged.length;
  });
  readonly needsPublish = computed(() => {
    const s = this.git.status();
    return !!s?.branch && !s.upstream;
  });
  cursorPosition = computed(() => {
    return {
      line: this.monitoring.editorData()?.cursorPosition?.line,
      col: this.monitoring.editorData()?.cursorPosition?.col,
    };
  });

  constructor() {
    this.currentWindow = getCurrentWindow();
    this.workspaceState.setCloseGuard(() => this.commands.prepareForAppClose());
    effect(() => {
      const windowed = !this.isMaximized();
      document.documentElement.classList.toggle('windowed-window', windowed);
      document.body.classList.toggle('windowed-window', windowed);
    });
    this.destroyRef.onDestroy(() => {
      document.documentElement.classList.remove('windowed-window');
      document.body.classList.remove('windowed-window');
    });
    afterNextRender(() => {
      if (!isDevMode()) void this.updateService.checkForUpdates('startup');
    });
    effect(() => {
      const root = this.nodeStore.rootPath();

      if (root) untracked(() => void this.watcher.start(root));
      else untracked(() => void this.watcher.stop());
      untracked(() =>
        void (async () => {
          if (root) {
            await this.windowLayout.showWorkspace();
            this.isMaximized.set(true);
          } else {
            await this.windowLayout.showWelcome();
            this.isMaximized.set(false);
          }
        })(),
      );
    });
    effect(async () => {
      if (!this.workflowService.needsChoice()) return;
      this.needChoice.set(true);
      const ref = await this.dialogService.open<NoEntryResult | undefined>(NoEntry, {
        width: '500px',
      });
      ref.closed.subscribe((val) => {
        if (val?.kind === 'local') {
          this.needChoice.set(false);
          this.pendingWorkflowEntry.set(val.entryPath);
        }
      });
    });
    effect(async () => {
      const nodes = this.nodeStore.nodes();
      const entryPath = this.pendingWorkflowEntry();
      const rootPath = this.nodeStore.rootPath();
      if (!entryPath || !rootPath || this.openingWorkflowEntry) return;

      const praideFolder = Object.values(this.nodeStore.rootNodes()).find(
        (v) => v.name === '.praide',
      );
      let praideFolderId = praideFolder?.id ?? null;
      if (!praideFolderId) {
        praideFolderId = await this.nodeStore.submitInlineCreation('.praide', 'folder', null);
        if (!praideFolderId) return;
      }
      await this.nodeStore.expandFolder(praideFolderId);

      const workflowDirectory = `${rootPath.replace(/[\\/]+$/, '')}/.praide/workflows`;
      const workflowFolder = findNodeByPath(nodes, workflowDirectory);
      if (!workflowFolder || !('children' in workflowFolder)) return;

      this.openingWorkflowEntry = true;
      try {
        await this.nodeStore.expandFolder(workflowFolder.id);

        const node = findNodeByPath(this.nodeStore.nodes(), entryPath);
        if (!node || !('content' in node)) return;

        this.pendingWorkflowEntry.set(null);
        await this.commands.openFile(node.id);
      } finally {
        this.openingWorkflowEntry = false;
      }
    });
  }

  async ngOnInit() {
    this.ngZone.run(async () => {
      await loadIconSprite();
      await this.editorService.load();
    });
    this.isMaximized.set(await this.currentWindow.isMaximized());
    const unlisten = await this.currentWindow.onResized(async () => {
      this.isMaximized.set(await this.currentWindow.isMaximized());
    });
    this.destroyRef.onDestroy(() => unlisten());
    void this.currentWindow
      .onDragDropEvent(async (event) => {
        if (event.payload.type === 'drop') await this.openDroppedFolder(event.payload.paths);
      })
      .then((stop) => this.destroyRef.onDestroy(() => stop()))
      .catch(() => {
        // Folder drops are available only in the native Tauri window.
      });
  }

  async saveFile() {
    const id = this.tabStore.activeTabId();
    if (!id || !this.tabStore.isDirty(id)) return;
    const tab: Tab = this.tabStore.openedTabs()[id];
    if (tab.type !== 'CodeEditor' && tab.type !== 'DiffEditor') return;
    if (this.tabStore.isDiffTab(id)) {
      const modified = this.tabStore.diffTabs()[id].request.modified;
      if (modified.kind === 'worktree') {
        return await this.commands.saveFile(modified.fileId);
      }
      return;
    } else {
      return await this.commands.saveFile(id);
    }
  }

  async manageTrsut() {
    this.dialogService.open(TrustSetting);
  }

  protected minimize(): void {
    void this.withWindow((w) => w.minimize());
  }
  protected toggleMaximize(): void {
    void this.withWindow(async (w) => {
      await w.toggleMaximize();
      this.isMaximized.set(await w.isMaximized());
    });
  }
  protected close(): void {
    void this.withWindow((w) => w.close());
  }

  protected toggleToolkit(toolkit: Toolkit) {
    if (this.layoutService.activeToolkit() === toolkit) {
      this.layoutService.toggleBottomPanel();
    } else if (!this.layoutService.isBottomPanelCollapsed()) {
      this.layoutService.toggleToolkit(toolkit);
    } else {
      this.layoutService.toggleToolkit(toolkit);
      this.layoutService.toggleBottomPanel();
    }
  }
  protected newChat(): void {
    const chat = this.chatService.createChat();
    if (chat.id) this.tabStore.openChat(chat.id, 'New chat');
  }
  protected async openFile() {
    const files = await this.nodeStore.addStandaloneFiles();
    for (const id of files) {
      this.commands.openFile(id);
    }
  }

  protected openRecent(path: string): void {
    void this.commands.openProject(path);
  }

  protected async cloneRepository(): Promise<void> {
    const path = await this.gitClient.cloneRepo('~/dev');
    if (path) await this.commands.openProject(path);
  }

  protected removeRecent(path: string): void {
    void this.projectHistory.remove(path);
  }

  protected openRecentInNewWindow(path: string): void {
    void this.projectHistory.openInNewWindow(path);
  }

  protected openWelcomeSettings(target: WelcomeSettingsTarget): void {
    const category = target === 'general' ? undefined : target;
    this.dialogService.openSettingDialog(category, 'user');
  }

  private async openDroppedFolder(paths: string[]): Promise<void> {
    for (const path of paths) {
      if ((await this.fileSystem.getNodeKind(path)) === 'folder') {
        await this.commands.openProject(path);
        return;
      }
    }
  }

  private async withWindow(
    action: (w: import('@tauri-apps/api/window').Window) => Promise<unknown>,
  ): Promise<void> {
    try {
      const { getCurrentWindow } = await import('@tauri-apps/api/window');
      await action(getCurrentWindow());
    } catch {
      /* not running inside Tauri */
    }
  }
  async publishBranch() {
    this.gitClient.publishBranch();
  }
}
