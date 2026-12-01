import { inject } from '@angular/core';
// Adjust to wherever your store lives.
import { CommandService } from './command.service';
import { NodeStore } from '../../store/node.store';
import { LayoutService } from '../layout.service';
import { message } from '@tauri-apps/plugin-dialog';
import { EditorCommands } from '../../../feature/editor/editor.commands';
import { GitBlameService } from '../../../feature/git/services/git-blame.service';
import { TabStore } from '../../store/tab.store';
import { DialogService } from '../dialog/dialog.service';
import { NavigationService } from '../navigation/navigation.service';

/**
 * Connects command ids to what the app actually does.
 * Must be called from an injection context (e.g. the AppComponent constructor).
 */
export function registerAppCommands(): void {
  const commands = inject(CommandService);
  const editorCommand = inject(EditorCommands);
  const tabStore = inject(TabStore);
  const store = inject(NodeStore);
  const layout = inject(LayoutService);
  const dialog = inject(DialogService);
  const navigation = inject(NavigationService);

  // ── files ──
  commands.register('file.save', async () => {
    const id = tabStore.activeTabId();
    if (!id) return;
    const tab = tabStore.activeTab();

    if (tab.type !== 'DiffEditor' && tab.type !== 'CodeEditor') return;
    tabStore.pin(id);
    if (tabStore.isDiffTab(id)) {
      const modified = tabStore.diffTabs()[id].request.modified;
      if (modified.kind === 'worktree' && tabStore.isDirty(modified.fileId)) {
        return await editorCommand.saveFile(modified.fileId);
      }
      return;
    } else {
      const saved = tabStore.isDirty(id) ? await editorCommand.saveFile(id) : undefined;
      editorCommand.focusActiveEditor();
      return saved;
    }
  });
  commands.register('file.saveAll', () => editorCommand.saveAll());
  commands.register('file.openFile', async () => {
    const files = await store.addStandaloneFiles();
    for (const id of files) {
      editorCommand.openFile(id);
    }
  });
  commands.register('file.openFolder', () => editorCommand.openFolder());

  // ── tabs ──
  commands.register('tab.close', async () => {
    const id = tabStore.activeTabId();
    if (!id) return;
    await editorCommand.closeTab(id);
  });
  commands.register('tab.next', () => cycleTab(tabStore, +1));
  commands.register('tab.previous', () => cycleTab(tabStore, -1));
  commands.register('navigation.back', () => navigation.back());
  commands.register('navigation.forward', () => navigation.forward());

  commands.register('view.toggleBottomPanel', () => layout.toggleBottomPanel());
  // commands.register('view.toggleRightSideBar', () => layout.toggleSecondarySideBar());

  //   commands.register('search.global',      () => layout.showSearchPanel('content'));
  //   commands.register('search.file',        () => layout.showSearchPanel('files'));
  // commands.register('search.global', () => layout.openGlobalSearch());
  commands.register('search.file', () => dialog.openSearchDialog());

  commands.register('explorer.selectAll', () => store.selectAllSiblings());
  commands.register('explorer.copy', () => store.copySelection());
  commands.register('explorer.cut', () => store.cutSelection());
  commands.register('explorer.delete', () => store.deleteNodes());
  commands.register('explorer.rename', () => store.startRename());
  commands.register('explorer.paste', async () => {
    const errors = await store.paste();
    if (errors.length) await message(errors.join('\n'), { title: 'Paste', kind: 'error' });
  });
  const blame = inject(GitBlameService);
  commands.register('git.toggleBlame', () => blame.toggle());
}

function cycleTab(store: InstanceType<typeof TabStore>, direction: 1 | -1): void {
  const tabs = store.openTabs();
  if (tabs.length < 2) return;
  const current = tabs.indexOf(store.activeTabId() ?? '');
  store.activate(tabs[(current + direction + tabs.length) % tabs.length]);
}
