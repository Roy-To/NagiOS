from pathlib import Path
from tempfile import TemporaryDirectory
import unittest

from dhcp_metrics import memory


class MetricsTests(unittest.TestCase):
    def test_shared_pages_use_pss_and_missing_values_are_rejected(self):
        with TemporaryDirectory() as tmp:
            record = Path(tmp) / "smaps_rollup"
            record.write_text("Rss: 1200 kB\nPss: 700 kB\nPss_Anon: 600 kB\n")
            self.assertEqual(memory(record), {"rss_kib": 1200, "pss_kib": 700})
            record.write_text("Rss: 1200 kB\n")
            with self.assertRaises(ValueError):
                memory(record)
