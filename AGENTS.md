# Praide agent guide

## Read order

1. Read [docs/CONTEXT.md](docs/CONTEXT.md) first.
2. Read [docs/MAP.md](docs/MAP.md) next.
3. Read ONE relevant domain doc from [docs/domains/](docs/domains/) only when the task touches it.

## How we work

- Claims about code must be checked, not guessed. Report checks, changed-file `git diff --stat`, and anything unverified.
- Service work does not change components, templates, or styles unless scoped.
- Docs are checked with `npm run docs:check`.

## Checks

Run `npm run docs:tree` and `npm run docs:check`. Rust tests: `cargo test --manifest-path src-tauri/Cargo.toml`. Frontend checks: `npx tsc --noEmit -p tsconfig.app.json` and `npx ng build --configuration development`. Python SDK and mock tests: `python -m unittest` from `sdk/python` (mock host entry: `python -m praide_mock`).

`docs/CONTEXT.md` wins when documents differ. Decisions are the owner's: if a behavior looks deliberate but is not documented, ask the owner and do not write it down as a decision.

Docs describe the code and are updated with each slice; then run `npm run docs:tree` and `npm run docs:check`.