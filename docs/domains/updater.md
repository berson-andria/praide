# Updater

## 1. Purpose and ownership

Praide checks GitHub Releases for Windows updates and installs signed Tauri
bundles. The Tauri updater plugin verifies signatures and downloads the bundle;
Angular owns check timing, notices, progress, the user setting, and the request
to restart. The process plugin supplies the relaunch API.

## 2. Configuration

`src-tauri/tauri.conf.json` enables updater artifacts and configures the public
key, the repository's `latest.json` endpoint, and the Windows `passive` install
mode. The private key is supplied only to the release workflow through GitHub
Actions secrets. The default capability grants `updater:default` and
`process:default`.

`updates.autoInstall` is a user-scoped Angular setting, defaulting to `false`.
It controls automatic downloading, not whether the startup check runs.

## 3. Flows

- **Startup:** after the app shell renders, `UpdateService` checks once in a
  packaged app. No update is silent; errors go to the Updates Output channel.
- **Manual check:** the `updates.check` command is also exposed in the app menu.
  A no-update result or check error is shown to the user.
- **Update found, auto-download off:** a persistent notice shows the version
  and release notes. The Update action starts a non-closable download task with
  progress; completion offers Restart to update.
- **Update found, auto-download on:** the download task starts in the
  background; completion offers Restart now.
- **Restart:** the existing app-close handler prompts about unsaved files,
  flushes workspace state, and then installs. An active workflow run postpones
  the install and leaves the restart action available.

## 4. Runtime behavior

On Windows, the plugin exits the app when it launches the installer. Downloaded
bytes are held in the plugin's in-memory resource table, so they do not survive
a process restart. The app therefore installs from the explicit restart action
while the downloaded update is still available in memory.

## 5. Gaps

- Updates are configured for Windows only; no macOS or Linux release jobs are
  provided.
- No real signed release or first-update installation has been verified here.
- Publishing a draft as a normal, non-pre-release release is required for the
  GitHub `latest.json` endpoint.
