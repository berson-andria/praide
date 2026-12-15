# Mock host fidelity

The mock approximates the app host. Rust remains authoritative and behavior can differ.

| rule | mock location | host file:line |
|---|---|---|
| UTF-8 JSON-RPC line framing | `MockHost.run`, `handle_line` | `src-tauri/src/services/runs/rpc.rs:88-119` |
| 1 MiB request line limit and discard | `MockHost.run` | `src-tauri/src/services/runs/rpc.rs:88-119` |
| malformed JSON parse error | `handle_line` | `src-tauri/src/services/runs/rpc.rs:129-145` |
| invalid request envelope | `handle_line` | `src-tauri/src/services/runs/rpc.rs:129-155` |
| exactly 18 dispatch methods and unknown method | `ALLOW`, `_dispatch` | `src-tauri/src/services/runs/rpc.rs:195-390` |
| strict method parameter fields | `_dispatch.fields` | `src-tauri/src/services/runs/rpc.rs:24-70, 687-722` |
| anchors accept unknown fields | fixture passthrough | `src-tauri/src/types/task.rs:11-20` |
| no-parameter calls require `{}` | `NO_PARAMS`, `_dispatch` | `src-tauri/src/services/runs/rpc.rs:716-722` |
| hello version and pre-hello behavior | `_dispatch` | `src-tauri/src/services/runs/rpc.rs:687-700` |
| domain errors use -32000/data | `handle_line` | `src-tauri/src/services/runs/rpc.rs:795-806` |
| run context and resume statuses | `_dispatch` | `src-tauri/src/services/runs/rpc.rs:247-286` |
| task get/list | `_dispatch` | `src-tauri/src/services/runs/rpc.rs:320-334` |
| note get/for_task with dangling link skip | `_dispatch` | `src-tauri/src/services/runs/rpc.rs:360-379` |
| model listing fields | `_dispatch` | `src-tauri/src/services/models/mod.rs:90-108` |
| read confinement and Windows names | `_file` | `src-tauri/src/services/runs/files.rs:130-248` |
| read denied names | `_file` | `src-tauri/src/services/runs/files.rs:20-25, 154-183` |
| read binary/size and truncation | `_dispatch` | `src-tauri/src/services/runs/files.rs:27-29, 269-308` |
| list cap, hidden denied paths | `_dispatch` | `src-tauri/src/services/runs/files.rs:31, 320-365` |
| model message and option validation | `_dispatch` | `src-tauri/src/services/runs/rpc.rs:175-190; src-tauri/src/services/models/mod.rs:773-810` |
| model context limit | `_dispatch` | `src-tauri/src/services/models/mod.rs:616-656` |
| no default / unknown model errors | `_dispatch` | `src-tauri/src/services/models/mod.rs:625-638` |
| canned completion shape | `_dispatch` | `src-tauri/src/services/runs/rpc.rs:198-225` |
| proposal field/size/count validation | `_dispatch` | `src-tauri/src/services/proposal_service.rs:20-25, 1242-1388` |
| proposal title/text/subtask limits | `_dispatch` | `src-tauri/src/services/proposal_service.rs:43-61, 1198-1238` |
| batch keys and dependsOnKey | `_dispatch` | `src-tauri/src/services/proposal_service.rs:1276-1309` |
| patch edit/path/count limits | `_dispatch` | `src-tauri/src/services/runs/files.rs:32-35, 430-545` |
| patch staged write/replace exact match and sequential line insert/replace_lines guards, endings, and validation | `_dispatch`, `_apply_line_edit` | `src-tauri/src/services/runs/files.rs:430-520` |
| patch recorded without disk write | `_dispatch` | `src-tauri/src/services/runs/files.rs:430-545` |
| step outcomes and validations | `_dispatch` | `src-tauri/src/services/runs/rpc.rs:452-590` |
| run finish outcomes and one-time finish | `_dispatch` | `src-tauri/src/services/runs/rpc.rs:724-766, 380-388` |
| run finish summary/reason strings have no length limit (step.finish does) | `_dispatch` | `src-tauri/src/services/runs/rpc.rs:452-504, 724-766` |
| subprocess environment and uv invocation | `MockHost.run` | `src-tauri/src/services/runs/mod.rs:212-244` |
| finish/exit outcome rule | `MockHost.run` | `src-tauri/src/services/runs/mod.rs:1756-1790` |

## Known differences

- No task status machine beyond in-memory subtask step statuses.
- No project workflow trust or SHA approval.
- No model network call; completions consume supplied canned responses.
- No user cancellation; only the timeout kills the child.
- Patch and proposal ids are generated locally and are not persisted.
- File errors and some validation messages are approximations; platform-specific filesystem behavior may differ.
- The mock keeps fixtures and run state in memory and does not reproduce Rust serialization, event delivery, or persistence failures.
