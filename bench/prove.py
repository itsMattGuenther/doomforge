#!/usr/bin/env python3
"""Times one model several ways, independently of DOOMFORGE. See README.md.

prove.py ENGINE MODEL OUT.json --by-hand="FLAGS" --result TUNE.json [--repeats 3]
prove.py ENGINE MODEL OUT.json --by-hand="FLAGS" --tuned="FLAGS" [--context 16384] [--repeats 3]
prove.py - URL OUT.json --name LM-Studio --model ID     times a server that is already running
"""
import argparse, json, os, random, shlex, signal, socket, statistics, subprocess, sys, tempfile, time, urllib.request

NOTES = "\n".join(
    f"Ticket {i}: the {['pump', 'door', 'lamp', 'fan', 'gate'][i % 5]} in room {i * 7 % 90 + 10} was checked by the "
    f"{['day', 'night', 'weekend'][i % 3]} crew, who found {['no fault', 'a loose wire', 'rust', 'a worn seal'][i % 4]}."
    for i in range(110))
CODE = "\n".join(
    f"def total_{n}(rows):\n    result = 0\n    for row in rows:\n        if row['{n}'] is not None:\n"
    f"            result = result + row['{n}']\n    return result\n" for n in ["price", "weight", "tax", "discount", "tip"])
ASKS = {
    "chat": ("Explain to a new cyclist how to choose tyre pressure, and why it matters.", 500),
    "code": ("Write a Python class for a bank account with deposits, withdrawals, a history and tests.", 700),
    "long": (NOTES + "\n\nWrite a report on these tickets: common faults, which crews found them, what to do first.", 500),
    "edit": (CODE + "\nRename `result` to `amount` everywhere. Answer with the whole program and nothing else.", 700),
}


def ask(url, text, tokens, seed, model=None):
    body = {"messages": [{"role": "user", "content": text}], "max_tokens": tokens, "seed": seed, "stream": True,
            "stream_options": {"include_usage": True}}
    if model:
        body["model"] = model
    request = urllib.request.Request(url + "/v1/chat/completions", json.dumps(body).encode(), {"Content-Type": "application/json"})
    begun, first, count = time.monotonic(), None, 0
    with urllib.request.urlopen(request, timeout=900) as reply:
        for line in reply:
            if not line.startswith(b"data: {"):
                continue
            event = json.loads(line[6:])
            if "error" in event:
                raise RuntimeError(event["error"])
            delta = (event.get("choices") or [{}])[0].get("delta", {})
            if first is None and (delta.get("content") or delta.get("reasoning_content") or delta.get("reasoning")):
                first = time.monotonic()
            count = (event.get("usage") or {}).get("completion_tokens", count)
    end = time.monotonic()
    if first is None or type(count) is not int or count <= 0:
        raise RuntimeError("empty answer")
    return {"tokens": count, "first": first - begun, "seconds": end - begun}


def questions(url, seed, model=None):
    ask(url, "Say hello.", 16, 1, model)  # warm up
    out = {}
    for i, (name, (text, tokens)) in enumerate(ASKS.items()):
        # a different first line each time, so nothing is remembered from before
        out[name] = ask(url, f"Note {seed}-{i}.\n{text}", tokens, seed, model)
    return out


def others():
    """Snapshot before loading. It cannot rule out interference during the test."""
    try:
        apps = subprocess.run(["nvidia-smi", "--query-gpu=utilization.gpu,memory.used", "--format=csv,noheader,nounits"],
                              capture_output=True, text=True, timeout=10).stdout.strip()
    except (OSError, subprocess.TimeoutExpired):
        apps = ""
    return {"card": apps, "load": round(os.getloadavg()[0], 1)}


def serve(engine, model, flags, seed):
    with socket.socket() as s:
        s.bind(("127.0.0.1", 0))
        port = s.getsockname()[1]
    before = others()
    with tempfile.TemporaryFile() as log:
        child = subprocess.Popen([engine, "-m", model, "--host", "127.0.0.1", "--port", str(port), *flags],
                                 stdout=log, stderr=log, start_new_session=True)
        try:
            for _ in range(3600):
                if child.poll() is not None:
                    log.seek(0)
                    raise RuntimeError("engine stopped: " + log.read()[-600:].decode(errors="replace"))
                try:
                    with urllib.request.urlopen(f"http://127.0.0.1:{port}/health", timeout=2):
                        break
                except OSError:
                    time.sleep(0.25)
            else:
                raise RuntimeError("engine did not become ready")
            return {"before": before, "answers": questions(f"http://127.0.0.1:{port}", seed)}
        finally:
            if child.poll() is None:
                child.send_signal(signal.SIGTERM)
                try:
                    child.wait(30)
                except subprocess.TimeoutExpired:
                    child.kill()
                    child.wait()


def pace(run):
    """Seconds per 500 tokens, reading included, averaged over the four questions."""
    return statistics.mean(500 * a["seconds"] / a["tokens"] for a in run["answers"].values())


def read_result(path, target):
    """Import only speed options, never a shell command, server address or executable."""
    with open(path) as f:
        result = json.load(f)
    if not isinstance(result, dict) or not os.path.samefile(result["file"], target):
        raise ValueError("expected --tune --json output for this model")
    if result.get("out_of_date") or not result["settings"]:
        raise ValueError("no current winning settings in this result")
    flags = result["settings"]
    if not isinstance(flags, list) or not all(isinstance(s, str) for s in flags):
        raise ValueError("invalid settings")
    args = iter(flags)
    for flag in args:
        if flag == "--moe-cache-fit":
            continue
        if flag not in ("-lm", "-fitt", "-t", "-ub", "--spec-type", "--spec-draft-n-max", "-md"):
            raise ValueError(f"unexpected speed option {flag}")
        value = next(args, None)
        if not value or value.startswith("-"):
            raise ValueError(f"missing value for {flag}")
    tests = result["tests"]
    if not isinstance(tests, list) or [t["name"] for t in tests[-2:]] != ["stock settings, again", "the winner, again"]:
        raise ValueError("missing final race")
    if not tests[-1]["kept"] or tests[-1]["settings"] != flags or tests[-2]["settings"]:
        raise ValueError("missing matching final race")
    if any(t["problem"] or t["disturbed_by"] for t in tests[-2:]):
        raise ValueError("incomplete or disturbed final race")
    scores = [t["quiz_right"] for t in tests[-2:]]
    if not all(type(n) is int and 0 <= n <= 60 for n in scores):
        raise ValueError("missing quiz scores")
    return str(int(result["context"])), flags, {
        "stock": scores[0], "tuned": scores[1], "passed": scores[1] + 3 > scores[0],
        "engine": result["engine"], "measured_at": result["measured_at"],
    }


def summarize(runs):
    summary = {}
    for way, all_runs in runs.items():
        good = [pace(r) for r in all_runs if "answers" in r]
        if good:
            summary[way] = {"seconds": statistics.median(good), "best": min(good), "worst": max(good),
                            "failed": len(all_runs) - len(good)}
    return summary


def compare(summary, repeats):
    """Use the preregistered cutoffs. Overlapping repeat ranges cannot establish a gain."""
    if repeats < 2 or any(w not in summary or summary[w]["failed"] for w in ("default", "room", "by hand", "tuned")):
        return None
    baseline = min(("default", "room"), key=lambda w: summary[w]["seconds"])
    tuned = summary["tuned"]
    speedup = summary[baseline]["seconds"] / tuned["seconds"]
    manual = summary["by hand"]["seconds"] / tuned["seconds"]
    clear = tuned["worst"] < min(summary[w]["best"] for w in ("default", "room"))
    return {"baseline": baseline, "speedup": speedup, "noticeable": clear and speedup >= 1.25,
            "vs_by_hand": manual, "beats_by_hand": manual >= 1.10}


def main():
    p = argparse.ArgumentParser()
    p.add_argument("engine"), p.add_argument("target"), p.add_argument("out")
    p.add_argument("--by-hand")
    source = p.add_mutually_exclusive_group()
    source.add_argument("--tuned")
    source.add_argument("--result", help="JSON from doomforge --tune NAME --json")
    p.add_argument("--context"), p.add_argument("--repeats", type=int, default=3)
    p.add_argument("--name", default="running"), p.add_argument("--model")
    a = p.parse_args()
    if a.repeats < 1:
        p.error("--repeats must be positive")
    inputs = [a.engine, a.target] if a.engine != "-" else []
    if a.result:
        inputs.append(a.result)
    if os.path.realpath(a.out) in map(os.path.realpath, inputs):
        p.error("choose an output file separate from the inputs")
    quiz = None
    tuned = shlex.split(a.tuned) if a.tuned is not None else None
    if a.result:
        if a.engine == "-" or a.context:
            p.error("--result needs a local engine and no --context override")
        try:
            a.context, tuned, quiz = read_result(a.result, a.target)
        except (KeyError, ValueError, TypeError, OSError) as error:
            p.error(f"cannot use this tuning result: {error}")
    ways = {"default": [], "room": ["-c", a.context or "16384"]}
    if a.by_hand is not None:
        ways["by hand"] = ways["room"] + shlex.split(a.by_hand)
    if tuned is not None:
        ways["tuned"] = ways["room"] + (["-np", "1"] if a.result else []) + tuned
    if a.engine == "-":
        ways = {a.name: None}
    runs = {way: [] for way in ways}

    def save(comparison):
        data = {"target": a.target, "engine": a.engine, "ways": ways, "summary": summarize(runs),
                "runs": runs, "comparison": comparison, "quiz": quiz, "repeats": a.repeats}
        with tempfile.NamedTemporaryFile(mode="w", dir=os.path.dirname(os.path.abspath(a.out)), delete=False) as f:
            json.dump(data, f, indent=1)
        os.replace(f.name, a.out)

    for n in range(a.repeats):
        order = list(ways)
        random.Random(n).shuffle(order)
        for way in order:
            seed = 5000 + n
            try:
                run = {"before": others(), "answers": questions(a.target, seed, a.model)} if ways[way] is None else serve(a.engine, a.target, ways[way], seed)
                print(f"{way:>8} #{n + 1}: {pace(run):6.2f} s per 500 tokens", file=sys.stderr, flush=True)
            except (RuntimeError, OSError, ValueError) as e:
                run = {"problem": str(e)}
                print(f"{way:>8} #{n + 1}: {e}", file=sys.stderr, flush=True)
            runs[way].append(run)
            save(None)  # An interrupted run still has its measurements, with no verdict.
    summary = summarize(runs)
    comparison = compare(summary, a.repeats)
    for way, data in summary.items():
        print(f"{way:>8}: {data['seconds']:.2f} s ({data['best']:.2f} to {data['worst']:.2f})")
    if comparison:
        print(f"Against {comparison['baseline']} {comparison['speedup']:.2f}x. Against manual settings {comparison['vs_by_hand']:.2f}x.")
        print("Noticeable gain." if comparison["noticeable"] else "No clear gain of at least 1.25x.")
    if quiz:
        print(f"Original quiz out of 60, stock {quiz['stock']}, tuned {quiz['tuned']}.")
    save(comparison)
    if any("problem" in run for group in runs.values() for run in group):
        sys.exit("One or more runs failed. See the output file for details.")


if __name__ == "__main__":
    main()
