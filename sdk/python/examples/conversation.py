# /// script
# requires-python = ">=3.10"
# dependencies = []
# ///

from praide import patch as patch_api, run

context = run.context()
patch_info = context["patch"]
summary = context.get("summary") or {}
after = summary.get("upToPatch", 0)
history = []

while True:
    page = run.patches(after=after, limit=20)
    history.extend(page["patches"])
    if not page["more"]:
        break
    after = page["patches"][-1]["index"]

if patch_info["index"] > 1:
    digest = "\n".join(
        f"Patch {item['index']}: {(item.get('result') or {}).get('outcome', 'unknown')}"
        for item in history
    )
    run.set_summary(digest, up_to_patch=patch_info["index"] - 1)

patch_api.thinking(
    f"Processing patch {patch_info['index']} ({patch_info['input']['kind']})"
)
run.finish("needs_review", summary=f"Processed patch {patch_info['index']}.")
