# Notifications

## 1. Purpose and ownership

Notices are short messages shown as a stack at the bottom right of the window. Angular owns them as
in-memory UI state: the `NoticeManager` singleton holds the list, and `NoticeList` renders it once for the
whole app. Rust has no part in this domain. Notices are never persisted.
[service](../../src/app/core/services/notification/notification.service.ts),
[list](../../src/app/core/services/notification/notification-list.ts)

## 2. Data shapes

| Rust | TypeScript |
|---|---|
| None | `Notice`: `id`, `kind` (`info` or `error`), `text`, optional `title`, `closable`, optional `task` (`{ progress }`, 0 to 1 or `null` while unknown), optional `action` |
| None | `NoticeAction`: `label`, `run()`. `NoticeOptions`: optional `title` and `action`. |
| None | `TaskOptions`, `TaskUpdate` and the `NoticeTask` handle (`id`, `update`, `done`, `fail`, `close`) |
| None | `ActionOutcome`: `ok` and optional `error`, so any result shaped like it can be reported (a git result qualifies) |

## 3. Rust

No service, commands or events.

## 4. Angular

### Behaviors

| Method | Closable by the user | Ends |
|---|---|---|
| `info(text, options?)` | yes | by itself after 4 seconds |
| `error(text, options?)` | yes | when the user closes it |
| `task(options)` | **no** | when the code that started it ends it |

`report(outcome, success?)` shows the outcome's error, or `success` as an `info` (nothing on a silent success).
`dismiss(id)` removes one notice and `clear()` removes everything except tasks that are still running: only
the code that started a task ends it. `latest()` is the newest notice, for a surface that shows one line.

### Tasks

`task({ title, text?, progress?, action? })` shows a notice that cannot be closed, with a progress bar
(animated while `progress` is `null`) and an optional button such as Cancel. It returns a handle:

- `update({ text, progress, action })` changes the text, the progress (clamped to 0 to 1), or removes the
  button (`action: null`).
- `done(text)` turns it into an `info` that closes by itself, in the same place in the stack. The title goes.
- `fail(text, action?)` turns it into an `error` that stays. The title stays; `action` is for "Try again".
- `close()` ends it without a message (cancelled).

Once a task has ended, every method on its handle does nothing, so a late progress message cannot bring it
back.

### Rendering

`NoticeList` shows, per notice, an optional title, the text, a progress bar for a task, the action button,
and a close button when `closable`. An action on a finished notice also dismisses it; on a running task it
does not. Errors use `role="alert"`, a running task keeps one width so its text does not jitter, and
reduced-motion preferences turn the animations off. Mount it once, in the app shell.

## 5. Flows

**Simple message**: `info('Staged all changes.')` -> shown -> closes after 4 seconds, or when the user closes it.

**Install**: `LspInstall.install(id)` -> `task({ title: 'Installing <name>', action: Cancel })` -> each progress
message calls `update` -> on success `done('<name> installed')`, on cancel `close()`, on failure
`fail(error, Try again)`. See [LSP](./lsp.md).

## 6. Gaps

- No icons, and no limit on how many notices stack.
- Notices and running tasks are not restored after the window reloads.
- Nothing in `tests/` covers `NoticeManager`. Its behaviors (the three kinds, ending a task, `clear()`, late
  calls) were checked in a throwaway Node harness, not in the repository.

## 7. Logic in the wrong layer

None found.
