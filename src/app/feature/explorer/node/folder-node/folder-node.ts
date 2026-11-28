import { Component, computed, effect, inject, input, InputSignal, signal } from '@angular/core';
import { NgClass, NgStyle } from '@angular/common';
import { NgIcon, provideIcons } from '@ng-icons/core';
import { bootstrapChevronDown, bootstrapChevronRight } from '@ng-icons/bootstrap-icons';
import { FileNode } from '../file-node/file-node';
import { NewNode } from '../new-node/new-node';
import { NodeDndDirective } from '../node-dnd.directive';
import { RenameNode } from '../rename-node/rename-node';
import { InlineCreationMode } from '../../../../core/store/node.state';
import { NodeStore } from '../../../../core/store/node.store';
import { FileIcon } from '../../../../shared/components/file-icon';
import { GitService } from '../../../git/services/git.service';
import { statusStyle } from '../../../git/ui/git-ui';
import { LayoutService } from '../../../../core/services/layout.service';
import { EditorCommands } from '../../../editor/editor.commands';

@Component({
  selector: 'folder-node',
  templateUrl: './folder-node.html',
  styleUrls: ['./folder-node.scss', '../node.scss'],
  imports: [NgClass, NgStyle, NgIcon, NewNode, FileNode, FileIcon, RenameNode, NodeDndDirective],
  providers: [provideIcons({ bootstrapChevronDown, bootstrapChevronRight })],
})
export class FolderNode {
  protected readonly nodeStore = inject(NodeStore);
  protected readonly command = inject(EditorCommands);
  protected readonly git = inject(GitService);
  readonly layout = inject(LayoutService);
  nodeId: InputSignal<string> = input.required();

  level: InputSignal<number> = input.required();
  indentMultiplier = 10;
  danger = signal(false);

  rowHeight: InputSignal<number> = input(22);
  maxZIndex: InputSignal<number> = input(100);

  folder = computed(() => this.nodeStore.nodes()[this.nodeId()]);

  protected childNodes = computed(() => {
    const allNodes = Object.values(this.nodeStore.nodes());
    return allNodes.filter((node) => node.parentId === this.nodeId());
  });
  isChildActive = computed(() => {
    return (
      this.nodeStore.activeNodeId() &&
      Object.values(this.childNodes()).some((v) => v.id === this.nodeStore.activeNodeId())
    );
  });

  protected childFolders = computed(() => this.childNodes().filter((node) => 'children' in node));
  protected childFiles = computed(() => this.childNodes().filter((node) => 'extension' in node));

  uiState = computed(() => {
    return this.nodeStore.explorerUiState()[this.folder().id];
  });
  isActive = computed(() => {
    return this.folder().id == this.nodeStore.activeNodeId();
  });

  isSelected = computed(() => this.nodeStore.selectedNodeIds().includes(this.nodeId()));
  isCut = computed(() => this.nodeStore.isCutNode(this.nodeId()));
  isRenaming = computed(() => this.nodeStore.renamingNodeId() === this.nodeId());
  isIgnored = computed(() => this.git.isIgnored(this.folder().path));

  folderBadge = computed(() => this.git.folderBadge(this.folder().path));

  constructor() {
    effect(async () => {
      if (this.uiState().isExpanded) {
        await this.nodeStore.fetchFolderContents(this.nodeId());
        await this.git.ensureIgnoredChecked(
          Object.values(this.childNodes()).map((node) => ({
            path: node.path,
            isDirectory: !('content' in node),
          })),
        );
        console.log(this.git.ignoredPaths());
      }
    });
  }

  onClick(event: MouseEvent) {
    if (this.isRenaming()) return;
    if (event.ctrlKey || event.metaKey) return this.nodeStore.selectNode(this.nodeId(), 'toggle');
    if (event.shiftKey) return this.nodeStore.selectNode(this.nodeId(), 'range');
    this.nodeStore.selectNode(this.nodeId(), 'single');
    void this.toggleFolder();
  }

  async toggleFolder() {
    const id = this.nodeId();
    this.nodeStore.toggleFolderExpansion(id); // instant feedback
  }

  newNodeNameChange(nodeName: string) {
    this.danger.set(
      Object.values(this.childNodes()).filter((node) => node.name == nodeName).length > 0,
    );
  }

  async saveNewNode(nodeName: string, mode: InlineCreationMode) {
    const nodeId = await this.nodeStore.submitInlineCreation(nodeName, mode, this.nodeId());
    if (!nodeId) return;
    if (mode === 'file') this.command.openFile(nodeId);
  }

  statusColor() {
    return this.folderBadge() ? statusStyle(<any>this.folderBadge()!.letter).color : 'inherit';
  }
  statusBg() {
    return this.folderBadge() ? statusStyle(<any>this.folderBadge()!.letter).background : 'inherit';
  }

  get indentStyle() {
    return {
      'padding-left': `${this.level() * this.indentMultiplier + 5}px`,
    };
  }

  get lineIndentStyle() {
    return {
      left: `${this.level() * this.indentMultiplier + 10}px`,
      'z-index': `${this.maxZIndex() - this.level() - 1}`,
    };
  }
  get stickyStyles() {
    return {
      top: `${this.level() * this.rowHeight()}px`,
      'z-index': `${this.maxZIndex() - this.level()}`,
    };
  }
}
