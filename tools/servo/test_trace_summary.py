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
