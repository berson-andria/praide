import type * as Monaco from 'monaco-editor';
import { LOG_LANGUAGE_ID, registerLogLanguage } from '../editor/setup/monaco-languages';
import { defineTheme, praideThemeName } from '../editor/setup/monaco-theme';
import { formatEntry } from './output.format';
import type { OutputEntry } from './output.model';

/** Older lines are cut from the top of the view beyond this. */
const MAX_LINES = 10_000;
/** Within this many pixels of the bottom still counts as "at the bottom". */
const BOTTOM_SLACK = 24;

export interface LogView {
  isEmpty(): boolean;
  /** Replaces everything (channel, level or clear changed) and jumps to the end. */
  reset(entries: readonly OutputEntry[]): void;
  /** Adds at the end. Appending (not replacing) keeps the user's text selection alive. */
  append(entries: readonly OutputEntry[]): void;
  setLocked(locked: boolean): void;
  dispose(): void;
}

/**
 * A read-only Monaco editor on its own in-memory model. It is deliberately NOT registered with
 * ModelSourceService / TabStore: it is not a file (no tab, no dirty state, no save).
 */
export async function createLogView(host: HTMLElement): Promise<LogView> {
  const monaco = await import('monaco-editor');
  registerLogLanguage(monaco);
  const stopTheme = defineTheme(monaco);

  const uri = monaco.Uri.parse('inmemory://praide/output');
  monaco.editor.getModel(uri)?.dispose(); // left over from a previous panel instance
  const model = monaco.editor.createModel('', LOG_LANGUAGE_ID, uri);
  model.setEOL(monaco.editor.EndOfLineSequence.LF);

  const editor = monaco.editor.create(host, {
    model,
    theme: praideThemeName(),
    readOnly: true,
    domReadOnly: true,
    automaticLayout: false, // the ResizeObserver below does it, like code-editor
    fontFamily: "'Cascadia Code', Consolas, 'Courier New', monospace",
    fontSize: 12,
    lineHeight: 18,
    wordWrap: 'on',
    lineNumbers: 'off',
    glyphMargin: false,
    folding: false,
    lineDecorationsWidth: 8,
    lineNumbersMinChars: 0,
    minimap: { enabled: false },
    overviewRulerLanes: 0,
    hideCursorInOverviewRuler: true,
    renderLineHighlight: 'none',
    occurrencesHighlight: 'off',
    selectionHighlight: false,
    matchBrackets: 'never',
    guides: { indentation: false },
    stickyScroll: { enabled: false },
    scrollBeyondLastLine: false,
    padding: { top: 4, bottom: 4 },
    scrollbar: { verticalScrollbarSize: 10, horizontalScrollbarSize: 10 },
  });

  let hasText = false;
  let follow = true; // the user is at the bottom
  let locked = false;

  const scrollToEnd = () => {
    if (locked || !follow) return;
    editor.setScrollTop(editor.getScrollHeight(), monaco.editor.ScrollType.Immediate);
  };

  // Scrolling up pauses following; scrolling back to the bottom resumes it.
  const scrollSub = editor.onDidScrollChange((e) => {
    if (!e.scrollTopChanged) return;
    follow = e.scrollTop + editor.getLayoutInfo().height >= e.scrollHeight - BOTTOM_SLACK;
  });

  let frame = 0;
  const resizeObserver = new ResizeObserver(() => {
    cancelAnimationFrame(frame);
    frame = requestAnimationFrame(() => editor.layout());
  });
  resizeObserver.observe(host);

  return {
    isEmpty: () => !hasText,

    reset(entries) {
      model.setValue(entries.map(formatEntry).join('\n'));
      hasText = entries.length > 0;
      follow = true; // after setValue: it fires scroll events that would clear the flag
      scrollToEnd();
    },

    append(entries) {
      if (entries.length === 0) return;
      const text = entries.map(formatEntry).join('\n');
      const line = model.getLineCount();
      const col = model.getLineMaxColumn(line);
      model.applyEdits([
        { range: new monaco.Range(line, col, line, col), text: hasText ? `\n${text}` : text },
      ]);
      hasText = true;

      const over = model.getLineCount() - MAX_LINES;
      if (over > 0) model.applyEdits([{ range: new monaco.Range(1, 1, over + 1, 1), text: '' }]);
      scrollToEnd();
    },

    setLocked(value) {
      locked = value;
    },

    dispose() {
      cancelAnimationFrame(frame);
      resizeObserver.disconnect();
      scrollSub.dispose();
      editor.dispose();
      model.dispose();
      stopTheme();
    },
  };
}
