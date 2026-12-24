#!/usr/bin/env python3
"""Times one model several ways, independently of DOOMFORGE. See README.md.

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
    if first is None or not count:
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
    """What else is busy. A disturbed run is marked, never hidden."""
    try:
        apps = subprocess.run(["nvidia-smi", "--query-gpu=utilization.gpu,memory.used", "--format=csv,noheader,nounits"],
                              capture_output=True, text=True, timeout=10).stdout.strip()
    except OSError:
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
                    urllib.request.urlopen(f"http://127.0.0.1:{port}/health", timeout=2)
                    break
                except OSError:
                    time.sleep(0.25)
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


def main():
    p = argparse.ArgumentParser()
    p.add_argument("engine"), p.add_argument("target"), p.add_argument("out")
    p.add_argument("--by-hand"), p.add_argument("--tuned")
    p.add_argument("--context", default="16384"), p.add_argument("--repeats", type=int, default=3)
    p.add_argument("--name", default="running"), p.add_argument("--model")
    a = p.parse_args()
    ways = {"default": [], "room": ["-c", a.context]}
    if a.by_hand is not None:
        ways["by hand"] = ways["room"] + shlex.split(a.by_hand)
    if a.tuned is not None:
        ways["tuned"] = ways["room"] + shlex.split(a.tuned)
    if a.engine == "-":
        ways = {a.name: None}
    runs = {way: [] for way in ways}
    for n in range(a.repeats):
        order = list(ways)
        random.Random(n).shuffle(order)
        for way in order:
            seed = 5000 + n
            try:
                run = {"before": others(), "answers": questions(a.target, seed, a.model)} if ways[way] is None else serve(a.engine, a.target, ways[way], seed)
                print(f"{way:>8} #{n + 1}: {pace(run):6.2f} s per 500 tokens", file=sys.stderr, flush=True)
            except (RuntimeError, OSError) as e:
                run = {"problem": str(e)}
                print(f"{way:>8} #{n + 1}: {e}", file=sys.stderr, flush=True)
            runs[way].append(run)
    summary = {}
    for way, all_runs in runs.items():
        good = [pace(r) for r in all_runs if "answers" in r]
        if good:
            summary[way] = {"seconds": statistics.median(good), "best": min(good), "worst": max(good), "failed": len(all_runs) - len(good)}
            print(f"{way:>8}: {summary[way]['seconds']:.2f} s ({min(good):.2f} to {max(good):.2f})")
    with open(a.out, "w") as f:
        json.dump({"target": a.target, "ways": ways, "summary": summary, "runs": runs}, f, indent=1)


if __name__ == "__main__":
    main()
