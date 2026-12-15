import json
from pathlib import Path
import subprocess
import sys
import tempfile
import unittest

SCRIPT=Path(__file__).with_name("package.py")


class ReleaseGuardTests(unittest.TestCase):
    def test_wrong_tag_does_not_build(self):
        with tempfile.TemporaryDirectory() as d:
            result=subprocess.run([sys.executable,SCRIPT,"--tag","v0.0.0-not-this-version","--output",d],capture_output=True)
            self.assertNotEqual(result.returncode,0)
            self.assertIn(b"tag must match",result.stderr)
            self.assertFalse(list(Path(d).iterdir()))

    def test_failing_binary_stages_nothing(self):
        with tempfile.TemporaryDirectory() as d:
            result=subprocess.run([sys.executable,SCRIPT,"--test-binary","/usr/bin/false","--output",d],capture_output=True)
            self.assertNotEqual(result.returncode,0)
            self.assertIn(b"exited before readiness",result.stderr)
            self.assertFalse(list(Path(d).iterdir()))
