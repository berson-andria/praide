import '@angular/compiler';
import { Injector, signal, runInInjectionContext } from '@angular/core';
import assert from 'node:assert/strict';
import test from 'node:test';
import { OutputService } from '../src/app/feature/output/output.service';
import { NoticeManager } from '../src/app/core/services/notification/notification.service';
import { RunStore } from '../src/app/core/store/run.store';
import { SettingsService } from '../src/app/feature/setting/settings.service';
import { WorkspaceStateService } from '../src/app/core/services/workspace-state.service';
import {
  IS_DEV_MODE,
  UpdateRelease,
  UPDATE_CLIENT,
  UpdateService,
} from '../src/app/core/services/update.service';

function harness(options: {
  autoInstall?: boolean;
  update?: UpdateRelease | null;
  checkError?: Error;
  downloadError?: Error;
  activeRun?: boolean;
} = {}) {
  const autoInstall = signal(options.autoInstall ?? false);
  const current = signal<{ runId: string; taskId: string; endedAt?: number; outcome?: string } | null>(
    options.activeRun ? { runId: 'run-1', taskId: 'task-1' } : null,
  );
  const notices = new NoticeManager();
  const output = new OutputService();
  let downloadCalls = 0;
  let closeCalls = 0;
  const release: UpdateRelease = options.update ?? {
    version: '0.5.1',
    body: 'Fixes and improvements',
    download: async (onEvent) => {
      downloadCalls++;
      if (options.downloadError) throw options.downloadError;
      onEvent?.({ event: 'Started', data: { contentLength: 8 } });
      onEvent?.({ event: 'Progress', data: { chunkLength: 8 } });
      onEvent?.({ event: 'Finished' });
    },
    install: async () => {},
  };
  const client = {
    check: async () => {
      if (options.checkError) throw options.checkError;
      return options.update === null ? null : release;
    },
    relaunch: async () => {},
  };
  const injector = Injector.create({
    providers: [
      { provide: UPDATE_CLIENT, useValue: client },
      { provide: IS_DEV_MODE, useValue: false },
      { provide: NoticeManager, useValue: notices },
      { provide: OutputService, useValue: output },
      { provide: RunStore, useValue: { current: current.asReadonly() } },
      {
        provide: SettingsService,
        useValue: { get: () => autoInstall.asReadonly() },
      },
      {
        provide: WorkspaceStateService,
        useValue: {
          closeWithAction: async () => {
            closeCalls++;
          },
        },
      },
    ],
  });
  const service = runInInjectionContext(injector, () => new UpdateService());
  return {
    service,
    notices,
    output,
    current,
    get downloadCalls() {
      return downloadCalls;
    },
    get closeCalls() {
      return closeCalls;
    },
  };
}

async function nextTurn(): Promise<void> {
  await new Promise<void>((resolve) => setImmediate(resolve));
}

test('no update is silent at startup and reported for a manual check', async () => {
  const h = harness({ update: null });
  await h.service.checkForUpdates('startup');
  assert.equal(h.notices.notices().length, 0);

  await h.service.checkForUpdates('manual');
  assert.equal(h.notices.notices()[0]?.text, 'Praide is up to date.');
  h.notices.clear();
});

test('manual update check offers an action before downloading when auto-download is off', async () => {
  const h = harness();
  await h.service.checkForUpdates('manual');

  const available = h.notices.notices().find((notice) => notice.title === 'Update available');
  assert.match(available?.text ?? '', /Fixes and improvements/);
  assert.equal(h.downloadCalls, 0);

  available?.action?.run();
  await nextTurn();
  assert.equal(h.downloadCalls, 1);
  assert.ok(h.notices.notices().some((notice) => notice.title === 'Update ready'));
  h.notices.clear();
});

test('auto-download starts after an update is found and offers restart when ready', async () => {
  const h = harness({ autoInstall: true });
  await h.service.checkForUpdates('startup');

  assert.equal(h.downloadCalls, 1);
  const ready = h.notices.notices().find((notice) => notice.title === 'Update ready');
  assert.equal(ready?.action?.label, 'Restart now');
  assert.equal(ready?.action?.keepOpen, true);
  h.notices.clear();
});

test('download failure is visible in the task notice and Updates output channel', async () => {
  const h = harness({ autoInstall: true, downloadError: new Error('offline') });
  await h.service.checkForUpdates('startup');

  assert.match(
    h.notices.notices().find((notice) => notice.kind === 'error')?.text ?? '',
    /offline/,
  );
  assert.match(h.output.read('updates').at(-1)?.message ?? '', /Update download failed/);
  h.notices.clear();
});

test('a running workflow postpones restart without requesting app close', async () => {
  const h = harness({ autoInstall: true });
  await h.service.checkForUpdates('startup');
  h.current.set({ runId: 'run-1', taskId: 'task-1' });

  h.notices.notices().find((notice) => notice.title === 'Update ready')?.action?.run();
  await nextTurn();

  assert.equal(h.closeCalls, 0);
  assert.ok(h.notices.notices().some((notice) => notice.title === 'Update postponed'));
  h.notices.clear();
});

test('startup check failures go to Output only; manual failures also notify the user', async () => {
  const h = harness({ checkError: new Error('offline') });
  await h.service.checkForUpdates('startup');
  assert.equal(h.notices.notices().length, 0);
  assert.match(h.output.read('updates').at(-1)?.message ?? '', /offline/);

  await h.service.checkForUpdates('manual');
  assert.ok(h.notices.notices().some((notice) => notice.kind === 'error'));
  h.notices.clear();
});
