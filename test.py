import json, collections, os, random
d = json.load(open(r".\.praide\cache\codemap.json", encoding="utf-8"))
print("version", d["version"])
have, total = collections.Counter(), collections.Counter()
for s in d["symbols"]:
    ext = os.path.splitext(s["file"])[1]
    total[ext] += 1
    if s["summary"]:
        have[ext] += 1
for ext in total:
    print(ext, have[ext], "/", total[ext])
with_summary = [s for s in d["symbols"] if s["summary"]]
for s in random.sample(with_summary, min(15, len(with_summary))):
    print(s["qualifiedName"], "->", s["summary"])