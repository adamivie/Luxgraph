#!/usr/bin/env python3
"""Keep this repository's own macOS jobs out of the GPU measurements (docs/dev/PERF.md).

A hosted macOS runner is a VM whose host, and the "Apple Paravirtual device" behind its GPU,
are shared with other VMs, among them this repository's other macOS jobs. Every gpu-perf run
before this overlapped 4-10 of them. Two commands, both reading the Actions API with the
job's GITHUB_TOKEN (`actions: read`):

  wait     Before a measurement: wait until no other job of this repository is in progress on
           a macOS runner, polling every 60 s, for at most --timeout seconds. On timeout the
           measurement runs anyway (nothing is relaxed) and the timeout is recorded.
           gpu-perf jobs waiting at the same time are ordered by start time (then job id):
           a waiting job ignores waiters that started after it and waits for every other job,
           so two waiters never wait for each other.
  yield    At the start of every other macOS job of this repository (CI, desktop bundles):
           wait while a gpu-perf job is measuring (past its quiet wait, still running), for
           at most --timeout seconds. `wait` only sees the jobs that exist when it last polls;
           a run created or unblocked after that (a push during the measurement) would start
           its macOS jobs inside the measurement window. Measuring jobs never wait for
           yielding ones, and yielding jobs never wait for jobs still in their quiet wait,
           so neither side can wait for the other.
  overlap  After a measurement: the other macOS jobs of this repository that ran at any time
           in [--since, now].

Both write a JSON record (--out) and a markdown paragraph (--markdown, appended). Neither
judges anything: the measurement's budgets are unchanged, a failed measurement is never
retried, and the record only says what else ran.
"""

import argparse
import json
import os
import sys
import time
import urllib.request
from datetime import datetime, timezone

API = os.environ.get("GITHUB_API_URL", "https://api.github.com")
REPO = os.environ.get("GITHUB_REPOSITORY", "")
RUN_ID = int(os.environ.get("GITHUB_RUN_ID", "0") or 0)
RUNNER = os.environ.get("RUNNER_NAME", "")
WAIT_STEP = "Wait for a quiet macOS host"


def get(path):
    req = urllib.request.Request(
        f"{API}/repos/{REPO}/{path}",
        headers={
            "Authorization": f"Bearer {os.environ['GITHUB_TOKEN']}",
            "Accept": "application/vnd.github+json",
            "X-GitHub-Api-Version": "2022-11-28",
        },
    )
    with urllib.request.urlopen(req, timeout=30) as r:
        return json.load(r)


def ts(s):
    return datetime.fromisoformat(s.replace("Z", "+00:00")) if s else None


def now():
    return datetime.now(timezone.utc)


def jobs_of_runs(runs):
    for run in runs:
        page = 1
        while True:
            js = get(f"actions/runs/{run['id']}/jobs?filter=latest&per_page=100&page={page}")["jobs"]
            for j in js:
                yield run, j
            if len(js) < 100:
                break
            page += 1


def runs(**query):
    q = "&".join(f"{k}={v}" for k, v in query.items())
    out, page = [], 1
    while True:
        rs = get(f"actions/runs?per_page=100&page={page}&{q}")["workflow_runs"]
        out += rs
        if len(rs) < 100:
            break
        page += 1
    return out


def macos(j):
    return any("macos" in label.lower() for label in j.get("labels", []))


def is_me(run, j):
    return run["id"] == RUN_ID and j.get("runner_name") == RUNNER


def waiting(j):
    """The job is in this script's wait step right now."""
    return any(s.get("name") == WAIT_STEP and s.get("status") == "in_progress" for s in j.get("steps", []))


YIELD_STEP = "Yield to GPU measurements"


def active_from(j, until):
    """When the job started working: after its yield step (idle, polling the API) if it has
    one, else when it started."""
    s = ts(j["started_at"])
    for st in j.get("steps", []):
        if st.get("name") == YIELD_STEP:
            return max(s, ts(st.get("completed_at")) or until)
    return s


def describe(run, j, since=None, until=None):
    d = {
        "job": j["name"],
        "job_id": j["id"],
        "workflow": run["name"],
        "branch": run.get("head_branch"),
        "sha": (run.get("head_sha") or "")[:7],
        "started_at": j.get("started_at"),
        "completed_at": j.get("completed_at"),
        "runner": j.get("runner_name"),
    }
    if since is not None:
        s, e = active_from(j, until), ts(j.get("completed_at")) or until
        d["overlap_s"] = round(max(0.0, (min(e, until) - max(s, since)).total_seconds()))
    return d


def busy(me_started):
    """Other macOS jobs of this repository that a waiter must wait for: every one in progress,
    and every one still queued in another workflow (CI and the desktop bundles of this commit
    or a newer one: their macOS jobs start minutes after their run, so a host that is quiet
    only because they have not started yet is not quiet for the length of a measurement).
    Queued jobs of this workflow are later gpu-perf waiters: they wait for us."""
    out = []
    seen = set()
    # A run blocked by its concurrency group is `pending` (not `queued`): it starts its macOS
    # jobs as soon as the group frees, so it counts like a queued one.
    for status in ("in_progress", "queued", "pending", "waiting", "requested"):
        for run, j in jobs_of_runs(runs(status=status)):
            if j["id"] in seen or not macos(j) or is_me(run, j):
                continue
            seen.add(j["id"])
            if j.get("status") == "in_progress" and j.get("runner_name"):
                if waiting(j) and (ts(j["started_at"]), j["id"]) > me_started:
                    continue  # a later waiter waits for us, not the other way round
                out.append(describe(run, j))
            elif j.get("status") in ("queued", "waiting", "pending", "requested") and run.get(
                "workflow_id"
            ) != my_workflow_id():
                out.append(describe(run, j))
    return out


_WORKFLOW_ID = []


def my_workflow_id():
    if not _WORKFLOW_ID:
        _WORKFLOW_ID.append(get(f"actions/runs/{RUN_ID}").get("workflow_id"))
    return _WORKFLOW_ID[0]


def my_job():
    for _, j in jobs_of_runs([{"id": RUN_ID}]):
        if j.get("runner_name") == RUNNER and j.get("status") == "in_progress":
            return j
    return None


def write(args, record, md):
    with open(args.out, "w") as f:
        json.dump(record, f, indent=2)
        f.write("\n")
    if args.markdown:
        with open(args.markdown, "a") as f:
            f.write(md + "\n\n")
    print(md)


def wait(args):
    t0 = now()
    me = my_job()
    key = (ts(me["started_at"]), me["id"]) if me else (t0, 0)
    first, others, timed_out, errors = None, [], False, 0
    while True:
        try:
            others = busy(key)
        except Exception as e:  # the API is a courtesy here: never fail the job on it
            errors += 1
            print(f"Actions API error ({e}); retrying", file=sys.stderr)
            others = None
        if first is None and others is not None:
            first = others
        if others == []:
            break
        if (now() - t0).total_seconds() >= args.timeout:
            timed_out = True
            break
        time.sleep(60)
    waited = round((now() - t0).total_seconds())
    record = {
        "label": args.label,
        "waited_s": waited,
        "timed_out": timed_out,
        "busy_at_start": first or [],
        "busy_at_end": others or [],
        "api_errors": errors,
        "measurement_started_at": now().strftime("%Y-%m-%dT%H:%M:%SZ"),
    }
    names = lambda js: ", ".join(f"{j['job']} ({j['branch']} {j['sha']})" for j in js) or "none"
    md = (
        f"**Quiet macOS host before {args.label}:** "
        + (
            f"waited {waited} s for this repository's other macOS jobs to finish "
            f"(running or queued at the start: {names(first or [])})."
            if not timed_out
            else f"**timed out** after {waited} s; measured anyway, budgets unchanged. Still "
            f"running: {names(others or [])}."
        )
    )
    write(args, record, md)


def measuring():
    """gpu-perf jobs of this repository measuring right now: on a macOS runner, in progress,
    their quiet wait completed (they no longer wait for anyone)."""
    out = []
    for run, j in jobs_of_runs(runs(status="in_progress")):
        if "gpu-perf.yml" not in run.get("path", "") or is_me(run, j) or not macos(j):
            continue
        if j.get("status") != "in_progress":
            continue
        if any(s.get("name") == WAIT_STEP and s.get("status") == "completed" for s in j.get("steps", [])):
            out.append(describe(run, j))
    return out


def yield_(args):
    t0 = now()
    # The Actions API reports step changes with a delay: a measurement that began just now
    # may still show its quiet wait in progress. Look after that delay has passed.
    time.sleep(args.settle)
    first, others, timed_out, errors = None, [], False, 0
    while True:
        try:
            others = measuring()
        except Exception as e:  # the API is a courtesy here: never fail the job on it
            errors += 1
            print(f"Actions API error ({e}); retrying", file=sys.stderr)
            others = None
        if first is None and others is not None:
            first = others
        if others == []:
            break
        if (now() - t0).total_seconds() >= args.timeout:
            timed_out = True
            break
        time.sleep(30)
    waited = round((now() - t0).total_seconds())
    record = {
        "label": args.label,
        "waited_s": waited,
        "timed_out": timed_out,
        "measuring_at_start": first or [],
        "measuring_at_end": others or [],
        "api_errors": errors,
    }
    names = lambda js: ", ".join(f"{j['job']} ({j['branch']} {j['sha']})" for j in js) or "none"
    md = f"**{args.label} yielded to GPU measurements:** " + (
        f"waited {waited} s (measuring at the start: {names(first or [])})."
        if not timed_out
        else f"**timed out** after {waited} s; started anyway. Still measuring: {names(others or [])}."
    )
    write(args, record, md)
    if timed_out:
        # A workflow annotation as well: shown on the run page, not only in the job summary.
        print(f"::warning title=Yield to GPU measurements timed out::{args.label} waited {waited} s and "
              f"started while still measuring: {names(others or [])}")


def overlap(args):
    since = ts(args.since) or now()
    until = now()
    lo = since.strftime("%Y-%m-%dT%H:%M:%SZ")
    found = []
    try:
        # Runs created up to 3 h before the window may still have been running in it.
        day_before = datetime.fromtimestamp(since.timestamp() - 3 * 3600, timezone.utc)
        for run, j in jobs_of_runs(runs(created=">=" + day_before.strftime("%Y-%m-%dT%H:%M:%SZ"))):
            if not macos(j) or is_me(run, j) or not j.get("runner_name") or not j.get("started_at"):
                continue
            s, e = active_from(j, until), ts(j.get("completed_at")) or until
            if s < until and e > since:
                found.append(describe(run, j, since, until))
        error = None
    except Exception as e:
        error = str(e)
    record = {"label": args.label, "since": lo, "until": until.strftime("%Y-%m-%dT%H:%M:%SZ"), "overlapping": found, "error": error}
    if error:
        md = f"**Other macOS jobs during {args.label}:** not known (Actions API error: {error})."
    elif not found:
        md = f"**Other macOS jobs during {args.label}:** none of this repository's."
    else:
        rows = "\n".join(
            f"| {j['job']} | {j['workflow']} | {j['branch']} | {j['sha']} | {j['overlap_s']} |" for j in found
        )
        md = (
            f"**Other macOS jobs of this repository during {args.label}** ({lo} to "
            f"{record['until']}):\n\n| Job | Workflow | Branch | Commit | Overlap (s) |\n|---|---|---|---|---:|\n{rows}"
        )
    write(args, record, md)


def main():
    p = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    sub = p.add_subparsers(dest="cmd", required=True)
    w = sub.add_parser("wait")
    # A commit's CI and bundle macOS jobs take 30-70 min from push to the last one finishing
    # (queueing included; measured Dec 2026), so the default cap covers a whole CI run.
    w.add_argument("--timeout", type=float, default=5400)
    y = sub.add_parser("yield")
    # A measurement (engine bench, adapter profile, a 3D preview spec) takes 2-10 min.
    y.add_argument("--timeout", type=float, default=1800)
    y.add_argument("--settle", type=float, default=20)
    o = sub.add_parser("overlap")
    o.add_argument("--since", required=True, help="ISO-8601 UTC start of the measurement")
    for q in (w, y, o):
        q.add_argument("--label", required=True)
        q.add_argument("--out", required=True)
        q.add_argument("--markdown")
    args = p.parse_args()
    if not REPO or not RUN_ID or "GITHUB_TOKEN" not in os.environ:
        print("not on GitHub Actions (GITHUB_REPOSITORY / GITHUB_RUN_ID / GITHUB_TOKEN unset)", file=sys.stderr)
        return 2
    {"wait": wait, "yield": yield_, "overlap": overlap}[args.cmd](args)
    return 0


if __name__ == "__main__":
    sys.exit(main())
