# /// script
# requires-python = ">=3.10"
# dependencies = []
# ///
# title: Implement a task with reviewed patches
# description: Explore project files and propose minimal task changes for review.

import context
import history as conversation_history
import parse
import prompts
from praide import PraideError, models, notes, patch, run, tasks


class UnitFailure(Exception):
    pass


def _failure_reason(error):
    code = getattr(error, "code", None)
    message = getattr(error, "message", str(error))
    if code == "ModelUnavailable":
        return f"Model unavailable: {message}"
    if code == "ModelError":
        return f"Model error: {message}"
    if code == "ContextTooLarge":
        return f"Model context is too large: {message}"
    if code:
        return f"{code}: {message}"
    return message


def _log(message):
    for line in str(message).splitlines() or [""]:
        print(line[:200])


def _default_model(model_list):
    if not isinstance(model_list, list):
        return None
    return next(
        (
            model
            for model in model_list
            if isinstance(model, dict)
            and model.get("default") is True
            and isinstance(model.get("id"), str)
        ),
        None,
    )


def _unit_text(task, unit):
    return "\n".join(
        value
        for value in (
            task.get("title"),
            task.get("description"),
            task.get("acceptanceCriteria"),
            unit.get("title"),
            unit.get("description"),
        )
        if isinstance(value, str) and value
    )


def _seed_paths(task, unit, task_notes, extra_paths=()):
    paths = []
    for anchor in task.get("anchors") or []:
        if isinstance(anchor, dict) and isinstance(anchor.get("path"), str):
            paths.append(anchor["path"])
    note_text = []
    for note in task_notes:
        if not isinstance(note, dict):
            continue
        content = note.get("content")
        if isinstance(content, str):
            note_text.append(content)
        for anchor in note.get("anchors", []):
            if isinstance(anchor, dict) and isinstance(anchor.get("path"), str):
                paths.append(anchor["path"])
    texts = [_unit_text(task, unit), *note_text]
    paths.extend(context.paths_in_text(text) for text in texts)
    paths.append(list(extra_paths))
    flattened = []
    for item in paths:
        if isinstance(item, list):
            flattened.extend(item)
        else:
            flattened.append(item)
    return context.unique_paths(flattened), note_text


def _fit_records(records, paths, budget_chars):
    fitted = {}
    remaining = max(0, budget_chars)
    candidates = []
    for path in context.unique_paths(paths):
        record = records.get(path)
        if record is None:
            record = next(
                (
                    value
                    for value in records.values()
                    if context.path_key(value["path"]) == context.path_key(path)
                ),
                None,
            )
        if record is not None:
            candidates.append(record)
    for index, record in enumerate(candidates):
        if remaining <= 0:
            break
        allowance = max(1, remaining // (len(candidates) - index))
        text = record["text"][:allowance]
        fitted[record["path"]] = {
            **record,
            "text": text,
            "truncated": bool(record.get("truncated")) or len(text) < len(record["text"]),
        }
        remaining = max(0, remaining - len(text))
    return fitted


def _repair_records(collector, records, paths, budget_chars):
    unique = [
        path
        for path in context.unique_paths(paths)
        if context.is_safe_project_path(path)
    ]
    for index, path in enumerate(unique):
        key = context.path_key(path)
        record = collector.records.get(key)
        if record is None and key not in collector.attempted and budget_chars > 0:
            allowance = max(1, budget_chars // max(1, len(unique) - index))
            record = collector.read(path, allowance)
        if record is not None:
            records[record["path"]] = record
    return _fit_records(records, unique, budget_chars)


def _complete(model, model_id, messages, limit, context_limit, what):
    try:
        return context.complete_with_limit(
            lambda tokens: model.complete(
                messages, model=model_id, max_tokens=tokens, json=False
            ),
            limit,
            context_limit,
            on_retry=lambda old, new: conversation_history._thinking(
                f"Model stopped at the output limit ({old} tokens); "
                f"retrying {what} with {new} tokens"
            ),
        )
    except context.OutputLimitError as error:
        raise UnitFailure(str(error)) from error


def _explore_optional(*args, **kwargs):
    # File selection only adds files to the ones already selected, so a failure
    # here must not fail the run.
    try:
        return _explore(*args, **kwargs)
    except UnitFailure as error:
        conversation_history._thinking(
            "File selection failed; continuing with the files already selected: "
            + str(error)[:200]
        )
        return []


def _explore(
    extra_model,
    model_id,
    max_tokens,
    task,
    unit,
    notes_text,
    seeds,
    listing,
    history="",
    feedback=None,
    attachments=(),
    attachment_notes=(),
    resumed_steps="",
    task_changed=False,
    context_limit=16_000,
):
    repair_error = None
    previous = None
    for attempt in range(3):
        messages = prompts.explore_messages(
            task,
            unit,
            notes_text,
            [record["path"] for record in seeds.values()],
            listing,
            repair_error=repair_error,
            previous=previous,
            history=history,
            feedback=feedback,
            attachments=attachments,
            attachment_notes=attachment_notes,
            resumed_steps=resumed_steps,
            task_changed=task_changed,
        )
        response = _complete(
            extra_model,
            model_id,
            messages,
            max_tokens,
            context_limit,
            "file selection",
        )
        previous = response.text
        try:
            value = parse.first_json_object(response.text)
            if not isinstance(value, dict) or not isinstance(value.get("files"), list):
                raise TypeError("response must be a JSON object with a files list")
            return context.unique_paths(
                path
                for path in value["files"][:6]
                if isinstance(path, str) and context.is_safe_project_path(path)
            )[:6]
        except (TypeError, ValueError) as error:
            repair_error = f"Invalid explore response: {error}"
            conversation_history._thinking("Validation repair: " + repair_error)
            if attempt == 2:
                raise UnitFailure(repair_error) from error
    raise UnitFailure(repair_error or "Could not read explore response")


def _action(value, has_subtasks):
    if not isinstance(value, dict):
        raise UnitFailure("Model response must be a JSON object")
    action = value.get("action")
    if not isinstance(value.get("summary"), str):
        raise UnitFailure("Model response must include a string summary")
    if action == "cannot":
        if not isinstance(value.get("reason"), str) or not value["reason"]:
            raise UnitFailure("Cannot response must include a reason")
        return value
    if action == "split":
        if has_subtasks:
            raise UnitFailure(
                "A split can only be proposed for a task without subtasks"
            )
        items = value.get("subtasks")
        if not isinstance(items, list) or not 2 <= len(items) <= 8:
            raise UnitFailure("Split response must contain 2 to 8 subtasks")
        if any(
            not isinstance(item, dict)
            or not isinstance(item.get("title"), str)
            or not item["title"]
            or not isinstance(item.get("description", ""), str)
            for item in items
        ):
            raise UnitFailure(
                "Each proposed subtask needs a title and string description"
            )
        return value
    if action != "edit":
        raise UnitFailure(f"Unsupported model action: {action}")
    edits = value.get("edits")
    if not isinstance(edits, list) or not edits:
        raise UnitFailure("Edit response must contain at least one edit")
    for edit in edits:
        if not isinstance(edit, dict) or not isinstance(edit.get("path"), str):
            raise UnitFailure("Each edit must include a project-relative path")
        if not context.is_safe_project_path(edit["path"]):
            raise UnitFailure(f"Edit path is not allowed: {edit['path']}")
        if edit.get("op") == "replace":
            if not all(isinstance(edit.get(key), str) for key in ("search", "replace")):
                raise UnitFailure("Replace edits need string search and replace values")
        elif edit.get("op") == "write":
            if not isinstance(edit.get("content"), str):
                raise UnitFailure("Write edits need string content")
        else:
            raise UnitFailure(f"Unsupported edit operation: {edit.get('op')}")
    return value


def _process_unit(
    model,
    model_id,
    task,
    unit,
    task_notes,
    has_subtasks,
    budget,
    collector,
    history_state,
    feedback,
    attachment_records,
    attachment_notes,
    attachment_paths,
    prior_paths,
    task_changed,
    resumed_steps,
):
    feedback_cost = (
        len("Feedback (the user's instruction, verbatim):\n") + len(feedback)
        if feedback is not None
        else 0
    )
    initial_history_limit = min(
        context.HISTORY_CHARS,
        max(0, budget["file_chars"] - feedback_cost),
    )
    history_text = conversation_history._history_text(
        history_state["summary"], history_state["patches"], initial_history_limit
    )
    seeds, notes_text = _seed_paths(
        task, unit, task_notes, [*attachment_paths, *prior_paths]
    )
    attachment_budget = max(
        0,
        budget["file_chars"]
        - feedback_cost
        - (len("Earlier conversation:\n") + len(history_text) if history_text else 0)
        - conversation_history._attachment_overhead(attachment_records, attachment_notes),
    )
    attachments, visible_attachment_notes = conversation_history._limited_attachments(
        attachment_records,
        attachment_notes,
        context.ATTACHMENT_CHARS_EACH,
        context.ATTACHMENT_CHARS_TOTAL,
        content_budget=attachment_budget,
    )
    available_file_chars = conversation_history._available_file_chars(
        budget["file_chars"], history_text, feedback, attachments, visible_attachment_notes
    )
    attachment_keys = {context.path_key(path) for path in attachment_paths}
    seed_paths = [path for path in seeds if context.path_key(path) not in attachment_keys]
    seed_result = collector.read_paths(seed_paths, available_file_chars // 2)
    exploration_seeds = dict(seed_result["files"])
    for path in attachment_paths:
        if context.is_safe_project_path(path):
            exploration_seeds.setdefault(path, {"path": path})
    listing = context.project_listing()
    context_retried = False
    try:
        extra_paths = _explore_optional(
            model,
            model_id,
            budget.get("explore_max_tokens", budget["max_tokens"]),
            task,
            unit,
            notes_text,
            exploration_seeds,
            listing,
            history=history_text,
            feedback=feedback,
            attachments=attachments,
            attachment_notes=visible_attachment_notes,
            resumed_steps=resumed_steps,
            task_changed=task_changed,
            context_limit=budget.get("context_limit", 16_000),
        )
    except PraideError as error:
        if error.code != "ContextTooLarge":
            raise
        context_retried = True
        reduced_input_budget = budget["file_chars"] // 2
        history_limit = min(
            context.HISTORY_CHARS // 2,
            max(0, reduced_input_budget - feedback_cost),
        )
        history_text = conversation_history._history_text(
            history_state["summary"],
            history_state["patches"],
            history_limit,
        )
        attachment_budget = max(
            0,
            reduced_input_budget
            - feedback_cost
            - (len("Earlier conversation:\n") + len(history_text) if history_text else 0)
            - conversation_history._attachment_overhead(attachment_records, attachment_notes),
        )
        attachments, visible_attachment_notes = conversation_history._limited_attachments(
            attachment_records,
            attachment_notes,
            context.ATTACHMENT_CHARS_EACH // 2,
            context.ATTACHMENT_CHARS_TOTAL // 2,
            content_budget=attachment_budget,
        )
        available_file_chars = conversation_history._available_file_chars(
            reduced_input_budget,
            history_text,
            feedback,
            attachments,
            visible_attachment_notes,
        )
        extra_paths = _explore_optional(
            model,
            model_id,
            budget.get("explore_max_tokens", budget["max_tokens"]),
            task,
            unit,
            notes_text,
            exploration_seeds,
            listing,
            history=history_text,
            feedback=feedback,
            attachments=attachments,
            attachment_notes=visible_attachment_notes,
            resumed_steps=resumed_steps,
            task_changed=task_changed,
            context_limit=budget.get("context_limit", 16_000),
        )
    already_read = {context.path_key(path) for path in seed_paths}
    extra_paths = [
        path
        for path in extra_paths
        if context.path_key(path) not in already_read
        and context.path_key(path) not in attachment_keys
    ]
    extra_budget = max(0, available_file_chars - seed_result["used"])
    extra_result = collector.read_paths(extra_paths, extra_budget)
    all_paths = context.unique_paths([*seed_result["paths"], *extra_result["paths"]])
    file_records = dict(seed_result["files"])
    file_records.update(extra_result["files"])
    selected_paths = context.unique_paths(
        [
            *all_paths,
            *[
                record["path"]
                for record in attachment_records
                if context.is_safe_project_path(record["path"])
            ],
        ]
    )
    conversation_history._thinking(
        "Selected files: " + (", ".join(selected_paths) or "(none)")
    )

    repair_error = None
    repair_file_paths = []
    action = None
    previous_text = None
    repair_number = -1
    while repair_number < 2:
        repair_number += 1
        reduced_input_budget = budget["file_chars"] // (
            2 if context_retried else 1
        )
        context_limit = context.HISTORY_CHARS // (2 if context_retried else 1)
        history_limit = min(
            context_limit,
            max(0, reduced_input_budget - feedback_cost),
        )
        history_text = conversation_history._history_text(
            history_state["summary"],
            history_state["patches"],
            history_limit,
        )
        attachment_budget = max(
            0,
            reduced_input_budget
            - feedback_cost
            - (len("Earlier conversation:\n") + len(history_text) if history_text else 0)
            - conversation_history._attachment_overhead(attachment_records, attachment_notes),
        )
        attachments, visible_attachment_notes = conversation_history._limited_attachments(
            attachment_records,
            attachment_notes,
            context.ATTACHMENT_CHARS_EACH // (2 if context_retried else 1),
            context.ATTACHMENT_CHARS_TOTAL // (2 if context_retried else 1),
            content_budget=attachment_budget,
        )
        available_file_chars = conversation_history._available_file_chars(
            reduced_input_budget,
            history_text,
            feedback,
            attachments,
            visible_attachment_notes,
        )
        if repair_error and repair_file_paths:
            prompt_files = _repair_records(
                collector,
                file_records,
                repair_file_paths,
                available_file_chars,
            )
            conversation_history._thinking(
                "Selected files: "
                + ", ".join(
                    path
                    for path in context.unique_paths(repair_file_paths)
                    if context.is_safe_project_path(path)
                )
            )
        else:
            prompt_files = _fit_records(file_records, all_paths, available_file_chars)
        messages = prompts.edit_messages(
            task,
            unit,
            notes_text,
            prompt_files,
            repair_error=repair_error,
            previous=previous_text,
            has_subtasks=has_subtasks,
            history=history_text,
            feedback=feedback,
            attachments=attachments,
            attachment_notes=visible_attachment_notes,
            task_changed=task_changed,
            resumed_steps=resumed_steps,
        )
        try:
            response = _complete(
                model,
                model_id,
                messages,
                budget["max_tokens"],
                budget.get("context_limit", 16_000),
                "edit",
            )
        except PraideError as error:
            if error.code == "ContextTooLarge" and not context_retried:
                context_retried = True
                repair_error = None
                repair_file_paths = []
                repair_number -= 1
                continue
            raise

        previous_text = response.text
        try:
            parsed = parse.first_json_object(response.text)
            action = _action(parsed, has_subtasks)
        except (ValueError, UnitFailure) as error:
            repair_error = f"Invalid model response: {error}"
            conversation_history._thinking("Validation repair: " + repair_error)
            repair_file_paths = list(all_paths)
            if repair_number == 2:
                raise UnitFailure(repair_error) from error
            continue

        if isinstance(action.get("plan"), str):
            plan = conversation_history._safe_text(action["plan"])
            file_texts = [record["text"] for record in file_records.values()]
            file_texts.extend(record["text"] for record in attachments)
            if plan and not any(plan in text for text in file_texts):
                conversation_history._thinking("Plan: " + plan)
        if action["action"] == "cannot":
            raise UnitFailure(action["reason"])
        if action["action"] == "split":
            items = [
                {"title": item["title"], "description": item.get("description", "")}
                for item in action["subtasks"]
            ]
            tasks.propose_subtasks(task["id"], items, presentation="notify")
            message = f"Proposed {len(items)} subtasks; accept them and run again"
            return {"split": True, "summary": message}
        try:
            patch.propose(
                unit["title"],
                action["edits"],
                summary=action["summary"][:2000],
            )
            _log(f"Proposed patch: {action['summary'][:180]}")
            return {"split": False, "summary": action["summary"]}
        except PraideError as error:
            if error.code != "Validation":
                raise
            repair_error = f"patch.propose Validation: {error.message}"
            conversation_history._thinking("Validation repair: " + repair_error)
            repair_file_paths = [
                edit["path"]
                for edit in action["edits"]
                if isinstance(edit, dict) and isinstance(edit.get("path"), str)
            ]
            if repair_number == 2:
                raise UnitFailure(repair_error) from error

    raise UnitFailure(repair_error or "Could not produce a valid edit")


def main():
    try:
        run_context = run.context()
        patch_info = run_context.get("patch") or {}
        patch_input = patch_info.get("input") or {}
        patch_index = patch_info.get("index", 1)
        input_kind = patch_input.get("kind", "task")
        feedback = patch_input.get("text") if input_kind == "feedback" else None
        feedback = feedback if isinstance(feedback, str) else None
        attachment_paths = [
            item["path"]
            for item in patch_input.get("attachments", [])
            if isinstance(item, dict) and isinstance(item.get("path"), str)
        ]
        model_info = _default_model(models.list())
        if model_info is None:
            run.finish(
                "failed",
                reason="No default model is set. Add a model in Settings, then run again.",
            )
            return

        task = tasks.get(run_context["taskId"])
        task_notes = notes.for_task(task["id"])
        history_state = conversation_history._history_for_patch(run_context)
        prior_paths = conversation_history._recent_patch_paths(
            patch_index,
            input_kind,
            history_state["patches"],
            task,
            task_notes,
            attachment_paths,
        )
        collector = context.FileCollector()
        attachment_records, attachment_notes = conversation_history._read_attachments(
            collector, attachment_paths
        )
        task_changed = input_kind == "task" and patch_index > 1
        resumed_steps = conversation_history._resumed_steps_text(run_context, task)
        subtasks = task.get("subTasks") or []
        has_subtasks = bool(subtasks)
        if has_subtasks:
            units = [
                {
                    "id": item["id"],
                    "title": item.get("title", "Untitled subtask"),
                    "description": item.get("description", ""),
                }
                for item in run_context.get("resume", {}).get("pending", [])
            ]
        else:
            units = [
                {
                    "id": None,
                    "title": task.get("title", "Task"),
                    "description": task.get("description", ""),
                }
            ]

        budget = context.budget_for_context(model_info.get("contextLimit"))
        patch_count = 0
        processed_steps = 0
        response_summaries = []
        for unit in units:
            _log(f"Working on: {unit['title'][:180]}")
            try:
                if unit["id"] is not None:
                    with run.step(unit["id"]) as step:
                        conversation_history._thinking("Starting step: " + unit["title"])
                        result = _process_unit(
                            models,
                            model_info["id"],
                            task,
                            unit,
                            task_notes,
                            has_subtasks,
                            budget,
                            collector,
                            history_state,
                            feedback,
                            attachment_records,
                            attachment_notes,
                            attachment_paths,
                            prior_paths,
                            task_changed,
                            resumed_steps,
                        )
                        if result["split"]:
                            conversation_history._thinking("Preparing final reply")
                            run.finish("needs_review", summary=result["summary"])
                            return
                        step.summary = result["summary"][:2000]
                        response_summaries.append(
                            f"{unit['title']}: {result['summary']}"
                        )
                    processed_steps += 1
                else:
                    result = _process_unit(
                        models,
                        model_info["id"],
                        task,
                        unit,
                        task_notes,
                        has_subtasks,
                        budget,
                        collector,
                        history_state,
                        feedback,
                        attachment_records,
                        attachment_notes,
                        attachment_paths,
                        prior_paths,
                        task_changed,
                        resumed_steps,
                    )
                    if result["split"]:
                        conversation_history._thinking("Preparing final reply")
                        run.finish("needs_review", summary=result["summary"])
                        return
                    response_summaries.append(result["summary"])
                patch_count += 1
            except Exception as error:
                # Stop here so a retry resumes from this failed step.
                if isinstance(error, PraideError):
                    reason = _failure_reason(error)
                elif isinstance(error, UnitFailure):
                    reason = str(error)
                else:
                    reason = type(error).__name__
                run.finish("failed", reason=reason[:500])
                return

        if response_summaries:
            response = "; ".join(response_summaries)
        elif has_subtasks:
            response = "No pending steps; finished step changes are already in the workspace."
        else:
            response = f"{patch_count} patches proposed."
        if input_kind == "feedback":
            response = "Feedback addressed: " + response
        conversation_history._thinking("Preparing final reply")
        run.finish(
            "needs_review",
            summary=response[:2000],
        )
    except PraideError as error:
        run.finish("failed", reason=_failure_reason(error)[:500])
    except Exception as error:
        run.finish("failed", reason=type(error).__name__)


if __name__ == "__main__":
    main()
