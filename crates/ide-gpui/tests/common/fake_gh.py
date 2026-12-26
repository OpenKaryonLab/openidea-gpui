#!/usr/bin/env python3
"""A stand-in for the GitHub CLI: answers the `gh` calls of the GitHub views from a JSON state file.

FAKE_GH_STATE names the file:
  accounts: [{"login", "active"}]           keyring accounts of github.com
  access:   {login: ["owner/name", ...]}    repositories each account can read
  repos:    {login: [rest repo, ...]}       `user/repos` of each account
  orgs:     {login: ["org", ...]}
  root:     folder where created repositories become bare git repositories
  actions:  {"runs": [rest run], "jobs": {run id: [rest job]}, "logs": {job id: text}}
            for `repos/<full>/actions/...`; a re-run puts the run (or the job's run) back in the queue
  repo:     the `gh repo view` repository, "owner/name" (default "me/app")
  pulls:    pull requests as `gh pr view --json` prints them; `pr review`, `pr comment`, `pr create`,
            `pr checkout` (git checkout of headRefName) and the merge endpoint change them
  review_comments: {number: [rest review comment]}; the comment endpoints add to them
  calls:    every call is appended here (argv and the account it ran as)
The account is the one whose token (`tok-<login>`) is in GH_TOKEN, else the active one.
"""
import json
import os
import subprocess
import sys
import time


def shared(action):
    # The IDE runs some calls side by side (one per account). On Windows a file that another call has open
    # cannot be replaced, and one being replaced cannot be opened: wait for that call instead of failing.
    for _ in range(250):
        try:
            return action()
        except PermissionError:
            time.sleep(0.02)
    return action()


def load():
    def read():
        with open(os.environ["FAKE_GH_STATE"]) as f:
            return json.load(f)
    return shared(read)


def save(state):
    # Atomic: the test reads the file while calls of the IDE may write it.
    path = os.environ["FAKE_GH_STATE"]
    with open(f"{path}.{os.getpid()}", "w") as f:
        json.dump(state, f)
    shared(lambda: os.replace(f"{path}.{os.getpid()}", path))


def fail(message, code=1):
    sys.stderr.write(message + "\n")
    sys.exit(code)


def jq(value, expr):
    if expr is None:
        return json.dumps(value)
    if expr == ".[].login":
        return "\n".join(v["login"] for v in value)
    out = value
    for part in expr.strip(".").split("."):
        out = out.get(part) if isinstance(out, dict) else None
    if isinstance(out, bool):
        return "true" if out else "false"
    return "" if out is None else str(out)


def main():
    args = sys.argv[1:]
    state = load()
    token = os.environ.get("GH_TOKEN", "")
    logins = [a["login"] for a in state.get("accounts", [])]
    active = next((a["login"] for a in state.get("accounts", []) if a.get("active")), None)
    me = token[4:] if token.startswith("tok-") else active
    state.setdefault("calls", []).append({"args": args, "as": me})
    save(state)

    if args[:2] == ["auth", "status"]:
        hosts = {"github.com": [{"state": "success", "active": a.get("active", False), "login": a["login"]} for a in state.get("accounts", [])]}
        print(json.dumps({"hosts": hosts}))
        return
    if args[:2] == ["auth", "token"]:
        user = args[args.index("--user") + 1] if "--user" in args else active
        if user not in logins:
            fail(f"no account found for {user}")
        print(f"tok-{user}")
        return
    if args[:2] == ["config", "get"]:
        print(state.get("protocol", "https"))
        return
    if me is None or me not in logins:
        fail("To get started with GitHub CLI, please run:  gh auth login", 4)
    if args[:1] in (["pr"], ["repo"]):
        pulls(state, me, args)
        return
    if not args or args[0] != "api":
        fail(f"fake gh: unsupported {args}")

    rest, expr, method, fields = [], None, "GET", {}
    i = 1
    while i < len(args):
        a = args[i]
        if a in ("--hostname", "--jq", "-X", "--method", "--input", "-H"):
            if a == "--input":
                body = sys.stdin.read()
                fields.update(json.loads(body) if body.strip() else {})
            if a == "--jq":
                expr = args[i + 1]
            if a in ("-X", "--method"):
                method = args[i + 1]
            i += 2
        elif a in ("-f", "-F", "--raw-field", "--field"):
            key, _, value = args[i + 1].partition("=")
            fields[key] = {"true": True, "false": False}.get(value, value) if a in ("-F", "--field") else value
            if method == "GET":
                method = "POST"
            i += 2
        elif a in ("--paginate", "--slurp"):
            i += 1
        else:
            rest.append(a)
            i += 1
    endpoint = rest[0] if rest else ""
    slurp = "--slurp" in args

    if endpoint == "user":
        print(jq({"login": me}, expr))
    elif endpoint == "user/orgs":
        print(jq([{"login": o} for o in state.get("orgs", {}).get(me, [])], expr))
    elif endpoint.startswith("user/repos") and method == "GET":
        repos = state.get("repos", {}).get(me, [])
        print(json.dumps([repos] if slurp else repos))
    elif method == "POST" and (endpoint == "user/repos" or (endpoint.startswith("orgs/") and endpoint.endswith("/repos"))):
        owner = me if endpoint == "user/repos" else endpoint.split("/")[1]
        name = fields["name"]
        full = f"{owner}/{name}"
        if full in state.get("access", {}).get(me, []):
            fail("gh: name already exists on this account (HTTP 422)")
        bare = os.path.join(state["root"], owner, name + ".git")
        os.makedirs(os.path.dirname(bare), exist_ok=True)
        subprocess.run(["git", "init", "-q", "--bare", "-b", "main", bare], check=True)
        state = load()
        state.setdefault("access", {}).setdefault(me, []).append(full)
        state.setdefault("created", []).append({"full_name": full, "private": bool(fields.get("private")), "description": fields.get("description", "")})
        save(state)
        print(json.dumps({"full_name": full, "description": fields.get("description"), "private": bool(fields.get("private")),
                          "clone_url": bare, "ssh_url": bare, "html_url": f"https://github.com/{full}"}))
    elif endpoint.startswith("search/issues"):
        search_issues(state, me, endpoint)
    elif endpoint.startswith("repos/") and endpoint.partition("?")[0].endswith(("/labels", "/assignees")):
        path = endpoint.partition("?")[0]
        print(json.dumps(state.get("choices", {}).get(path.rsplit("/", 1)[1], [])))
    elif endpoint.startswith("repos/") and "/issues" in endpoint:
        issues(state, me, endpoint, method, fields)
    elif "/pulls/" in endpoint:
        pull_api(state, me, endpoint.replace("{owner}/{repo}", state.get("repo", "me/app")), method, fields)
    elif endpoint.startswith("repos/") and "/actions/" in endpoint:
        actions(state, me, endpoint, method)
    elif endpoint.startswith("repos/"):
        full = endpoint[len("repos/"):]
        if full not in state.get("access", {}).get(me, []):
            fail("gh: Not Found (HTTP 404)")
        writable = full not in state.get("read_only", [])
        meta = {"full_name": full, "permissions": {"push": writable}}
        if full in state.get("public", []):
            meta["private"] = False
            meta["permissions"]["pull"] = True
        print(jq(meta, expr))
    else:
        fail(f"fake gh: unsupported endpoint {endpoint}")


def search_issues(state, me, endpoint):
    from urllib.parse import parse_qs
    params = {k: v[0] for k, v in parse_qs(endpoint.partition("?")[2]).items()}
    import shlex
    words = shlex.split(params.get("q", ""))
    qualifiers = dict(w.split(":", 1) for w in words if ":" in w)
    terms = [w.lower() for w in words if ":" not in w]
    full = qualifiers.get("repo", "")
    if full not in state.get("access", {}).get(me, []):
        fail("gh: Not Found (HTTP 404)")
    state.setdefault("searches", []).append(params.get("q", ""))
    save(state)
    wanted = qualifiers.get("state")
    person = {"@me": me}
    author = person.get(qualifiers.get("author"), qualifiers.get("author"))
    assignee = person.get(qualifiers.get("assignee"), qualifiers.get("assignee"))
    found = [i for i in state.get("issues", {}).get(full, []) if "pull_request" not in i
             and (author is None or i.get("user", {}).get("login") == author)
             and (assignee is None or assignee in [a["login"] for a in i.get("assignees", [])])
             and (wanted is None or i.get("state", "open") == wanted)
             and all(t in (i.get("title", "") + " " + i.get("body", "")).lower() for t in terms)]
    label = qualifiers.get("label")
    found = [i for i in found if label is None or label in [n["name"] for n in i.get("labels", [])]]
    if params.get("sort") == "comments":
        found.sort(key=lambda i: i.get("comments", 0), reverse=params.get("order") == "desc")
    page = int(params.get("page", 1))
    print(json.dumps({"total_count": len(found), "items": found[(page - 1) * 100:page * 100]}))


def issues(state, me, endpoint, method, fields):
    path, _, query = endpoint.partition("?")
    parts = path.split("/")
    full = "/".join(parts[1:3])
    if full not in state.get("access", {}).get(me, []):
        fail("gh: Not Found (HTTP 404)")
    # Anyone may open issues and comment on a public repository; changing their state needs triage.
    public_post = method == "POST" and full in state.get("public", [])
    if method != "GET" and full in state.get("read_only", []) and not public_post:
        fail("gh: Forbidden (HTTP 403)")
    items = state.setdefault("issues", {}).setdefault(full, [])
    if method == "GET":
        params = dict(p.split("=", 1) for p in query.split("&") if "=" in p)
        page = int(params.get("page", 1))
        if len(parts) == 5:
            found = next((i for i in items if i["number"] == int(parts[4])), None)
            if found is None:
                fail("gh: Not Found (HTTP 404)")
            print(json.dumps(found))
            return
        if len(parts) == 6:
            items = state.get("comments", {}).get(parts[4], [])
        else:
            wanted = params.get("state", "open")
            items = [i for i in items if wanted == "all" or i.get("state", "open") == wanted]
        print(json.dumps(items[(page - 1) * 100:page * 100]))
        return
    if method == "POST" and len(parts) == 4:
        out = {"number": len(items) + 1, "state": "open", **fields}
        items.insert(0, out)
    elif method == "POST" and len(parts) == 6:
        out = {"user": {"login": me}, **fields}
        state.setdefault("comments", {}).setdefault(parts[4], []).append(out)
    elif method == "PATCH":
        out = next(item for item in items if item["number"] == int(parts[4]))
        out.update(fields)
    else:
        fail("unexpected issue API call")
    save(state)
    print(json.dumps(out))


def actions(state, me, endpoint, method):
    path, _, query = endpoint.partition("?")
    params = dict(p.split("=", 1) for p in query.split("&") if "=" in p)
    parts = path.split("/")
    full, rest = "/".join(parts[1:3]), parts[4:]
    if full not in state.get("access", {}).get(me, []):
        fail("gh: Not Found (HTTP 404)")
    data = state.setdefault("actions", {})
    runs = data.setdefault("runs", [])
    jobs = data.setdefault("jobs", {})
    if method == "GET" and rest == ["runs"]:
        from urllib.parse import unquote
        branch = unquote(params["branch"]) if "branch" in params else None
        shown = [r for r in runs if branch is None or r.get("head_branch") == branch]
        print(json.dumps({"total_count": len(shown), "workflow_runs": shown}))
    elif method == "GET" and len(rest) == 3 and rest[0] == "runs" and rest[2] == "jobs":
        print(json.dumps({"total_count": len(jobs.get(rest[1], [])), "jobs": jobs.get(rest[1], [])}))
    elif method == "GET" and len(rest) == 3 and rest[0] == "jobs" and rest[2] == "logs":
        log = data.get("logs", {}).get(rest[1])
        if log is None:
            fail("gh: Not Found (HTTP 404)")
        sys.stdout.write(log)
    elif method == "POST" and rest[-1] in ("rerun", "rerun-failed-jobs"):
        if rest[0] == "jobs":
            run_id = next(r for r, js in jobs.items() if any(str(j["id"]) == rest[1] for j in js))
        else:
            run_id = rest[1]
        for run in runs:
            if str(run["id"]) == run_id:
                run["status"], run["conclusion"] = "queued", None
                run["run_attempt"] = run.get("run_attempt", 1) + 1
        for job in jobs.get(run_id, []):
            if rest[0] != "jobs" or str(job["id"]) == rest[1]:
                if rest[-1] == "rerun" or job.get("conclusion") != "success":
                    job["status"], job["conclusion"], job["completed_at"] = "queued", None, None
        data.setdefault("reruns", []).append("/".join(rest))
        save(state)
        print("")
    else:
        fail(f"fake gh: unsupported actions endpoint {endpoint}")


NOW = "2024-01-02T00:00:00Z"


def flag(args, name):
    return args[args.index(name) + 1] if name in args else None


def pulls(state, me, args):
    repo = state.get("repo", "me/app")
    prs = state.setdefault("pulls", [])
    find = lambda n: next((p for p in prs if p["number"] == int(n)), None) or fail(f"no pull requests found for {n}")
    if args[:2] == ["repo", "view"]:
        if not subprocess.run(["git", "remote"], capture_output=True, text=True).stdout.strip():
            fail("none of the git remotes configured for this repository point to a known GitHub host")
        print(json.dumps({"nameWithOwner": repo, "url": f"https://github.com/{repo}", "defaultBranchRef": {"name": "main"},
                          "mergeCommitAllowed": True, "squashMergeAllowed": True, "rebaseMergeAllowed": False,
                          "viewerPermission": "WRITE"}))
    elif args[:2] == ["pr", "list"]:
        wanted = (flag(args, "--state") or "open").upper()
        search = (flag(args, "--search") or "").lower()
        shown = [p for p in prs if wanted == "ALL" or p.get("state", "OPEN") == wanted]
        print(json.dumps([p for p in shown if search in p["title"].lower()]))
    elif args[:2] == ["pr", "view"]:
        print(json.dumps(find(args[2])))
    elif args[:2] == ["pr", "review"]:
        pr = find(args[2])
        kind = {"--approve": "APPROVED", "--request-changes": "CHANGES_REQUESTED", "--comment": "COMMENTED"}
        review = next(v for k, v in kind.items() if k in args)
        pr.setdefault("reviews", []).append({"author": {"login": me}, "state": review, "body": flag(args, "--body") or "",
                                             "submittedAt": NOW})
        if review != "COMMENTED":
            pr["reviewDecision"] = review
        save(state)
    elif args[:2] == ["pr", "comment"]:
        find(args[2]).setdefault("comments", []).append({"author": {"login": me}, "body": flag(args, "--body"),
                                                         "createdAt": NOW, "url": ""})
        save(state)
    elif args[:2] == ["pr", "checkout"]:
        branch = find(args[2])["headRefName"]
        out = subprocess.run(["git", "checkout", "-q", branch], capture_output=True, text=True)
        if out.returncode:
            fail(out.stderr)
        print(f"Switched to branch '{branch}'")
    elif args[:2] == ["pr", "create"]:
        head = subprocess.run(["git", "rev-parse", "--abbrev-ref", "HEAD"], capture_output=True, text=True).stdout.strip()
        number = max([p["number"] for p in prs] + [0]) + 1
        prs.append({"number": number, "title": flag(args, "--title"), "body": flag(args, "--body") or "",
                    "author": {"login": me}, "state": "OPEN", "isDraft": "--draft" in args, "headRefName": head,
                    "baseRefName": flag(args, "--base"), "createdAt": NOW, "updatedAt": NOW, "labels": [],
                    "url": f"https://github.com/{repo}/pull/{number}"})
        save(state)
        print(f"https://github.com/{repo}/pull/{number}")
    else:
        fail(f"fake gh: unsupported {args}")


def pull_api(state, me, endpoint, method, fields):
    path, _, _ = endpoint.partition("?")
    parts = path.split("/")
    full, rest = "/".join(parts[1:3]), parts[4:]
    if full not in state.get("access", {}).get(me, []):
        fail("gh: Not Found (HTTP 404)")
    number = rest[0]
    comments = state.setdefault("review_comments", {}).setdefault(number, [])
    if method == "GET" and rest[1:] == ["comments"]:
        if state.get("fail_comments"):
            fail("gh: timeout")
        print(json.dumps(comments))
    elif method == "POST" and rest[1] == "comments":
        reply = int(rest[2]) if rest[2:3] and rest[3:] == ["replies"] else None
        root = next((c for c in comments if c["id"] == reply), None) if reply else None
        if reply and root is None:
            fail("gh: Not Found (HTTP 404)")
        new_id = max([c["id"] for cs in state["review_comments"].values() for c in cs] + [100]) + 1
        comment = {"id": new_id, "in_reply_to_id": reply, "path": root["path"] if root else fields["path"],
                   "line": root["line"] if root else int(fields["line"]),
                   "side": root["side"] if root else fields.get("side", "RIGHT"),
                   "commit_id": fields.get("commit_id"), "body": fields["body"], "user": {"login": me},
                   "created_at": NOW, "html_url": "", "diff_hunk": ""}
        comments.append(comment)
        save(state)
        print(json.dumps(comment))
    elif method == "PUT" and rest[1:] == ["merge"]:
        pr = next(p for p in state.get("pulls", []) if p["number"] == int(number))
        if pr.get("mergeable") == "CONFLICTING":
            fail("gh: Pull Request is not mergeable (HTTP 405)")
        if fields.get("sha") and fields["sha"] != pr.get("headRefOid"):
            fail("gh: Head branch was modified. Review and try the merge again. (HTTP 409)")
        pr["state"], pr["mergedAt"] = "MERGED", NOW
        state.setdefault("merges", []).append({"number": int(number), "method": fields.get("merge_method")})
        save(state)
        print(json.dumps({"merged": True, "message": "Pull Request successfully merged"}))
    else:
        fail(f"fake gh: unsupported pulls endpoint {endpoint}")


main()
