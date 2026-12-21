"""The Containerfile's policy line pins both the ArkaOS and the Nizho repository.

Runs the python snippet from the Containerfile against a fake policy file."""
import hashlib
import json
from pathlib import Path
import re
import subprocess
import sys
import tempfile
import unittest

ROOT = Path(__file__).resolve().parent.parent
CONTAINERFILE = (ROOT / "Containerfile").read_text()


def policy_snippet():
    match = re.search(r"RUN python3 -c '(import json, os; p=\"/etc/containers/policy.json\".*?)' && \\\n", CONTAINERFILE, re.S)
    assert match, "policy RUN line not found"
    return match.group(1).replace("\\\n", "")


class SwitchPolicyTest(unittest.TestCase):
    def run_snippet(self, tmp, existing):
        etc = Path(tmp) / "etc/containers/policy.json"
        usr = Path(tmp) / "usr/share/containers/policy.json"
        base = {"default": [{"type": "insecureAcceptAnything"}], "transports": {"docker-daemon": {"": [{"type": "insecureAcceptAnything"}]}}}
        if existing:
            etc.parent.mkdir(parents=True)
            etc.write_text(json.dumps(base))
        else:
            usr.parent.mkdir(parents=True)
            usr.write_text(json.dumps(base))
            etc.parent.mkdir(parents=True)
        code = policy_snippet().replace("/etc/containers/policy.json", str(etc)).replace("/usr/share/containers/policy.json", str(usr))
        subprocess.run([sys.executable, "-I", "-c", code], check=True)
        return json.loads(etc.read_text())

    def check(self, policy):
        docker = policy["transports"]["docker"]
        self.assertEqual(docker["ghcr.io/thulasiramk-2310/arka"], [{"type": "sigstoreSigned", "keyPath": "/etc/pki/containers/arka.pub", "signedIdentity": {"type": "matchRepository"}}])
        self.assertEqual(docker["ghcr.io/nizho-os/nizho"], [{"type": "sigstoreSigned", "keyPath": "/etc/pki/containers/nizho.pub", "signedIdentity": {"type": "matchRepository"}}])
        self.assertIn("docker-daemon", policy["transports"])
        self.assertEqual(policy["default"], [{"type": "insecureAcceptAnything"}])

    def test_from_etc_policy(self):
        with tempfile.TemporaryDirectory() as tmp:
            self.check(self.run_snippet(tmp, True))

    def test_from_usr_share_policy(self):
        with tempfile.TemporaryDirectory() as tmp:
            self.check(self.run_snippet(tmp, False))

    def test_files_copied_and_asserted(self):
        self.assertIn("COPY containers/nizho.pub /etc/pki/containers/nizho.pub", CONTAINERFILE)
        self.assertIn("COPY containers/nizho.yaml /etc/containers/registries.d/nizho.yaml", CONTAINERFILE)
        self.assertIn("test -s /etc/pki/containers/nizho.pub", CONTAINERFILE)
        self.assertTrue((ROOT / "containers/nizho.pub").stat().st_size > 0)
        self.assertEqual(hashlib.sha256((ROOT / "containers/nizho.pub").read_bytes()).hexdigest(),
                         "62376c307e7f27f580e65c4905a9b8951220ae82d54e17ba2ef0af7480384d5e")
        self.assertNotEqual((ROOT / "containers/nizho.pub").read_bytes(), (ROOT / "cosign.pub").read_bytes())
        self.assertIn("ghcr.io/nizho-os/nizho:", (ROOT / "containers/nizho.yaml").read_text())


if __name__ == "__main__":
    unittest.main()
