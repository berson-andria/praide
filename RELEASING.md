# Releasing Praide

## One-time signing setup

Generate the Tauri updater key pair on the owner's machine:

```powershell
npm run tauri signer generate -- -w "$HOME\.tauri\praide.key"
```

Keep the private key in a password manager or another secure offline location.
Add its contents as the `TAURI_SIGNING_PRIVATE_KEY` GitHub Actions secret and
the key password as `TAURI_SIGNING_PRIVATE_KEY_PASSWORD`. Never commit or share
the private key. Paste only the public key contents into `plugins.updater.pubkey`
in `src-tauri/tauri.conf.json`.

## Each release

1. Update the version in `package.json`, `src-tauri/Cargo.toml`, and
   `src-tauri/tauri.conf.json`.
2. Verify the version and release tag:

   ```powershell
   npm run check:version -- v0.5.0
   ```

3. Commit the release changes, create the matching tag, and push it:

   ```powershell
   git tag v0.5.0
   git push origin v0.5.0
   ```

4. Review the GitHub Actions draft and its installer assets. Publish it as a
   normal release, not a pre-release; the updater's GitHub `latest.json`
   endpoint only sees normal releases.

## First-update test

Publish `v0.5.0` as a normal release and install it. Then publish `v0.5.1` as a
normal release and confirm that the installed app offers the update at launch.

## Python SDK release

The SDK version is defined by `__version__` in `sdk/python/praide/__init__.py`.
Update it for each SDK release, then run the Python unit tests, build the
distributions, and check them with Twine before publishing.

Publish to TestPyPI first by manually running the **Python SDK release**
workflow from GitHub Actions. Install that version from TestPyPI and verify
`import praide` and `python -m praide_mock` before publishing to PyPI.

Set up trusted publishing on both TestPyPI and PyPI (project settings →
Publishing → Add a new publisher) with:

- Owner: `berson-andria`
- Repository: `praide`
- Workflow: `.github/workflows/sdk-release.yml`
- Environment: `testpypi` on TestPyPI and `pypi` on PyPI

Create matching GitHub Actions environments with those names. No API token is
needed. Once validation is complete, push a tag matching the SDK version, such
as `sdk-v0.5.0`. The workflow checks the tag against `praide.__version__` and
publishes matching tags to PyPI using OIDC.
