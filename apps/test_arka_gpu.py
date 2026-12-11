"""arka gpu, run against fake commands, a fake sysfs and scripted answers.
Nothing here calls bootc, mokutil or systemctl, and nothing reads the host's hardware."""
import contextlib
import importlib.machinery
import importlib.util
import io
import json
import os
import re
import tempfile
import unittest

HERE = os.path.dirname(os.path.abspath(__file__))
loader = importlib.machinery.SourceFileLoader("arka_gpu_under_test", os.path.join(HERE, "arka-install"))
spec = importlib.util.spec_from_loader("arka_gpu_under_test", loader)
arka = importlib.util.module_from_spec(spec)
loader.exec_module(arka)

BASE = "ghcr.io/thulasiramk-2310/arka:latest"
NVIDIA = "ghcr.io/thulasiramk-2310/arka-nvidia:latest"


def bootc_json(booted=BASE, staged=None):
    def slot(img):
        return {"image": {"image": {"image": img, "transport": "registry"}}} if img else None
    return json.dumps({"status": {"booted": slot(booted), "staged": slot(staged)}})


class Harness:
    """Fake world. sb: 'enabled' | 'disabled' | '' (mokutil gives no answer)."""

    def __init__(self, sb="enabled", enrolled=False, booted=BASE, staged=None, gpus=(("0x10de", "0x030200", "none"),),
                 root=True, answers=(), import_rc=0, switch_rc=0, check_text=None, policy=True):
        self.sb, self.enrolled, self.booted, self.staged = sb, enrolled, booted, staged
        self.root, self.import_rc, self.switch_rc = root, import_rc, switch_rc
        self.answers = list(answers)
        self.questions, self.calls = [], []
        self.tmp = tempfile.TemporaryDirectory(prefix="arka-gpu-test-")
        pci = os.path.join(self.tmp.name, "bus", "pci", "devices")
        os.makedirs(pci)
        for i, (vendor, cls, drv) in enumerate(gpus):
            d = os.path.join(pci, f"0000:0{i}:00.0")
            os.makedirs(d)
            self.write(os.path.join(d, "vendor"), vendor + "\n")
            self.write(os.path.join(d, "class"), cls + "\n")
            if drv != "none":
                os.symlink(os.path.join(self.tmp.name, "drivers", drv), os.path.join(d, "driver"))
        self.policy_file = os.path.join(self.tmp.name, "policy.json")
        self.reg_dir = os.path.join(self.tmp.name, "registries.d")
        os.makedirs(self.reg_dir)
        if policy:
            scope = {"ghcr.io/thulasiramk-2310/arka-nvidia": [{"type": "sigstoreSigned", "keyPath": "/k"}]}
            self.write(self.policy_file, json.dumps({"transports": {"docker": scope}}))
            self.write(os.path.join(self.reg_dir, "arka.yaml"), "docker:\n  ghcr.io/thulasiramk-2310/arka-nvidia:\n    use-sigstore-attachments: true\n")
        self.check_file = os.path.join(self.tmp.name, "nvidia-check.txt")
        if check_text is not None:
            self.write(self.check_file, check_text)

    @staticmethod
    def write(path, text):
        with open(path, "w") as f:
            f.write(text)

    def run(self, cmd, capture=False):
        self.calls.append(list(cmd))
        if cmd[:2] == ["mokutil", "--sb-state"]:
            return (0, f"SecureBoot {self.sb}\n") if self.sb else (127, "")
        if cmd[:2] == ["mokutil", "--test-key"]:
            return (0 if self.enrolled else 1), ""
        if cmd[:2] == ["mokutil", "--import"]:
            return self.import_rc, ""
        if cmd[:2] == ["mokutil", "--delete"]:
            return 0, ""
        if cmd[:3] == ["bootc", "status", "--json"]:
            return 0, bootc_json(self.booted, self.staged)
        if cmd[:2] == ["bootc", "switch"]:
            return self.switch_rc, ""
        return 0, ""

    def ask(self, question):
        self.questions.append(question)
        return self.answers.pop(0) if self.answers else False

    def go(self, *argv):
        saved = (arka.run, arka.ask, arka.geteuid, arka.SYSFS, arka.CHECK_FILE, arka.CERT, arka.POLICY, arka.REGISTRIES_DIR)
        arka.run, arka.ask = self.run, self.ask
        arka.geteuid = lambda: 0 if self.root else 1000
        arka.SYSFS, arka.CHECK_FILE, arka.CERT = self.tmp.name, self.check_file, "/cert.der"
        arka.POLICY, arka.REGISTRIES_DIR = self.policy_file, self.reg_dir
        out, err, code = io.StringIO(), io.StringIO(), 0
        try:
            with contextlib.redirect_stdout(out), contextlib.redirect_stderr(err):
                try:
                    arka.cmd_gpu(list(argv))
                except SystemExit as e:
                    code = e.code if isinstance(e.code, int) else 1
        finally:
            arka.run, arka.ask, arka.geteuid, arka.SYSFS, arka.CHECK_FILE, arka.CERT, arka.POLICY, arka.REGISTRIES_DIR = saved
            self.tmp.cleanup()
        return code, out.getvalue(), err.getvalue()

    def ran(self, *prefix):
        return [c for c in self.calls if c[:len(prefix)] == list(prefix)]


class Root(unittest.TestCase):
    def test_refuses_without_root_and_runs_nothing(self):
        for sub in ("status", "enable", "disable"):
            h = Harness(root=False)
            code, _, err = h.go(sub, "--yes")
            self.assertNotEqual(code, 0)
            self.assertIn("needs root", err)
            self.assertEqual(h.calls, [])

    def test_unknown_subcommand_is_usage(self):
        code, _, err = Harness().go("frobnicate")
        self.assertEqual(code, 2)
        self.assertIn("usage", err)


class Enable(unittest.TestCase):
    def test_refuses_without_an_nvidia_card(self):
        h = Harness(gpus=(("0x1002", "0x030000", "amdgpu"),))
        code, _, err = h.go("enable", "--yes")
        self.assertNotEqual(code, 0)
        self.assertIn("no NVIDIA graphics card", err)
        self.assertEqual(h.ran("bootc", "switch"), [])

    def test_refuses_when_the_policy_has_no_entry_for_the_nvidia_image(self):
        h = Harness(policy=False, sb="disabled")
        code, _, err = h.go("enable", "--yes")
        self.assertNotEqual(code, 0)
        self.assertIn("no entry for it", err)
        self.assertEqual(h.ran("bootc", "switch") + h.ran("mokutil", "--import"), [])

    def test_refuses_when_the_policy_entry_is_not_a_signature_check(self):
        h = Harness(sb="disabled")
        h.write(h.policy_file, json.dumps({"transports": {"docker": {"ghcr.io/thulasiramk-2310/arka-nvidia": [{"type": "insecureAcceptAnything"}]}}}))
        code, _, _ = h.go("enable", "--yes")
        self.assertNotEqual(code, 0)
        self.assertEqual(h.ran("bootc", "switch"), [])

    def test_refuses_when_the_registry_entry_is_missing(self):
        h = Harness(sb="disabled")
        h.write(os.path.join(h.reg_dir, "arka.yaml"), "docker:\n  ghcr.io/thulasiramk-2310/arka:\n    use-sigstore-attachments: true\n")
        code, _, _ = h.go("enable", "--yes")
        self.assertNotEqual(code, 0)
        self.assertEqual(h.ran("bootc", "switch"), [])

    def test_the_default_image_ships_the_entries_the_check_looks_for(self):
        root = os.path.join(HERE, "..")
        with open(os.path.join(root, "containers", "arka.yaml")) as f:
            self.assertIn(arka.IMAGE_NVIDIA + ":", f.read())
        with open(os.path.join(root, "Containerfile")) as f:
            text = f.read()
        self.assertIn('"arka", "arka-nvidia"', text)
        self.assertIn("COPY keys/arka-kmod.der /usr/share/arkaos/keys/arka-kmod.der", text)

    def test_an_nvidia_audio_device_is_not_a_graphics_card(self):
        h = Harness(gpus=(("0x10de", "0x040300", "none"),))
        code, _, _ = h.go("enable", "--yes")
        self.assertNotEqual(code, 0)

    def test_any_overrides_the_card_check(self):
        h = Harness(gpus=(("0x1002", "0x030000", "amdgpu"),), sb="disabled")
        code, _, _ = h.go("enable", "--any", "--yes")
        self.assertEqual(code, 0)
        self.assertEqual(len(h.ran("bootc", "switch")), 1)

    def test_secure_boot_on_imports_the_key_before_switching(self):
        h = Harness(sb="enabled", enrolled=False, answers=[True, False])
        code, out, _ = h.go("enable")
        self.assertEqual(code, 0)
        imp, sw = h.ran("mokutil", "--import"), h.ran("bootc", "switch")
        self.assertEqual(imp, [["mokutil", "--import", "/cert.der"]])
        self.assertEqual(sw, [["bootc", "switch", NVIDIA]])
        self.assertLess(h.calls.index(imp[0]), h.calls.index(sw[0]))
        self.assertEqual(h.questions, ["Switch to the NVIDIA image?", "Restart now?"])
        self.assertIn("next start", out)

    def test_secure_boot_on_but_key_already_enrolled_skips_the_import(self):
        h = Harness(sb="enabled", enrolled=True)
        h.go("enable", "--yes")
        self.assertEqual(h.ran("mokutil", "--import"), [])
        self.assertEqual(len(h.ran("bootc", "switch")), 1)

    def test_secure_boot_off_needs_no_key(self):
        h = Harness(sb="disabled")
        code, out, _ = h.go("enable", "--yes")
        self.assertEqual(code, 0)
        self.assertEqual(h.ran("mokutil", "--import"), [])
        self.assertIn("Secure Boot is off", out)
        self.assertNotIn("blue screen", out)

    def test_saying_no_changes_nothing(self):
        h = Harness(sb="enabled", answers=[False])
        code, out, _ = h.go("enable")
        self.assertEqual(code, 3)
        self.assertEqual(h.ran("mokutil", "--import"), [])
        self.assertEqual(h.ran("bootc", "switch"), [])
        self.assertIn("Nothing changed", out)

    def test_failed_key_import_stops_before_the_switch(self):
        h = Harness(sb="enabled", import_rc=1)
        code, _, err = h.go("enable", "--yes")
        self.assertNotEqual(code, 0)
        self.assertEqual(h.ran("bootc", "switch"), [])
        self.assertIn("nothing was changed", err)

    def test_failed_switch_exit_code_is_passed_on(self):
        h = Harness(sb="disabled", switch_rc=5)
        code, _, err = h.go("enable", "--yes")
        self.assertEqual(code, 5)
        self.assertIn("couldn't switch", err)

    def test_failed_switch_cancels_the_pending_key(self):
        h = Harness(sb="enabled", enrolled=False, switch_rc=5)
        h.go("enable", "--yes")
        self.assertEqual(h.ran("mokutil", "--revoke-import"), [["mokutil", "--revoke-import"]])

    def test_on_the_variant_without_the_key_enrols_it(self):
        h = Harness(booted=NVIDIA, sb="enabled", enrolled=False, answers=[False])
        code, out, _ = h.go("enable")
        self.assertEqual(code, 0)
        self.assertEqual(h.ran("mokutil", "--import"), [["mokutil", "--import", "/cert.der"]])
        self.assertEqual(h.ran("bootc", "switch"), [])

    def test_unknown_secure_boot_state_refuses(self):
        h = Harness(sb="")
        code, _, err = h.go("enable", "--yes")
        self.assertNotEqual(code, 0)
        self.assertEqual(h.ran("bootc", "switch"), [])
        self.assertIn("couldn't tell whether Secure Boot is on", err)

    def test_already_on_the_variant_does_nothing(self):
        for booted, staged in ((NVIDIA, None), (BASE, NVIDIA)):
            h = Harness(booted=booted, staged=staged, sb="disabled")
            code, out, _ = h.go("enable", "--yes")
            self.assertEqual(code, 0)
            self.assertEqual(h.ran("bootc", "switch"), [])
            self.assertIn("Nothing changed", out)

    def test_hidden_tag_picks_the_candidate_image(self):
        h = Harness(sb="disabled")
        h.go("enable", "--yes", "--tag", "candidate-1")
        self.assertEqual(h.ran("bootc", "switch"), [["bootc", "switch", "ghcr.io/thulasiramk-2310/arka-nvidia:candidate-1"]])

    def test_restart_yes_reboots(self):
        h = Harness(sb="disabled", answers=[True])
        h.go("enable", "--yes")
        self.assertEqual(h.ran("systemctl", "reboot"), [["systemctl", "reboot"]])

    def test_explanation_is_plain_and_complete(self):
        h = Harness(sb="enabled", answers=[False])
        _, out, _ = h.go("enable")
        for phrase in ("NVIDIA's closed code", "RPM Fusion, a third party", "builds the kernel module from NVIDIA's open source",
                       "signs it with the ArkaOS", "has not reviewed NVIDIA's code", "trust the ArkaOS key for kernel modules",
                       "blue screen (MokManager)", "Enroll MOK, Continue", "Yes, type the password you just chose, then Reboot",
                       "goes back to the previous version",
                       "/usr/share/licenses/arkaos-nvidia/"):
            self.assertIn(phrase, " ".join(out.split()), phrase)

    def test_no_claims_the_mechanism_cannot_prove(self):
        h = Harness(sb="enabled", answers=[False])
        _, out, _ = h.go("enable")
        text = re.sub(r"Secure Boot", "", out + arka.GPU_SB_OFF_TEXT).lower()
        for word in ("safe", "secure", "private", "protect", "audited", "verified", "trusted by"):
            self.assertNotIn(word, text, word)


class Disable(unittest.TestCase):
    def test_switches_back_to_the_default_image(self):
        h = Harness(booted=NVIDIA, sb="disabled")
        code, _, _ = h.go("disable")
        self.assertEqual(code, 0)
        self.assertEqual(h.ran("bootc", "switch"), [["bootc", "switch", BASE]])
        self.assertEqual(h.ran("mokutil", "--delete"), [])

    def test_offers_to_delete_an_enrolled_key_and_does_it_only_on_yes(self):
        h = Harness(booted=NVIDIA, sb="enabled", enrolled=True, answers=[True, False])
        h.go("disable")
        self.assertEqual(h.ran("mokutil", "--delete"), [["mokutil", "--delete", "/cert.der"]])
        self.assertEqual(h.questions[0], "Remove the ArkaOS key?")
        h = Harness(booted=NVIDIA, sb="enabled", enrolled=True, answers=[False, False])
        h.go("disable")
        self.assertEqual(h.ran("mokutil", "--delete"), [])

    def test_no_key_offer_when_it_was_never_enrolled(self):
        h = Harness(booted=NVIDIA, sb="enabled", enrolled=False)
        h.go("disable")
        self.assertNotIn("Remove the ArkaOS key?", h.questions)

    def test_on_the_default_image_nothing_changes(self):
        h = Harness(booted=BASE)
        code, out, _ = h.go("disable")
        self.assertEqual(code, 0)
        self.assertEqual(h.ran("bootc", "switch"), [])

    def test_can_cancel_a_staged_switch(self):
        h = Harness(booted=BASE, staged=NVIDIA, sb="disabled")
        h.go("disable")
        self.assertEqual(h.ran("bootc", "switch"), [["bootc", "switch", BASE]])


class Status(unittest.TestCase):
    def test_reports_everything_it_knows(self):
        h = Harness(booted=NVIDIA, sb="enabled", enrolled=True, gpus=(("0x1002", "0x030000", "amdgpu"), ("0x10de", "0x030200", "nvidia")),
                    check_text="ok: the nvidia driver is running the NVIDIA graphics card\n")
        code, out, _ = h.go("status")
        self.assertEqual(code, 0)
        self.assertIn(f"Booted image:      {NVIDIA}", out)
        self.assertIn("Secure Boot:       on", out)
        self.assertIn("ArkaOS key:        enrolled", out)
        self.assertIn("AMD 0000:00:00.0, driver in use: amdgpu", out)
        self.assertIn("NVIDIA 0000:01:00.0, driver in use: nvidia", out)
        self.assertIn("Last driver check: ok: the nvidia driver", out)
        self.assertEqual([c for c in h.calls if c[0] == "bootc" and c[1] != "status"], [])

    def test_key_line_only_matters_with_secure_boot_on(self):
        h = Harness(sb="disabled")
        _, out, _ = h.go("status")
        self.assertNotIn("ArkaOS key", out)
        self.assertIn("no result yet", out)

    def test_unreadable_bootc_and_no_card_are_said_not_hidden(self):
        h = Harness(sb="", gpus=())
        h.run = lambda cmd, capture=False: (1, "")
        _, out, _ = h.go("status")
        self.assertIn("unknown (bootc did not answer)", out)
        self.assertIn("Secure Boot:       unknown", out)
        self.assertIn("none found", out)

    def test_failed_check_text_is_shown_as_written(self):
        h = Harness(check_text="FAIL: the nvidia driver did not take over the NVIDIA graphics card within 120s.\n")
        _, out, _ = h.go("status")
        self.assertIn("Last driver check: FAIL: the nvidia driver did not take over", out)


class Wiring(unittest.TestCase):
    def test_gpu_is_a_registered_command_and_in_the_help(self):
        self.assertIs(arka.COMMANDS["gpu"], arka.cmd_gpu)
        self.assertIn("arka gpu status|enable|disable", arka.__doc__)

    def test_image_names_match_the_published_ones(self):
        self.assertEqual(arka.IMAGE_BASE, "ghcr.io/thulasiramk-2310/arka")
        self.assertEqual(arka.IMAGE_NVIDIA, "ghcr.io/thulasiramk-2310/arka-nvidia")

    def test_certificate_path_matches_what_the_image_installs(self):
        # Containerfile.nvidia's TODO and the greenboot check use the same path
        self.assertEqual(arka.CERT, "/usr/share/arkaos/keys/arka-kmod.der")
        with open(os.path.join(HERE, "..", "greenboot", "45-arka-nvidia.sh")) as f:
            self.assertIn("/usr/share/arkaos/keys/arka-kmod.der", f.read())
        self.assertEqual(arka.CHECK_FILE, "/var/lib/arkaos/nvidia-check.txt")


if __name__ == "__main__":
    unittest.main()
