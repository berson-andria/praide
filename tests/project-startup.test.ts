import assert from 'node:assert/strict';
import test from 'node:test';
import { decideStartup, selectStartupFolder } from '../src/app/shared/models/project-startup.model.ts';
import { closeRejectedProject, runIfProjectFree, spawnWindowIfAvailable, tryFocusHolder } from '../src/app/shared/models/project-claim.model.ts';
import { hasApiErrorCode, normalizeApiFailure } from '../src/app/shared/models/api-error.model.ts';
import { workspaceStateRootIsOpen } from '../src/app/shared/models/workspace-state.model.ts';

test('startup prefers a launch folder over the saved last project', () => {
  assert.equal(
    selectStartupFolder(
      { folder: 'launch-folder', newWindow: false },
      'last-project',
      true,
      true,
    ),
    'launch-folder',
  );
});

test('startup restores the last project unless this is a new window', () => {
  assert.equal(
    selectStartupFolder({ newWindow: false }, 'last-project', false, true),
    'last-project',
  );
  assert.equal(selectStartupFolder({ newWindow: true }, 'last-project', false, true), null);
});

test('startup stays empty when its selected folder is missing', () => {
  assert.equal(
    selectStartupFolder(
      { folder: 'missing-launch-folder', newWindow: false },
      'valid-last-project',
      false,
      true,
    ),
    null,
  );
  assert.equal(selectStartupFolder({ newWindow: false }, 'missing-last-project', false, false), null);
});

test('startup focuses and exits for a held launch folder and starts empty if unresponsive', () => {
  assert.deepEqual(decideStartup({ folder: 'x', newWindow: false }, null, true, false, 'focused', false), { kind: 'focus-and-exit' });
  assert.deepEqual(decideStartup({ folder: 'x', newWindow: false }, null, true, false, 'unresponsive', false), { kind: 'empty' });
});

test('startup skips a saved project held elsewhere without affecting new-window startup', () => {
  assert.deepEqual(decideStartup({ newWindow: false }, 'saved', false, true, 'free', true), { kind: 'empty' });
  assert.deepEqual(decideStartup({ newWindow: true }, 'saved', false, true, 'free', false), { kind: 'empty' });
});

test('startup decisions preserve missing-folder rules', () => {
  assert.deepEqual(decideStartup({ folder: 'missing', newWindow: false }, 'saved', false, true, 'free', false), { kind: 'empty' });
  assert.deepEqual(decideStartup({ newWindow: false }, 'saved', false, false, 'free', false), { kind: 'empty' });
});

test('tryFocusHolder maps free, focused, released, and unresponsive outcomes', async () => {
  let notices = 0;
  const notice = () => notices++;
  assert.equal(await tryFocusHolder('x', { projectOpenElsewhere: async () => false, projectFocusExisting: async () => 'focused' }, notice), 'free');
  assert.equal(await tryFocusHolder('x', { projectOpenElsewhere: async () => true, projectFocusExisting: async () => 'focused' }, notice), 'focused');
  assert.equal(await tryFocusHolder('x', { projectOpenElsewhere: async () => true, projectFocusExisting: async () => 'notHeld' }, notice), 'free');
  assert.equal(await tryFocusHolder('x', { projectOpenElsewhere: async () => true, projectFocusExisting: async () => 'unresponsive' }, notice), 'unresponsive');
  assert.equal(notices, 1);
});

test('tryFocusHolder treats API errors as free and logs them', async () => {
  let logged = false;
  const result = await tryFocusHolder('x', {
    projectOpenElsewhere: async () => { throw new Error('offline'); },
    projectFocusExisting: async () => 'focused',
  }, () => assert.fail('no notice expected'), () => { logged = true; });
  assert.equal(result, 'free');
  assert.equal(logged, true);
});

test('openInNewWindow guard does not spawn for a held or current project', async () => {
  let spawns = 0;
  const spawn = async () => { spawns++; };
  const held = await spawnWindowIfAvailable('held', null, (a, b) => a === b, async () => 'focused', spawn);
  const own = await spawnWindowIfAvailable('own', 'own', (a, b) => a === b, async () => 'free', spawn);
  assert.equal(held, false);
  assert.equal(own, false);
  assert.equal(spawns, 0);
});

test('openProject guard aborts before state changes when the holder is focused', async () => {
  let projectSwitchStarted = false;
  const opened = await runIfProjectFree('held', async () => 'focused', async () => {
    projectSwitchStarted = true;
  });
  assert.equal(opened, false);
  assert.equal(projectSwitchStarted, false);
});

test('normalized Rust AlreadyOpen reaches the WorkSyncService discriminator unchanged', () => {
  const error = normalizeApiFailure({ code: 'AlreadyOpen', message: 'Project is already open' });
  assert.equal(error.code, 'AlreadyOpen');
  assert.equal(hasApiErrorCode(error, 'AlreadyOpen'), true);
});

test('refusal after restoreProject leaves no open tabs and writes no state for Y', () => {
  let rootPath: string | null = 'Y';
  let openTabs = ['Y/file.ts'];
  let noticeShown = false;
  const writes: string[] = [];
  const pendingWrite = () => {
    if (workspaceStateRootIsOpen('Y', rootPath)) writes.push('Y');
  };

  closeRejectedProject(
    () => { openTabs = []; },
    () => { rootPath = null; },
    () => { noticeShown = true; },
  );
  pendingWrite();

  assert.deepEqual(openTabs, []);
  assert.deepEqual(writes, []);
  assert.equal(noticeShown, true);
});
