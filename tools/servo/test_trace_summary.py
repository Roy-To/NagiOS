import unittest

from trace_summary import summarize


class TraceSummaryTests(unittest.TestCase):
    def test_full_trace_preserves_calls_and_results(self):
        rows = ["17 io_uring_setup(2, {}) = -1 EPERM (Operation not permitted)\n"]
        rows += ["17 sendmsg(9, {}, 0) = 16\n"] * 110
        rows += [
            "17 clone3({flags=CLONE_VM|CLONE_THREAD}, 88 <unfinished ...>\n",
            "22 vfork() = 24\n",
            "17 <... clone3 resumed>) = 22\n",
            "24 +++ exited with 0 +++\n",
        ]
        report = summarize(rows)
        self.assertEqual(report["io_uring_setup"], {"EPERM": 1})
        self.assertEqual(report["sendmsg"], {"success": 110})
        self.assertEqual(report["clone3_thread"], {"success": 1})
        self.assertEqual(report["vfork"], {"success": 1})

    def test_pending_and_unclassified_results_remain_visible(self):
        report = summarize([
            "17 clone(child_stack=NULL, flags=SIGCHLD <unfinished ...>\n",
            "19 sendmsg(9, {}, 0) = ? ERESTARTSYS (To be restarted)\n",
            "20 <... fork resumed>) = 44\n",
        ])
        self.assertEqual(report["clone_process"], {"missing_result": 1})
        self.assertEqual(report["sendmsg"], {"unknown_result": 1})
        self.assertEqual(report["unmatched_resume"], {"fork": 1})
        self.assertEqual(report["io_uring_enter"], {})

    def test_numeric_or_elided_flags_do_not_prove_process_creation(self):
        report = summarize([
            "17 clone3({flags=0x10000}, 88) = 23\n",
            "18 clone3({flags=CLONE_VM|0x10000}, 88) = 24\n",
            "19 clone(child_stack=NULL, flags=SIGCHLD) = 25\n",
            "20 clone3({flags=CLONE_VM|CLONE_THREAD}, 88) = 26\n",
            "21 clone3({flags=CLONE_VM|...}, 88) = 27\n",
        ])
        self.assertEqual(report["clone3_unknown"], {"success": 3})
        self.assertEqual(report["clone3_process"], {})
        self.assertEqual(report["clone_process"], {"success": 1})
        self.assertEqual(report["clone3_thread"], {"success": 1})

    def test_pidfd_getfd_is_measured_with_the_other_denied_calls(self):
        report = summarize(["17 pidfd_getfd(4, 9, 0) = -1 EPERM (Operation not permitted)\n"])
        self.assertEqual(report["pidfd_getfd"], {"EPERM": 1})

    def test_truncated_arguments_do_not_classify_a_clone_as_a_process(self):
        report = summarize([
            "17 clone3({flags=CLONE_VM ...}, 88) = 23\n",
            "18 clone3({flags=CLONE_THREAD, ...}, 88) = 24\n",
        ])
        self.assertEqual(report["clone3_unknown"], {"success": 1})
        self.assertEqual(report["clone3_process"], {})
        self.assertEqual(report["clone3_thread"], {"success": 1})
