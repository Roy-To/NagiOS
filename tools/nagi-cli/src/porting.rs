//! Bounded, read-only source inspection for third-party application porting.
//!
//! This command never builds, executes, installs, or resolves dependencies for
//! the inspected project. Its findings are heuristic evidence for a human
//! review, not a compatibility verdict.

use std::collections::BTreeSet;
use std::fs::{self, File};
use std::io::Read;
use std::path::{Path, PathBuf};

use serde_json::{json, Value};

const MAX_FILES: usize = 20_000;
const MAX_ENTRIES: usize = 50_000;
const MAX_DIRECTORIES: usize = 10_000;
const MAX_DIRECTORY_DEPTH: usize = 64;
const MAX_FILE_BYTES: u64 = 512 * 1024;
const MAX_TOTAL_BYTES: u64 = 20 * 1024 * 1024;
const MAX_FINDINGS: usize = 10_000;

#[derive(Debug)]
struct Finding {
    category: &'static str,
    path: String,
    line: usize,
    evidence: String,
}

#[derive(Debug, Default)]
struct Scan {
    files: Vec<PathBuf>,
    files_scanned: usize,
    directories_visited: usize,
    entries_visited: usize,
    manifests: BTreeSet<String>,
    dependencies: BTreeSet<(String, String)>,
    findings: Vec<Finding>,
    languages: BTreeSet<&'static str>,
    limitations: BTreeSet<&'static str>,
    bytes_read: u64,
    truncated: bool,
}

impl Scan {
    /// Record a relevant file that was not inspected. The absence of findings is
    /// then not evidence, so the report must not conclude that no boundary exists.
    fn skip_file(&mut self, limitation: &'static str) {
        self.truncated = true;
        self.limitations.insert(limitation);
    }
}

/// Analyze a project tree and return a stable schema-v1 JSON report.
pub fn analyze(project: &Path) -> Result<Value, String> {
    let metadata =
        fs::metadata(project).map_err(|error| format!("cannot inspect project root: {error}"))?;
    if !metadata.is_dir() {
        return Err("project root must be a directory".into());
    }

    let root = project
        .canonicalize()
        .map_err(|error| format!("cannot resolve project root: {error}"))?;
    let mut scan = Scan::default();
    collect_files(&root, &mut scan)?;
    scan.files.sort();

    for relative in scan.files.clone() {
        let path = root.join(&relative);
        let name = relative
            .file_name()
            .and_then(|name| name.to_str())
            .unwrap_or("");
        let relative_text = normalized_path(&relative);
        if is_manifest(name) {
            scan.manifests.insert(relative_text.clone());
        }
        detect_language(&relative, &mut scan.languages);
        if !is_source_file(&relative) && !is_manifest(name) {
            continue;
        }

        let metadata = match fs::metadata(&path) {
            Ok(metadata) => metadata,
            Err(_) => {
                scan.skip_file("Some files could not be inspected.");
                continue;
            }
        };
        if metadata.len() > MAX_FILE_BYTES
            || scan.bytes_read.saturating_add(metadata.len()) > MAX_TOTAL_BYTES
        {
            scan.truncated = true;
            scan.limitations
                .insert("The scan stopped at a file or total-size limit.");
            continue;
        }
        let entry_metadata = match fs::symlink_metadata(&path) {
            Ok(metadata) => metadata,
            Err(_) => {
                scan.skip_file("Some files could not be inspected.");
                continue;
            }
        };
        if entry_metadata.file_type().is_symlink() {
            scan.skip_file("Symbolic links were skipped.");
            continue;
        }
        if !entry_metadata.is_file() {
            continue;
        }
        let remaining_bytes = MAX_TOTAL_BYTES.saturating_sub(scan.bytes_read);
        let read_limit = MAX_FILE_BYTES.min(remaining_bytes);
        let mut file = match File::open(&path) {
            Ok(file) => file,
            Err(_) => {
                scan.skip_file("Some files could not be inspected.");
                continue;
            }
        };
        let read = read_text_bounded(&mut file, read_limit);
        scan.bytes_read = scan.bytes_read.saturating_add(read.bytes_read);
        let current_file_size = file.metadata().map(|metadata| metadata.len()).unwrap_or(0);
        if current_file_size > read.bytes_read {
            scan.truncated = true;
            scan.limitations
                .insert("The scan stopped at a file or total-size limit.");
            continue;
        }
        let contents = match read.contents {
            Ok(contents) => contents,
            Err(ReadTextError::InvalidUtf8 | ReadTextError::Io) => {
                scan.skip_file("Binary, non-UTF-8, or unreadable files were skipped.");
                continue;
            }
        };

        if is_manifest(name)
            && !read_dependencies(name, &contents, &relative_text, &mut scan.dependencies)
        {
            scan.skip_file("Dependencies in some manifests could not be fully read.");
        }

        if is_source_file(&relative) {
            scan_source(&contents, &relative_text, &mut scan);
        }
        scan.files_scanned += 1;
    }

    scan.findings.sort_by(|left, right| {
        (&left.path, left.line, left.category, &left.evidence).cmp(&(
            &right.path,
            right.line,
            right.category,
            &right.evidence,
        ))
    });
    scan.findings.dedup_by(|left, right| {
        left.path == right.path
            && left.line == right.line
            && left.category == right.category
            && left.evidence == right.evidence
    });
    if scan.findings.len() > MAX_FINDINGS {
        scan.findings.truncate(MAX_FINDINGS);
        scan.truncated = true;
        scan.limitations.insert("The finding limit was reached.");
    }

    let dependencies: Vec<Value> = scan
        .dependencies
        .iter()
        .map(|(name, source)| {
            json!({
                "name": name,
                "source": source,
                "review_status": "requires-review"
            })
        })
        .collect();
    let findings: Vec<Value> = scan
        .findings
        .iter()
        .map(|finding| {
            json!({
                "category": finding.category,
                "path": finding.path,
                "line": finding.line,
                "evidence": finding.evidence,
                "review_status": "requires-review"
            })
        })
        .collect();
    let languages: Vec<&str> = scan.languages.into_iter().collect();
    let limitations: Vec<&str> = scan.limitations.into_iter().chain([
        "This heuristic scan does not establish Nagi compatibility or POSIX/ABI compatibility.",
        "Dependency versions, licenses, transitive dependencies, and runtime behavior require separate review.",
        "A host build or package validation does not prove that an application installs or runs on Nagi OS.",
    ]).collect();
    let needs_review = scan.truncated || !findings.is_empty() || !dependencies.is_empty();

    Ok(json!({
        "schema_version": 1,
        "detected_languages": languages,
        "manifests": scan.manifests.into_iter().collect::<Vec<_>>(),
        "dependencies": dependencies,
        "analysis": {
            "files_scanned": scan.files_scanned,
            "directories_visited": scan.directories_visited,
            "entries_visited": scan.entries_visited,
            "bytes_read": scan.bytes_read,
            "truncated": scan.truncated,
            "conclusion": if needs_review { "requires-review" } else { "no-known-boundary-detected" }
        },
        "findings": findings,
        "limitations": limitations
    }))
}

#[derive(Debug, PartialEq, Eq)]
enum ReadTextError {
    Io,
    InvalidUtf8,
}

#[derive(Debug)]
struct BoundedTextRead {
    contents: Result<String, ReadTextError>,
    bytes_read: u64,
}

fn read_text_bounded<R: Read>(reader: &mut R, limit: u64) -> BoundedTextRead {
    let mut bytes = Vec::new();
    let result = (&mut *reader).take(limit).read_to_end(&mut bytes);
    let bytes_read = bytes.len() as u64;
    let contents = if result.is_err() {
        Err(ReadTextError::Io)
    } else {
        String::from_utf8(bytes).map_err(|_| ReadTextError::InvalidUtf8)
    };
    BoundedTextRead {
        contents,
        bytes_read,
    }
}

fn collect_files(root: &Path, scan: &mut Scan) -> Result<(), String> {
    let mut pending = vec![(root.to_path_buf(), 0usize)];
    'walk: while let Some((path, depth)) = pending.pop() {
        let file_type = fs::symlink_metadata(&path)
            .map_err(|error| format!("cannot inspect project entry type: {error}"))?
            .file_type();
        if file_type.is_symlink() {
            if may_hide_sources(&path) {
                scan.skip_file("Symbolic links were skipped.");
            } else {
                scan.limitations.insert("Symbolic links were skipped.");
            }
            continue;
        }
        if file_type.is_dir() {
            if path != root
                && path
                    .file_name()
                    .and_then(|name| name.to_str())
                    .is_some_and(ignored_directory)
            {
                continue;
            }
            if depth > MAX_DIRECTORY_DEPTH {
                scan.truncated = true;
                scan.limitations
                    .insert("The scan stopped at a directory-depth limit.");
                continue;
            }
            scan.directories_visited += 1;
            if scan.directories_visited > MAX_DIRECTORIES {
                scan.truncated = true;
                scan.limitations
                    .insert("The scan stopped at a directory-count limit.");
                break;
            }
            let entries = fs::read_dir(&path)
                .map_err(|error| format!("cannot read project directory: {error}"))?;
            let mut children = Vec::new();
            for entry in entries {
                if scan.entries_visited >= MAX_ENTRIES {
                    scan.truncated = true;
                    scan.limitations
                        .insert("The scan stopped at a directory-entry limit.");
                    break 'walk;
                }
                let entry =
                    entry.map_err(|error| format!("cannot inspect project entry: {error}"))?;
                scan.entries_visited += 1;
                children.push(entry.path());
            }
            children.sort();
            for child in children.into_iter().rev() {
                pending.push((child, depth + 1));
            }
        } else if file_type.is_file() {
            if let Ok(relative) = path.strip_prefix(root) {
                let name = relative
                    .file_name()
                    .and_then(|name| name.to_str())
                    .unwrap_or("");
                if (is_source_file(relative) || is_manifest(name)) && scan.files.len() >= MAX_FILES
                {
                    scan.truncated = true;
                    scan.limitations
                        .insert("The scan stopped at a file-count limit.");
                    break;
                }
                if is_source_file(relative) || is_manifest(name) {
                    scan.files.push(relative.to_path_buf());
                }
            }
        }
    }
    Ok(())
}

/// Whether a skipped symbolic link could stand for files the scan would read.
fn may_hide_sources(link: &Path) -> bool {
    let name = link
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("");
    is_source_file(link)
        || is_manifest(name)
        || (!ignored_directory(name) && fs::metadata(link).is_ok_and(|target| target.is_dir()))
}

fn ignored_directory(name: &str) -> bool {
    matches!(
        name,
        ".git"
            | ".hg"
            | ".svn"
            | "target"
            | "build"
            | "dist"
            | "vendor"
            | "third_party"
            | "node_modules"
    )
}

fn normalized_path(path: &Path) -> String {
    path.components()
        .map(|component| component.as_os_str().to_string_lossy())
        .collect::<Vec<_>>()
        .join("/")
}

fn is_manifest(name: &str) -> bool {
    matches!(
        name,
        "Cargo.toml"
            | "CMakeLists.txt"
            | "meson.build"
            | "Makefile"
            | "makefile"
            | "GNUmakefile"
            | "package.json"
            | "vcpkg.json"
            | "conanfile.py"
            | "conanfile.txt"
            | "go.mod"
            | "pom.xml"
            | "build.gradle"
            | "build.gradle.kts"
    )
}

fn is_source_file(path: &Path) -> bool {
    path.extension()
        .and_then(|extension| extension.to_str())
        .is_some_and(|extension| {
            matches!(
                extension.to_ascii_lowercase().as_str(),
                "rs" | "c" | "h" | "cc" | "cpp" | "cxx" | "hpp" | "hh" | "hxx" | "c++" | "h++"
            )
        })
}

fn detect_language(path: &Path, languages: &mut BTreeSet<&'static str>) {
    let Some(extension) = path.extension().and_then(|extension| extension.to_str()) else {
        return;
    };
    match extension.to_ascii_lowercase().as_str() {
        "rs" => {
            languages.insert("rust");
        }
        "c" => {
            languages.insert("c");
        }
        "cc" | "cpp" | "cxx" | "hpp" | "hh" | "hxx" | "c++" | "h++" => {
            languages.insert("c++");
        }
        _ => {}
    }
}

/// Collect the direct dependencies a manifest declares. Return false when some
/// may be missing, including every manifest type that has no reader here.
fn read_dependencies(
    name: &str,
    contents: &str,
    path: &str,
    output: &mut BTreeSet<(String, String)>,
) -> bool {
    match name {
        "Cargo.toml" => parse_cargo_dependencies(contents, path, output),
        "package.json" | "vcpkg.json" => parse_json_dependencies(contents, path, output),
        "CMakeLists.txt" => parse_cmake_dependencies(contents, path, output),
        "Makefile" | "makefile" | "GNUmakefile" => parse_make_dependencies(contents, path, output),
        _ => false,
    }
}

fn parse_cargo_dependencies(
    contents: &str,
    path: &str,
    output: &mut BTreeSet<(String, String)>,
) -> bool {
    let mut complete = true;
    let mut section = Vec::new();
    for raw_line in contents.lines() {
        let line = raw_line.split('#').next().unwrap_or("").trim();
        // A header and the keys below it form one path, so `[dependencies.serde]`,
        // `[dependencies]` with `serde.version`, and a root `dependencies.serde`
        // all name the same dependency.
        if line.starts_with('[') && line.ends_with(']') {
            section = split_toml_key(&line[1..line.len() - 1]);
            if let Some(name) = cargo_dependency_name(&section) {
                insert_cargo_dependency(name, path, output);
            }
        } else {
            complete &= collect_cargo_assignment(&section, line, path, output);
        }
    }
    complete
}

/// Record the dependencies declared by one `key = value` pair, looking into
/// inline tables such as `dependencies = { serde = "1" }`. Return false for an
/// inline table that continues on another line.
fn collect_cargo_assignment(
    parent: &[String],
    assignment: &str,
    path: &str,
    output: &mut BTreeSet<(String, String)>,
) -> bool {
    // `target.<cfg>.dependencies.<name>` is the longest path that names a
    // dependency, which also bounds the recursion on untrusted input.
    const MAX_KEY_PATH: usize = 4;

    let mut parts = split_unquoted(assignment, '=', 2).into_iter();
    let (Some(key), Some(value)) = (parts.next(), parts.next()) else {
        return true;
    };
    let mut key_path = parent.to_vec();
    key_path.extend(split_toml_key(key));
    if let Some(name) = cargo_dependency_name(&key_path) {
        insert_cargo_dependency(name, path, output);
        return true;
    }
    let Some(table) = value.trim().strip_prefix('{') else {
        return true;
    };
    let Some(table) = table.strip_suffix('}') else {
        // Only these root keys can lead to a dependency; `[lints]` cannot.
        return !key_path
            .first()
            .is_some_and(|root| root == "target" || root.ends_with("dependencies"));
    };
    let mut complete = true;
    if key_path.len() < MAX_KEY_PATH {
        for entry in split_unquoted(table, ',', usize::MAX) {
            complete &= collect_cargo_assignment(&key_path, entry, path, output);
        }
    }
    complete
}

/// Return the dependency named by a full dotted key path, if any.
fn cargo_dependency_name(key_path: &[String]) -> Option<&str> {
    let keys: Vec<&str> = key_path.iter().map(String::as_str).collect();
    // `target.<cfg or triple>.X` accepts the same tables as `X`.
    let table = match keys.as_slice() {
        ["target", _, rest @ ..] => rest,
        other => other,
    };
    match table {
        // Cargo still accepts the underscore spellings in older editions.
        ["dependencies" | "dev-dependencies" | "dev_dependencies" | "build-dependencies"
        | "build_dependencies", name, ..] => Some(name),
        _ => None,
    }
}

/// Split at a separator that is outside quotes, arrays, and inline tables.
fn split_unquoted(text: &str, separator: char, limit: usize) -> Vec<&str> {
    let mut parts = Vec::new();
    let mut quote = None;
    let mut depth = 0usize;
    let mut start = 0;
    for (index, character) in text.char_indices() {
        match quote {
            Some(open) if character == open => quote = None,
            Some(_) => {}
            None if matches!(character, '"' | '\'') => quote = Some(character),
            None if matches!(character, '{' | '[') => depth += 1,
            None if matches!(character, '}' | ']') => depth = depth.saturating_sub(1),
            None if character == separator && depth == 0 && parts.len() + 1 < limit => {
                parts.push(&text[start..index]);
                start = index + character.len_utf8();
            }
            None => {}
        }
    }
    parts.push(&text[start..]);
    parts
}

fn insert_cargo_dependency(name: &str, path: &str, output: &mut BTreeSet<(String, String)>) {
    if !name.is_empty()
        && name
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_' || byte == b'-')
    {
        output.insert((name.to_owned(), path.to_owned()));
    }
}

/// Split a dotted TOML key, keeping dots inside quoted segments such as
/// `target.'cfg(target_env = "a.b")'.dependencies`.
fn split_toml_key(key: &str) -> Vec<String> {
    let mut segments = vec![String::new()];
    let mut quote = None;
    for character in key.chars() {
        match quote {
            Some(open) if character == open => quote = None,
            None if matches!(character, '"' | '\'') => quote = Some(character),
            None if character == '.' => segments.push(String::new()),
            None if character.is_whitespace() => {}
            _ => {
                if let Some(segment) = segments.last_mut() {
                    segment.push(character);
                }
            }
        }
    }
    segments
}

/// Read `package.json` and `vcpkg.json`. Return false for invalid JSON or an
/// unexpected shape.
fn parse_json_dependencies(
    contents: &str,
    path: &str,
    output: &mut BTreeSet<(String, String)>,
) -> bool {
    let Ok(Value::Object(document)) = serde_json::from_str::<Value>(contents) else {
        return false;
    };
    let mut complete = true;
    for section in [
        "dependencies",
        "devDependencies",
        "peerDependencies",
        "optionalDependencies",
        "overrides",
    ] {
        if let Some(dependencies) = document.get(section) {
            complete &= collect_json_dependencies(dependencies, path, output);
        }
    }
    // vcpkg features carry their own dependency lists.
    if let Some(features) = document.get("features").and_then(Value::as_object) {
        for dependencies in features
            .values()
            .filter_map(|feature| feature.get("dependencies"))
        {
            complete &= collect_json_dependencies(dependencies, path, output);
        }
    }
    complete
}

fn collect_json_dependencies(
    dependencies: &Value,
    path: &str,
    output: &mut BTreeSet<(String, String)>,
) -> bool {
    match dependencies {
        Value::Object(dependencies) => {
            for name in dependencies.keys() {
                output.insert((name.clone(), path.to_owned()));
            }
            true
        }
        // vcpkg entries are either a name or an object carrying `name`.
        Value::Array(dependencies) => {
            let mut complete = true;
            for entry in dependencies {
                match entry
                    .as_str()
                    .or_else(|| entry.get("name").and_then(Value::as_str))
                {
                    Some(name) => {
                        output.insert((name.to_owned(), path.to_owned()));
                    }
                    None => complete = false,
                }
            }
            complete
        }
        _ => false,
    }
}

/// Return false when the file links or fetches dependencies through commands
/// whose arguments are not resolved here.
fn parse_cmake_dependencies(
    contents: &str,
    path: &str,
    output: &mut BTreeSet<(String, String)>,
) -> bool {
    let mut complete = true;
    for (command, arguments) in cmake_commands(contents) {
        // Linker flags can be set through any variable or option command.
        complete &= collect_link_flags(&arguments, path, output);
        let mut words = arguments
            .split(|character: char| character.is_whitespace() || character == ';')
            .map(|word| word.trim_matches('"'))
            .filter(|word| !word.is_empty());
        match command.to_ascii_lowercase().as_str() {
            "find_package" => match words.next() {
                Some(name) => {
                    output.insert((name.to_owned(), path.to_owned()));
                }
                None => complete = false,
            },
            "pkg_check_modules" | "pkg_search_module" => {
                let _prefix = words.next();
                for name in words.filter(|word| {
                    !matches!(
                        *word,
                        "REQUIRED"
                            | "QUIET"
                            | "GLOBAL"
                            | "IMPORTED_TARGET"
                            | "NO_CMAKE_PATH"
                            | "NO_CMAKE_ENVIRONMENT_PATH"
                            | "NO_CMAKE_SYSTEM_PATH"
                            | "NO_CMAKE_PACKAGE_REGISTRY"
                            | "NO_CMAKE_BUILDS_PATH"
                            | "NO_CMAKE_SYSTEM_PACKAGE_REGISTRY"
                    )
                }) {
                    output.insert((name.to_owned(), path.to_owned()));
                }
            }
            "target_link_libraries"
            | "link_libraries"
            | "find_library"
            | "fetchcontent_declare"
            | "externalproject_add"
            | "cpmaddpackage" => {
                complete = false;
            }
            // Included scripts are not scanned; bare module names ship with CMake.
            "include" => {
                complete &=
                    !words.any(|word| word.contains(['/', '$']) || word.ends_with(".cmake"));
            }
            _ => {}
        }
    }
    complete
}

/// Return each `name(arguments)` command, which may span lines.
fn cmake_commands(contents: &str) -> Vec<(String, String)> {
    let mut commands = Vec::new();
    let mut word = String::new();
    let mut arguments = String::new();
    let mut depth = 0usize;
    let mut quoted = false;
    let mut characters = contents.chars();
    while let Some(character) = characters.next() {
        if character == '#' && !quoted {
            // Drop a line comment but keep the line break as a separator.
            for skipped in characters.by_ref() {
                if skipped == '\n' {
                    break;
                }
            }
            if depth > 0 {
                arguments.push('\n');
            }
        } else if depth == 0 {
            if character == '(' {
                depth = 1;
            } else if character.is_ascii_alphanumeric() || character == '_' {
                word.push(character);
            } else if matches!(character, '\n' | '\r') {
                word.clear();
            }
        } else {
            match character {
                '\\' => {
                    arguments.push(character);
                    arguments.extend(characters.next());
                    continue;
                }
                '"' => quoted = !quoted,
                '(' if !quoted => depth += 1,
                ')' if !quoted => depth -= 1,
                _ => {}
            }
            if depth == 0 {
                commands.push((std::mem::take(&mut word), std::mem::take(&mut arguments)));
            } else {
                arguments.push(character);
            }
        }
    }
    if depth > 0 {
        commands.push((word, arguments));
    }
    commands
}

/// Return false when flags come from a helper program or an included file.
fn parse_make_dependencies(
    contents: &str,
    path: &str,
    output: &mut BTreeSet<(String, String)>,
) -> bool {
    collect_link_flags(contents, path, output)
        && !contents.contains("pkg-config")
        && !contents.contains("--libs")
        && !contents.lines().any(|line| {
            matches!(
                line.split_whitespace().next(),
                Some("include" | "-include" | "sinclude")
            )
        })
}

/// Collect `-l<name>` wherever a flag can start, as in `LDLIBS=-lssl` or
/// `$(LDFLAGS)-lssl`. Return false when a library is linked without a literal
/// `-l<name>`.
fn collect_link_flags(contents: &str, path: &str, output: &mut BTreeSet<(String, String)>) -> bool {
    let is_name = |character: char| {
        character.is_ascii_alphanumeric() || matches!(character, '_' | '-' | '.' | '+')
    };
    let mut complete = !contents.contains("--library") && !contents.contains("-framework");
    for (index, flag) in contents.match_indices("-l") {
        // `x86_64-linux-gnu` and `--list` are not link flags.
        if contents[..index].chars().next_back().is_some_and(is_name) {
            continue;
        }
        let rest = &contents[index + flag.len()..];
        let rest = rest.strip_prefix(':').unwrap_or(rest);
        let name = &rest[..rest.find(|next| !is_name(next)).unwrap_or(rest.len())];
        if name.is_empty() {
            complete = false;
        } else {
            output.insert((name.to_owned(), path.to_owned()));
        }
        // `-lfoo$(SUFFIX)` names a library that is not known here.
        complete &= !rest[name.len()..].starts_with('$');
    }
    complete
        && !contents
            .split(|character: char| {
                character.is_whitespace() || matches!(character, '=' | ',' | ';' | '"' | '\'' | ')')
            })
            .any(|word| {
                word.starts_with('/')
                    && [".a", ".so", ".dylib"]
                        .iter()
                        .any(|extension| word.ends_with(extension))
            })
}

/// Tokens found by a case-insensitive substring search of each line.
const PATTERNS: &[(&str, &[&str])] = &[
    (
        "filesystem",
        &[
            "std::fs",
            "File::open",
            "File::create",
            "fopen(",
            "open(",
            "opendir(",
        ],
    ),
    (
        "process",
        &[
            "std::process",
            "Command::new",
            "fork(",
            "execve(",
            "system(",
            "CreateProcess",
        ],
    ),
    (
        "threading",
        &["std::thread", "pthread_", "CreateThread", "std::sync::mpsc"],
    ),
    (
        "networking",
        &[
            "TcpStream",
            "TcpListener",
            "UdpSocket",
            "socket(",
            "connect(",
            "accept(",
            "WSAStartup",
        ],
    ),
    (
        "dynamic-loading",
        &["libloading", "dlopen(", "LoadLibrary(", "dlsym("],
    ),
    (
        "gui-framework",
        &[
            "QApplication",
            "QWidget",
            "gtk_",
            "GtkApplication",
            "SDL_Init",
            "electron",
            "winit::",
        ],
    ),
    (
        "os-contract",
        &[
            "libc::",
            "unistd.h",
            "sys/",
            "cfg(target_os",
            "_WIN32",
            "std::env::var",
            "rustc-link-lib",
        ],
    ),
];

/// Platform API names whose spelling is close to ordinary helper names, such as
/// `readFile`. A substring search would report those helpers, so these tokens are
/// matched by `matches_api_token`. Keep every token listed for its category in
/// `tools/nagi-developer-platform/api/common/pr91_schema.json`.
const API_PATTERNS: &[(&str, &[&str])] = &[
    (
        "filesystem",
        &["CreateFile", "CreateFileA", "CreateFileW", "ReadFile"],
    ),
    (
        "os-contract",
        &[
            "#[link(",
            "windows.h",
            "inotify_init(",
            "inotify_init1(",
            "inotify_add_watch(",
            "inotify_rm_watch(",
            "inotify_event",
        ],
    ),
];

fn scan_source(contents: &str, path: &str, scan: &mut Scan) {
    let contents = contents.strip_prefix('\u{feff}').unwrap_or(contents);
    for (index, raw_line) in contents.lines().enumerate() {
        let lower = raw_line.to_ascii_lowercase();
        for (category, patterns) in PATTERNS {
            let matched_tokens: Vec<&str> = patterns
                .iter()
                .filter(|pattern| lower.contains(&pattern.to_ascii_lowercase()))
                .chain(
                    API_PATTERNS
                        .iter()
                        .filter(|(api_category, _)| api_category == category)
                        .flat_map(|(_, tokens)| tokens.iter())
                        .filter(|token| matches_api_token(raw_line, token)),
                )
                .copied()
                .collect();
            if !matched_tokens.is_empty() {
                if scan.findings.len() >= MAX_FINDINGS {
                    scan.truncated = true;
                    scan.limitations.insert("The finding limit was reached.");
                    return;
                }
                scan.findings.push(Finding {
                    category,
                    path: path.to_owned(),
                    line: index + 1,
                    evidence: format!("matched tokens: {}", matched_tokens.join(", ")),
                });
            }
        }
    }
}

/// Match one `API_PATTERNS` token against a source line.
///
/// A header token matches only the exact target of an `#include` line, ignoring
/// case because Windows does. Any other token is a case-sensitive whole
/// identifier, and a trailing `(` requires a following call or declaration.
fn matches_api_token(line: &str, token: &str) -> bool {
    if token.ends_with(".h") {
        return include_target(line).is_some_and(|target| target.eq_ignore_ascii_case(token));
    }
    let (name, needs_parenthesis) = match token.strip_suffix('(') {
        Some(name) => (name, true),
        None => (token, false),
    };
    let is_identifier = |character: char| character.is_alphanumeric() || character == '_';
    line.match_indices(name).any(|(start, _)| {
        let after = &line[start + name.len()..];
        !line[..start].ends_with(is_identifier)
            && !after.starts_with(is_identifier)
            && (!needs_parenthesis || after.trim_start().starts_with('('))
    })
}

/// Return the header named by a C or C++ `#include` line.
fn include_target(line: &str) -> Option<&str> {
    let directive = line.trim_start().strip_prefix('#')?.trim_start();
    let target = directive.strip_prefix("include")?.trim_start();
    let (target, close) = match target.strip_prefix('<') {
        Some(target) => (target, '>'),
        None => (target.strip_prefix('"')?, '"'),
    };
    target.split_once(close).map(|(name, _)| name.trim())
}

#[cfg(test)]
mod tests {
    use std::io::Cursor;

    use super::{matches_api_token, read_text_bounded, ReadTextError, API_PATTERNS, PATTERNS};

    #[test]
    fn api_tokens_match_whole_names_and_exact_headers() {
        for (line, token) in [
            ("HANDLE f = CreateFileW(path, 0);", "CreateFileW"),
            ("::ReadFile (f, b, n, &r, NULL);", "ReadFile"),
            ("#include <windows.h>", "windows.h"),
            ("  #  include \"Windows.h\" // case", "windows.h"),
            ("int d = inotify_init1 (IN_CLOEXEC);", "inotify_init1("),
            ("myReadFile(x); ReadFile(y);", "ReadFile"),
        ] {
            assert!(matches_api_token(line, token), "{token} in {line}");
        }
        for (line, token) in [
            ("HANDLE f = CreateFileW(path, 0);", "CreateFile"),
            ("std::string text = readFile(path);", "ReadFile"),
            ("ReadFileEx(f, b, n, &o, done);", "ReadFile"),
            ("LoadAndReadFile(path);", "ReadFile"),
            ("読ReadFile(path);", "ReadFile"),
            ("#include <sub/windows.h>", "windows.h"),
            ("#include \"my_windows.h\"", "windows.h"),
            ("#include <windows.h", "windows.h"),
            ("see windows.h for details", "windows.h"),
            ("int d = inotify_init1(0);", "inotify_init("),
            ("int inotify_init1;", "inotify_init1("),
        ] {
            assert!(!matches_api_token(line, token), "{token} in {line}");
        }
    }

    #[test]
    fn report_schema_lists_the_same_tokens_as_the_scanner() {
        let schema: serde_json::Value = serde_json::from_str(include_str!(
            "../../nagi-developer-platform/api/common/pr91_schema.json"
        ))
        .expect("report schema");
        let mut scanner = std::collections::BTreeMap::<&str, Vec<&str>>::new();
        for (category, tokens) in PATTERNS.iter().chain(API_PATTERNS) {
            scanner.entry(category).or_default().extend(*tokens);
        }
        assert_eq!(schema["categories"], serde_json::json!(scanner));
        // An API category missing from PATTERNS would never be scanned.
        for (category, _) in API_PATTERNS {
            assert!(PATTERNS.iter().any(|(name, _)| name == category));
        }
    }

    #[test]
    fn bounded_reader_counts_valid_and_invalid_input_without_exceeding_limit() {
        let mut exact = Cursor::new(b"abc");
        let exact = read_text_bounded(&mut exact, 3);
        assert_eq!(exact.contents, Ok("abc".into()));
        assert_eq!(exact.bytes_read, 3);

        let mut over_limit = Cursor::new(b"abcd");
        let over_limit = read_text_bounded(&mut over_limit, 3);
        assert_eq!(over_limit.contents, Ok("abc".into()));
        assert_eq!(over_limit.bytes_read, 3);

        let mut invalid = Cursor::new(b"\xffx");
        let invalid = read_text_bounded(&mut invalid, 2);
        assert_eq!(invalid.contents, Err(ReadTextError::InvalidUtf8));
        assert_eq!(invalid.bytes_read, 2);

        let mut empty = Cursor::new(b"");
        let empty = read_text_bounded(&mut empty, 0);
        assert_eq!(empty.contents, Ok(String::new()));
        assert_eq!(empty.bytes_read, 0);
    }
}
