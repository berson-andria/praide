import context
from praide import patch, run


def _safe_text(value):
    return value.replace("\r", " ").replace("\n", " ").strip()


def _patch_file_text(patch_record):
    return ", ".join(
        f"{item['path']} ({item['op']})"
        for item in patch_record.get("files", [])
        if isinstance(item, dict)
        and isinstance(item.get("path"), str)
        and isinstance(item.get("op"), str)
    )


def _decision_text(patch_record):
    if not patch_record.get("files"):
        return ""
    status = patch_record.get("status")
    if status == "applied":
        return "user decision: applied (kept)"
    if status == "discarded":
        return (
            "user decision: discarded (the user discarded it: its file changes "
            "were reverted and are no longer in the workspace)"
        )
    if status == "failed":
        result = patch_record.get("result") or {}
        reason = result.get("reason") or result.get("summary") or "reason not recorded"
        return "user decision: failed (" + _safe_text(str(reason)) + ")"
    return ""


def _compact_decision_text(patch_record):
    status = patch_record.get("status")
    if status == "applied":
        return "applied (kept)"
    if status == "discarded":
        return "discarded (changes reverted; not in workspace)"
    if status == "failed":
        result = patch_record.get("result") or {}
        reason = result.get("reason") or result.get("summary") or "reason not recorded"
        return "failed (reason: " + _safe_text(str(reason))[:80] + ")"
    return ""


def _patch_detail(patch_record):
    patch_input = patch_record.get("input") or {}
    parts = [
        f"Patch {patch_record.get('index')}",
        f"input: {patch_input.get('kind', 'unknown')}",
    ]
    decision = _decision_text(patch_record)
    if decision:
        parts.append(decision)
    feedback = patch_input.get("text")
    if isinstance(feedback, str) and feedback:
        parts.append(f"feedback: {_safe_text(feedback)[:context.FEEDBACK_DIGEST_CHARS]}")
    result = patch_record.get("result") or {}
    if result:
        result_text = str(result.get("outcome", "unknown"))
        if isinstance(result.get("summary"), str):
            result_text += ": " + _safe_text(result["summary"])
        parts.append("result: " + result_text)
    files_text = _patch_file_text(patch_record)
    if files_text:
        parts.append("files: " + files_text)
    step_text = []
    for step in patch_record.get("steps", []):
        if not isinstance(step, dict):
            continue
        outcome = (step.get("result") or {}).get("outcome")
        if isinstance(outcome, str):
            step_text.append(f"{step.get('subtaskId', 'step')}: {outcome}")
    if step_text:
        parts.append("steps: " + ", ".join(step_text))
    return " | ".join(parts)


def _patch_compact(patch_record):
    patch_input = patch_record.get("input") or {}
    result = patch_record.get("result") or {}
    outcome = result.get("outcome", "unknown")
    summary = result.get("summary")
    files_text = _patch_file_text(patch_record)
    steps = [
        str((step.get("result") or {}).get("outcome", ""))
        for step in patch_record.get("steps", [])
        if isinstance(step, dict) and step.get("result")
    ]
    decision = _compact_decision_text(patch_record)
    if decision:
        fields = [f"Patch {patch_record.get('index')}: {decision}"]
    else:
        fields = [
            f"Patch {patch_record.get('index')} ({patch_input.get('kind', 'unknown')}): {outcome}"
        ]
    feedback = patch_input.get("text")
    if isinstance(feedback, str) and feedback:
        fields.append(
            "feedback: "
            + _safe_text(feedback)[: context.FEEDBACK_DIGEST_CHARS]
        )
    if isinstance(summary, str) and summary:
        fields.append(_safe_text(summary))
    if files_text:
        fields.append(files_text)
    if steps:
        fields.append("steps " + ",".join(steps))
    return " | ".join(fields)


def _fit_lines(lines, budget):
    if not lines or budget <= 0:
        return []
    per_line = max(1, (budget - len(lines) + 1) // len(lines))
    fitted = [line[:per_line] for line in lines]
    while sum(map(len, fitted)) + len(fitted) - 1 > budget:
        index = next(
            (i for i in range(len(fitted)) if len(fitted[i]) > 1),
            None,
        )
        if index is None:
            return fitted
        fitted[index] = fitted[index][:-1]
    return fitted


def _stored_summary(lines, limit):
    if not lines or limit <= 0:
        return ""
    if len("\n".join(lines)) <= limit:
        return "\n".join(lines)

    omitted = 1
    while True:
        marker = f"Earlier summary lines omitted: {omitted}."
        budget = max(0, limit - len(marker) - 1)
        retained = []
        used = 0
        for line in reversed(lines):
            extra = len(line) + (1 if retained else 0)
            if used + extra > budget:
                break
            retained.append(line)
            used += extra
        if not retained and budget:
            retained = [lines[-1][:budget]]
        next_omitted = len(lines) - len(retained)
        if next_omitted == omitted:
            return "\n".join([marker, *reversed(retained)])
        omitted = next_omitted


def _history_text(summary_text, patches, limit):
    compact = [_patch_compact(item) for item in patches]
    compact_budget = limit if len(compact) < 2 else limit // 2
    compact = _fit_lines(compact, compact_budget)
    detailed = compact[:]
    remaining = max(0, limit - sum(map(len, detailed)) - max(0, len(detailed) - 1))
    for index in range(len(patches) - 1, -1, -1):
        detail = _patch_detail(patches[index])
        delta = len(detail) - len(detailed[index])
        if delta <= remaining:
            detailed[index] = detail
            remaining -= delta
    old_lines = summary_text.splitlines() if isinstance(summary_text, str) else []
    old_lines = _fit_lines(old_lines, max(0, remaining - bool(detailed)))
    rows = old_lines + detailed
    return "\n".join(rows)


def _history_for_patch(run_context):
    patch_info = run_context.get("patch") or {}
    patch_index = patch_info.get("index", 1)
    if not isinstance(patch_index, int) or patch_index <= 1:
        return {"summary": "", "patches": [], "text": ""}

    summary = run_context.get("summary") or {}
    summary_text = summary.get("text", "") if isinstance(summary, dict) else ""
    if not isinstance(summary_text, str):
        summary_text = ""
    after = summary.get("upToPatch", 0) if isinstance(summary, dict) else 0
    patches = []
    while True:
        page = run.patches(after=after, limit=50)
        page_patches = page.get("patches", [])
        patches.extend(page_patches)
        if not page.get("more") or not page_patches:
            break
        after = page_patches[-1]["index"]

    prompt_summary = summary_text
    full_text = "\n".join(
        [summary_text, *(_patch_detail(item) for item in patches)]
    ).strip()
    if len(full_text) > context.HISTORY_CHARS:
        summary_lines = (
            summary_text.splitlines() if isinstance(summary_text, str) else []
        )
        compact_lines = [*summary_lines, *(_patch_compact(item) for item in patches)]
        deterministic_summary = _stored_summary(
            compact_lines, context.HISTORY_CHARS
        )
        run.set_summary(deterministic_summary, up_to_patch=patch_index - 1)
    return {
        "summary": prompt_summary,
        "patches": patches,
        "text": _history_text(prompt_summary, patches, context.HISTORY_CHARS),
    }


def _recent_patch_paths(
    patch_index, kind, history_patches, task, task_notes, attachment_paths
):
    if kind != "feedback" and not (kind == "task" and patch_index > 1):
        return []
    prior = list(history_patches)
    if len(prior) < 2:
        page = run.patches(after=max(0, patch_index - 3), limit=2)
        prior = page.get("patches") or prior
    paths = []
    excluded = {context.path_key(path) for path in attachment_paths}
    for anchor in task.get("anchors") or []:
        if isinstance(anchor, dict) and isinstance(anchor.get("path"), str):
            excluded.add(context.path_key(anchor["path"]))
    for note in task_notes:
        if not isinstance(note, dict):
            continue
        for anchor in note.get("anchors", []):
            if isinstance(anchor, dict) and isinstance(anchor.get("path"), str):
                excluded.add(context.path_key(anchor["path"]))
    for patch_record in reversed(prior[-2:]):
        for file in patch_record.get("files", []):
            if not isinstance(file, dict) or not isinstance(file.get("path"), str):
                continue
            path = file["path"]
            key = context.path_key(path)
            if context.is_safe_project_path(path) and key not in excluded:
                paths.append(path)
                excluded.add(key)
    return context.unique_paths(paths)[:6]


def _read_attachments(collector, paths):
    records = []
    notes = []
    used = 0
    for path in context.unique_paths(paths):
        key = context.path_key(path)
        if not context.is_safe_project_path(path):
            notes.append(f"Attachment unavailable: {path}")
            continue
        allowance = min(
            context.ATTACHMENT_CHARS_EACH,
            context.ATTACHMENT_CHARS_TOTAL - used,
        )
        if allowance <= 0:
            notes.append(f"Attachment omitted (total attachment limit): {path}")
            continue
        record = collector.read(path, allowance)
        if record is None:
            reason = collector.errors.get(key, "unavailable")
            notes.append(f"Attachment unavailable ({reason}): {path}")
            continue
        text = record.get("text", "")
        if record.get("truncated") or len(text) > allowance:
            notes.append(f"Attachment omitted (too large): {path}")
            continue
        records.append({"path": path, "text": text})
        used += len(text)
    return records, notes


def _limited_attachments(records, notes, each_limit, total_limit, content_budget=None):
    limited = []
    omitted = list(notes)
    available = total_limit if content_budget is None else min(total_limit, content_budget)
    used = 0
    for record in records:
        text = record["text"]
        remaining = min(each_limit, available - used)
        if remaining <= 0 or len(text) > remaining:
            omitted.append(
                f"Attachment omitted (too large for current context): {record['path']}"
            )
            continue
        limited.append(record)
        used += len(text)
    return limited, omitted


def _attachment_cost(records, notes):
    if not records and not notes:
        return 0
    return len("Feedback attachments:\n") + sum(
        len(f"--- FILE {item['path']} ---\n{item['text']}") for item in records
    ) + sum(map(len, notes)) + max(0, len(records) + len(notes) - 1) * 2


def _attachment_overhead(records, notes):
    if not records and not notes:
        return 0
    return len("Feedback attachments:\n") + sum(
        len(f"--- FILE {item['path']} ---\n") for item in records
    ) + sum(map(len, notes)) + max(0, len(records) + len(notes) - 1) * 2


def _available_file_chars(budget_chars, history, feedback, attachments, notes):
    reserved = len("Earlier conversation:\n") + len(history) if history else 0
    if feedback is not None:
        reserved += len("Feedback (the user's instruction, verbatim):\n") + len(feedback)
    reserved += _attachment_cost(attachments, notes)
    return max(0, budget_chars - reserved)


def _resumed_steps_text(run_context, task):
    patch_info = run_context.get("patch") or {}
    if not patch_info.get("resumed"):
        return ""
    titles = {
        item.get("id"): item.get("title", item.get("id"))
        for item in task.get("subTasks", []) or []
        if isinstance(item, dict) and isinstance(item.get("id"), str)
    }
    lines = []
    for step in patch_info.get("steps", []):
        if not isinstance(step, dict) or not isinstance(step.get("result"), dict):
            continue
        subtask_id = step.get("subtaskId", "step")
        title = titles.get(subtask_id, subtask_id)
        outcome = step["result"].get("outcome", "unknown")
        files = ", ".join(
            f"{item['path']} ({item['op']})"
            for item in step.get("files", [])
            if isinstance(item, dict)
            and isinstance(item.get("path"), str)
            and isinstance(item.get("op"), str)
        )
        lines.append(
            f"- {title}: {outcome}; files: {files or '(none)'}"
        )
    if not lines:
        return ""
    return (
        "Finished steps on this resumed patch (the workspace already contains "
        "their changes):\n" + "\n".join(lines)
    )


def _thinking(text):
    text = str(text).strip()
    if text:
        patch.thinking(text[: context.THINKING_CALL_CHARS])
