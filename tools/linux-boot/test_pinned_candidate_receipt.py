import hashlib
import json
from pathlib import Path
from subprocess import TimeoutExpired
import tempfile
import unittest
from unittest.mock import DEFAULT, Mock, patch

from main_image_data import DataError
from main_image_evidence import INPUT_ACCEPTANCE_APPS, REQUIRED_CRITERIA
from package_inventory_observation import SDK_SAMPLE_ID
from pinned_candidate_receipt import begin, complete
from run_sdk_sample import (
    MARKER, checked_sample, run as run_sdk_sample, sample_witness, wait_for_sample_witness,
)


BOOT_MEDIA = {
    route: {"initial_boot": ["system", "data"], "same_data_reboot": ["system", "data"]}
    for route in ("keyboard", "pointer")
}


class PinnedReceiptTests(unittest.TestCase):
    def test_pointer_sign_out_requires_two_fixed_single_boot_reports(self):
        from main_image_evidence import BUNDLE_FILES

        source = "1" * 40
        workflow = "2" * 40
        pins = dict.fromkeys((*BUNDLE_FILES, "init"), "a" * 64)
        build = {"source": source, **pins}
        flows = {
            locale: {
                "scope": "development_guest", "scenario": "pointer-sign-out", "locale": locale,
                "source": source, "passed": True, "release_accepted": False, "boot_count": 1,
                "boot_media": ["system", "data"], "checks": {"Pointer Sign out returned to Unlock": True},
            }
            for locale in ("en", "ja")
        }
        with tempfile.TemporaryDirectory() as scratch:
            directory = Path(scratch)
            begin(directory, source, workflow, 101, 1)
            for change in ({"locale": "ja"}, {"source": workflow}, {"boot_count": 2},
                           {"boot_count": True}, {"boot_media": ["data"]}, {"release_accepted": True},
                           {"checks": {"Pointer Sign out returned to Unlock": 1}}, {"private": "raw"}):
                with self.subTest(change=change), self.assertRaisesRegex(ValueError, "pointer Sign out"):
                    complete(directory, 101, 1, "success", build,
                             {**flows, "en": {**flows["en"], **change}}, pins, pointer_sign_out=True)
            for incomplete in ({}, {"en": flows["en"]}):
                with self.subTest(locales=incomplete.keys()), self.assertRaisesRegex(ValueError, "pointer Sign out"):
                    complete(directory, 101, 1, "success", build, incomplete, pins, pointer_sign_out=True)
            for other in ({"include_home": True}, {"home_search": "search"}, {"activity_reboot_only": True}):
                with self.subTest(mode=other), self.assertRaisesRegex(ValueError, "pointer Sign out"):
                    complete(directory, 101, 1, "success", build, flows, pins, pointer_sign_out=True, **other)
            result = complete(directory, 101, 1, "success", build, flows, pins, pointer_sign_out=True)
            self.assertEqual(result["source"], source)
            self.assertEqual(result["workflow_source"], workflow)
            self.assertEqual((result["run_id"], result["run_attempt"]), (101, 1))
            self.assertEqual(result["scope"], "development_pointer_sign_out")
            self.assertEqual(result["guest_flows"], {"en": True, "ja": True})
            self.assertEqual(result["pointer_sign_out"], flows)
            self.assertEqual(result["boot_count"], 2)
            self.assertFalse(result["release_accepted"])

    def test_failed_pointer_sign_out_keeps_only_incomplete_status(self):
        with tempfile.TemporaryDirectory() as scratch:
            directory = Path(scratch)
            begin(directory, "1" * 40, "2" * 40, 101, 1)
            result = complete(directory, 101, 1, "failed", {}, {"en": {"private": "raw"}}, {},
                              pointer_sign_out=True)
            self.assertEqual(result["scope"], "incomplete")
            self.assertEqual(result["guest_flows"], {"en": False, "ja": False})
            self.assertNotIn("pointer_sign_out", result)
            self.assertNotIn("boot_count", result)

    def test_activity_reboot_completion_accepts_only_bound_two_boot_evidence(self):
        from main_image_evidence import BUNDLE_FILES
        from run_main_image_scenarios import activity_public_result

        with tempfile.TemporaryDirectory() as tmp:
            directory = Path(tmp)
            source = "1" * 40
            pins = dict.fromkeys((*BUNDLE_FILES, "init"), "a" * 64)
            build = {"source": source, **pins}
            begin(directory, source, "2" * 40, 101, 1)
            result = {
                "scope": "development_guest", "scenario": "notes-activity-reboot",
                "locale": "en", "passed": True, "release_accepted": False,
                "source": source, "artifacts": pins, "boot_count": 2,
                "boot_media": BOOT_MEDIA["keyboard"],
                "checks": dict.fromkeys((
                    "Activity target matches the saved edited Notes object",
                    "edited and comparison Notes screens differ",
                    "Activity search differs from both Notes screens",
                    "Activity opens the edited Notes screen",
                    "same reserved Activity event persists across two boots",
                    "retained Activity opens the edited Notes screen after reboot",
                ), True),
            }
            raw = {**result, "private_marker": "synthetic fixture"}
            projected = activity_public_result("notes-activity-reboot", source, "en", raw, pinned_reboot=True)
            self.assertEqual(projected, result)
            legacy = activity_public_result("notes-activity-reboot", source, "en", raw)
            self.assertEqual(legacy, {key: value for key, value in result.items()
                                      if key not in ("artifacts", "boot_count", "boot_media")})
            for change in (
                {"boot_count": 3}, {"boot_count": 2.0}, {"checks": None},
                {"boot_media": None}, {"boot_media": {"initial_boot": ["system", "data"]}},
                {"boot_media": {**BOOT_MEDIA["keyboard"], "same_data_reboot": ["system"]}},
                {"locale": "ja"}, {"artifacts": {**pins, "private": "synthetic fixture"}},
                {"artifacts": {**pins, "init": "not a digest"}},
            ):
                with self.subTest(projection=change):
                    bad = activity_public_result("notes-activity-reboot", source, "en",
                                                 {**raw, **change}, pinned_reboot=True)
                    self.assertFalse(bad["passed"])
                    self.assertNotIn("artifacts", bad)
                    self.assertNotIn("private_marker", bad)
            flags = {"activity_reboot_only": True}
            for invalid in (
                {},
                {"notes-activity": {key: value for key, value in result.items() if key != "boot_media"}},
                {"en": result},
                {"notes-activity": result, "en": result},
                *({"notes-activity": {**result, **change}} for change in (
                    {"locale": "ja"}, {"scenario": "notes-activity"}, {"source": "3" * 40},
                    {"boot_count": 1}, {"boot_count": 3}, {"boot_count": 2.0},
                    {"artifacts": {**pins, "init": "b" * 64}},
                    {"boot_media": None}, {"boot_media": {**BOOT_MEDIA["keyboard"], "same_data_reboot": ["system"]}},
                    {"checks": {}}, {"checks": dict.fromkeys(result["checks"], 1)},
                    {"checks": {**result["checks"], "unexpected": True}},
                    {"passed": 1}, {"release_accepted": 0}, {"private_marker": "synthetic"},
                )),
            ):
                with self.subTest(invalid=invalid), self.assertRaises(ValueError):
                    complete(directory, 101, 1, "success", build, invalid, pins, **flags)
            with self.assertRaises(ValueError):
                complete(directory, 101, 1, "success", build, {"notes-activity": result}, pins,
                         include_home=True, **flags)
            self.assertFalse((directory / "completed.json").exists())

            from pinned_candidate_receipt import main

            bundle = directory / "bundle"
            bundle.mkdir()
            (bundle / "build.json").write_text(json.dumps(build))
            flows = directory / "flows"
            activity = flows / "notes-activity"
            activity.mkdir(parents=True)
            (activity / "public-result.json").write_text(json.dumps(projected))
            command = ["pinned_candidate_receipt", "complete", str(directory), "101", "1",
                       "--outcome", "success", "--bundle", str(bundle), "--flows", str(flows),
                       "--activity-reboot-only"]
            with patch("sys.argv", command), patch("builtins.print"), patch(
                "pinned_candidate_receipt.input_acceptance_preflight", return_value={"artifacts": pins}
            ) as preflight:
                main()
            preflight.assert_called_once_with(bundle, source, home_focus_cycle=False)
            sighted = json.loads((directory / "completed.json").read_text())
            self.assertEqual(sighted["scope"], "development_notes_activity_reboot")
            self.assertEqual(sighted["guest_flows"], {"notes-activity": True})
            self.assertEqual(sighted["notes_activity"], result)
            self.assertFalse(sighted["release_accepted"])

            failed = directory / "failed"
            failed.mkdir()
            begin(failed, source, "2" * 40, 101, 1)
            incomplete = complete(failed, 101, 1, "failed", {}, {"notes-activity": result}, {},
                                  **flags)
            self.assertEqual(incomplete["guest_flows"], {"notes-activity": False})
            self.assertNotIn("notes_activity", incomplete)
            self.assertFalse(incomplete["release_accepted"])

    def test_home_focus_completion_requires_the_witness_and_all_four_route_results(self):
        from main_image_evidence import BUNDLE_FILES

        with tempfile.TemporaryDirectory() as tmp:
            directory = Path(tmp)
            source = "1" * 40
            pins = dict.fromkeys((*BUNDLE_FILES, "init"), "a" * 64)
            build = {"source": source, "home_notification_display": True,
                     "home_focus_witness": True, **pins}
            flags = {"include_home": True, "profile_settings": True,
                     "home_notification_display": True, "home_focus_cycle": True}
            begin(directory, source, "2" * 40, 101, 1)
            flows = {}
            for locale, language in (("en", "en-US"), ("ja", "ja-JP")):
                settings = {"language": language, "notifications": True, "model": "standard",
                            "theme": "dark", "revision": 4, "same_data_reboot": True}
                flows[locale] = {
                    "scope": "development_guest_input", "passed": True, "locale": locale,
                    "source": source, "artifacts": pins, "boot_media": BOOT_MEDIA,
                    "home_close_inputs": dict.fromkeys(BOOT_MEDIA, "escape"),
                    "criteria": {app: {route: dict.fromkeys(("opened", "acted", "returned"), True)
                                       for route in BOOT_MEDIA} for app in INPUT_ACCEPTANCE_APPS},
                    "profile_settings": dict.fromkeys(BOOT_MEDIA, settings),
                    "home_notification_display": dict.fromkeys(BOOT_MEDIA, True),
                    "home_focus_cycle": dict.fromkeys(BOOT_MEDIA, True),
                    "private_marker": "synthetic marker omitted by projection",
                }

            # Existing ordinary completion accepted this witness build without
            # checking that any of the Focus observations were recorded.
            with self.assertRaisesRegex(ValueError, "Home Focus witness"):
                complete(directory, 101, 1, "success", build, flows, pins,
                         include_home=True, profile_settings=True, home_notification_display=True)
            with self.assertRaisesRegex(ValueError, "Home Focus witness"):
                complete(directory, 101, 1, "success", {**build, "home_focus_witness": False},
                         flows, pins, **flags)
            with self.assertRaisesRegex(ValueError, "Home Focus cycle"):
                complete(directory, 101, 1, "success", build, flows, pins,
                         **{**flags, "home_notification_display": False})
            for locale in flows:
                for invalid in (None, {"keyboard": True}, {"pointer": True}, True,
                                {"keyboard": True, "pointer": 1},
                                {"keyboard": True, "pointer": True, "private": "omit"}):
                    with self.subTest(locale=locale, invalid=invalid), self.assertRaises(ValueError):
                        bad = {**flows, locale: {**flows[locale], "home_focus_cycle": invalid}}
                        complete(directory, 101, 1, "success", build, bad, pins, **flags)
            for locale in ("en", "ja"):
                with self.subTest(single_locale=locale):
                    localized = directory / locale
                    localized.mkdir()
                    begin(localized, source, "2" * 40, 101, 1)
                    selected = {locale: flows[locale]}
                    other = "ja" if locale == "en" else "en"
                    for invalid in ({}, {other: flows[other]}, flows):
                        with self.assertRaisesRegex(ValueError, "matching bundle or guest evidence"):
                            complete(localized, 101, 1, "success", build, invalid, pins,
                                     home_focus_locale=locale, **flags)
                    with self.assertRaisesRegex(ValueError, "Home Focus locale requires"):
                        complete(localized, 101, 1, "success", build, selected, pins,
                                 home_focus_locale=locale, **{**flags, "home_focus_cycle": False})
                    with self.assertRaisesRegex(ValueError, "matching bundle or guest evidence"):
                        complete(localized, 101, 1, "success", build, selected, pins, **flags)
                    with self.assertRaisesRegex(ValueError, "Home Focus locale requires"):
                        complete(localized, 101, 1, "success", build, selected, pins,
                                 home_focus_locale="fr", **flags)
                    with self.assertRaisesRegex(ValueError, "cannot include package inventory"):
                        complete(localized, 101, 1, "success", build, selected, pins,
                                 home_focus_locale=locale, package_inventory=True, **flags)
                    with self.assertRaisesRegex(ValueError, "Home Focus cycle for each"):
                        no_pointer = {locale: {**flows[locale], "home_focus_cycle": {"keyboard": True}}}
                        complete(localized, 101, 1, "success", build, no_pointer, pins,
                                 home_focus_locale=locale, **flags)
                    self.assertFalse((localized / "completed.json").exists())
                    partial = complete(localized, 101, 1, "success", build, selected, pins,
                                       home_focus_locale=locale, **flags)
                    self.assertEqual(partial["scope"], "development_home_focus_locale")
                    self.assertEqual(partial["home_focus_locale"], locale)
                    self.assertEqual(partial["guest_flows"], {locale: True})
                    self.assertEqual(partial["home_focus_cycle"], {locale: dict.fromkeys(BOOT_MEDIA, True)})
                    self.assertEqual(set(partial["profile_settings"]), {locale})
                    self.assertFalse(partial["release_accepted"])

                    failed = directory / f"{locale}-failed"
                    failed.mkdir()
                    begin(failed, source, "2" * 40, 101, 1)
                    incomplete = complete(failed, 101, 1, "failed", {}, flows, {},
                                          home_focus_locale=locale, **flags)
                    self.assertEqual(incomplete["scope"], "incomplete")
                    self.assertEqual(incomplete["home_focus_locale"], locale)
                    self.assertEqual(incomplete["guest_flows"], {locale: False})
                    self.assertNotIn("home_focus_cycle", incomplete)
                    self.assertFalse(incomplete["release_accepted"])

            self.assertFalse((directory / "completed.json").exists())
            receipt = complete(directory, 101, 1, "success", build, flows, pins, **flags)
            self.assertEqual(receipt["home_focus_cycle"], {
                locale: dict.fromkeys(BOOT_MEDIA, True) for locale in flows
            })
            self.assertEqual(receipt["scope"], "development_guest_input")
            self.assertNotIn("home_focus_locale", receipt)
            self.assertFalse(receipt["release_accepted"])
            self.assertNotIn("private_marker", json.dumps(receipt))

    def test_home_search_completion_requires_the_selected_scenario_and_matching_digests(self):
        from main_image_evidence import BUNDLE_FILES
        from run_main_image_scenarios import HOME_PUBLIC_CHECKS

        source = "1" * 40
        pins = dict.fromkeys((*BUNDLE_FILES, "init"), "a" * 64)
        build = {"source": source, "home_manifest_sha256": "b" * 64, **pins}
        for mode, scenario, other in (("search", "home-search-setup", "home-search-control"),
                                      ("control", "home-search-control", "home-search-setup")):
            with self.subTest(mode=mode), tempfile.TemporaryDirectory() as scratch:
                directory = Path(scratch)
                begin(directory, source, "2" * 40, 101, 1)
                checks = dict.fromkeys(HOME_PUBLIC_CHECKS[scenario], True)
                projected = {"scope": "development_guest", "scenario": scenario, "locale": "en",
                             "source": source, "passed": True, "release_accepted": False,
                             "checks": checks, "home_manifest_sha256": "b" * 64, "kernel_sha256": "a" * 64}
                media = ["system", "data"]
                if mode == "search":
                    with self.assertRaisesRegex(ValueError, "lacks matching Home search evidence"):
                        complete(directory, 101, 1, "success", build, {"home-search": projected},
                                 pins, home_search=mode)
                    projected["after_relogin_media"] = media
                    invalid_media = {"after_relogin_media": ["system"]}
                else:
                    invalid_media = {"after_relogin_media": media}
                for invalid in (
                    invalid_media,
                    {"scenario": other}, {"source": "2" * 40}, {"locale": "ja"}, {"passed": False},
                    {"release_accepted": True}, {"kernel_sha256": "c" * 64},
                    {"home_manifest_sha256": "c" * 64}, {"private": "raw"},
                    {"checks": {**checks, next(iter(checks)): 1}}, {"checks": {}},
                ):
                    with self.subTest(invalid=invalid), self.assertRaises(ValueError):
                        complete(directory, 101, 1, "success", build, {"home-search": {**projected, **invalid}},
                                 pins, home_search=mode)
                with self.assertRaises(ValueError):
                    complete(directory, 101, 1, "success", build, {"home-search": projected},
                             pins, home_search=mode, sdk_sample=True)
                result = complete(directory, 101, 1, "success", build, {"home-search": projected},
                                  pins, home_search=mode)
                self.assertEqual(result["guest_flows"], {"home-search": True})
                self.assertEqual(result["home_search"], projected)
                self.assertFalse(result["release_accepted"])

    def test_home_search_failed_run_retains_only_incomplete_status(self):
        with tempfile.TemporaryDirectory() as scratch:
            directory = Path(scratch)
            begin(directory, "1" * 40, "2" * 40, 101, 1)
            result = complete(directory, 101, 1, "failed", {}, {"home-search": {"private": "raw"}},
                              {}, home_search="control")
            self.assertEqual(result["guest_flows"], {"home-search": False})
            self.assertEqual(result["scope"], "incomplete")
            self.assertNotIn("home_search", result)

    def test_terminal_completion_requires_all_four_same_data_observations(self):
        from main_image_evidence import BUNDLE_FILES

        with tempfile.TemporaryDirectory() as tmp:
            path = Path(tmp)
            source = "1" * 40
            pins = dict.fromkeys((*BUNDLE_FILES, "init"), "a" * 64)
            build = {"source": source, "terminal_input": True, **pins}
            begin(path, source, "2" * 40, 123, 1)
            frames = {
                "initial_boot": {"output": "terminal-ready", "sha256": "b" * 64},
                "same_data_reboot": {"output": "terminal-reopened", "sha256": "c" * 64},
            }
            observations = {
                locale: {route: {"boot_media": BOOT_MEDIA[route], "input_and_reopen": True,
                                "command_output_frames": frames}
                         for route in BOOT_MEDIA}
                for locale in ("en", "ja")
            }
            flow = {"scope": "development_terminal_input", "source": source,
                    "artifacts": pins, "passed": True, "release_accepted": False,
                    "observations": observations}
            for mutate in (
                lambda data: data["observations"].pop("ja"),
                lambda data: data["observations"]["ja"].pop("pointer"),
                lambda data: data["observations"]["en"]["keyboard"].update(input_and_reopen=1),
                lambda data: data["observations"]["en"]["pointer"].update(boot_media={}),
                lambda data: data["observations"]["en"]["pointer"].update(private_output="omit"),
                lambda data: data["observations"]["en"]["pointer"]["command_output_frames"].pop("same_data_reboot"),
                lambda data: data["observations"]["en"]["pointer"]["command_output_frames"]["initial_boot"].update(
                    output="terminal-reopened"),
                lambda data: data["observations"]["en"]["pointer"]["command_output_frames"]["initial_boot"].update(
                    sha256="not-a-digest"),
                lambda data: data.update(release_accepted=True),
            ):
                bad = json.loads(json.dumps(flow))
                mutate(bad)
                with self.assertRaises(ValueError):
                    complete(path, 123, 1, "success", build, {"terminal": bad}, pins,
                             terminal_input=True)
            with self.assertRaises(ValueError):
                complete(path, 123, 1, "success", build, {"terminal": flow}, pins,
                         terminal_input=True, include_home=True)
            with self.assertRaisesRegex(ValueError, "Terminal input requires its dedicated"):
                complete(path, 123, 1, "success", build, {"terminal": flow}, pins,
                         terminal_input=True, sdk_sample=True)


            failed_path = path / "failed"
            failed_path.mkdir()
            begin(failed_path, source, "2" * 40, 123, 1)
            failed = complete(failed_path, 123, 1, "failed", {}, {}, {}, terminal_input=True)
            self.assertEqual(failed["guest_flows"], {"terminal": False})
            receipt = complete(path, 123, 1, "success", build, {"terminal": flow}, pins,
                               terminal_input=True)
            self.assertEqual(receipt["scope"], "development_terminal_input")
            self.assertEqual(receipt["terminal_input"], observations)
            self.assertEqual(receipt["guest_flows"], {"terminal": True})

    def test_sdk_sample_requires_successful_guest_exit(self):
        sample_elf = "c" * 64
        installed = {"generation": 8, "executable_sha256": sample_elf}
        marker = (f"{MARKER} generation=8 executable_sha256={sample_elf}"
                  " no_undeclared_grant=true retired=true")
        data = b"synthetic SDK Data template"
        with tempfile.TemporaryDirectory() as tmp:
            bundle = Path(tmp)
            (bundle / "system.raw").write_bytes(b"synthetic SDK System image")
            (bundle / "data-template.raw").write_bytes(data)
            (bundle / "build.json").write_text(json.dumps({
                "sdk_sample": True, "sdk_sample_executable_sha256": sample_elf,
            }))
            cases = (
                (0, True, False),
                (0, False, False),
                (-9, False, False),
                (1, False, False),
                (None, False, False),
                (0, False, True),
            )
            for expected_code, clean_stop, exits_during_read in cases:
                with self.subTest(code=expected_code, clean_stop=clean_stop,
                                  exits_during_read=exits_during_read), patch.multiple(
                    "run_sdk_sample", Guest=DEFAULT, Flow=DEFAULT, evidence=DEFAULT,
                    read_installed_inventory=DEFAULT,
                ) as mocked:
                    guest = mocked["Guest"].return_value
                    guest.process.returncode = None
                    guest.process.poll.return_value = None

                    def stop():
                        self.assertTrue(guest.serial.read_bytes().endswith(b"\r\n"))
                        guest.process.returncode = expected_code
                        return clean_stop

                    guest.stop.side_effect = stop
                    guest.boot_media.return_value = ["system", "data"]
                    guest.serial = bundle / "serial.log"
                    guest.serial.write_bytes((marker + "\r").encode())

                    def finish_witness(_seconds):
                        guest.serial.write_bytes((marker + "\r\n").encode())
                    mocked["evidence"].return_value = {"artifacts": {
                        "data-template.raw": hashlib.sha256(data).hexdigest(),
                    }}
                    inventory = mocked["read_installed_inventory"]
                    inventory.return_value = {SDK_SAMPLE_ID: installed}
                    args = (bundle, bundle, "1" * 40, bundle / "key", bundle / "tool")
                    read_bytes = Path.read_bytes

                    def read_serial(path):
                        content = read_bytes(path)
                        if exits_during_read and path == guest.serial and content.endswith(b"\r\n"):
                            guest.process.returncode = 0
                            guest.process.poll.return_value = 0
                        return content

                    with (patch("time.sleep", side_effect=finish_witness) as wait,
                          patch.object(Path, "read_bytes", read_serial)):
                        if exits_during_read:
                            with self.assertRaisesRegex(RuntimeError, "QEMU exited before"):
                                run_sdk_sample(*args)
                            inventory.assert_not_called()
                        elif clean_stop:
                            self.assertTrue(run_sdk_sample(*args)["passed"])
                            inventory.assert_called_once()
                        else:
                            with self.assertRaisesRegex(ValueError, "QEMU did not exit successfully"):
                                run_sdk_sample(*args)
                            inventory.assert_not_called()
                    wait.assert_called_once()
                    guest.stop.assert_called_once_with()

    def test_sdk_sample_checks_final_serial_before_inventory(self):
        marker = (f"{MARKER} generation=8 executable_sha256=" + "c" * 64
                  + " no_undeclared_grant=true retired=true")
        for label, serial_text, error in (
            ("complete", marker + "\r\n", None),
            ("appended", marker + "\r\nnormal shutdown\n", None),
            ("generation-changed", marker + "\r\n", "witness changed"),
            ("executable-changed", marker + "\r\n", "witness changed"),
            ("prefix-truncated", marker + "\r\n", "serial changed after QEMU stopped"),
            ("prefix-replaced", marker + "\r\n", "serial changed after QEMU stopped"),
            ("unfinished", marker, "stopped Data generation"),
            ("bare-cr", marker + "\r", "stopped Data generation"),
            ("duplicate", marker + "\n" + marker, "stopped Data generation"),
            ("late-error", marker + "\n" + "nagi-init: startup failed", "guest failed"),
            ("oom", marker + "\nOut of memory: Killed process 42", "guest failed: out of memory"),
            ("oom-kill", marker + "\noom-kill: synthetic fixture", "guest failed: out of memory"),
            ("oom-reaper", marker + "\noom_reaper: synthetic fixture", "guest failed: out of memory"),
        ):
            with self.subTest(label=label), tempfile.TemporaryDirectory() as tmp, patch.multiple(
                "run_sdk_sample", Guest=DEFAULT, Flow=DEFAULT, evidence=DEFAULT,
                read_installed_inventory=DEFAULT,
            ) as mocked:
                bundle = Path(tmp)
                data = b"synthetic SDK Data template"
                (bundle / "system.raw").write_bytes(b"synthetic SDK System image")
                (bundle / "data-template.raw").write_bytes(data)
                (bundle / "build.json").write_text(json.dumps({
                    "sdk_sample": True, "sdk_sample_executable_sha256": "c" * 64,
                }))
                mocked["evidence"].return_value = {"artifacts": {
                    "data-template.raw": hashlib.sha256(data).hexdigest(),
                }}
                guest = mocked["Guest"].return_value
                guest.process.returncode = 0
                guest.process.poll.return_value = None
                guest.serial = bundle / "serial.log"
                live_marker = marker
                if label == "generation-changed":
                    live_marker = marker.replace("generation=8", "generation=7")
                elif label == "executable-changed":
                    live_marker = marker.replace("c" * 64, "d" * 64)
                observed_prefix = b"SDK guest booting\r\n"
                guest.serial.write_bytes(observed_prefix + (live_marker + "\r\n").encode())
                if label == "prefix-truncated":
                    stopped_prefix = b""
                elif label == "prefix-replaced":
                    stopped_prefix = b"SDK guest started\r\n"
                else:
                    stopped_prefix = observed_prefix

                def stop():
                    guest.serial.write_bytes(stopped_prefix + serial_text.encode())
                    return True

                guest.stop.side_effect = stop
                inventory = mocked["read_installed_inventory"]
                inventory.return_value = {
                    SDK_SAMPLE_ID: {"generation": 8, "executable_sha256": "c" * 64},
                }
                args = (bundle, bundle, "1" * 40, bundle / "key", bundle / "tool")
                if error is None:
                    self.assertTrue(run_sdk_sample(*args)["passed"])
                    inventory.assert_called_once()
                else:
                    with self.assertRaisesRegex(ValueError, error):
                        run_sdk_sample(*args)
                    inventory.assert_not_called()
                guest.stop.assert_called_once_with()

    def test_sdk_sample_preserves_oom_when_guest_stop_times_out(self):
        with tempfile.TemporaryDirectory() as tmp, patch.multiple(
            "run_sdk_sample", Guest=DEFAULT, Flow=DEFAULT, evidence=DEFAULT,
            read_installed_inventory=DEFAULT,
        ) as mocked:
            bundle = Path(tmp)
            data = b"synthetic SDK Data template"
            (bundle / "system.raw").write_bytes(b"synthetic SDK System image")
            (bundle / "data-template.raw").write_bytes(data)
            (bundle / "build.json").write_text(json.dumps({"sdk_sample": True}))
            mocked["evidence"].return_value = {"artifacts": {
                "data-template.raw": hashlib.sha256(data).hexdigest(),
            }}
            guest = mocked["Guest"].return_value
            guest.process.poll.return_value = None
            guest.serial = bundle / "serial.log"
            guest.serial.write_text("Out of memory: synthetic startup detail", encoding="utf-8")
            guest.stop.side_effect = TimeoutExpired("fixture", 20)

            with self.assertRaisesRegex(ValueError, "guest failed: out of memory") as caught:
                run_sdk_sample(bundle, bundle, "1" * 40, bundle / "key", bundle / "tool")

            self.assertIn("QEMU cleanup failed (TimeoutExpired)", caught.exception.__notes__)
            guest.stop.assert_called_once_with()
            mocked["read_installed_inventory"].assert_not_called()

    def test_sdk_sample_rejects_replaced_boot_data_before_ui_input(self):
        data = b"synthetic SDK Data template"
        for stage in ("digest", "media"):
            with self.subTest(stage=stage), tempfile.TemporaryDirectory() as tmp:
                bundle = Path(tmp)
                (bundle / "system.raw").write_bytes(b"synthetic SDK System image")
                (bundle / "data-template.raw").write_bytes(data)
                (bundle / "build.json").write_text(json.dumps({"sdk_sample": True}))
                data_path = bundle / "data.raw"

                def replace_data():
                    replacement = bundle / "other.raw"
                    replacement.write_bytes(data)
                    replacement.replace(data_path)

                def digest_then_replace(stream, algorithm):
                    digest = hashlib.new(algorithm, stream.read())
                    if stage == "digest":
                        replace_data()
                    return digest

                def boot_media(_bundle):
                    if stage == "media":
                        replace_data()
                    return ["system", "data"]

                with patch("run_sdk_sample.hashlib.file_digest", side_effect=digest_then_replace), patch.multiple(
                    "run_sdk_sample", Guest=DEFAULT, Flow=DEFAULT, evidence=DEFAULT,
                    read_installed_inventory=DEFAULT,
                ) as mocked:
                    guest = mocked["Guest"].return_value
                    guest.boot_media.side_effect = boot_media
                    mocked["evidence"].return_value = {"artifacts": {
                        "data-template.raw": hashlib.sha256(data).hexdigest(),
                    }}
                    with self.assertRaisesRegex(ValueError, "SDK sample Data image was replaced"):
                        run_sdk_sample(bundle, bundle, "1" * 40, bundle / "key", bundle / "tool")
                    mocked["Flow"].assert_not_called()
                    mocked["read_installed_inventory"].assert_not_called()
                    if stage == "digest":
                        mocked["Guest"].assert_not_called()
                    else:
                        guest.stop.assert_called_once_with()

    def test_sdk_sample_rejects_a_different_file_opened_for_inventory(self):
        with tempfile.TemporaryDirectory() as tmp, patch.multiple(
            "run_sdk_sample", Guest=DEFAULT, Flow=DEFAULT, evidence=DEFAULT,
        ) as mocked:
            bundle = Path(tmp)
            data = b"synthetic SDK Data template"
            executable = "c" * 64
            (bundle / "system.raw").write_bytes(b"synthetic SDK System image")
            (bundle / "data-template.raw").write_bytes(data)
            (bundle / "build.json").write_text(json.dumps({
                "sdk_sample": True, "sdk_sample_executable_sha256": executable,
            }))
            key = bundle / "key"
            key.write_bytes(bytes(32))
            data_path = bundle / "data.raw"
            other = bundle / "other-data.raw"
            other.write_bytes(data)
            real_open = Path.open
            data_opens = 0

            def open_fixture(path, *args, **kwargs):
                nonlocal data_opens
                if path == data_path:
                    data_opens += 1
                    if data_opens == 2:
                        return real_open(other, *args, **kwargs)
                return real_open(path, *args, **kwargs)

            mocked["evidence"].return_value = {"artifacts": {
                "data-template.raw": hashlib.sha256(data).hexdigest(),
            }}
            guest = mocked["Guest"].return_value
            guest.process.poll.return_value = None
            guest.boot_media.return_value = ["system", "data"]
            guest.stop.return_value = True
            guest.serial = bundle / "serial.log"
            guest.serial.write_text(
                f"{MARKER} generation=8 executable_sha256={executable}"
                " no_undeclared_grant=true retired=true\n",
            )
            with (
                patch.object(Path, "open", open_fixture),
                patch("main_image_data.subprocess.run",
                      side_effect=AssertionError("unexpected offline inventory inspection")) as inspect,
            ):
                with self.assertRaisesRegex(DataError, "the original Data copy was replaced"):
                    run_sdk_sample(bundle, bundle, "1" * 40, key, bundle / "tool")
            self.assertEqual(data_opens, 2)
            guest.stop.assert_called_once_with()
            inspect.assert_not_called()

    def test_sdk_sample_binds_system_image_to_boot_and_inventory(self):
        data = b"synthetic SDK Data template"
        system = b"synthetic SDK System image"
        executable = "c" * 64
        marker = (f"{MARKER} generation=8 executable_sha256={executable}"
                  " no_undeclared_grant=true retired=true\n")
        for stage in ("unchanged", "verify", "media", "stop", "inventory", "in-place"):
            with self.subTest(stage=stage), tempfile.TemporaryDirectory() as tmp, patch.multiple(
                "run_sdk_sample", Guest=DEFAULT, Flow=DEFAULT, evidence=DEFAULT,
                read_installed_inventory=DEFAULT,
            ) as mocked:
                bundle = Path(tmp)
                system_path = bundle / "system.raw"
                system_path.write_bytes(system)
                (bundle / "data-template.raw").write_bytes(data)
                (bundle / "build.json").write_text(json.dumps({
                    "sdk_sample": True, "sdk_sample_executable_sha256": executable,
                }))
                guest = mocked["Guest"].return_value
                guest.process.poll.return_value = None
                guest.serial = bundle / "serial.log"
                guest.serial.write_text(marker)
                inventory = mocked["read_installed_inventory"]
                expected_media = ["system", "data"]

                def replace_system():
                    replacement = bundle / "replacement.raw"
                    replacement.write_bytes(system)
                    replacement.replace(system_path)

                def verify(*_args):
                    if stage == "verify":
                        replace_system()
                    return {"artifacts": {
                        "system.raw": hashlib.sha256(system).hexdigest(),
                        "data-template.raw": hashlib.sha256(data).hexdigest(),
                    }}

                def media(*_args):
                    if stage == "media":
                        replace_system()
                    return expected_media

                def stop():
                    if stage == "stop":
                        replace_system()
                    elif stage == "in-place":
                        system_path.write_bytes(system.upper())
                    return True

                def read_inventory(*_args, **_kwargs):
                    if stage == "inventory":
                        replace_system()
                    return {SDK_SAMPLE_ID: {"generation": 8, "executable_sha256": executable}}

                mocked["evidence"].side_effect = verify
                guest.boot_media.side_effect = media
                guest.stop.side_effect = stop
                inventory.side_effect = read_inventory
                args = (bundle, bundle, "1" * 40, bundle / "key", bundle / "tool")
                if stage == "unchanged":
                    self.assertTrue(run_sdk_sample(*args)["passed"])
                else:
                    with self.assertRaisesRegex(ValueError, "SDK sample System image changed"):
                        run_sdk_sample(*args)
                if stage == "verify":
                    mocked["Guest"].assert_not_called()
                else:
                    guest.stop.assert_called_once_with()
                if stage in ("verify", "media"):
                    mocked["Flow"].assert_not_called()
                if stage in ("verify", "media", "stop", "in-place"):
                    inventory.assert_not_called()
                else:
                    inventory.assert_called_once()

    def test_sdk_sample_witness_must_be_read_before_the_deadline(self):
        guest = Mock()
        guest.process.poll.return_value = None
        guest.serial.exists.return_value = True
        guest.serial.read_bytes.return_value = (
            f"{MARKER} generation=8 executable_sha256=" + "c" * 64
            + " no_undeclared_grant=true retired=true\n"
        ).encode("ascii")
        for observed in (129.9, 130.0, 130.1):
            with self.subTest(observed=observed), patch(
                "run_sdk_sample.time.monotonic", side_effect=[100.0, 129.0, observed]
            ):
                if observed < 130:
                    wait_for_sample_witness(guest, 30)
                else:
                    with self.assertRaisesRegex(TimeoutError, "before the deadline"):
                        wait_for_sample_witness(guest, 30)

    def test_sdk_sample_matches_the_exact_stopped_data_and_built_elf(self):
        from main_image_evidence import BUNDLE_FILES

        with tempfile.TemporaryDirectory() as tmp:
            directory = Path(tmp)
            source = "1" * 40
            pins = dict.fromkeys((*BUNDLE_FILES, "init"), "a" * 64)
            installed = {"generation": 8, "version": "0.1.0",
                         "signed_package_sha256": "b" * 64, "executable_sha256": "c" * 64}
            line = (f"{MARKER} generation=8 executable_sha256=" + "c" * 64
                    + " no_undeclared_grant=true retired=true")
            for lines in ([], [line, line], [line.replace("generation=8", "generation=9")],
                          [line.replace("c" * 64, "d" * 64)]):
                with self.subTest(lines=lines), self.assertRaisesRegex(ValueError, "stopped Data generation"):
                    checked_sample(sample_witness("\n".join(lines) + "\n"), installed)
            for failure in (
                "[    4.220] Kernel panic - not syncing: test fixture",
                "nagi-init: startup failed",
            ):
                with self.subTest(failure=failure):
                    with self.assertRaisesRegex(ValueError, "SDK sample guest failed"):
                        sample_witness(line + "\n" + failure)
            sample = checked_sample(sample_witness(line + "\n"), installed)
            build = {"source": source, "sdk_sample": True,
                     "sdk_sample_executable_sha256": installed["executable_sha256"], **pins}
            begin(directory, source, "2" * 40, 130, 1)
            flow = {"scope": "development_sdk_sample", "source": source, "artifacts": pins,
                    "boot_media": ["system", "data"], "passed": True, "release_accepted": False,
                    "sample": sample}
            for invalid in (dict(flow, sample={**sample, "executable_sha256": "d" * 64}),
                            dict(flow, sample={**sample, "retired": False}),
                            dict(flow, sample={**sample, "no_undeclared_grant": False}),
                            dict(flow, boot_media=["data", "system"]), dict(flow, release_accepted=True)):
                with self.assertRaises(ValueError):
                    complete(directory, 130, 1, "success", build, {"sdk-sample": invalid}, pins,
                             sdk_sample=True)
            receipt = complete(directory, 130, 1, "success", build, {"sdk-sample": flow}, pins,
                               sdk_sample=True)
            self.assertEqual(receipt["guest_flows"], {"sdk-sample": True})
            self.assertEqual(receipt["sdk_sample"], sample)
            self.assertFalse(receipt["release_accepted"])

            current = directory / "current"
            current.mkdir()
            begin(current, source, "2" * 40, 131, 1)
            package = {
                "signed_package_sha256": installed["signed_package_sha256"],
                "executable_sha256": installed["executable_sha256"],
            }
            for records in (
                None,
                {},
                {"hello-nagi-dev.xapp": {**package, "signed_package_sha256": "d" * 64}},
                {"hello-nagi-dev.xapp": {**package, "executable_sha256": "d" * 64}},
            ):
                with self.subTest(records=records), self.assertRaisesRegex(
                    ValueError, "SDK sample evidence differs from its System build record"
                ):
                    complete(current, 131, 1, "success", {**build, "system_packages": records},
                             {"sdk-sample": flow}, pins, sdk_sample=True)
                self.assertFalse((current / "completed.json").exists())
            records = {"hello-nagi-dev.xapp": package}
            current_receipt = complete(
                current, 131, 1, "success", {**build, "system_packages": records},
                {"sdk-sample": flow}, pins, sdk_sample=True,
            )
            self.assertEqual(current_receipt["sdk_sample"], receipt["sdk_sample"])

    def test_notification_completion_requires_only_the_fixed_public_evidence(self):
        from main_image_evidence import BUNDLE_FILES

        with tempfile.TemporaryDirectory() as tmp:
            path = Path(tmp)
            source = "1" * 40
            pins = dict.fromkeys((*BUNDLE_FILES, "init"), "a" * 64)
            build = {"source": source, "notification_reboot": True, **pins}
            begin(path, source, "2" * 40, 120, 1)
            flow = {"scope": "development_notification_reboot", "source": source,
                    "artifacts": pins, "passed": True, "release_accepted": False,
                    "same_owner": True, "read_after_reboot": True, "dismissal_saved": True,
                    "boot_media": BOOT_MEDIA["keyboard"]}
            for bad in (dict(flow, private_id="must not publish"),
                        dict(flow, source="3" * 40),
                        dict(flow, boot_media={}),
                        dict(flow, read_after_reboot=False)):
                with self.assertRaises(ValueError):
                    complete(path, 120, 1, "success", build, {"notification": bad}, pins,
                             include_home=True, notification_reboot=True)

            receipt = complete(path, 120, 1, "success", build, {"notification": flow}, pins,
                               include_home=True, notification_reboot=True)
            self.assertEqual(receipt["scope"], "development_notification_reboot")
            self.assertEqual(receipt["guest_flows"], {"notification": True})
            self.assertEqual(receipt["notification_reboot"], {
                "dismissal_saved": True, "read_after_reboot": True, "same_owner": True,
            })
            self.assertFalse(receipt["release_accepted"])

    def test_notification_dismissal_requires_its_own_three_boot_evidence(self):
        from main_image_evidence import BUNDLE_FILES

        with tempfile.TemporaryDirectory() as tmp:
            path = Path(tmp)
            source = "1" * 40
            pins = dict.fromkeys((*BUNDLE_FILES, "init"), "a" * 64)
            build = {"source": source, "notification_reboot": True, **pins}
            begin(path, source, "2" * 40, 123, 1)
            media = BOOT_MEDIA["keyboard"]
            three_boots = {**media, "dismissal_reboot": ["system", "data"]}
            flow = {
                "scope": "development_notification_dismissal_reboot", "source": source,
                "artifacts": pins, "passed": True, "release_accepted": False,
                "same_owner": True, "read_after_reboot": True, "dismissal_saved": True,
                "dismissed_after_reboot": True, "boot_media": three_boots,
            }
            with self.assertRaisesRegex(ValueError, "requires the notification reboot"):
                complete(path, 123, 1, "success", build, {"notification": flow}, pins,
                         include_home=True, notification_dismissal_reboot=True)
            with self.assertRaisesRegex(ValueError, "notification reboot evidence"):
                complete(path, 123, 1, "success", build, {"notification": flow}, pins,
                         include_home=True, notification_reboot=True)
            opts = dict(include_home=True, notification_reboot=True, notification_dismissal_reboot=True)
            for bad in (
                dict(flow, scope="development_notification_reboot"),
                dict(flow, dismissed_after_reboot=1),
                {k: v for k, v in flow.items() if k != "dismissed_after_reboot"},
                dict(flow, boot_media=media),
                dict(flow, boot_media={**three_boots, "dismissal_reboot": ["system"]}),
                dict(flow, boot_media={**three_boots, "unexpected_boot": ["system", "data"]}),
                dict(flow, boot_media={**three_boots, "initial_boot": ["system"]}),
            ):
                with self.subTest(bad=bad), self.assertRaises(ValueError):
                    complete(path, 123, 1, "success", build, {"notification": bad}, pins, **opts)
                self.assertFalse((path / "completed.json").exists())
            receipt = complete(path, 123, 1, "success", build, {"notification": flow}, pins, **opts)
            self.assertEqual(receipt["scope"], "development_notification_dismissal_reboot")
            self.assertEqual(receipt["boot_media"], three_boots)
            self.assertEqual(receipt["guest_flows"], {"notification": True})
            self.assertIs(receipt["notification_reboot"]["dismissed_after_reboot"], True)
            self.assertFalse(receipt["release_accepted"])

    def test_package_interruption_completion_requires_the_cut_recovery_and_same_data(self):
        from main_image_evidence import BUNDLE_FILES

        with tempfile.TemporaryDirectory() as tmp:
            path = Path(tmp)
            source = "1" * 40
            pins = dict.fromkeys((*BUNDLE_FILES, "init"), "a" * 64)
            build = {"source": source, "package_bootstrap_interrupt": True,
                     "package_login_witness": True, **pins}
            start = begin(path, source, "2" * 40, 121, 1)
            (path / "started.json").write_text(json.dumps({**start, "extra": "not for the receipt"}))
            media = {phase: ["system", "data"] for phase in (
                "interrupted_boot", "initial_boot", "same_data_reboot",
            )}
            flags = {"index_staged_before_cut": True, "package_bootstrap_recovered": True,
                     "same_data_inventory_preserved": True, "login_used_system_package": True}
            flow = {"scope": "development_package_bootstrap_interrupt", "source": source,
                    "artifacts": pins, "passed": True, "release_accepted": False,
                    "boot_media": media, **flags}
            invalid = (
                dict(flow, private_path="not for the receipt"),
                dict(flow, source="3" * 40),
                dict(flow, same_data_inventory_preserved=1),
                {key: value for key, value in flow.items() if key != "login_used_system_package"},
                dict(flow, login_used_system_package=False),
                dict(flow, boot_media={"initial_boot": ["system", "data"]}),
                dict(flow, boot_media={**media, "same_data_reboot": ["file"]}),
            )
            for bad in invalid:
                with self.assertRaises(ValueError):
                    complete(path, 121, 1, "success", build, {"package-interrupt": bad}, pins,
                             package_bootstrap_interrupt=True)
            with self.assertRaises(ValueError):
                complete(path, 121, 1, "success", build, {"package-interrupt": flow}, pins,
                         include_home=True, package_bootstrap_interrupt=True)

            legacy_build = {key: value for key, value in build.items() if key != "package_login_witness"}
            legacy_flow = {key: value for key, value in flow.items() if key != "login_used_system_package"}
            legacy_path = path / "legacy"
            legacy_path.mkdir()
            begin(legacy_path, source, "2" * 40, 121, 1)
            legacy = complete(legacy_path, 121, 1, "success", legacy_build,
                              {"package-interrupt": legacy_flow}, pins, package_bootstrap_interrupt=True)
            self.assertNotIn("login_used_system_package", legacy["package_bootstrap_interrupt"])
            receipt = complete(path, 121, 1, "success", build, {"package-interrupt": flow}, pins,
                               package_bootstrap_interrupt=True)
            self.assertNotIn("extra", receipt)
            self.assertEqual(receipt["package_bootstrap_interrupt"], flags)
            self.assertEqual(receipt["boot_media"], media)
            self.assertEqual(receipt["guest_flows"], {"package-interrupt": True})
            self.assertFalse(receipt["release_accepted"])

    def test_five_app_completion_requires_both_devices_per_app_in_both_locales(self):
        from copy import deepcopy
        from main_image_evidence import BUNDLE_FILES
        from package_inventory_observation import BASE_APPS
        with tempfile.TemporaryDirectory() as tmp:
            path = Path(tmp)
            source = "1" * 40
            pins = dict.fromkeys((*BUNDLE_FILES, "init"), "a" * 64)
            build = {"source": source, **pins}
            begin(path, source, "2" * 40, 101, 1)
            flows = {
                locale: {"source": source, "artifacts": pins, "locale": locale,
                         "scope": "development_guest_input", "passed": True,
                         "home_close_inputs": {"keyboard": "escape", "pointer": "escape"},
                         "boot_media": BOOT_MEDIA,
                         "identity_lifecycle": {route: {
                             "initial_boot": {"ready": True, "terminal": None},
                             "same_data_reboot": {"ready": True, "terminal": "stopped"},
                         } for route in ("keyboard", "pointer")},
                         "criteria": {app: {
                             route: {"opened": True, "acted": True, "returned": True}
                             for route in ("keyboard", "pointer")} for app in INPUT_ACCEPTANCE_APPS}}
                for locale in ("en", "ja")
            }
            for bad in ({**flows, "ja": dict(flows["ja"], scope="development_guest")}, deepcopy(flows)):
                if bad["ja"]["scope"] == "development_guest_input":
                    del bad["ja"]["criteria"]["home"]["pointer"]
                with self.assertRaises(ValueError):
                    complete(path, 101, 1, "success", build, bad, pins, include_home=True)
            extra_serial = deepcopy(flows)
            extra_serial["ja"]["identity_lifecycle"]["pointer"]["initial_boot"]["serial"] = "ignored log"
            with self.assertRaisesRegex(ValueError, "Identity lifecycle observation"):
                complete(path, 101, 1, "success", build, extra_serial, pins, include_home=True)
            with self.assertRaisesRegex(ValueError, "Profile Settings"):
                complete(path, 101, 1, "success", build, flows, pins, include_home=True,
                         profile_settings=True)
            for locale, flow in flows.items():
                flow["profile_settings"] = {route: {
                    "language": {"en": "en-US", "ja": "ja-JP"}[locale],
                    "notifications": True, "model": "standard", "theme": "dark",
                    "revision": 3, "same_data_reboot": True,
                } for route in ("keyboard", "pointer")}
            bad = deepcopy(flows)
            bad["ja"]["profile_settings"]["pointer"]["same_data_reboot"] = False
            with self.assertRaisesRegex(ValueError, "same-Data reboot"):
                complete(path, 101, 1, "success", build, bad, pins, include_home=True,
                         profile_settings=True)
            result = complete(path, 101, 1, "success", build, flows, pins, include_home=True,
                              profile_settings=True)
            self.assertEqual(result["profile_settings"], {
                locale: flows[locale]["profile_settings"] for locale in flows
            })
            self.assertEqual(result["boot_media"], {locale: BOOT_MEDIA for locale in flows})
            self.assertEqual(result["identity_lifecycle"], {
                locale: flows[locale]["identity_lifecycle"] for locale in flows
            })
            self.assertEqual(result["scope"], "development_guest_input")
            self.assertEqual(result["guest_flows"], {"en": True, "ja": True})
            self.assertEqual(result["input_observations"]["ja"]["home"], flows["ja"]["criteria"]["home"])
            self.assertEqual(result["home_close_inputs"], {
                locale: {"keyboard": "escape", "pointer": "escape"} for locale in ("en", "ja")
            })
            self.assertFalse(result["release_accepted"])

            display_path = path / "home-notification-display"
            display_path.mkdir()
            begin(display_path, source, "2" * 40, 101, 1)
            display_build = dict(build, home_notification_display=True)
            opts = dict(include_home=True, profile_settings=True, home_notification_display=True)
            with self.assertRaisesRegex(ValueError, "each locale and input route"):
                complete(display_path, 101, 1, "success", display_build, flows, pins, **opts)
            for flow in flows.values():
                flow["home_notification_display"] = {"keyboard": True, "pointer": True}
            missing = deepcopy(flows)
            del missing["ja"]["home_notification_display"]["pointer"]
            with self.assertRaisesRegex(ValueError, "each locale and input route"):
                complete(display_path, 101, 1, "success", display_build, missing, pins, **opts)
            with self.assertRaisesRegex(ValueError, "missing its mode"):
                complete(display_path, 101, 1, "success", build, flows, pins, **opts)
            result = complete(display_path, 101, 1, "success", display_build, flows, pins, **opts)
            self.assertEqual(result["home_notification_display"], {
                locale: flows[locale]["home_notification_display"] for locale in flows
            })
            self.assertFalse(result["release_accepted"])

            registry_path = path / "home-registry-open"
            registry_path.mkdir()
            begin(registry_path, source, "2" * 40, 101, 1)
            opts = dict(include_home=True, home_registry_open=True)
            for flow in flows.values():
                flow["home_registry_open"] = {"keyboard": True, "pointer": True}
            for invalid in (False, 1, "true"):
                bad = deepcopy(flows)
                bad["ja"]["home_registry_open"]["pointer"] = invalid
                with self.assertRaisesRegex(ValueError, "registered app launch"):
                    complete(registry_path, 101, 1, "success", build, bad, pins, **opts)
            extra = deepcopy(flows)
            extra["en"]["home_registry_open"]["diagnostics"] = True
            with self.assertRaisesRegex(ValueError, "registered app launch"):
                complete(registry_path, 101, 1, "success", build, extra, pins, **opts)
            result = complete(registry_path, 101, 1, "success", build, flows, pins, **opts)
            self.assertEqual(result["home_registry_open"], {
                locale: {"keyboard": True, "pointer": True} for locale in ("en", "ja")
            })
            self.assertFalse(result["release_accepted"])

            path = path / "inventory"
            path.mkdir()
            begin(path, source, "2" * 40, 101, 1)
            inventory = {
                f"org.nagi.{app}": {"version": "0.1.0", "generation": index,
                                    "signed_package_sha256": "a" * 64, "executable_sha256": "b" * 64}
                for index, app in enumerate((*BASE_APPS, "home"), start=1)
            }
            for flow in flows.values():
                flow["package_inventory"] = {
                    route: {phase: deepcopy(inventory) for phase in ("initial_boot", "same_data_reboot")}
                    for route in ("keyboard", "pointer")
                }
            wrong_route = deepcopy(flows)
            for snapshot in wrong_route["en"]["package_inventory"]["pointer"].values():
                snapshot["org.nagi.notes"]["generation"] += 1
            with self.assertRaisesRegex(ValueError, "inventory differs across"):
                complete(path, 101, 1, "success", build, wrong_route, pins,
                         include_home=True, package_inventory=True)
            result = complete(path, 101, 1, "success", build, flows, pins,
                              include_home=True, package_inventory=True)
            self.assertEqual(result["package_inventory"]["ja"]["keyboard"]["initial_boot"], inventory)

    def test_opted_in_inventory_rejects_missing_reboot_evidence(self):
        from copy import deepcopy
        from main_image_evidence import BUNDLE_FILES
        from package_inventory_observation import BASE_APPS
        with tempfile.TemporaryDirectory() as tmp:
            path = Path(tmp)
            source = "1" * 40
            pins = dict.fromkeys((*BUNDLE_FILES, "init"), "a" * 64)
            build = {"source": source, **pins}
            begin(path, source, "2" * 40, 111, 1)
            entry = {"version": "0.1.0", "generation": 1,
                     "signed_package_sha256": "a" * 64, "executable_sha256": "b" * 64}
            inventory = {f"org.nagi.{app}": dict(entry) for app in BASE_APPS}
            flows = {
                locale: {"source": source, "artifacts": pins, "locale": locale,
                         "scope": "development_guest", "passed": True, "boot_exit_codes": [0, 0],
                         "criteria": dict.fromkeys(REQUIRED_CRITERIA, True),
                         "package_inventory": {"initial_boot": deepcopy(inventory),
                                               "same_data_reboot": deepcopy(inventory)}}
                for locale in ("en", "ja")
            }
            missing = deepcopy(flows)
            del missing["ja"]["package_inventory"]["same_data_reboot"]
            with self.assertRaisesRegex(ValueError, "both boots"):
                complete(path, 111, 1, "success", build, missing, pins, package_inventory=True)
            wrong_locale = deepcopy(flows)
            for snapshot in wrong_locale["ja"]["package_inventory"].values():
                snapshot["org.nagi.notes"]["executable_sha256"] = "c" * 64
            with self.assertRaisesRegex(ValueError, "inventory differs across"):
                complete(path, 111, 1, "success", build, wrong_locale, pins, package_inventory=True)
            with self.assertRaisesRegex(ValueError, "both locales"):
                complete(path, 111, 1, "success", build, flows, pins, package_inventory=True,
                         bootstrap_recovery=True)
            for flow in flows.values():
                flow["package_bootstrap_recovered"] = True
            result = complete(path, 111, 1, "success", build, flows, pins, package_inventory=True,
                              bootstrap_recovery=True)
            self.assertEqual(result["package_inventory"]["ja"]["same_data_reboot"], inventory)
            self.assertTrue(result["package_bootstrap_recovered"])
            self.assertFalse(result["release_accepted"])

            current = path / "current"
            current.mkdir()
            begin(current, source, "2" * 40, 112, 1)
            packages = {
                f"{app}.xapp": {"signed_package_sha256": "a" * 64, "executable_sha256": "b" * 64}
                for app in BASE_APPS
            }
            for records in (
                None,
                {app: digests for app, digests in packages.items() if app != "notes.xapp"},
                {**packages, "other.xapp": packages["notes.xapp"]},
                {**packages, "notes.xapp": {**packages["notes.xapp"], "signed_package_sha256": "c" * 64}},
                {**packages, "notes.xapp": {**packages["notes.xapp"], "executable_sha256": "c" * 64}},
            ):
                with self.subTest(records=records), self.assertRaisesRegex(
                    ValueError, "package inventory differs from its System build record"
                ):
                    complete(current, 112, 1, "success", {**build, "system_packages": records},
                             flows, pins, package_inventory=True, bootstrap_recovery=True)
                self.assertFalse((current / "completed.json").exists())

            current_receipt = complete(
                current, 112, 1, "success", {**build, "system_packages": packages},
                flows, pins, package_inventory=True, bootstrap_recovery=True,
            )
            self.assertEqual(current_receipt["package_inventory"], result["package_inventory"])

    def test_incomplete_or_other_attempt_does_not_finish(self):
        with tempfile.TemporaryDirectory() as tmp:
            path = Path(tmp)
            start = begin(path, "1" * 40, "2" * 40, 100, 1)
            self.assertEqual(start["state"], "started")
            self.assertFalse((path / "completed.json").exists())
            with self.assertRaises(ValueError):
                complete(path, 100, 2, "failed", {}, {}, {})
            self.assertFalse((path / "completed.json").exists())

    def test_success_requires_all_fixed_artifacts_and_two_guest_flows(self):
        with tempfile.TemporaryDirectory() as tmp:
            path = Path(tmp)
            source = "1" * 40
            build = {"source": source, **{
                name: "a" * 64 for name in (
                    "kernel.bzImage", "initramfs.cpio", "system.raw",
                    "data-template.raw", "init",
                )
            }}
            begin(path, source, "2" * 40, 101, 1)
            pins = {name: value for name, value in build.items() if name != "source"}

            def flow(locale):
                return {"source": source, "artifacts": pins, "locale": locale,
                        "scope": "development_guest", "passed": True, "boot_exit_codes": [0, 0],
                        "criteria": dict.fromkeys(REQUIRED_CRITERIA, True)}

            flows = {"en": flow("en"), "ja": flow("ja")}
            bad = [
                {"en": True, "ja": True},
                {"en": flow("en")},
                {**flows, "ja": dict(flow("ja"), source="3" * 40)},
                {**flows, "ja": dict(flow("ja"), artifacts=dict(pins, init="c" * 64))},
                {**flows, "ja": dict(flow("ja"), criteria={"stored_notes": True})},
                {**flows, "ja": flow("en")},
            ]
            for rows in bad:
                with self.subTest(rows=rows), self.assertRaises(ValueError):
                    complete(path, 101, 1, "success", build, rows, pins)
            complete(path, 101, 1, "success", build, flows, pins)
            result = json.loads((path / "completed.json").read_text())
            self.assertEqual(result["scope"], "development_guest")
            self.assertEqual(result["artifacts"], pins)
            self.assertFalse(result["release_accepted"])

    def test_failure_receipt_does_not_claim_guest_or_require_a_bundle(self):
        with tempfile.TemporaryDirectory() as tmp:
            path = Path(tmp)
            begin(path, "1" * 40, "2" * 40, 102, 1)
            result = complete(path, 102, 1, "failed", {}, {}, {})
            self.assertEqual(result["outcome"], "failed")
            self.assertFalse(result["release_accepted"])

    def test_invalid_completion_outcome_cannot_create_a_receipt(self):
        with tempfile.TemporaryDirectory() as tmp:
            path = Path(tmp)
            begin(path, "1" * 40, "2" * 40, 103, 1)
            with self.assertRaisesRegex(ValueError, "outcome"):
                complete(path, 103, 1, "queued", {}, {}, {})
            self.assertFalse((path / "completed.json").exists())

    def test_completion_rejects_missing_or_invalid_start_identity(self):
        with tempfile.TemporaryDirectory() as tmp:
            path = Path(tmp)
            start = begin(path, "1" * 40, "2" * 40, 104, 1)
            for changed in ({"state": "completed"}, {"source": "wrong"},
                            {"workflow_source": None}, {"run_attempt": True}):
                with self.subTest(changed=changed):
                    (path / "started.json").write_text(json.dumps({**start, **changed}))
                    with self.assertRaisesRegex(ValueError, "start receipt"):
                        complete(path, 104, 1, "failed", {}, {}, {})
                    self.assertFalse((path / "completed.json").exists())

    def test_failed_outer_run_does_not_credit_unverified_guest_evidence(self):
        with tempfile.TemporaryDirectory() as tmp:
            path = Path(tmp)
            begin(path, "1" * 40, "2" * 40, 105, 1)
            result = complete(path, 105, 1, "failed", {}, {
                "en": {"locale": "en", "scope": "host_fixture", "passed": True},
                "ja": {"locale": "ja", "scope": "development_guest", "passed": True},
            }, {})
            self.assertEqual(result["guest_flows"], {"en": False, "ja": False})
            self.assertEqual(result["scope"], "incomplete")

    def test_unreadable_guest_result_still_allows_an_incomplete_receipt(self):
        from contextlib import redirect_stdout
        from io import StringIO
        from unittest.mock import patch
        from pinned_candidate_receipt import main

        with tempfile.TemporaryDirectory() as tmp:
            path = Path(tmp)
            receipts = path / "receipts"
            flows = path / "flows"
            receipts.mkdir()
            (flows / "ja").mkdir(parents=True)
            (flows / "ja/result.json").write_text('{"passed":')
            begin(receipts, "1" * 40, "2" * 40, 106, 1)
            argv = ["receipt", "complete", str(receipts), "106", "1",
                    "--outcome", "failed", "--bundle", str(path / "bundle"),
                    "--flows", str(flows)]
            stdout = StringIO()
            with patch("sys.argv", argv), redirect_stdout(stdout):
                main()
            self.assertEqual(stdout.getvalue(), "Wrote pinned candidate completion receipt.\n")
            result = json.loads((receipts / "completed.json").read_text())
            self.assertEqual(result["outcome"], "failed")
            self.assertEqual(result["guest_flows"], {"ja": False})
            self.assertEqual(result["scope"], "incomplete")



class FilesIdentityProbeReceiptTests(unittest.TestCase):
    SOURCE = "1" * 40
    WORKFLOW = "2" * 40

    @staticmethod
    def fixture():
        from main_image_evidence import BUNDLE_FILES
        from run_files_identity_probe import expected_check_names

        pins = dict.fromkeys((*BUNDLE_FILES, "init"), "a" * 64)
        installed = {"version": "0.2.0", "generation": 1,
                     "signed_package_sha256": "b" * 64, "executable_sha256": "c" * 64}
        build = {"source": FilesIdentityProbeReceiptTests.SOURCE, **pins,
                 "files_identity_probe": True,
                 "system_packages": {"files.xapp": {
                     "signed_package_sha256": installed["signed_package_sha256"],
                     "executable_sha256": installed["executable_sha256"],
                 }}}
        flow = {"source": FilesIdentityProbeReceiptTests.SOURCE, "artifacts": pins,
                "scope": "development_files_identity_probe", "passed": True,
                "release_accepted": False, "boot_media": ["system", "data"], "boot_count": 1,
                "installed_files": installed, "checks": dict.fromkeys(expected_check_names(), True)}
        return build, pins, flow

    def finish(self, *, outcome="success", changed=None):
        build, pins, flow = self.fixture()
        if changed:
            flow.update(changed)
        with tempfile.TemporaryDirectory() as tmp:
            directory = Path(tmp)
            begin(directory, self.SOURCE, self.WORKFLOW, 201, 1)
            return complete(directory, 201, 1, outcome, build, {"files-identity-probe": flow}, pins,
                            files_identity_probe=True)

    def test_completion_accepts_only_the_fixed_one_boot_probe(self):
        receipt = self.finish()
        self.assertEqual(receipt["scope"], "development_files_identity_probe")
        self.assertEqual(receipt["guest_flows"], {"files-identity-probe": True})
        self.assertEqual(receipt["files_identity_probe"]["boot_count"], 1)
        self.assertFalse(receipt["release_accepted"])

    def test_completion_rejects_wrong_identity_boot_count_checks_and_installed_executable(self):
        build, pins, flow = self.fixture()
        bad_flows = (
            {**flow, "source": self.WORKFLOW},
            {**flow, "boot_count": 2},
            {**flow, "checks": {**flow["checks"], "no probe name outside the Files root": False}},
            {**flow, "checks": {key: True for key in list(flow["checks"])[1:]}},
            {**flow, "installed_files": {**flow["installed_files"], "executable_sha256": "d" * 64}},
            {**flow, "installed_files": {**flow["installed_files"], "generation": (1 << 64) - 1}},
            {**flow, "installed_files": {**flow["installed_files"], "generation": 1 << 64}},
            {**flow, "release_accepted": True},
        )
        for index, candidate in enumerate(bad_flows):
            with (self.subTest(index=index), tempfile.TemporaryDirectory() as tmp):
                directory = Path(tmp)
                begin(directory, self.SOURCE, self.WORKFLOW, 202, 1)
                with self.assertRaises(ValueError):
                    complete(directory, 202, 1, "success", build,
                             {"files-identity-probe": candidate}, pins,
                             files_identity_probe=True)
                self.assertFalse((directory / "completed.json").exists())

    def test_failure_records_only_incomplete_status(self):
        build, pins, flow = self.fixture()
        with tempfile.TemporaryDirectory() as tmp:
            directory = Path(tmp)
            begin(directory, self.SOURCE, self.WORKFLOW, 203, 1)
            receipt = complete(directory, 203, 1, "failed", build,
                               {"files-identity-probe": flow}, pins, files_identity_probe=True)
        self.assertEqual(receipt["scope"], "incomplete")
        self.assertEqual(receipt["guest_flows"], {"files-identity-probe": False})
        self.assertNotIn("files_identity_probe", receipt)

    def test_probe_mode_rejects_combining_other_guest_flows(self):
        with tempfile.TemporaryDirectory() as tmp:
            with self.assertRaisesRegex(ValueError, "dedicated development run"):
                complete(Path(tmp), 204, 1, "failed", {}, {}, {},
                         files_identity_probe=True, include_home=True)

    def test_verify_cli_selects_the_identity_probe_bundle_contract(self):
        from contextlib import redirect_stdout
        from io import StringIO
        from pinned_candidate_receipt import main

        with tempfile.TemporaryDirectory() as tmp:
            bundle = Path(tmp) / "bundle"
            argv = ["receipt", "verify", str(bundle), self.SOURCE, "--files-identity-probe"]
            with patch("sys.argv", argv), patch(
                    "pinned_candidate_receipt.evidence", return_value={"artifacts": {}}) as evidence, \
                 redirect_stdout(StringIO()):
                main()
            evidence.assert_called_once_with(bundle, self.SOURCE, home_focus_cycle=False,
                                             files_identity_probe=True)


class BootMediaReceiptTests(unittest.TestCase):
    def test_five_app_receipt_requires_complete_normalized_media(self):
        from main_image_evidence import BUNDLE_FILES

        with tempfile.TemporaryDirectory() as tmp:
            path = Path(tmp)
            source = "1" * 40
            pins = dict.fromkeys((*BUNDLE_FILES, "init"), "a" * 64)
            build = {"source": source, **pins}
            begin(path, source, "2" * 40, 101, 1)
            flows = {
                locale: {"source": source, "artifacts": pins, "locale": locale,
                         "scope": "development_guest_input", "passed": True,
                         "home_close_inputs": {"keyboard": "escape", "pointer": "escape"},
                         "criteria": {
                             app: {route: {"opened": True, "acted": True, "returned": True}
                                   for route in ("keyboard", "pointer")}
                             for app in INPUT_ACCEPTANCE_APPS},
                         "boot_media": BOOT_MEDIA}
                for locale in ("en", "ja")
            }
            missing = {
                locale: {key: value for key, value in report.items() if key != "boot_media"}
                for locale, report in flows.items()
            }
            extra = dict(flows["ja"], boot_media=dict(
                BOOT_MEDIA,
                pointer=dict(BOOT_MEDIA["pointer"], same_data_reboot=["system", "data", "model"]),
            ))
            for label, reports in (
                ("both-missing", missing),
                ("one-missing", {**flows, "ja": missing["ja"]}),
                ("extra-disk", {**flows, "ja": extra}),
            ):
                with self.subTest(label=label):
                    case = path / label
                    case.mkdir()
                    begin(case, source, "2" * 40, 101, 1)
                    with self.assertRaisesRegex(ValueError, "boot media"):
                        complete(case, 101, 1, "success", build, reports, pins, include_home=True)
                    self.assertFalse((case / "completed.json").exists())
            result = complete(path, 101, 1, "success", build, flows, pins, include_home=True)
            self.assertEqual(result["boot_media"], {"en": BOOT_MEDIA, "ja": BOOT_MEDIA})
            self.assertFalse(result["release_accepted"])
