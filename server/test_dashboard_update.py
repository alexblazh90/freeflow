"""Unit tests for FreeFlow dashboard auto-update endpoints."""
import json
import sys
import tempfile
import types
import unittest
from pathlib import Path
from unittest import mock


def _install_stubs():
    if "winsound" not in sys.modules:
        winsound = types.ModuleType("winsound")
        winsound.SND_FILENAME = 0
        winsound.SND_ASYNC = 0
        winsound.PlaySound = lambda *a, **kw: None
        sys.modules["winsound"] = winsound

    if "fastapi" not in sys.modules:
        fastapi = types.ModuleType("fastapi")

        class _Router:
            def get(self, *a, **kw):
                return lambda fn: fn

            def post(self, *a, **kw):
                return lambda fn: fn

            def put(self, *a, **kw):
                return lambda fn: fn

        fastapi.APIRouter = _Router
        fastapi.Request = object
        sys.modules["fastapi"] = fastapi

        responses = types.ModuleType("fastapi.responses")
        responses.FileResponse = object
        responses.HTMLResponse = object
        responses.Response = object
        sys.modules["fastapi.responses"] = responses


_install_stubs()
sys.path.insert(0, str(Path(__file__).resolve().parent))
import dashboard  # noqa: E402


class TestDashboardUpdate(unittest.TestCase):
    def setUp(self):
        self.tmp = tempfile.TemporaryDirectory()
        self.cfg_dir = Path(self.tmp.name)
        self.root_dir = self.cfg_dir / "root"
        self.root_dir.mkdir(parents=True, exist_ok=True)
        (self.root_dir / "freeflow.exe").write_bytes(b"MZ")
        self.orig_cfg_dir = dashboard.CFG_DIR
        self.orig_root = dashboard.ROOT
        dashboard.CFG_DIR = self.cfg_dir
        dashboard.ROOT = self.root_dir

    def tearDown(self):
        dashboard.CFG_DIR = self.orig_cfg_dir
        dashboard.ROOT = self.orig_root
        self.tmp.cleanup()

    def test_update_get_defaults_when_missing(self):
        res = dashboard.api_update_get()
        self.assertEqual(res["status"], "idle")
        self.assertIn("current_version", res)

    def test_update_get_reads_state_file(self):
        state = {
            "current_version": "1.1.0",
            "status": "available",
            "available_version": "1.2.0",
            "download_url": "https://example.com/FreeFlow-Setup.exe",
            "error": None,
            "checked_at": "2026-12-10T22:00:00Z",
        }
        (self.cfg_dir / "update_state.json").write_text(json.dumps(state), encoding="utf-8")
        res = dashboard.api_update_get()
        self.assertEqual(res["status"], "available")
        self.assertEqual(res["available_version"], "1.2.0")

    def test_update_get_handles_corrupt_json(self):
        (self.cfg_dir / "update_state.json").write_text("{bad json", encoding="utf-8")
        res = dashboard.api_update_get()
        self.assertEqual(res["status"], "idle")

    def test_update_check_spawns_freeflow_flag(self):
        with mock.patch.object(dashboard.subprocess, "Popen") as popen:
            res = dashboard.api_update_check()
        self.assertTrue(res["ok"])
        args = popen.call_args[0][0]
        self.assertEqual(args, [str(self.root_dir / "freeflow.exe"), "--update-check"])

    def test_update_install_spawns_freeflow_flag(self):
        with mock.patch.object(dashboard.subprocess, "Popen") as popen:
            res = dashboard.api_update_install()
        self.assertTrue(res["ok"])
        args = popen.call_args[0][0]
        self.assertEqual(args, [str(self.root_dir / "freeflow.exe"), "--update-install"])

    def test_update_trigger_fails_cleanly_if_exe_missing(self):
        (self.root_dir / "freeflow.exe").unlink()
        res = dashboard.api_update_check()
        self.assertFalse(res["ok"])
        self.assertIn("error", res)


if __name__ == "__main__":
    unittest.main()
