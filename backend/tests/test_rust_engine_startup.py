"""Production/default and PeSTO fallback launch-policy tests."""

from __future__ import annotations

import os
import unittest
from io import StringIO
from unittest.mock import MagicMock, patch

from app.engine.rust_engine import RustEngine


PAIR82_FEN = "1r6/8/8/3k4/P7/K7/8/5R2 w - - 29 74"


def fake_process() -> MagicMock:
    proc = MagicMock()
    proc.stdin = StringIO()
    proc.stdout = StringIO("uciok\nreadyok\n")
    proc.stderr = StringIO()
    proc.poll.return_value = None
    return proc


class TestRustEngineStartup(unittest.TestCase):
    @patch("app.engine.rust_engine.os.path.isfile", return_value=True)
    @patch("app.engine.rust_engine.subprocess.Popen")
    def test_nnue_is_the_production_default(self, popen: MagicMock, _isfile: MagicMock) -> None:
        popen.return_value = fake_process()
        with patch.dict(os.environ, {}, clear=False):
            os.environ.pop("PYRO_NO_NNUE", None)
            engine = RustEngine(path="pyro.exe")

        self.assertEqual(popen.call_args.args[0], ["pyro.exe"])
        self.assertFalse(engine.no_nnue)
        self.assertEqual(engine.eval_mode, "SCReLU-512 NNUE")
        self.assertIn("setoption name Threads value 4\n", engine.proc.stdin.getvalue())

    @patch("app.engine.rust_engine.os.path.isfile", return_value=True)
    @patch("app.engine.rust_engine.subprocess.Popen")
    def test_env_retains_pesto_fallback(self, popen: MagicMock, _isfile: MagicMock) -> None:
        popen.return_value = fake_process()
        with patch.dict(os.environ, {"PYRO_NO_NNUE": "1"}):
            engine = RustEngine(path="pyro.exe")

        self.assertEqual(popen.call_args.args[0], ["pyro.exe", "--no-nnue"])
        self.assertTrue(engine.no_nnue)
        self.assertEqual(engine.eval_mode, "PeSTO+Tal (--no-nnue)")
        self.assertIn("setoption name Threads value 4\n", engine.proc.stdin.getvalue())

    @patch("app.engine.rust_engine.os.path.isfile", return_value=True)
    @patch("app.engine.rust_engine.subprocess.Popen")
    def test_bestmove_only_fallback_preserves_missing_score(
        self, popen: MagicMock, _isfile: MagicMock
    ) -> None:
        popen.return_value = fake_process()
        engine = RustEngine(path="pyro.exe")
        engine.proc.stdout = StringIO("bestmove a4a5\n")

        move, eval_cp = engine.best_move(PAIR82_FEN)

        self.assertEqual(move, "a4a5")
        self.assertIsNone(eval_cp)
        self.assertNotEqual(eval_cp, 0)

    @patch("app.engine.rust_engine.os.path.isfile", return_value=True)
    @patch("app.engine.rust_engine.subprocess.Popen")
    def test_scored_bestmove_preserves_integer_cp(
        self, popen: MagicMock, _isfile: MagicMock
    ) -> None:
        popen.return_value = fake_process()
        engine = RustEngine(path="pyro.exe")
        engine.proc.stdout = StringIO(
            "info depth 5 score cp 117 nodes 22097 time 80 nps 276212\n"
            "bestmove f1d1\n"
        )

        move, eval_cp = engine.best_move(PAIR82_FEN)

        self.assertEqual(move, "f1d1")
        self.assertEqual(eval_cp, 117)


if __name__ == "__main__":
    unittest.main()
