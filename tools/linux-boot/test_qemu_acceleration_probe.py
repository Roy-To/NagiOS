from contextlib import redirect_stdout
from io import StringIO
import unittest
from unittest.mock import patch

import probe_qemu_acceleration as probe


class ProbeOutcomes(unittest.TestCase):
    def run_probe(self, status, outcomes):
        output = StringIO()
        with (
            patch.object(probe.subprocess, "check_output", return_value="stub version\n"),
            patch.object(probe, "kvm_device_status", return_value=status),
            patch.object(probe, "measure", side_effect=outcomes) as measure,
            redirect_stdout(output),
        ):
            exit_code = probe.main()
        return exit_code, output.getvalue(), [call.args[1] for call in measure.call_args_list]

    def test_kvm_inaccessible_tcg_pass(self):
        exit_code, output, attempts = self.run_probe("Permission denied", [True])
        self.assertEqual((exit_code, attempts), (0, ["tcg"]))
        self.assertIn("KVM boot: unavailable", output)
        self.assertIn("TCG boot: available", output)

    def test_kvm_accessible_but_boot_failed_tcg_pass(self):
        exit_code, output, attempts = self.run_probe("opened read/write", [False, True])
        self.assertEqual((exit_code, attempts), (1, ["kvm", "tcg"]))
        self.assertIn("KVM boot: failed", output)
        self.assertNotIn("KVM boot: unavailable", output)
        self.assertIn("TCG boot: available", output)

    def test_both_accelerators_pass(self):
        exit_code, output, attempts = self.run_probe("opened read/write", [True, True])
        self.assertEqual((exit_code, attempts), (0, ["kvm", "tcg"]))
        self.assertIn("KVM boot: available", output)

    def test_tcg_failure_is_fatal_without_kvm(self):
        exit_code, output, attempts = self.run_probe("No such file or directory", [False])
        self.assertEqual((exit_code, attempts), (1, ["tcg"]))
        self.assertIn("TCG boot: unavailable", output)


if __name__ == "__main__":
    unittest.main()
