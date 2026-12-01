# Praide

> A lean, high-performance, extensible desktop IDE built with **Tauri**, **Angular**, and **Monaco Editor**, for structured, deterministic AI-assisted development.

---

> [!NOTE]
> **Project Status: Active Development**
>
> The editor, integrated terminal, file explorer, Git tools, LSP bridge, settings, Rust code map, task/note/run/proposal services, and stdlib-only Python SDK are implemented. Search supports file-name and text queries plus text replacement; task, code, and command search modes are placeholders. Notifications provide info/error and progress-task notices. Run and step summaries are shown in the run view; patch review controls and a proposal inbox are not implemented. Workflow settings, trust review, and the missing-entry choice dialog are present. Real model-backed workflow and packaged-build behavior have not been verified.

---

## The Vision

Most AI coding tools retrieve context as a probabilistic black box and wrap it in a hardcoded chat interface. Praide takes a different approach:

> **The IDE provides Tasks, Notes, and a Living Code Map; the user programs the Agent in Python.**

Praide separates discovery from extraction. A code map gives the model structured symbol and reference information instead of dumping whole project files into every prompt. Tasks and contextual notes retain the work to be done and the decisions around it.

The IDE is an open host rather than a closed agent. Project, global, and bundled Python workflows communicate with Rust over JSON-RPC and use the first-class SDK to read tasks and notes, inspect run context, report progress, read selected project files, and propose work.

Praide is a native desktop application: Rust owns project data and process lifecycle; Angular provides the workspace UI and caches; Python workflows run as separate processes.

---

## Core Pillars

### 1. Structured Context

- Tree-sitter extracts Rust code symbols and computes body hashes for the Rust code map.
- Call and callee information supports structural code discovery.
- Tasks and notes keep plans, dependencies, acceptance criteria, and contextual links separate from prompts.
- The explorer, Monaco editor, LSP bridge, terminal, diagnostics, search, and Git tools provide the surrounding workbench.

### 2. Tasks, Notes, Runs, and Proposals

- Rust services own task, note, proposal, and run records.
- Task status transitions and revisions are enforced in Rust.
- Workflow runs execute Python separately and expose run context, steps, resume state, and finish results.
- Scripts may propose tasks or subtasks; scripts cannot create tasks directly or mark tasks complete.
- Proposal records and the proposal stores are implemented for task, batch, and subtask kinds.

### 3. Python Workflows and SDK

Each workflow scope has a single `main.py` entry: project
`.praide/workflows/main.py`, the global workflow under the platform config
directory, or Praide's bundled default at `sdk/python/workflows/main.py`. A
valid project workflow takes precedence; when a project workflow folder has
files but no `main.py`, Rust requires a source choice and remembers it for that
project; the full Angular choice flow is in progress. Project workflow trust is
reviewed in Settings, covers the whole folder, and is stored in app data rather
than the repository. Approved scripts run with the user's permissions.

The bundled default workflow reads task context and proposes edits through
patches, or proposes splitting a task. Scripts cannot write workspace files:
the patch review UI is in progress, and only the user-side apply/discard
operations can change workspace files. Task and subtask proposals remain
pending until a user accepts or rejects them; the proposal inbox UI is in
progress.

The stdlib-only SDK in `sdk/python/praide` communicates with Rust using
JSON-RPC 2.0. Stdout is reserved for RPC; Python `print()` output goes to
stderr and becomes run-log output. Its API v1 methods are:

`hello`, `run.context`, `run.finish`, `tasks.get`, `tasks.list`, `notes.get`,
`notes.for_task`, `models.list`, `models.complete`, `files.read`, `files.list`,
`patch.propose`, `step.start`, `step.finish`, `tasks.propose`,
`tasks.propose_batch`, `tasks.propose_subtasks`, and `proposals.list`.

The SDK raises `PraideError(code, message)` for RPC errors and exits when the
host closes stdin. A workflow that calls a model sends the task text, linked
notes and the project files it reads to the model provider you configured; a
local endpoint keeps data on your machine. Files such as `.env` and key files
are never readable by workflows.

### 4. Model and Provider Integration

Settings and model entries are managed in the Angular app. Rust owns API-key storage through the OS keyring and provides an OpenAI-compatible model broker to workflows. Model calls can use a provider you configure or a local endpoint.

---

## Architecture

```text
┌──────────────── Angular UI ─────────────────┐
│ Monaco  │  Explorer  │  Tasks/Notes  │  Runs │
│ Signals-based stores and caches             │
└───────────────────────┬─────────────────────┘
                        │ Tauri commands / events
┌───────────────────────▼─────────────────────┐
│             Rust core (Tauri)               │
│ project  │ task  │ note  │ proposal │ run    │
│ codemap  │ watcher │ LSP │ Git │ terminal   │
└───────────┬─────────────────────────────────┘
            │ JSON-RPC 2.0 over child stdin/stdout
┌───────────▼─────────────────────────────────┐
│  Python workflow process + praide SDK        │
│  trusted project workflow or global workflow│
└─────────────────────────────────────────────┘
```

**Desktop framework:** Tauri v2 / Rust  
**Frontend:** Angular standalone components and signals  
**Editor:** Monaco Editor  
**Language intelligence:** Rust Tree-sitter and LSP bridge  
**Agent runtime:** Python stdlib SDK and JSON-RPC 2.0  
**Icons:** `@ng-icons/lucide` and `@ng-icons/bootstrap-icons`

Recent projects are stored in the application data directory as a device-local history, not in the opened project folder. The workspace domain documents this behavior in `docs/domains/workspace.md`.

---

## Current Status and Roadmap

- [x] **Monaco Editor Core:** multi-tab editing, model lifecycle, syntax highlighting.
- [x] **Custom LSP Client:** process bridge, JSON-RPC, diagnostics, semantic tokens.
- [x] **IDE Shell:** explorer, terminal, output, file-name/text search and text replacement, Git tools, and workspace panels. Task/code/command search modes are placeholders (`src/app/feature/search/search.html:178-188`).
- [x] **Rust Code Map:** Tree-sitter extraction for Rust; additional grammars planned.
- [ ] **Code Map Panel:** planned.
- [x] **Reference Graph Engine:** lexical caller/callee graph (LSP call hierarchy resolution planned)
- [x] **Python runner and SDK (runs, steps, proposals):** services implemented.
- [x] **Bundled default workflow:** code implemented; real model/app trial unverified.
- [x] **Task and Note Management:** Rust services, stores, Angular facades, and task/note screens.
- [x] **Output panel:** Git and Language Server channels with level filter and per-channel clear; logs are in-memory (`src/app/feature/output/output.service.ts:1`).
- [x] **Language servers:** six registry entries, PATH detection, per-language choice, and managed installs into app data. The archive installer is configured for Windows rust-analyzer; npm and uv entries use their package managers.
- [x] **Run and step summaries:** run view renders outcomes, summaries, step results, patch summaries, and changed paths.
- [ ] **Patch review controls:** services support loading/apply/discard; run view displays patch summaries and paths without review controls.
- [ ] **Proposal inbox and planning view:** proposal services, decisions, and grouped notifications exist; no inbox screen.
- [x] **Workflow settings and trust UI:** settings screen and trust dialog exist; the missing-entry choice dialog exists.
- [ ] **TypeScript Code Map Grammar:** planned.
- [ ] **Model-call usage display:** planned.

---

## Getting Started

### Prerequisites

- Node.js (tested with Node 26.x; `node -v` returned `v26.1.0`)
- Stable Rust toolchain
- Tauri v2 platform prerequisites
- uv: Workflows run through uv, which installs the packages a workflow lists in
  its header into an isolated environment. Install uv first; Praide shows a
  clear message if it's missing.
- Optional, to install language servers from inside Praide: Node.js and npm (TypeScript and YAML enforce
  their registry minimum Node versions) and `uv` (the Python server). npm also installs Dockerfile and
  Pyright servers. The rust-analyzer archive installer is configured for Windows.

### Development

```bash
npm install
npm run tauri:dev
```

Rust tests:

```bash
cd src-tauri
cargo test
```

---

## Documentation
- [Module Map](docs/MAP.md)
- [Architecture](docs/architecture.md)
- [Context](docs/CONTEXT.md)
- [Frontend Core](docs/domains/frontend-core.md)
- [Codemap](docs/domains/codemap.md)
- [Editor](docs/domains/editor.md)
- [Explorer](docs/domains/explorer.md)
- [Git](docs/domains/git.md)
- [LSP](docs/domains/lsp.md)
- [Models and Settings](docs/domains/settings.md)
- [Model Broker](docs/domains/model.md)
- [Notes and Tasks](docs/domains/tasks-notes.md)
- [Notifications](docs/domains/notifications.md)
- [Output](docs/domains/output.md)
- [Patches](docs/domains/patches.md)
- [Proposals](docs/domains/proposals.md)
- [Runs](docs/domains/runs.md)
- [Terminal](docs/domains/terminal.md)
- [Workspace](docs/domains/workspace.md)

The module map links each domain to its code and documentation.
