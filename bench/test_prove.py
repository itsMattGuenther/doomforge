"""Checks for the independent benchmark. No engine, GPU or model required."""
import contextlib
import io
import json
from pathlib import Path
import tempfile
import unittest
from unittest.mock import patch

import prove


class Benchmark(unittest.TestCase):
    def test_gain_must_clear_both_baselines_and_repeat_spread(self):
        def times(seconds):
            return {"best": seconds, "worst": seconds, "seconds": seconds, "failed": 0}

        results = {"default": times(12), "room": times(10), "by hand": times(8.8), "tuned": times(8)}
        comparison = prove.compare(results, 3)
        self.assertEqual(comparison["baseline"], "room")
        self.assertTrue(comparison["noticeable"])
        self.assertTrue(comparison["beats_by_hand"])
        results["tuned"]["worst"] = 10
        self.assertFalse(prove.compare(results, 3)["noticeable"])
        results["default"] = times(9)
        self.assertFalse(prove.compare(results, 3)["noticeable"])
        results["room"]["failed"] = 1
        self.assertIsNone(prove.compare(results, 3))
        del results["room"]
        self.assertIsNone(prove.compare(results, 3))

    def test_pace_and_missing_repeats(self):
        answers = {name: {"seconds": n + 1, "tokens": 100} for n, name in enumerate(prove.ASKS)}
        run = {"answers": answers}
        self.assertEqual(prove.pace(run), 12.5)
        summary = prove.summarize({"tuned": [run, {"problem": "stopped"}]})
        self.assertEqual(summary["tuned"]["failed"], 1)
        self.assertIsNone(prove.compare(summary, 1))

    def test_failed_or_interrupted_run_leaves_evidence_without_a_verdict(self):
        with tempfile.TemporaryDirectory() as folder:
            out = Path(folder) / "out.json"
            argv = ["prove.py", "engine", "model", str(out), "--by-hand=-t 4", "--tuned=-t 8", "--repeats=2"]
            run = {"answers": {name: {"seconds": 1, "tokens": 100} for name in prove.ASKS}}
            with patch("sys.argv", argv), contextlib.redirect_stderr(io.StringIO()), contextlib.redirect_stdout(io.StringIO()):
                with patch.object(prove, "serve", side_effect=[run, KeyboardInterrupt()]):
                    with self.assertRaises(KeyboardInterrupt):
                        prove.main()
                partial = json.loads(out.read_text())
                self.assertIsNone(partial["comparison"])
                self.assertEqual(sum(map(len, partial["runs"].values())), 1)
                with patch.object(prove, "serve", side_effect=[RuntimeError("failed")] + [run] * 7):
                    with self.assertRaises(SystemExit):
                        prove.main()
                failed = json.loads(out.read_text())
                self.assertIsNone(failed["comparison"])
                self.assertEqual(sum(s["failed"] for s in failed["summary"].values()), 1)

    def test_result_must_match_the_model_and_rematch(self):
        with tempfile.TemporaryDirectory() as folder:
            model = Path(folder) / "model.gguf"
            model.touch()
            path = Path(folder) / "tune.json"
            flags = ["--spec-type", "draft-mtp", "-md", "/some folder/mtp.gguf"]
            stock = {"name": "stock settings, again", "settings": [], "kept": False, "quiz_right": 58, "problem": None, "disturbed_by": None}
            winner = dict(stock, name="the winner, again", settings=flags, kept=True, quiz_right=56)
            result = {"file": str(model), "settings": flags, "tests": [stock, winner], "context": 8192,
                      "engine": "test", "measured_at": 1234}

            def read():
                path.write_text(json.dumps(result))
                return prove.read_result(path, model)

            context, settings, quiz = read()
            self.assertEqual((context, settings), ("8192", flags))
            self.assertTrue(quiz["passed"])
            winner["quiz_right"] = 55
            self.assertFalse(read()[2]["passed"])
            with self.assertRaises(ValueError):
                prove.read_result(path, path)
            for key, bad in [("disturbed_by", "game"), ("quiz_right", None), ("settings", []), ("kept", False)]:
                value = winner[key]
                winner[key] = bad
                with self.assertRaises(ValueError):
                    read()
                winner[key] = value
            flags.extend(["--host", "0.0.0.0"])
            with self.assertRaises(ValueError):
                read()


if __name__ == "__main__":
    unittest.main()
