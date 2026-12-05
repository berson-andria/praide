import { ChangeDetectionStrategy, Component, computed, inject, signal } from '@angular/core';
import { bootstrapChevronDown, bootstrapChevronRight } from '@ng-icons/bootstrap-icons';
import { lucideChevronDown } from '@ng-icons/lucide';
import { NgIcon, provideIcons } from '@ng-icons/core';
import { LayoutService } from '../../../core/services/layout.service';
import { AutoExpandDirective } from '../../../shared/directives/auto-expand';
import { MenuDirective } from '../../../shared/directives/menu.directive';
import { TabStore } from '../../../core/store/tab.store';
import { EditorCommands } from '../../editor/editor.commands';
import { Note } from '../note/note';
import { NoteAnchor, NoteService } from '../note.service';
import { TaskService } from '../../tasks/task.service';
import { NodeStore } from '../../../core/store/node.store';
import { NoFolder } from '../../../shared/components/unavailable-content/no-folder';

export type NoteFilter = 'all' | 'open' | 'inbox' | 'completed';

@Component({
  selector: 'note-list',
  templateUrl: './note-list.html',
  styleUrl: './note-list.scss',
  imports: [NoFolder, AutoExpandDirective, NgIcon, Note, MenuDirective],
  providers: [
    provideIcons({
      bootstrapChevronDown,
      bootstrapChevronRight,
      lucideChevronDown,
    }),
  ],
  host: {
    '[style.flex]': 'layoutService.isRailSectionActive("Notes") ? 1 : "none"',
  },
  changeDetection: ChangeDetectionStrategy.OnPush,
})
export class NoteList {
  readonly noteService = inject(NoteService);
  private readonly taskService = inject(TaskService);
  readonly layoutService = inject(LayoutService);
  private readonly tabStore = inject(TabStore, { optional: true });
  private readonly editorCommands = inject(EditorCommands, { optional: true });
  readonly nodeStore = inject(NodeStore);

  readonly activeFilter = signal<NoteFilter>('all');
  readonly selectedNoteId = signal<string>('1');

  readonly filterLabels: Record<NoteFilter, string> = {
    all: 'All notes',
    open: 'Open',
    inbox: 'Inbox / No anchors',
    completed: 'Completed',
  };

  readonly currentFilterLabel = computed(() => this.filterLabels[this.activeFilter()]);
  readonly linkedNoteIds = computed(
    () => new Set(this.taskService.tasks().flatMap((task) => task.linkedNoteIds ?? [])),
  );
  isNoteLinkedToTask(noteId: string): boolean {
    return this.linkedNoteIds().has(noteId);
  }
  readonly filteredInboxNotes = computed(() => {
    const linked = this.linkedNoteIds();
    return this.noteService
      .notes()
      .filter((note) => (!note.anchors || note.anchors.length === 0) && !linked.has(note.id));
  });

  readonly filteredNotes = computed(() => {
    const filter = this.activeFilter();
    const list = this.noteService.notes();
    switch (filter) {
      case 'all':
        return list;
      case 'open':
        return list.filter((n) => n.status === 'open');
      case 'inbox':
        return this.filteredInboxNotes();
      case 'completed':
        return list.filter((n) => n.status === 'completed');
    }
  });

  readonly allCount = computed(() => this.noteService.notes().length);
  readonly openCount = computed(() => this.noteService.openNotes().length);
  readonly inboxCount = computed(() => this.filteredInboxNotes().length);
  readonly completedCount = computed(() => this.noteService.completedNotes().length);

  selectNote(id: string): void {
    this.selectedNoteId.set(id);
    const note = this.noteService.get(id);
    if (note && this.tabStore) {
      const label = note.type
        ? `${note.type}: ${note.content.substring(0, 20)}...`
        : note.content.substring(0, 25);
      this.tabStore.openNote(id, label);
    }
  }

  setFilter(filter: NoteFilter): void {
    this.activeFilter.set(filter);
  }

  async addNote(text: string): Promise<void> {
    const trimmed = text.trim();
    if (!trimmed) return;
    const newNote = await this.noteService.add({
      content: trimmed,
      anchors: [],
    });
    if (newNote) this.selectedNoteId.set(newNote.id);
  }

  deleteNote(id: string): void {
    void this.noteService.delete(id);
    this.tabStore?.closeTab(id);
  }

  onAnchorClick(anchor: NoteAnchor): void {
    if (this.editorCommands) {
      void this.editorCommands.openPath(anchor.path);
    }
  }
}
