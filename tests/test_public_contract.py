"""Check that public contracts do not expose first-party-only app surfaces."""

from __future__ import annotations

from pathlib import Path
import re
import unittest


ROOT = Path(__file__).resolve().parents[1]
FIRST_PARTY_APP_WORDS = (
    "activity",
    "albert",
    "calendar",
    "file",
    "home",
    "note",
    "search",
    "setting",
    "terminal",
    "wayback",
)
FIRST_PARTY_ID = re.compile(r"(?:org|com)\.nagi\.[A-Za-z0-9._-]+")
IDENTIFIER = re.compile(r"[A-Za-z_][A-Za-z0-9_]*")
RUST_PUBLIC_ITEM = re.compile(
    r"\bpub\s+(?:(?:async|unsafe|const|extern)\s+)*(?:fn|struct|enum|trait|type|"
    r"const|static|mod)\s+([A-Za-z_][A-Za-z0-9_]*)"
)
RUST_PUBLIC_FIELD = re.compile(r"\bpub\s+([A-Za-z_][A-Za-z0-9_]*)\s*:")
RUST_PUBLIC_USE = re.compile(r"\bpub\s+use\s+([^;]+);")
RUST_PUBLIC_BLOCK = re.compile(r"\bpub\s+(?:enum|trait)\b[^;\{]*\{", re.DOTALL)
RUST_CFG_TEST = re.compile(r"#\s*\[\s*cfg\s*\(\s*test\s*\)\s*\]")


def production_source(source: str) -> str:
    """Hide items marked test-only while retaining later production items."""
    code = mask_strings(strip_comments(source))
    output: list[str] = []
    cursor = 0
    for match in RUST_CFG_TEST.finditer(code):
        if match.start() < cursor:
            continue
        item_end = rust_item_end(code, match.end())
        output.append(source[cursor : match.start()])
        output.append(
            "".join(
                character if character in "\r\n" else " "
                for character in source[match.start() : item_end]
            )
        )
        cursor = item_end
    output.append(source[cursor:])
    return "".join(output)


def rust_item_end(source: str, start: int) -> int:
    """Return the end of the first Rust item following an attribute."""
    depth = 0
    for index in range(start, len(source)):
        current = source[index]
        if depth == 0:
            if current == ";":
                return index + 1
            if current == "{":
                depth = 1
        elif current == "{":
            depth += 1
        elif current == "}":
            depth -= 1
            if depth == 0:
                return index + 1
    return len(source)


def strip_comments(source: str) -> str:
    """Remove line and block comments while retaining string contents."""
    output: list[str] = []
    index = 0
    in_string = False
    in_block_comment = False
    while index < len(source):
        current = source[index]
        following = source[index + 1] if index + 1 < len(source) else ""
        if in_block_comment:
            if current == "*" and following == "/":
                output.extend((" ", " "))
                in_block_comment = False
                index += 2
            else:
                output.append(current if current in "\r\n" else " ")
                index += 1
            continue
        if in_string:
            output.append(current)
            if current == "\\" and following:
                output.append(following)
                index += 2
            else:
                if current == '"':
                    in_string = False
                index += 1
            continue
        if current == "/" and following == "/":
            newline = source.find("\n", index + 2)
            if newline < 0:
                output.extend(" " * (len(source) - index))
                break
            output.extend(" " * (newline - index))
            output.append("\n")
            index = newline + 1
        elif current == "/" and following == "*":
            output.extend((" ", " "))
            in_block_comment = True
            index += 2
        else:
            output.append(current)
            if current == '"':
                in_string = True
            index += 1
    return "".join(output)


def mask_strings(source: str) -> str:
    """Mask double-quoted strings so their words are not treated as symbols."""
    output: list[str] = []
    index = 0
    in_string = False
    while index < len(source):
        current = source[index]
        following = source[index + 1] if index + 1 < len(source) else ""
        if in_string:
            if current == "\\" and following:
                output.extend((" ", " "))
                index += 2
                continue
            output.append("\n" if current == "\n" else " ")
            if current == '"':
                in_string = False
        else:
            output.append(current)
            if current == '"':
                in_string = True
        index += 1
    return "".join(output)


def names_first_party_app(identifier: str) -> bool:
    lower = identifier.lower()
    return any(app in lower for app in FIRST_PARTY_APP_WORDS)


def rust_public_identifiers(source: str) -> list[str]:
    code = mask_strings(strip_comments(production_source(source)))
    identifiers = RUST_PUBLIC_ITEM.findall(code)
    identifiers.extend(RUST_PUBLIC_FIELD.findall(code))
    for path in RUST_PUBLIC_USE.findall(code):
        identifiers.extend(IDENTIFIER.findall(path))

    # Variants and trait methods inherit visibility from their public enum or
    # trait. Find declarations in the whole source so multiline headers and
    # where clauses do not hide their blocks from the audit.
    for match in RUST_PUBLIC_BLOCK.finditer(code):
        block_end = rust_item_end(code, match.end() - 1)
        identifiers.extend(IDENTIFIER.findall(code[match.start() : block_end]))
    return identifiers


def contract_violations(source: str, language: str) -> list[str]:
    production = production_source(source) if language == "rust" else source
    without_comments = strip_comments(production)
    violations = [
        f"first-party application identifier `{identifier}`"
        for identifier in FIRST_PARTY_ID.findall(without_comments)
    ]
    if language == "rust":
        identifiers = rust_public_identifiers(source)
    else:
        identifiers = IDENTIFIER.findall(mask_strings(without_comments))
    violations.extend(
        f"first-party-only API identifier `{identifier}`"
        for identifier in identifiers
        if names_first_party_app(identifier)
    )
    return sorted(set(violations))


def public_contract_sources() -> list[tuple[Path, str]]:
    sources = [
        (ROOT / "idl/application.nidl", "idl"),
        (ROOT / "sdk/rust/src/generated.rs", "rust"),
        (ROOT / "sdk/rust/src/lib.rs", "rust"),
        (ROOT / "sdk/c/include/nagi_sdk.h", "c"),
    ]
    sources.extend(
        (path, "rust")
        for path in sorted((ROOT / "sdk/rust/src/app_contract").rglob("*.rs"))
    )
    return sources


class PublicContractTests(unittest.TestCase):
    def test_detector_resumes_after_test_only_rust_item(self) -> None:
        source = '''
            pub fn open_resource(value: ResourceId) {}

            #[cfg(test)]
            mod tests {
                pub fn notes_fixture() {}
            }

            pub fn open_wayback_document() {}
        '''

        violations = contract_violations(source, "rust")

        self.assertTrue(
            any("open_wayback_document" in violation for violation in violations),
            violations,
        )
        self.assertFalse(any("open_resource" in item for item in violations))
        self.assertFalse(any("notes_fixture" in item for item in violations))

    def test_detector_rejects_app_specific_rust_surfaces(self) -> None:
        source = '''
            // Comments may discuss Files or Notes without defining API.
            pub fn open_resource(value: ResourceId) {}
            pub fn open_notes_document() {}
            pub const NOTES_APP_ID: &str = "org.nagi.notes";
            pub enum PublicAction { OpenNote, SearchFiles }
            pub use internal::albert_api::run;
            const HIDDEN_APP: &[u8] = b"com.nagi.files";

            #[cfg(test)]
            mod tests {
                pub fn notes_fixture() {}
            }
        '''

        violations = contract_violations(source, "rust")

        for expected in (
            "open_notes_document",
            "NOTES_APP_ID",
            "org.nagi.notes",
            "com.nagi.files",
            "OpenNote",
            "SearchFiles",
            "albert_api",
        ):
            with self.subTest(expected=expected):
                self.assertTrue(
                    any(expected in violation for violation in violations),
                    violations,
                )
        self.assertFalse(any("open_resource" in item for item in violations))
        self.assertFalse(any("notes_fixture" in item for item in violations))

    def test_detector_reads_multiline_public_enum(self) -> None:
        source = '''
            pub enum PublicAction
            {
                OpenNote,
            }
        '''

        violations = contract_violations(source, "rust")

        self.assertTrue(
            any("OpenNote" in violation for violation in violations),
            violations,
        )

    def test_detector_reads_multiline_public_trait(self) -> None:
        source = '''
            pub trait
                PublicOperation
            where
                Self: Sized,
            {
                fn search_files(&self);
            }
        '''

        violations = contract_violations(source, "rust")

        self.assertTrue(
            any("search_files" in violation for violation in violations),
            violations,
        )

    def test_detector_rejects_app_specific_c_and_idl_surfaces(self) -> None:
        c_source = "int nagi_notes_open(void);\n#define NAGI_FILES_CONSTANT 1\n"
        idl_source = "service notes@1 { fn open_wayback(); }\n"

        c_violations = contract_violations(c_source, "c")
        idl_violations = contract_violations(idl_source, "idl")

        self.assertIn("first-party-only API identifier `nagi_notes_open`", c_violations)
        self.assertIn(
            "first-party-only API identifier `NAGI_FILES_CONSTANT`",
            c_violations,
        )
        self.assertIn("first-party-only API identifier `notes`", idl_violations)
        self.assertIn("first-party-only API identifier `open_wayback`", idl_violations)

    def test_public_contracts_have_no_first_party_only_apis(self) -> None:
        findings = []
        for path, language in public_contract_sources():
            source = path.read_text(encoding="utf-8")
            findings.extend(
                f"{path.relative_to(ROOT)}: {violation}"
                for violation in contract_violations(source, language)
            )

        self.assertEqual(findings, [], "\n".join(findings))


if __name__ == "__main__":
    unittest.main()
