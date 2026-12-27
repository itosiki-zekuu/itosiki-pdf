"""Read GitHub metadata only. Never check out or execute a contributor's code."""
import hashlib
import json
import os
from pathlib import Path
import re
import subprocess
import sys

VERSION = "1.0"
STATEMENT = f"I agree to the Itosiki PDF CLA v{VERSION} as an individual and confirm I have the right to license my contributions."


def api(path, pages=False):
    args = ["gh", "api", path]
    if pages:
        args.extend(["--paginate", "--slurp"])
    data = json.loads(subprocess.check_output(args))
    return [item for page in data for item in page] if pages else data


def inspect(repo, number, get=api):
    if not re.fullmatch(r"[\w.-]+/[\w.-]+", repo) or not 0 < number < 10**10:
        raise ValueError("Invalid repository or PR")
    root = f"repos/{repo}"
    pr = get(f"{root}/pulls/{number}")
    commits = get(f"{root}/pulls/{number}/commits?per_page=100", True)
    review = []
    people = {}
    if not commits or len(commits) != pr["commits"]:
        review.append("Incomplete commit list")
    for user in [pr["user"]] + [row["author"] for row in commits]:
        if not user or user.get("type") != "User":
            review.append("Check unlinked or automated author")
        elif user["id"] != pr["base"]["repo"]["owner"]["id"]:
            people[user["id"]] = user["login"]
    for row in commits:
        if re.search(r"(?im)^\s*co-authored-by\s*:", row["commit"]["message"]):
            review.append("Check coauthors separately")

    # 同一リポジトリの以前のPRだけを参照。引用やPR本文を同意として採用しない。
    refs = sorted({int(v) for v in re.findall(r"(?m)^CLA: #([1-9][0-9]{0,9})[ \t]*\r?$", pr.get("body") or "")})
    if len(refs) > 10:
        review.append("Too many prior PR references")
        refs = []
    evidence = {}
    for ref in [number] + refs:
        if ref != number:
            if ref >= number or get(f"{root}/pulls/{ref}")["created_at"] >= pr["created_at"]:
                review.append("Invalid prior PR reference")
                continue
        for comment in get(f"{root}/issues/{ref}/comments?per_page=100", True):
            user = comment.get("user") or {}
            uid = user.get("id")
            if uid not in people or user.get("type") != "User":
                continue
            if (comment.get("body") or "").strip() != STATEMENT:
                continue
            if comment["updated_at"] != comment["created_at"]:
                continue
            if ref != number and comment["created_at"] >= pr["created_at"]:
                continue
            evidence.setdefault(uid, dict(pr=ref, comment=comment["id"], date=comment["created_at"]))
    if get(f"{root}/pulls/{number}")["head"]["sha"] != pr["head"]["sha"]:
        raise ValueError("PR changed during review")
    missing = sorted(set(people) - set(evidence))
    if missing:
        review.append("Missing individual record or entity review required")
    return dict(repository=repo, pr=number, head=pr["head"]["sha"], base=pr["base"]["sha"],
                version=VERSION, statement=STATEMENT, people=people, evidence=evidence,
                missing=missing, manual_flags=sorted(set(review)))


if __name__ == "__main__":
    result = inspect(os.environ["GITHUB_REPOSITORY"], int(sys.argv[1]))
    text = (Path(__file__).resolve().parents[1] / "CLA.md").read_bytes()
    result["cla_sha256"] = hashlib.sha256(text).hexdigest()
    result["review_revision"] = os.environ.get("GITHUB_SHA")
    print(json.dumps(result, ensure_ascii=True, indent=2))
    print("Metadata check only. Verify actual authors, authority, terms and third-party rights before merge.")
    if result["manual_flags"]:
        sys.exit(1)
