# Praide module map

Last updated: 2026-12-02

<!-- TREE:START -->
```text
.
├── docs/
│   ├── domains/
│   │   ├── codemap.md
│   │   ├── editor.md
│   │   ├── explorer.md
│   │   ├── frontend-core.md
│   │   ├── git.md
│   │   ├── lsp.md
│   │   ├── model.md
│   │   ├── nodes.md
│   │   ├── notifications.md
│   │   ├── output.md
│   │   ├── patches.md
│   │   ├── proposals.md
│   │   ├── runs.md
│   │   ├── search.md
│   │   ├── settings.md
│   │   ├── tabs.md
│   │   ├── tasks-notes.md
│   │   ├── terminal.md
│   │   ├── updater.md
│   │   ├── watcher-fs.md
│   │   └── workspace.md
│   ├── CONTEXT.md
│   ├── MAP.md
│   ├── UNWIRED.local.md
│   └── architecture.md
├── scripts/
│   ├── check-version.mjs
│   ├── docs-check.mjs
│   └── docs-tree.mjs
├── sdk/
│   └── python/
│       ├── examples/
│       │   ├── __pycache__/
│       │   │   └── conversation.cpython-314.pyc
│       │   ├── ask.py
│       │   ├── conversation.py
│       │   ├── edit_file.py
│       │   ├── hello.py
│       │   ├── propose.py
│       │   ├── propose_split.py
│       │   └── steps.py
│       ├── praide/
│       │   ├── __pycache__/
│       │   │   ├── __init__.cpython-313.pyc
│       │   │   └── __init__.cpython-314.pyc
│       │   ├── __init__.py
│       │   └── py.typed
│       ├── praide_mock/
│       │   ├── __pycache__/
│       │   │   ├── __init__.cpython-313.pyc
│       │   │   ├── __init__.cpython-314.pyc
│       │   │   ├── __main__.cpython-313.pyc
│       │   │   ├── __main__.cpython-314.pyc
│       │   │   ├── host.cpython-313.pyc
│       │   │   └── host.cpython-314.pyc
│       │   ├── FIDELITY.md
│       │   ├── __init__.py
│       │   ├── __main__.py
│       │   └── host.py
│       ├── templates/
│       │   ├── blank.py
│       │   ├── edit-file.py
│       │   └── steps.py
│       ├── tests/
│       │   ├── __pycache__/
│       │   │   ├── __init__.cpython-314.pyc
│       │   │   ├── test_default_workflow.cpython-313.pyc
│       │   │   ├── test_default_workflow.cpython-314.pyc
│       │   │   ├── test_docs.cpython-313.pyc
│       │   │   ├── test_docs.cpython-314.pyc
│       │   │   ├── test_mock_host.cpython-313.pyc
│       │   │   ├── test_mock_host.cpython-314.pyc
│       │   │   ├── test_output_limits.cpython-314.pyc
│       │   │   ├── test_protocol.cpython-313.pyc
│       │   │   └── test_protocol.cpython-314.pyc
│       │   ├── fixtures/
│       │   │   └── mock.json
│       │   ├── __init__.py
│       │   ├── test_default_workflow.py
│       │   ├── test_docs.py
│       │   ├── test_mock_host.py
│       │   ├── test_output_limits.py
│       │   └── test_protocol.py
│       ├── workflows/
│       │   ├── __pycache__/
│       │   │   ├── context.cpython-313.pyc
│       │   │   ├── context.cpython-314.pyc
│       │   │   ├── history.cpython-313.pyc
│       │   │   ├── history.cpython-314.pyc
│       │   │   ├── main.cpython-313.pyc
│       │   │   ├── main.cpython-314.pyc
│       │   │   ├── parse.cpython-313.pyc
│       │   │   ├── parse.cpython-314.pyc
│       │   │   ├── prompts.cpython-313.pyc
│       │   │   └── prompts.cpython-314.pyc
│       │   ├── context.py
│       │   ├── history.py
│       │   ├── main.py
│       │   ├── parse.py
│       │   └── prompts.py
│       ├── LICENSE
│       ├── README.md
│       └── pyproject.toml
├── src/
│   ├── app/
│   │   ├── core/
│   │   │   ├── services/
│   │   │   │   ├── codemap/
│   │   │   │   │   ├── codemap.service.ts
│   │   │   │   │   └── missing-language-dialog.ts
│   │   │   │   ├── command/
│   │   │   │   │   ├── app-commands.ts
│   │   │   │   │   ├── command.service.ts
│   │   │   │   │   ├── keybinding.model.ts
│   │   │   │   │   └── keybinding.service.ts
│   │   │   │   ├── dialog/
│   │   │   │   │   ├── dialog.service.ts
│   │   │   │   │   └── dialog.ts
│   │   │   │   ├── file-system/
│   │   │   │   │   ├── external-watcher.utils.ts
│   │   │   │   │   ├── file-system.service.ts
│   │   │   │   │   ├── fs-events.ts
│   │   │   │   │   └── workspace-watcher.service.ts
│   │   │   │   ├── lsp/
│   │   │   │   │   ├── language-census.ts
│   │   │   │   │   ├── lsp-bridge.service.ts
│   │   │   │   │   ├── lsp-client.ts
│   │   │   │   │   ├── lsp-convert.ts
│   │   │   │   │   ├── lsp-install.service.ts
│   │   │   │   │   ├── lsp-manager.service.ts
│   │   │   │   │   ├── lsp-monitor.service.ts
│   │   │   │   │   ├── lsp-prompt.service.ts
│   │   │   │   │   ├── lsp-selection.ts
│   │   │   │   │   ├── lsp-servers.ts
│   │   │   │   │   ├── lsp-text.ts
│   │   │   │   │   ├── lsp.registry.service.ts
│   │   │   │   │   ├── missing-server-dialog.ts
│   │   │   │   │   └── workspace-languages.service.ts
│   │   │   │   ├── navigation/
│   │   │   │   │   └── navigation.service.ts
│   │   │   │   ├── notification/
│   │   │   │   │   ├── notification-list.ts
│   │   │   │   │   └── notification.service.ts
│   │   │   │   ├── patches/
│   │   │   │   │   └── patch.service.ts
│   │   │   │   ├── proposals/
│   │   │   │   │   ├── proposal-notifier.service.ts
│   │   │   │   │   └── proposal.service.ts
│   │   │   │   ├── runs/
│   │   │   │   │   ├── run.service.ts
│   │   │   │   │   └── workflow.service.ts
│   │   │   │   ├── tauri/
│   │   │   │   │   ├── api-error.ts
│   │   │   │   │   ├── tauri-boot.service.ts
│   │   │   │   │   ├── tauri-bridge.service.ts
│   │   │   │   │   ├── work-api.service.ts
│   │   │   │   │   ├── work-events.ts
│   │   │   │   │   └── work-sync.service.ts
│   │   │   │   ├── diagnostics.service.ts
│   │   │   │   ├── layout.service.ts
│   │   │   │   ├── message.service.ts
│   │   │   │   ├── monitoring.service.ts
│   │   │   │   ├── project-claim.service.ts
│   │   │   │   ├── project-history.service.ts
│   │   │   │   ├── project-startup.service.ts
│   │   │   │   ├── replace.service.ts
│   │   │   │   ├── settings-runtime.service.ts
│   │   │   │   ├── update.service.ts
│   │   │   │   ├── window-layout.service.ts
│   │   │   │   └── workspace-state.service.ts
│   │   │   └── store/
│   │   │       ├── navigation.store.ts
│   │   │       ├── node.state.ts
│   │   │       ├── node.store.ts
│   │   │       ├── note.store.ts
│   │   │       ├── patch.store.ts
│   │   │       ├── proposal.store.ts
│   │   │       ├── run.store.ts
│   │   │       ├── setting.store.ts
│   │   │       ├── tab.store.ts
│   │   │       └── task.store.ts
│   │   ├── feature/
│   │   │   ├── chat/
│   │   │   │   ├── component/
│   │   │   │   │   ├── history/
│   │   │   │   │   │   ├── chat-history.html
│   │   │   │   │   │   ├── chat-history.scss
│   │   │   │   │   │   └── chat-history.ts
│   │   │   │   │   ├── history-item/
│   │   │   │   │   │   ├── chat-history-item.html
│   │   │   │   │   │   ├── chat-history-item.scss
│   │   │   │   │   │   └── chat-history-item.ts
│   │   │   │   │   ├── message/
│   │   │   │   │   │   ├── message.html
│   │   │   │   │   │   ├── message.scss
│   │   │   │   │   │   └── message.ts
│   │   │   │   │   └── message-input/
│   │   │   │   │       ├── message-input.html
│   │   │   │   │       ├── message-input.scss
│   │   │   │   │       └── message-input.ts
│   │   │   │   ├── chat.html
│   │   │   │   ├── chat.model.ts
│   │   │   │   ├── chat.scss
│   │   │   │   ├── chat.service.ts
│   │   │   │   └── chat.ts
│   │   │   ├── editor/
│   │   │   │   ├── features/
│   │   │   │   │   ├── DiffRequest.ts
│   │   │   │   │   ├── code-editor.component.ts
│   │   │   │   │   ├── diff-editor.component.ts
│   │   │   │   │   └── diff-tab.ts
│   │   │   │   ├── services/
│   │   │   │   │   ├── editor.service.ts
│   │   │   │   │   └── model-source.service.ts
│   │   │   │   ├── setup/
│   │   │   │   │   ├── workers/
│   │   │   │   │   │   ├── css.worker.ts
│   │   │   │   │   │   ├── editor.worker.ts
│   │   │   │   │   │   ├── html.worker.ts
│   │   │   │   │   │   ├── json.worker.ts
│   │   │   │   │   │   └── ts.worker.ts
│   │   │   │   │   ├── monaco-enhance.ts
│   │   │   │   │   ├── monaco-environment.ts
│   │   │   │   │   ├── monaco-languages.ts
│   │   │   │   │   └── monaco-theme.ts
│   │   │   │   ├── editor-extensions.ts
│   │   │   │   ├── editor-handles.ts
│   │   │   │   ├── editor.commands.ts
│   │   │   │   ├── editor.html
│   │   │   │   ├── editor.scss
│   │   │   │   └── editor.ts
│   │   │   ├── explorer/
│   │   │   │   ├── node/
│   │   │   │   │   ├── file-node/
│   │   │   │   │   │   ├── file-node.html
│   │   │   │   │   │   └── file-node.ts
│   │   │   │   │   ├── folder-node/
│   │   │   │   │   │   ├── folder-node.html
│   │   │   │   │   │   ├── folder-node.scss
│   │   │   │   │   │   └── folder-node.ts
│   │   │   │   │   ├── new-node/
│   │   │   │   │   │   └── new-node.ts
│   │   │   │   │   ├── rename-node/
│   │   │   │   │   │   └── rename-node.ts
│   │   │   │   │   ├── node-dnd.directive.ts
│   │   │   │   │   └── node.scss
│   │   │   │   ├── tree.html
│   │   │   │   ├── tree.scss
│   │   │   │   └── tree.ts
│   │   │   ├── git/
│   │   │   │   ├── client/
│   │   │   │   │   ├── branch.pipeline.ts
│   │   │   │   │   ├── changes.pipeline.ts
│   │   │   │   │   ├── commit.pipeline.ts
│   │   │   │   │   ├── context.ts
│   │   │   │   │   ├── recovery.ts
│   │   │   │   │   ├── remote.pipeline.ts
│   │   │   │   │   ├── shared.ts
│   │   │   │   │   └── stash.pipeline.ts
│   │   │   │   ├── features/
│   │   │   │   │   ├── blame/
│   │   │   │   │   │   ├── blame.controller.ts
│   │   │   │   │   │   ├── git-blame.provider.ts
│   │   │   │   │   │   └── git-blame.utils.ts
│   │   │   │   │   ├── branch/
│   │   │   │   │   │   ├── branch.html
│   │   │   │   │   │   ├── branch.scss
│   │   │   │   │   │   └── branch.ts
│   │   │   │   │   ├── changes/
│   │   │   │   │   │   ├── git-changes.html
│   │   │   │   │   │   ├── git-changes.scss
│   │   │   │   │   │   └── git-changes.ts
│   │   │   │   │   ├── dialogs/
│   │   │   │   │   │   ├── choice-dialog.ts
│   │   │   │   │   │   ├── dialog-data.ts
│   │   │   │   │   │   ├── dialog-shared.ts
│   │   │   │   │   │   ├── form-dialog.ts
│   │   │   │   │   │   ├── identity-dialog.ts
│   │   │   │   │   │   └── picker-dialog.ts
│   │   │   │   │   ├── graph/
│   │   │   │   │   │   ├── graph.html
│   │   │   │   │   │   ├── graph.layout.ts
│   │   │   │   │   │   ├── graph.scss
│   │   │   │   │   │   └── graph.ts
│   │   │   │   │   └── stash/
│   │   │   │   │       └── stash.ts
│   │   │   │   ├── parser/
│   │   │   │   │   ├── blame.parser.ts
│   │   │   │   │   ├── branch.parser.ts
│   │   │   │   │   ├── check-ignore.parser.ts
│   │   │   │   │   ├── git-types.ts
│   │   │   │   │   ├── log.parser.ts
│   │   │   │   │   └── status.parser.ts
│   │   │   │   ├── services/
│   │   │   │   │   ├── git-askpass.service.ts
│   │   │   │   │   ├── git-blame.service.ts
│   │   │   │   │   ├── git-client.service.ts
│   │   │   │   │   ├── git-dialog.service.ts
│   │   │   │   │   ├── git-diff.service.ts
│   │   │   │   │   ├── git-output.ts
│   │   │   │   │   └── git.service.ts
│   │   │   │   ├── ui/
│   │   │   │   │   ├── git-dialogs.ts
│   │   │   │   │   └── git-ui.ts
│   │   │   │   ├── GIT_SERVICE.md
│   │   │   │   └── git.node.md
│   │   │   ├── notes/
│   │   │   │   ├── note/
│   │   │   │   │   └── note.ts
│   │   │   │   ├── note-list/
│   │   │   │   │   ├── note-list.html
│   │   │   │   │   ├── note-list.scss
│   │   │   │   │   └── note-list.ts
│   │   │   │   ├── note-view/
│   │   │   │   │   ├── note-view.html
│   │   │   │   │   ├── note-view.scss
│   │   │   │   │   └── note-view.ts
│   │   │   │   └── note.service.ts
│   │   │   ├── output/
│   │   │   │   ├── output-view.ts
│   │   │   │   ├── output.format.ts
│   │   │   │   ├── output.model.ts
│   │   │   │   ├── output.service.ts
│   │   │   │   └── output.ts
│   │   │   ├── problems/
│   │   │   │   └── problems.ts
│   │   │   ├── run/
│   │   │   │   ├── run.html
│   │   │   │   ├── run.scss
│   │   │   │   ├── run.ts
│   │   │   │   ├── task-timeline.html
│   │   │   │   ├── task-timeline.scss
│   │   │   │   └── task-timeline.ts
│   │   │   ├── search/
│   │   │   │   ├── result/
│   │   │   │   │   ├── result.html
│   │   │   │   │   ├── result.scss
│   │   │   │   │   └── result.ts
│   │   │   │   ├── search.html
│   │   │   │   ├── search.model.ts
│   │   │   │   ├── search.scss
│   │   │   │   ├── search.service.ts
│   │   │   │   └── search.ts
│   │   │   ├── setting/
│   │   │   │   ├── lsp-settings/
│   │   │   │   │   ├── lsp-settings.html
│   │   │   │   │   ├── lsp-settings.scss
│   │   │   │   │   └── lsp-settings.ts
│   │   │   │   ├── model-setting/
│   │   │   │   │   ├── model-entry.model.ts
│   │   │   │   │   ├── models-settings.html
│   │   │   │   │   ├── models-settings.scss
│   │   │   │   │   └── models-settings.ts
│   │   │   │   ├── workflow-picker/
│   │   │   │   │   ├── workflow-picker.html
│   │   │   │   │   ├── workflow-picker.scss
│   │   │   │   │   └── workflow-picker.ts
│   │   │   │   ├── workflow-settings/
│   │   │   │   │   ├── workflow-settings.html
│   │   │   │   │   ├── workflow-settings.scss
│   │   │   │   │   └── workflow-settings.ts
│   │   │   │   ├── settings.html
│   │   │   │   ├── settings.registry.ts
│   │   │   │   ├── settings.scss
│   │   │   │   ├── settings.service.ts
│   │   │   │   └── settings.ts
│   │   │   ├── tasks/
│   │   │   │   ├── new/
│   │   │   │   │   ├── new-task.html
│   │   │   │   │   ├── new-task.scss
│   │   │   │   │   └── new-task.ts
│   │   │   │   ├── task/
│   │   │   │   │   ├── task.html
│   │   │   │   │   ├── task.scss
│   │   │   │   │   └── task.ts
│   │   │   │   ├── task-list/
│   │   │   │   │   └── task-list.ts
│   │   │   │   ├── task-view/
│   │   │   │   │   ├── task-view.html
│   │   │   │   │   ├── task-view.scss
│   │   │   │   │   └── task-view.ts
│   │   │   │   ├── temp/
│   │   │   │   │   ├── task-view.html
│   │   │   │   │   ├── task-view.scss
│   │   │   │   │   └── task-view.ts
│   │   │   │   ├── timeline/
│   │   │   │   │   ├── task-timeline.html
│   │   │   │   │   ├── task-timeline.scss
│   │   │   │   │   └── task-timeline.ts
│   │   │   │   ├── empty-task-list.ts
│   │   │   │   └── task.service.ts
│   │   │   └── terminal/
│   │   │       ├── terminal.service.ts
│   │   │       └── terminal.ts
│   │   ├── layout/
│   │   │   ├── app-shell/
│   │   │   │   ├── app-shell.html
│   │   │   │   ├── app-shell.scss
│   │   │   │   └── app-shell.ts
│   │   │   ├── panels/
│   │   │   │   ├── bottom-panel/
│   │   │   │   │   ├── bottom-panel.html
│   │   │   │   │   ├── bottom-panel.scss
│   │   │   │   │   └── bottom-panel.ts
│   │   │   │   ├── left-panel/
│   │   │   │   │   ├── left-panel.html
│   │   │   │   │   ├── left-panel.scss
│   │   │   │   │   └── left-panel.ts
│   │   │   │   └── main/
│   │   │   │       ├── empty-workspace.ts
│   │   │   │       ├── main-panel.html
│   │   │   │       ├── main-panel.scss
│   │   │   │       └── main.ts
│   │   │   └── welcome/
│   │   │       ├── welcome.html
│   │   │       ├── welcome.scss
│   │   │       └── welcome.ts
│   │   ├── shared/
│   │   │   ├── components/
│   │   │   │   ├── anchor-picker/
│   │   │   │   │   ├── picker.html
│   │   │   │   │   ├── picker.model.ts
│   │   │   │   │   ├── picker.scss
│   │   │   │   │   ├── picker.service.ts
│   │   │   │   │   └── picker.ts
│   │   │   │   ├── attach-file/
│   │   │   │   │   ├── attach-file.html
│   │   │   │   │   ├── attach-file.scss
│   │   │   │   │   └── attach-file.ts
│   │   │   │   ├── composer/
│   │   │   │   │   ├── composer.html
│   │   │   │   │   ├── composer.scss
│   │   │   │   │   └── composer.ts
│   │   │   │   ├── markdown-view/
│   │   │   │   │   ├── markdown-render.ts
│   │   │   │   │   ├── markdown-view.scss
│   │   │   │   │   └── markdown-view.ts
│   │   │   │   ├── no-entry/
│   │   │   │   │   └── no-entry.ts
│   │   │   │   ├── resize-handle/
│   │   │   │   │   ├── resize-handle.scss
│   │   │   │   │   └── resize-handle.ts
│   │   │   │   ├── status-shape/
│   │   │   │   ├── trust-setting/
│   │   │   │   │   ├── trust.html
│   │   │   │   │   ├── trust.scss
│   │   │   │   │   └── trust.ts
│   │   │   │   ├── unavailable-content/
│   │   │   │   │   └── git-unavailable.ts
│   │   │   │   ├── file-icon.ts
│   │   │   │   └── link-file.ts
│   │   │   ├── directives/
│   │   │   │   ├── auto-expand.ts
│   │   │   │   ├── badge.directive.ts
│   │   │   │   ├── menu.directive.ts
│   │   │   │   └── tooltip-title.ts
│   │   │   ├── models/
│   │   │   │   ├── agent.model.ts
│   │   │   │   ├── api-error.model.ts
│   │   │   │   ├── pagination.model.ts
│   │   │   │   ├── persistence.model.ts
│   │   │   │   ├── project-claim.model.ts
│   │   │   │   ├── project-startup.model.ts
│   │   │   │   └── workspace-state.model.ts
│   │   │   ├── pipe/
│   │   │   │   ├── highlight.pipe.ts
│   │   │   │   ├── replace-preview.pipe.ts
│   │   │   │   ├── search-snippet.pipe.ts
│   │   │   │   └── text-window.pipe.ts
│   │   │   └── utils/
│   │   │       ├── editor.utils.ts
│   │   │       ├── excluded-folders.ts
│   │   │       ├── icon-sprite.ts
│   │   │       ├── icon-theme.ts
│   │   │       ├── node.utils.ts
│   │   │       ├── replace.utils.ts
│   │   │       └── utils.ts
│   │   └── app.config.ts
│   ├── index.html
│   ├── main.ts
│   ├── styles.scss
│   └── token.scss
├── src-tauri/
│   ├── capabilities/
│   │   └── default.json
│   ├── src/
│   │   ├── commands/
│   │   │   ├── askpass.rs
│   │   │   ├── census.rs
│   │   │   ├── codemap.rs
│   │   │   ├── diagnostics.rs
│   │   │   ├── fs.rs
│   │   │   ├── git.rs
│   │   │   ├── lsp.rs
│   │   │   ├── mod.rs
│   │   │   ├── models.rs
│   │   │   ├── notes.rs
│   │   │   ├── project.rs
│   │   │   ├── proposals.rs
│   │   │   ├── pty.rs
│   │   │   ├── runs.rs
│   │   │   ├── search.rs
│   │   │   ├── secrets.rs
│   │   │   ├── tasks.rs
│   │   │   └── watcher.rs
│   │   ├── services/
│   │   │   ├── codemap/
│   │   │   │   ├── call_specs.json
│   │   │   │   ├── call_specs.rs
│   │   │   │   ├── extract.rs
│   │   │   │   ├── graph.rs
│   │   │   │   ├── languages.rs
│   │   │   │   ├── mod.rs
│   │   │   │   ├── service.rs
│   │   │   │   ├── store.rs
│   │   │   │   ├── structure.rs
│   │   │   │   └── tree.rs
│   │   │   ├── lsp/
│   │   │   │   ├── detect.rs
│   │   │   │   ├── install.rs
│   │   │   │   ├── mod.rs
│   │   │   │   ├── registry.rs
│   │   │   │   └── servers.json
│   │   │   ├── models/
│   │   │   │   └── mod.rs
│   │   │   ├── runs/
│   │   │   │   ├── files.rs
│   │   │   │   ├── mod.rs
│   │   │   │   ├── plan.rs
│   │   │   │   ├── rpc.rs
│   │   │   │   └── workflows.rs
│   │   │   ├── storage/
│   │   │   │   └── mod.rs
│   │   │   ├── askpass.rs
│   │   │   ├── census.rs
│   │   │   ├── fs.rs
│   │   │   ├── git.rs
│   │   │   ├── mod.rs
│   │   │   ├── note_service.rs
│   │   │   ├── project.rs
│   │   │   ├── project_focus.rs
│   │   │   ├── project_lock.rs
│   │   │   ├── proposal_service.rs
│   │   │   ├── pty.rs
│   │   │   ├── service_error.rs
│   │   │   ├── session_history.rs
│   │   │   ├── task_service.rs
│   │   │   └── watcher.rs
│   │   ├── types/
│   │   │   ├── codemap.rs
│   │   │   ├── mod.rs
│   │   │   ├── note.rs
│   │   │   ├── proposal.rs
│   │   │   ├── search.rs
│   │   │   ├── task.rs
│   │   │   └── workspace_node.rs
│   │   ├── lib.rs
│   │   └── main.rs
│   ├── Cargo.toml
│   └── tauri.conf.json
├── tests/
│   ├── frontend-services.test.ts
│   ├── navigation.test.ts
│   ├── output.test.ts
│   ├── project-startup.test.ts
│   ├── update.service.test.ts
│   └── workspace-state.test.ts
├── .gitignore
├── .prettierrc
├── AGENTS.md
├── angular.json
├── package.json
├── tsconfig.app.json
├── tsconfig.json
└── tsconfig.worker.json
```
<!-- TREE:END -->

## Module index

Paths are relative to the repository root. Shared `work-api.service.ts` and
`file-system.service.ts` entries appear in each domain they serve.

| Domain | Rust types | Rust service | Rust commands | Angular api | Angular store | Angular service | Python workflow | Doc |
|---|---|---|---|---|---|---|---|---|
| Project | - | `src-tauri/src/services/project.rs`<br>`src-tauri/src/services/project_lock.rs`<br>`src-tauri/src/services/project_focus.rs`<br>`src-tauri/src/services/session_history.rs` | `src-tauri/src/commands/project.rs` (`project_open`, `project_close`, `launch_args`, `window_new`, `project_focus_existing`, `project_open_elsewhere`, `project_history`, `project_history_remove`, `project_history_clear`) | `src/app/core/services/tauri/work-api.service.ts` | - | `src/app/core/services/project-claim.service.ts`<br>`src/app/shared/models/project-claim.model.ts`<br>`src/app/core/services/project-history.service.ts`<br>`src/app/core/services/project-startup.service.ts`<br>`src/app/core/services/workspace-state.service.ts` | - | `docs/domains/workspace.md` |
| Frontend core | - | - | - | `src/app/core/services/tauri/work-api.service.ts`<br>`src/app/core/services/tauri/work-events.ts` | - | `src/app/core/services/tauri/api-error.ts`<br>`src/app/core/services/tauri/work-sync.service.ts`<br>`src/app/core/services/proposals/proposal-notifier.service.ts` | - | `docs/domains/frontend-core.md` |
| Tasks | `src-tauri/src/types/task.rs` | `src-tauri/src/services/task_service.rs` | `src-tauri/src/commands/tasks.rs` | `src/app/core/services/tauri/work-api.service.ts` | `src/app/core/store/task.store.ts` | `src/app/feature/tasks/task.service.ts` | - | `docs/domains/tasks-notes.md#tasks-notes` |
| Notes | `src-tauri/src/types/note.rs` | `src-tauri/src/services/note_service.rs` | `src-tauri/src/commands/notes.rs` | `src/app/core/services/tauri/work-api.service.ts` | `src/app/core/store/note.store.ts` | `src/app/feature/notes/note.service.ts`<br>`src/app/shared/components/anchor-picker/picker.service.ts` | - | `docs/domains/tasks-notes.md#tasks-notes` |
| Proposals | `src-tauri/src/types/proposal.rs` | `src-tauri/src/services/proposal_service.rs` | `src-tauri/src/commands/proposals.rs` | `src/app/core/services/tauri/work-api.service.ts` | `src/app/core/store/proposal.store.ts` | `src/app/core/services/proposals/proposal-notifier.service.ts`<br>`src/app/core/services/proposals/proposal.service.ts` | - | `docs/domains/proposals.md` |
| Runs and workflows | - | `src-tauri/src/services/runs/mod.rs`<br>`src-tauri/src/services/runs/plan.rs`<br>`src-tauri/src/services/runs/rpc.rs`<br>`src-tauri/src/services/runs/files.rs`<br>`src-tauri/src/services/runs/workflows.rs`<br>`src-tauri/src/services/models/mod.rs` | `src-tauri/src/commands/runs.rs` (`run_start`, `run_plan`, `run_cancel`, `run_get`, `run_list`, `run_log`, `workflow_status`, `workflow_choose`, `workflow_choice_clear`, `workflow_templates`, `workflow_template_get`, `workflow_create`, `workspace_trust_status`, `workspace_trust`, `workspace_trust_revoke`) | `src/app/core/services/tauri/work-api.service.ts` | `src/app/core/store/run.store.ts` | `src/app/core/services/runs/run.service.ts`<br>`src/app/core/services/runs/workflow.service.ts`<br>`src/app/core/services/file-system/workspace-watcher.service.ts`<br>`src/app/feature/run/run.ts`<br>`src/app/feature/setting/workflow-settings/workflow-settings.ts`<br>`src/app/feature/setting/workflow-picker/workflow-picker.ts` | `sdk/python/workflows/main.py`<br>`sdk/python/workflows/history.py`<br>`sdk/python/templates/blank.py`<br>`sdk/python/templates/steps.py`<br>`sdk/python/templates/edit-file.py`<br>`sdk/python/praide_mock/` | `sdk/python/README.md`<br>`docs/domains/runs.md#runs`<br>`docs/domains/patches.md`<br>`docs/domains/model.md` |
| Patches | - | `src-tauri/src/services/runs/files.rs`<br>`src-tauri/src/services/runs/mod.rs`<br>`src-tauri/src/services/task_service.rs` | `src-tauri/src/commands/runs.rs` (`patch_list`, `patch_get`, `patch_discard`, `patch_apply`) | `src/app/core/services/tauri/work-api.service.ts` | `src/app/core/store/patch.store.ts` | `src/app/core/services/patches/patch.service.ts`<br>`src/app/feature/run/run.ts` | `sdk/python/praide/__init__.py` | `docs/domains/patches.md` |
| Watcher and fs | - | `src-tauri/src/services/watcher.rs` | `src-tauri/src/commands/watcher.rs` | `src/app/core/services/file-system/file-system.service.ts` | - | `src/app/core/services/file-system/workspace-watcher.service.ts` | - | `docs/domains/watcher-fs.md` |
| Codemap | `src-tauri/src/types/codemap.rs` | `src-tauri/src/services/codemap/extract.rs`<br>`src-tauri/src/services/codemap/graph.rs`<br>`src-tauri/src/services/codemap/languages.rs`<br>`src-tauri/src/services/codemap/mod.rs`<br>`src-tauri/src/services/codemap/service.rs`<br>`src-tauri/src/services/codemap/store.rs`<br>`src-tauri/src/services/codemap/tree.rs` | `src-tauri/src/commands/codemap.rs` | `src/app/core/services/codemap/codemap.service.ts` | - | - | - | `docs/domains/codemap.md` |
| Settings and models | - | `src-tauri/src/services/models/mod.rs` | `src-tauri/src/commands/models.rs` | - | `src/app/core/store/setting.store.ts` (empty, unused) | `src/app/feature/setting/settings.service.ts`<br>`src/app/core/services/settings-runtime.service.ts` | - | `docs/domains/settings.md`<br>`docs/domains/model.md` |
| Updater | - | `tauri-plugin-updater`<br>`tauri-plugin-process` | - | `@tauri-apps/plugin-updater`<br>`@tauri-apps/plugin-process` | - | `src/app/core/services/update.service.ts`<br>`src/app/core/services/notification/notification.service.ts` | - | `docs/domains/updater.md` |
| Secrets | - | - | `src-tauri/src/commands/secrets.rs` | - | - | `src/app/feature/setting/model-setting/models-settings.ts` | - | `docs/domains/settings.md` |
| Git | - | `src-tauri/src/services/askpass.rs`<br>`src-tauri/src/services/git.rs` | `src-tauri/src/commands/askpass.rs`<br>`src-tauri/src/commands/git.rs` | `src/app/feature/git/services/git-client.service.ts` | - | `src/app/feature/git/services/git-askpass.service.ts`<br>`src/app/feature/git/services/git-blame.service.ts`<br>`src/app/feature/git/services/git-dialog.service.ts`<br>`src/app/feature/git/services/git-diff.service.ts`<br>`src/app/feature/git/services/git.service.ts` | - | `docs/domains/git.md` |
| LSP | - | `src-tauri/src/services/lsp/mod.rs`<br>`src-tauri/src/services/lsp/registry.rs`<br>`src-tauri/src/services/lsp/detect.rs`<br>`src-tauri/src/services/lsp/install.rs`<br>`src-tauri/src/services/lsp/servers.json` | `src-tauri/src/commands/lsp.rs` | `src/app/core/services/lsp/lsp-bridge.service.ts`<br>`src/app/core/services/lsp/lsp.registry.service.ts`<br>`src/app/core/services/lsp/lsp-install.service.ts` | `src/app/core/services/lsp/lsp-monitor.service.ts` | `src/app/core/services/lsp/lsp-manager.service.ts`<br>`src/app/core/services/lsp/lsp-client.ts`<br>`src/app/core/services/lsp/lsp-selection.ts`<br>`src/app/core/services/lsp/lsp-servers.ts`<br>`src/app/core/services/lsp/lsp-prompt.service.ts`<br>`src/app/core/services/lsp/missing-server-dialog.ts`<br>`src/app/core/services/lsp/lsp-text.ts`<br>`src/app/feature/setting/lsp-settings/lsp-settings.ts` | - | `docs/domains/lsp.md` |
| Workspace census | - | `src-tauri/src/services/census.rs` | `src-tauri/src/commands/census.rs` | `src/app/core/services/lsp/workspace-languages.service.ts` | - | `src/app/core/services/lsp/language-census.ts` | - | `docs/domains/lsp.md#workspace-languages` |
| Notifications | - | - | - | - | `src/app/core/services/notification/notification.service.ts` | `src/app/core/services/notification/notification-list.ts` | - | `docs/domains/notifications.md` |
| Output | - | - | - | - | - | `src/app/feature/output/output.service.ts`<br>`src/app/feature/output/output.model.ts`<br>`src/app/feature/output/output.format.ts`<br>`src/app/feature/output/output-view.ts`<br>`src/app/feature/output/output.ts`<br>`src/app/feature/git/services/git-output.ts` | - | `docs/domains/output.md` |
| Terminal | - | `src-tauri/src/services/pty.rs` | `src-tauri/src/commands/pty.rs` | `src/app/feature/terminal/terminal.service.ts` | - | - | - | `docs/domains/terminal.md` |
| Search | `src-tauri/src/types/search.rs` | - | `src-tauri/src/commands/search.rs` | `src/app/feature/search/search.service.ts` | - | - | - | `docs/domains/search.md` |
| Explorer and nodes | `src-tauri/src/types/workspace_node.rs` | `src-tauri/src/services/fs.rs` | `src-tauri/src/commands/fs.rs` | `src/app/core/services/file-system/file-system.service.ts` | `src/app/core/store/node.store.ts` | - | - | `docs/domains/explorer.md`<br>`docs/domains/nodes.md` |
| Tabs and editor | - | - | - | - | `src/app/core/store/tab.store.ts`<br>`src/app/core/store/navigation.store.ts` | `src/app/core/services/command/app-commands.ts`<br>`src/app/core/services/command/command.service.ts`<br>`src/app/core/services/command/keybinding.service.ts`<br>`src/app/core/services/navigation/navigation.service.ts`<br>`src/app/feature/editor/editor.commands.ts`<br>`src/app/feature/editor/services/editor.service.ts`<br>`src/app/feature/editor/services/model-source.service.ts` | - | `docs/domains/tabs.md`<br>`docs/domains/editor.md` |
| Diagnostics | - | - | `src-tauri/src/commands/diagnostics.rs` | `src/app/core/services/diagnostics.service.ts` | - | `src/app/core/services/settings-runtime.service.ts` | - | `docs/domains/settings.md#diagnostics` |
| Anything else | - | - | - | `src/app/core/services/tauri/tauri-bridge.service.ts` | - | `src/app/core/services/close-handler.service.ts`<br>`src/app/core/services/command/command.service.ts`<br>`src/app/core/services/command/keybinding.service.ts`<br>`src/app/core/services/dialog/dialog.service.ts`<br>`src/app/core/services/layout.service.ts`<br>`src/app/core/services/message.service.ts`<br>`src/app/core/services/monitoring.service.ts`<br>`src/app/core/services/replace.service.ts`<br>`src/app/core/services/tauri/tauri-boot.service.ts`<br>`src/app/core/services/tauri/work-sync.service.ts`<br>`src/app/feature/chat/chat.service.ts` | - | - |
| Uncategorized | `src-tauri/src/types/mod.rs` | `src-tauri/src/services/mod.rs`<br>`src-tauri/src/services/service_error.rs`<br>`src-tauri/src/services/storage/mod.rs` | `src-tauri/src/commands/mod.rs` | - | - | - | - | - |

## Logic in the wrong layer

| File:line | What it does | Where it belongs |
|---|---|---|
| `src/app/feature/tasks/task.service.ts:109` | Duplicates the Rust task eligibility contract; see [tasks and notes](domains/tasks-notes.md#tasks-notes). | Rust task service; Angular should consume the Rust result. |
| `src/app/feature/tasks/task.service.ts:129` | Duplicates the Rust task eligibility contract; see [tasks and notes](domains/tasks-notes.md#tasks-notes). | Rust task service; Angular should consume the Rust result. |
| `src-tauri/src/commands/project.rs:63` | See [workspace](domains/workspace.md). | Project/run/history services. |
| `src-tauri/src/commands/project.rs:95` | See [workspace](domains/workspace.md). | Project/run/history services. |
| `src/app/core/services/command/app-commands.ts:83-88` | Reimplements tab wrapping/cycling instead of using the existing `TabStore.cycleTab`/`nextTab` methods. | `TabStore`; command registration should call store methods only. |
| `src-tauri/src/commands/codemap.rs:94-107` | See [codemap](domains/codemap.md). | CodeMap service. |
| `src-tauri/src/commands/fs.rs:103-169` | See [explorer nodes](domains/nodes.md). | Rust filesystem/search service. |
| `src-tauri/src/commands/fs.rs:21-89` | See [explorer nodes](domains/nodes.md). | Rust filesystem service. |
| `src-tauri/src/commands/watcher.rs:8-24` | See [watcher and filesystem events](domains/watcher-fs.md). | Rust watcher service. |
| `src/app/feature/explorer/node/node-dnd.directive.ts:126-143` | Drag/drop target validation is duplicated in static directive helpers. | `NodeStore` move/copy policy; the directive should collect UI events only. |
| `src/app/feature/git/features/changes/git-changes.ts:169-176` | The changes component sequences commit-and-push/sync workflows. | `GitClient` pipelines should own workflow sequencing. |
| `src/app/feature/git/client/branch.pipeline.ts:43-77` | Stash-switch-restore/migrate recovery sequencing lives in a client pipeline. | `GitService` or a dedicated Git operation service should own the operation sequence. |
| `src/app/feature/git/client/commit.pipeline.ts:18-74` | Commit preflight, staged/unstaged decisions, and recovery sequencing live in UI pipeline logic. | `GitService` or `GitClient` orchestration should own action sequencing. |
| `src-tauri/src/commands/codemap.rs:155-163` | See [codemap](domains/codemap.md). | CodeMap service. |
| `src/app/feature/setting/model-setting/models-settings.ts:124` | Save validation, key migration/deletion, entry construction, and registry writes belong in a model/service facade. | A model settings service/facade; the component should render and dispatch. |
| `src/app/feature/setting/model-setting/models-settings.ts:222` | API key retrieval and HTTP endpoint/testing logic belong in a model service, not the settings component. | A model test/service layer; the component should hold UI state only. |
| `src/app/feature/setting/model-setting/models-settings.ts:290` | JSON parsing and default normalization belong outside the settings component. | A typed model settings parser or model service. |
| `src-tauri/src/commands/models.rs:18` | See [settings](domains/settings.md). | Rust model service. |
| `src-tauri/src/commands/secrets.rs:13` | See [settings](domains/settings.md). | Rust secrets service. |
| `src-tauri/src/commands/diagnostics.rs:4` | See [Diagnostics](domains/settings.md#diagnostics). | Rust diagnostics/logging service. |
| `src-tauri/src/commands/lsp.rs:43-102` | See [LSP](domains/lsp.md). | Rust LSP process/service module. |
| `src-tauri/src/commands/lsp.rs:105-143` | See [LSP](domains/lsp.md). | Rust LSP service/module. |
| `src-tauri/src/commands/search.rs:24-81` | See [search](domains/search.md). | Rust search service. |
| `src-tauri/src/commands/search.rs:83-176` | See [search](domains/search.md). | Rust search service. |
| `src-tauri/src/commands/search.rs:179-244` | See [search](domains/search.md). | Rust search service. |
| `src/app/feature/search/search.ts:338-399` | Replace-all confirmation, bulk-target construction, progress state, and result/skipped-match reconciliation are sequenced in the component. | The replace/search facade or a dedicated replace workflow service should own orchestration; the component should render state and dispatch. |
| `src-tauri/src/commands/lsp.rs:220-310` | See [LSP](domains/lsp.md). | Rust LSP transport service/module. |
