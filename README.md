# Praide

> A lean, high-performance, extensible desktop IDE built with **Tauri**, **Angular**, and **Monaco Editor**, for structured, deterministic AI-assisted development.

---

> [!NOTE]
> **Preview release — not stable**
>
> Praide is a preview release, not a stable release. It has been tested on
> Windows only; macOS and Linux are untested. Run, workflows, trust review,
> the choice dialog, proposals, and patches are outside the supported release
> surface yet and will be redesigned. The editor, integrated terminal, file
> explorer, Git tools, LSP bridge, settings, Rust code map, task/note/run/
> proposal services, and Python SDK are implemented. Search
> supports file-name and text queries plus text replacement; task, code, and
> command search modes are placeholders. Patch review controls and a proposal
> inbox are not implemented.

---

### Why Praide?

Most developers do not need to write a coding agent from scratch. For coding conventions, repository guidance, and many routine tasks, `AGENTS.md` and an existing IDE agent are the simpler choice. Even more advanced workflows may be possible with an IDE's hooks, commands, or extensions.

Praide is aimed at a different friction: **what if you want to change the agent's execution system, not just its instructions?** A prompt can ask an agent to plan, test, or recover from failure. A programmable harness can define when those stages run, how state moves between them, and which checks must pass before work proceeds.

**Start with a useful workflow. Copy it. Change the harness to fit the way you build.**

Praide is being developed as an IDE and host for programmable coding workflows, rather than another one-size-fits-all coding agent. The goal is to let developers adopt an existing workflow first and customize orchestration only when they actually need to. This direction is under development; the experience described below is a target, not a claim about the current preview.

### Planned Default Experience: From Idea to Verified Code

The proposed bundled workflow combines complementary parts of two existing methodologies:

1. **Brainstorm with BMAD:** explore the problem, user needs, constraints, and possible approaches.
2. **Plan with BMAD:** produce requirements, architectural decisions, acceptance criteria, and a structured plan.
3. **Hand off explicitly:** translate the planning artifacts into an execution contract while preserving decisions, dependencies, and acceptance criteria.
4. **Execute with GSD (Get Shit Done):** break the plan into actionable work, implement, track progress, and verify outcomes.
5. **Adapt the harness:** copy the bundled workflow into a project and modify stages, model choices, context retrieval, review gates, or recovery behavior.

The intent is **not** to stack two complete methodologies and duplicate their planning. BMAD owns discovery and high-level planning; GSD owns task execution and verification. The handoff needs a clear, inspectable format.

**Status:** This BMAD-to-GSD workflow is a proposed direction and is **not implemented or validated in the current preview**. Integration details, compatibility, licensing, and the actual developer experience still need to be evaluated. The existing bundled default workflow is a separate, preliminary implementation.

### The Vision

**The IDE provides structured context and host services; developers can program the agent harness in Python.**

Praide separates discovery from extraction. A code map provides structured symbol and reference information instead of relying only on whole-file prompts. Tasks and contextual notes retain the work to be done and the decisions around it.

The IDE is intended as an open host rather than a closed agent. Project, global, and bundled Python workflows communicate with Rust over JSON-RPC through an SDK. The longer-term product goal is a low-friction path from using a bundled workflow to inspecting, copying, and adapting its orchestration.

This is not a claim that programmable workflows always outperform conventional agents. The hypothesis is that they become valuable when developers need enforceable stages, specialized tools, deliberate context policies, or experiment-friendly orchestration. We intend to evaluate task success, acceptance-criteria coverage, time, token use, and manual interventions against a conventional IDE agent baseline.

**Preview release, not stable:** Windows is the only tested platform; macOS and Linux are untested. Runs, workflows, trust review, the choice dialog, proposals, and patches are outside the supported release surface and will be redesigned. The editor, terminal, explorer, Git tools, LSP bridge, settings, code-map services, task/note/run/proposal services, and Python SDK have implementations, but that does not mean the proposed end-to-end experience is ready. Patch review controls and a proposal inbox are not implemented. The app contacts GitHub at launch to check for updates.

Praide is a native desktop application: Rust owns records and host services; Angular owns UI state, settings, and lightweight workspace file operations; Python workflows communicate with Rust over JSON-RPC.

## Core Pillars

### 1. Structured Context

- Tree-sitter extracts Rust code symbols and computes body hashes for the Rust code map.
- Call and callee information supports structural code discovery.
- Tasks and notes keep plans, dependencies, acceptance criteria, and contextual links separate from prompts.
- The explorer, Monaco editor, LSP bridge, terminal, diagnostics, search, Git tools, and navigation history provide the surrounding workbench.

### 2. Tasks, Notes, Runs, and Proposals

- Rust services own task, note, proposal, run, and patch records.
- Task status transitions and revisions are enforced in Rust.
- Workflow runs execute Python separately and expose run context, steps, resume state, and finish results.
- Same-project exclusion uses one OS lock per project in app data; focus uses a request file and acknowledgment.
- Git, askpass, and PTY logic live in their own Rust services; commands validate and delegate.
- Scripts may propose tasks or subtasks; scripts cannot create tasks directly or mark tasks complete.
- Proposal records and the proposal stores are implemented for task, batch, and subtask kinds.

### 3. Python Workflows and SDK

Each workflow scope has a single `main.py` entry: project
`.praide/workflows/main.py`, the global workflow under the platform config
directory, or Praide's bundled default at `sdk/python/workflows/main.py`. A
valid project workflow takes precedence unless you choose another source for the project; when a project workflow folder has
files but no `main.py`, Rust requires a source choice and remembers it for that
project. The choice dialog is present but incomplete. Project workflow trust is
reviewed in Settings, covers the whole folder, and is stored in app data rather
than the repository. Approved scripts run with the user's permissions.

The bundled default workflow reads task context and proposes edits through
patches, or proposes splitting a task. Scripts cannot write workspace files;
only user-side apply/discard operations can change workspace files. Task and
subtask proposals remain pending until a user accepts or rejects them. Patch
review controls and the proposal inbox are not implemented.

The stdlib-only SDK in `sdk/python/praide` communicates with Rust using
JSON-RPC 2.0. Stdout is reserved for RPC; Python `print()` output goes to
stderr and becomes run-log output. Current SDK methods (subject to change):

See the [Python SDK guide](sdk/python/README.md) for workflow-author
documentation and the method reference. The `praide_mock` package provides a
host approximation for testing workflows without the app; it is not bundled.

`hello`, `run.context`, `run.finish`, `tasks.get`, `tasks.list`, `notes.get`,
`notes.for_task`, `models.list`, `models.complete`, `files.read`, `files.list`,
`run.patches`, `run.set_summary`, `patch.thinking`, `patch.propose`, `step.start`, `step.finish`, `tasks.propose`,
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
│ UI state, tab/editor navigation history     │
│ Settings and lightweight workspace file ops│
└───────────────────────┬─────────────────────┘
                        │ Tauri commands / events / fs plugin
┌───────────────────────▼─────────────────────┐
│             Rust core (Tauri)               │
│ Praide records: task, note, proposal, run,  │
│ patch; Git, askpass, LSP, PTY, search,      │
│ watcher, codemap, and model broker         │
│ one app-data OS lock per project; local    │
│ project, watcher, codemap, and run state   │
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
Rust retains missing folders in history; the frontend hides them. Same-project
exclusion uses one app-data OS lock per project. Focus uses a request file and
acknowledgment, with no socket, listening port, or new crate. ProjectState,
watchers, codemap state, and run state remain process-local. Git, askpass, and
PTY process logic lives in dedicated Rust services; commands validate and
delegate. Navigation history tracks tabs and editor cursor positions.

---

## Current Status and Roadmap

- [x] **Monaco Editor Core:** multi-tab editing, model lifecycle, syntax highlighting.
- [x] **Custom LSP Client:** process bridge, JSON-RPC, diagnostics, semantic tokens.
- [x] **IDE Shell:** explorer, terminal, output, file-name/text search and text replacement, Git tools, workspace panels, same-project exclusion, and back/forward navigation history. Task/code/command search modes are placeholders (`src/app/feature/search/search.html:178-188`).
- [x] **Rust Code Map:** Tree-sitter extraction for Rust, TypeScript, TSX, JavaScript, and Python; parsers are installed on demand.
- [ ] **Code Map Panel:** not present; planned.
- [x] **Reference Graph Engine:** lexical caller/callee graph; LSP call hierarchy resolution remains a gap.
- [x] **Python runner and SDK (runs, steps, proposals):** services implemented; outside the supported release surface pending redesign.
- [x] **Bundled default workflow:** code implemented; real model/app trial unverified.
- [x] **Task and Note Management:** Rust services, stores, Angular facades, and task/note screens.
- [x] **Output panel:** Git and Language Server channels with level filter and per-channel clear; logs are in-memory (`src/app/feature/output/output.service.ts:1`).
- [x] **Language servers:** six registry entries, PATH detection, per-language choice, and managed installs into app data. The archive installer is configured for Windows rust-analyzer; npm and uv entries use their package managers.
- [x] **Run and step summaries:** run view renders outcomes, summaries, step results, patch summaries, and changed paths.
- [ ] **Patch review controls:** patch records and apply/discard services exist; review controls are outside the supported release surface pending redesign.
- [ ] **Proposal inbox and planning view:** proposal services, decisions, and grouped notifications exist; no inbox screen.
- [x] **Git, askpass, and PTY services:** Rust services own process logic; commands delegate.
- [x] **Workflow settings and trust UI:** settings screen and trust dialog exist; the missing-entry choice dialog is incomplete and outside the supported release surface.
- [ ] **Model-call usage display:** planned.
- [ ] **Remaining domain gaps:** chat-tab persistence; project-history privacy controls; LSP install cancellation/exit handling; model settings and diagnostics; notification limits/restoration; terminal error handling; bundled planning workflow; and domain-listed logic-layer cleanup.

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
- [Python SDK API](sdk/python/README.md)
- [Python SDK mock host](sdk/python/README.md)
- [Architecture](docs/architecture.md)
- [Context](docs/CONTEXT.md)
- [Frontend Core](docs/domains/frontend-core.md)
- [Codemap](docs/domains/codemap.md)
- [Editor](docs/domains/editor.md)
- [Explorer](docs/domains/explorer.md)
- [Nodes](docs/domains/nodes.md)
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
- [Search](docs/domains/search.md)
- [Tabs](docs/domains/tabs.md)
- [Terminal](docs/domains/terminal.md)
- [Watcher and Filesystem](docs/domains/watcher-fs.md)
- [Workspace](docs/domains/workspace.md)

The module map links each domain to its code and documentation.

## License

The Praide app is source-available under the
[PolyForm Perimeter License 1.0.1](LICENSE): you may use, modify and
redistribute it, including at work, but not to provide a product that competes
with it. It is not an open source license.

The Python SDK in [`sdk/python/`](sdk/python/) (`praide-sdk` on PyPI, including
the `praide_mock` test host) is under the [MIT License](sdk/python/LICENSE).

Third-party dependency notices are in
[`THIRD_PARTY_NOTICES.md`](THIRD_PARTY_NOTICES.md).
