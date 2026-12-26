//! Pinned system fonts (ADR 0055).
//!
//! `third_party/fonts.lock` pins each bundled font and license file by URL at
//! an immutable repository revision, byte size, and SHA-256. `./nagi fetch`
//! downloads missing or mismatched files into `out/cache/fonts/`, verifies
//! them, and writes `manifest.tsv` for the Servo-enabled `nagi-init` build,
//! which embeds the files and publishes them read-only at their guest paths.

use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::Command as ProcessCommand;
use std::thread;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use sha2::{Digest, Sha256};

pub(crate) const FONT_LOCK: &str = "third_party/fonts.lock";
pub(crate) const FONT_MANIFEST: &str = "manifest.tsv";
const GUEST_FONT_DIRECTORY: &str = "/system/fonts/";
const URL_PREFIX: &str = "https://raw.githubusercontent.com/notofonts/";
/// Guard against a lock entry that would bloat the init image.
const MAX_FONT_BYTES: u64 = 16 * 1024 * 1024;
/// Wait before the three retries after the initial download attempt.
const RETRY_DELAYS: [Duration; 3] = [
    Duration::from_secs(1),
    Duration::from_secs(2),
    Duration::from_secs(4),
];
/// A server may not extend a retry beyond the longest default delay.
const MAX_RETRY_AFTER_WAIT: Duration = RETRY_DELAYS[2];

#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct FontPin {
    pub(crate) key: String,
    pub(crate) revision: String,
    pub(crate) url: String,
    pub(crate) file_name: String,
    pub(crate) size_bytes: u64,
    pub(crate) sha256: String,
    pub(crate) license: String,
    pub(crate) guest_path: String,
}

fn field(section: &str, name: &str) -> Option<String> {
    section.lines().find_map(|line| {
        let (key, value) = line.split_once('=')?;
        if key.trim() != name {
            return None;
        }
        let value = value.trim();
        Some(
            value
                .strip_prefix('"')
                .and_then(|value| value.strip_suffix('"'))
                .unwrap_or(value)
                .to_owned(),
        )
    })
}

fn safe_file_name(name: &str) -> bool {
    !name.is_empty()
        && !name.starts_with('.')
        && name
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'-' | b'_'))
}

/// Parse and validate every `[fonts.*]` entry of the lock.
pub(crate) fn parse_font_lock(contents: &str) -> Result<Vec<FontPin>, String> {
    if !contents
        .lines()
        .any(|line| line.trim() == "format_version = 1")
    {
        return Err(format!("{FONT_LOCK} must declare format_version = 1"));
    }
    let mut pins = Vec::new();
    for entry in contents.split("\n[fonts.").skip(1) {
        let (key, body) = entry
            .split_once(']')
            .ok_or_else(|| format!("{FONT_LOCK} has a malformed section header"))?;
        let body = body.split("\n[").next().unwrap_or(body);
        let require = |name: &str| {
            field(body, name).ok_or_else(|| format!("{FONT_LOCK} [fonts.{key}] is missing {name}"))
        };
        let pin = FontPin {
            key: key.to_owned(),
            revision: require("revision")?,
            url: require("url")?,
            file_name: require("file_name")?,
            size_bytes: require("size_bytes")?
                .parse()
                .map_err(|_| format!("{FONT_LOCK} [fonts.{key}] size_bytes is not a number"))?,
            sha256: require("sha256")?,
            license: require("license")?,
            guest_path: require("guest_path")?,
        };
        if pin.revision.len() != 40 || !pin.revision.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Err(format!(
                "{FONT_LOCK} [fonts.{key}] revision is not a full commit"
            ));
        }
        // License texts are renamed in the cache; fonts keep their name.
        let expected_tail = if pin.file_name.ends_with(".txt") {
            String::from("/LICENSE")
        } else {
            format!("/{}", pin.file_name)
        };
        if !pin.url.starts_with(URL_PREFIX)
            || !pin.url.contains(&format!("/{}/", pin.revision))
            || !pin.url.ends_with(&expected_tail)
        {
            return Err(format!(
                "{FONT_LOCK} [fonts.{key}] url must be a Noto raw URL at the pinned revision"
            ));
        }
        if !safe_file_name(&pin.file_name) {
            return Err(format!(
                "{FONT_LOCK} [fonts.{key}] file_name is not a plain file name"
            ));
        }
        if pin.size_bytes == 0 || pin.size_bytes > MAX_FONT_BYTES {
            return Err(format!(
                "{FONT_LOCK} [fonts.{key}] size_bytes is out of range"
            ));
        }
        if pin.sha256.len() != 64
            || !pin
                .sha256
                .bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
        {
            return Err(format!(
                "{FONT_LOCK} [fonts.{key}] sha256 is not a lowercase digest"
            ));
        }
        if pin.license != "OFL-1.1" {
            return Err(format!("{FONT_LOCK} [fonts.{key}] license must be OFL-1.1"));
        }
        if pin.guest_path != format!("{GUEST_FONT_DIRECTORY}{}", pin.file_name) {
            return Err(format!(
                "{FONT_LOCK} [fonts.{key}] guest_path must be {GUEST_FONT_DIRECTORY}<file_name>"
            ));
        }
        if pins
            .iter()
            .any(|other: &FontPin| other.file_name == pin.file_name)
        {
            return Err(format!("{FONT_LOCK} repeats file_name {}", pin.file_name));
        }
        pins.push(pin);
    }
    if pins.is_empty() {
        return Err(format!("{FONT_LOCK} pins no fonts"));
    }
    Ok(pins)
}

fn file_sha256(path: &Path) -> Result<(u64, String), String> {
    let mut file =
        fs::File::open(path).map_err(|error| format!("cannot open {}: {error}", path.display()))?;
    let mut hasher = Sha256::new();
    let mut buffer = [0_u8; 64 * 1024];
    let mut length = 0_u64;
    loop {
        let count = file
            .read(&mut buffer)
            .map_err(|error| format!("cannot read {}: {error}", path.display()))?;
        if count == 0 {
            break;
        }
        length += count as u64;
        hasher.update(&buffer[..count]);
    }
    let digest = hasher.finalize();
    let hex = digest.iter().map(|byte| format!("{byte:02x}")).collect();
    Ok((length, hex))
}

/// Check that `path` holds exactly the pinned bytes.
pub(crate) fn verify_font_file(path: &Path, pin: &FontPin) -> Result<(), String> {
    let (length, digest) = file_sha256(path)?;
    if length != pin.size_bytes {
        return Err(format!(
            "{} is {length} bytes, expected {}",
            path.display(),
            pin.size_bytes
        ));
    }
    if digest != pin.sha256 {
        return Err(format!(
            "{} has SHA-256 {digest}, expected {}",
            path.display(),
            pin.sha256
        ));
    }
    Ok(())
}

#[derive(Debug, Eq, PartialEq)]
enum DownloadFailure {
    Transient {
        message: String,
        retry_after: Option<Duration>,
    },
    Permanent(String),
}

fn is_transient_download_failure(http_status: Option<u16>, curl_exit: Option<i32>) -> bool {
    matches!(http_status, Some(429 | 503)) || matches!(curl_exit, Some(18 | 52 | 56 | 92))
}

fn trim_http_ows(mut value: &[u8]) -> &[u8] {
    while matches!(value.first().copied(), Some(b' ' | b'\t')) {
        value = &value[1..];
    }
    while matches!(value.last().copied(), Some(b' ' | b'\t')) {
        value = &value[..value.len() - 1];
    }
    value
}

fn response_retry_after(headers: &[u8], now: SystemTime) -> Option<Duration> {
    let mut value = None;
    for line in headers.split(|byte| *byte == b'\n') {
        let line = line.strip_suffix(b"\r").unwrap_or(line);
        if line.starts_with(b"HTTP/") {
            // Redirects can contribute earlier response blocks. Only the final
            // response can delay the next retry.
            value = None;
            continue;
        }
        let Some(separator) = line.iter().position(|byte| *byte == b':') else {
            continue;
        };
        let name = trim_http_ows(&line[..separator]);
        if name.eq_ignore_ascii_case(b"retry-after") {
            value = Some(trim_http_ows(&line[separator + 1..]));
        }
    }
    let value = value?;
    if value.is_empty() || !value.is_ascii() {
        return None;
    }
    let value = std::str::from_utf8(value).ok()?;
    if value.bytes().all(|byte| byte.is_ascii_digit()) {
        return Some(Duration::from_secs(value.parse().unwrap_or(u64::MAX)));
    }
    let deadline = parse_http_date(value)?;
    Some(deadline.duration_since(now).unwrap_or(Duration::ZERO))
}

fn parse_http_date(value: &str) -> Option<SystemTime> {
    let fields: Vec<_> = value.split_ascii_whitespace().collect();
    let (year, month, day, clock) = match fields.as_slice() {
        [weekday, day, month, year, clock, "GMT"] if weekday.ends_with(',') => (
            year.parse::<i64>().ok()?,
            parse_http_month(month)?,
            day.parse::<u32>().ok()?,
            *clock,
        ),
        [weekday, date, clock, "GMT"] if weekday.ends_with(',') => {
            let mut parts = date.split('-');
            let day = parts.next()?.parse::<u32>().ok()?;
            let month = parse_http_month(parts.next()?)?;
            let short_year = parts.next()?.parse::<u32>().ok()?;
            if parts.next().is_some() {
                return None;
            }
            let year = match short_year {
                0..=69 => 2000 + i64::from(short_year),
                70..=99 => 1900 + i64::from(short_year),
                _ => return None,
            };
            (year, month, day, *clock)
        }
        [weekday, month, day, clock, year] if !weekday.ends_with(',') => (
            year.parse::<i64>().ok()?,
            parse_http_month(month)?,
            day.parse::<u32>().ok()?,
            *clock,
        ),
        _ => return None,
    };
    if !(1970..=9999).contains(&year) || day == 0 || day > days_in_month(year, month) {
        return None;
    }
    let (hour, minute, second) = parse_http_clock(clock)?;
    let days = days_from_civil(year, month, day);
    let seconds = u64::try_from(days).ok()? * 86_400 + hour * 3_600 + minute * 60 + second;
    UNIX_EPOCH.checked_add(Duration::from_secs(seconds))
}

fn parse_http_month(value: &str) -> Option<u32> {
    Some(match value {
        "Jan" => 1,
        "Feb" => 2,
        "Mar" => 3,
        "Apr" => 4,
        "May" => 5,
        "Jun" => 6,
        "Jul" => 7,
        "Aug" => 8,
        "Sep" => 9,
        "Oct" => 10,
        "Nov" => 11,
        "Dec" => 12,
        _ => return None,
    })
}

fn parse_http_clock(value: &str) -> Option<(u64, u64, u64)> {
    let bytes = value.as_bytes();
    if bytes.len() != 8 || bytes[2] != b':' || bytes[5] != b':' {
        return None;
    }
    let hour = value[0..2].parse().ok()?;
    let minute = value[3..5].parse().ok()?;
    let second = value[6..8].parse().ok()?;
    (hour < 24 && minute < 60 && second < 60).then_some((hour, minute, second))
}

fn days_in_month(year: i64, month: u32) -> u32 {
    match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 if year % 4 == 0 && (year % 100 != 0 || year % 400 == 0) => 29,
        2 => 28,
        _ => 0,
    }
}

fn days_from_civil(year: i64, month: u32, day: u32) -> i64 {
    let adjusted_year = year - i64::from(month <= 2);
    let era = if adjusted_year >= 0 {
        adjusted_year
    } else {
        adjusted_year - 399
    } / 400;
    let year_of_era = adjusted_year - era * 400;
    let adjusted_month = i64::from(month) + if month > 2 { -3 } else { 9 };
    let day_of_year = (153 * adjusted_month + 2) / 5 + i64::from(day) - 1;
    let day_of_era = year_of_era * 365 + year_of_era / 4 - year_of_era / 100 + day_of_year;
    era * 146_097 + day_of_era - 719_468
}

fn retry_download<F, S>(mut attempt: F, mut wait: S) -> Result<(), String>
where
    F: FnMut() -> Result<(), DownloadFailure>,
    S: FnMut(Duration),
{
    for delay in RETRY_DELAYS {
        match attempt() {
            Ok(()) => return Ok(()),
            Err(DownloadFailure::Permanent(message)) => return Err(message),
            Err(DownloadFailure::Transient {
                message,
                retry_after,
            }) => {
                let wait_for = retry_after.map_or(delay, |requested| requested.max(delay));
                if wait_for > MAX_RETRY_AFTER_WAIT {
                    let requested = wait_for.as_secs() + u64::from(wait_for.subsec_nanos() != 0);
                    return Err(format!(
                        "{message}; Retry-After requests a {requested} second wait, above the {} second limit",
                        MAX_RETRY_AFTER_WAIT.as_secs()
                    ));
                }
                wait(wait_for);
            }
        }
    }
    match attempt() {
        Ok(()) => Ok(()),
        Err(DownloadFailure::Transient { message, .. } | DownloadFailure::Permanent(message)) => {
            Err(message)
        }
    }
}

fn download_once(pin: &FontPin, destination: &Path) -> Result<(), DownloadFailure> {
    let mut header_file = destination.as_os_str().to_os_string();
    header_file.push(".headers");
    let header_path = PathBuf::from(header_file);
    let _ = fs::remove_file(&header_path);
    let output = ProcessCommand::new("curl")
        .args(["--fail", "--silent", "--show-error", "--location"])
        .args(["--proto", "=https", "--dump-header"])
        .arg(&header_path)
        .arg("--output")
        .arg(destination)
        .args(["--write-out", "%{http_code}"])
        .arg(&pin.url)
        .output()
        .map_err(|error| {
            DownloadFailure::Permanent(format!("cannot start curl for {}: {error}", pin.file_name))
        })?;
    let headers = fs::read(&header_path).unwrap_or_default();
    let _ = fs::remove_file(&header_path);
    if output.status.success() {
        Ok(())
    } else {
        let message = format!(
            "curl could not download {}: {}",
            pin.url,
            String::from_utf8_lossy(&output.stderr).trim()
        );
        let http_status = std::str::from_utf8(&output.stdout)
            .ok()
            .and_then(|status| status.trim().parse().ok());
        if is_transient_download_failure(http_status, output.status.code()) {
            let retry_after = matches!(http_status, Some(429 | 503))
                .then(|| response_retry_after(&headers, SystemTime::now()))
                .flatten();
            Err(DownloadFailure::Transient {
                message,
                retry_after,
            })
        } else {
            Err(DownloadFailure::Permanent(message))
        }
    }
}

fn download(pin: &FontPin, destination: &Path) -> Result<(), String> {
    retry_download(|| download_once(pin, destination), thread::sleep)
}

fn prepare_font_file<F>(path: &Path, partial: &Path, pin: &FontPin, fetch: F) -> Result<(), String>
where
    F: FnOnce(&FontPin, &Path) -> Result<(), String>,
{
    let _ = fs::remove_file(partial);
    if let Err(error) = fetch(pin, partial) {
        let _ = fs::remove_file(partial);
        return Err(error);
    }
    if let Err(error) = verify_font_file(partial, pin) {
        let _ = fs::remove_file(partial);
        return Err(format!("downloaded font rejected: {error}"));
    }
    fs::rename(partial, path)
        .map_err(|error| format!("cannot install font {}: {error}", path.display()))
}

/// Ensure every pinned font is present and verified in `out/cache/fonts/`,
/// and write the manifest the init build reads. Returns the cache directory.
pub(crate) fn ensure_font_cache(root: &Path) -> Result<PathBuf, String> {
    let lock = fs::read_to_string(root.join(FONT_LOCK))
        .map_err(|error| format!("cannot read {FONT_LOCK}: {error}"))?;
    let pins = parse_font_lock(&lock)?;
    let cache = root.join("out").join("cache").join("fonts");
    fs::create_dir_all(&cache)
        .map_err(|error| format!("cannot create font cache {}: {error}", cache.display()))?;
    let mut manifest = String::new();
    for pin in &pins {
        let path = cache.join(&pin.file_name);
        if verify_font_file(&path, pin).is_err() {
            let partial = cache.join(format!("{}.partial", pin.file_name));
            prepare_font_file(&path, &partial, pin, download)?;
        }
        manifest.push_str(&format!(
            "{}\t{}\t{}\t{}\n",
            pin.guest_path, pin.file_name, pin.size_bytes, pin.sha256
        ));
    }
    fs::write(cache.join(FONT_MANIFEST), manifest)
        .map_err(|error| format!("cannot write font manifest in {}: {error}", cache.display()))?;
    Ok(cache)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;

    fn lock_with(entry: &str) -> String {
        format!("format_version = 1\n\n[fonts.sample]\n{entry}")
    }

    const VALID: &str = r#"revision = "86eb2ddc3a2e97cb9747fd9069ee5d47880e3305"
url = "https://raw.githubusercontent.com/notofonts/notofonts.github.io/86eb2ddc3a2e97cb9747fd9069ee5d47880e3305/fonts/NotoSans/hinted/ttf/NotoSans-Regular.ttf"
file_name = "NotoSans-Regular.ttf"
size_bytes = 3
sha256 = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
license = "OFL-1.1"
guest_path = "/system/fonts/NotoSans-Regular.ttf"
"#;

    #[test]
    fn repository_font_lock_is_valid() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        let lock = fs::read_to_string(root.join(FONT_LOCK)).expect("font lock");
        let pins = parse_font_lock(&lock).expect("valid font lock");
        let names: Vec<_> = pins.iter().map(|pin| pin.file_name.as_str()).collect();
        assert!(names.contains(&"NotoSans-Regular.ttf"));
        assert!(names.contains(&"NotoSansJP-Regular.otf"));
        assert!(names.contains(&"OFL-NotoSans.txt"));
        assert!(names.contains(&"OFL-NotoSansCJK.txt"));
    }

    #[test]
    fn rejects_unsafe_or_unpinned_entries() {
        assert!(parse_font_lock(&lock_with(VALID)).is_ok());
        for (from, to) in [
            (
                "86eb2ddc3a2e97cb9747fd9069ee5d47880e3305/fonts",
                "main/fonts",
            ),
            ("\"NotoSans-Regular.ttf\"\nsize", "\"../x.ttf\"\nsize"),
            ("ba7816bf", "BA7816BF"),
            ("OFL-1.1", "GPL-3.0"),
            (
                "/system/fonts/NotoSans-Regular.ttf",
                "/tmp/NotoSans-Regular.ttf",
            ),
            ("size_bytes = 3", "size_bytes = 0"),
            (
                "https://raw.githubusercontent.com/notofonts/",
                "http://example.com/",
            ),
        ] {
            let entry = VALID.replacen(from, to, 1);
            assert!(
                parse_font_lock(&lock_with(&entry)).is_err(),
                "{from} -> {to}"
            );
        }
    }

    #[test]
    fn verifies_size_and_digest() {
        let pins = parse_font_lock(&lock_with(VALID)).unwrap();
        let directory = std::env::temp_dir().join(format!("nagi-font-test-{}", std::process::id()));
        fs::create_dir_all(&directory).unwrap();
        let path = directory.join("font");
        fs::write(&path, b"abc").unwrap();
        assert_eq!(verify_font_file(&path, &pins[0]), Ok(()));
        fs::write(&path, b"abd").unwrap();
        assert!(verify_font_file(&path, &pins[0])
            .unwrap_err()
            .contains("SHA-256"));
        fs::write(&path, b"abcd").unwrap();
        assert!(verify_font_file(&path, &pins[0])
            .unwrap_err()
            .contains("bytes"));
        fs::remove_dir_all(directory).unwrap();
    }

    #[test]
    fn retries_only_transient_http_failures_with_backoff() {
        for status in [429, 503] {
            let attempts = Cell::new(0);
            let delays = std::cell::RefCell::new(Vec::new());
            retry_download(
                || {
                    let attempt = attempts.get() + 1;
                    attempts.set(attempt);
                    if attempt < 4 {
                        Err(DownloadFailure::Transient {
                            message: format!("HTTP {status}"),
                            retry_after: None,
                        })
                    } else {
                        Ok(())
                    }
                },
                |delay| delays.borrow_mut().push(delay),
            )
            .unwrap();
            assert_eq!(attempts.get(), 4);
            assert_eq!(*delays.borrow(), RETRY_DELAYS);
        }
    }

    #[test]
    fn retry_after_is_a_minimum_and_absent_headers_keep_default_backoff() {
        let attempts = Cell::new(0);
        let delays = std::cell::RefCell::new(Vec::new());
        retry_download(
            || {
                let attempt = attempts.get() + 1;
                attempts.set(attempt);
                match attempt {
                    1 => Err(DownloadFailure::Transient {
                        message: "HTTP 503".into(),
                        retry_after: Some(Duration::from_secs(3)),
                    }),
                    2 => Err(DownloadFailure::Transient {
                        message: "HTTP 429".into(),
                        retry_after: None,
                    }),
                    3 => Err(DownloadFailure::Transient {
                        message: "HTTP 503".into(),
                        retry_after: Some(Duration::from_secs(3)),
                    }),
                    _ => Ok(()),
                }
            },
            |delay| delays.borrow_mut().push(delay),
        )
        .unwrap();
        assert_eq!(attempts.get(), 4);
        assert_eq!(
            *delays.borrow(),
            [
                Duration::from_secs(3),
                Duration::from_secs(2),
                Duration::from_secs(4),
            ]
        );
    }

    #[test]
    fn retry_after_above_the_wait_limit_stops_with_a_diagnostic() {
        let attempts = Cell::new(0);
        let delays = std::cell::RefCell::new(Vec::new());
        let error = retry_download(
            || {
                attempts.set(attempts.get() + 1);
                Err(DownloadFailure::Transient {
                    message: "HTTP 503".into(),
                    retry_after: Some(MAX_RETRY_AFTER_WAIT + Duration::from_secs(1)),
                })
            },
            |delay| delays.borrow_mut().push(delay),
        )
        .unwrap_err();
        assert_eq!(attempts.get(), 1);
        assert!(delays.borrow().is_empty());
        assert!(error.contains("HTTP 503"));
        assert!(error.contains("Retry-After requests a 5 second wait"));
        assert!(error.contains("above the 4 second limit"));
    }

    #[test]
    fn retry_after_uses_the_final_response_and_accepts_an_http_date() {
        let headers = b"HTTP/1.1 301 Moved\r\nRetry-After: 1\r\n\r\n\
                        HTTP/2 503\r\nretry-after: 3\r\n\r\n";
        assert_eq!(
            response_retry_after(headers, UNIX_EPOCH),
            Some(Duration::from_secs(3))
        );

        let deadline = parse_http_date("Sun, 06 Nov 1994 08:49:37 GMT").unwrap();
        let now = deadline - Duration::from_secs(5);
        let headers = b"HTTP/1.1 503 Service Unavailable\r\n\
                        Retry-After: Sun, 06 Nov 1994 08:49:37 GMT\r\n\r\n";
        assert_eq!(
            response_retry_after(headers, now),
            Some(Duration::from_secs(5))
        );
    }

    #[test]
    fn non_utf8_unrelated_header_does_not_hide_a_retry_after_limit() {
        let headers = b"HTTP/2 503 Service Unavailable\r\n\
                        X-Opaque: \xff\r\n\
                        Retry-After: 5\r\n\r\n";
        let retry_after = response_retry_after(headers, UNIX_EPOCH);
        assert_eq!(retry_after, Some(Duration::from_secs(5)));

        let attempts = Cell::new(0);
        let delays = std::cell::RefCell::new(Vec::new());
        let error = retry_download(
            || {
                attempts.set(attempts.get() + 1);
                Err(DownloadFailure::Transient {
                    message: "HTTP 503".into(),
                    retry_after,
                })
            },
            |delay| delays.borrow_mut().push(delay),
        )
        .unwrap_err();
        assert_eq!(attempts.get(), 1);
        assert!(delays.borrow().is_empty());
        assert!(error.contains("Retry-After requests a 5 second wait"));
    }

    #[test]
    fn classifies_only_allowed_transient_http_and_dropped_connection_failures() {
        for status in [429, 503] {
            assert!(is_transient_download_failure(Some(status), Some(22)));
        }
        for exit_code in [18, 52, 56, 92] {
            assert!(is_transient_download_failure(None, Some(exit_code)));
        }
        for (status, exit_code) in [
            (Some(404), Some(22)),
            (Some(500), Some(22)),
            (None, Some(35)),
        ] {
            assert!(!is_transient_download_failure(status, exit_code));
        }
    }

    #[test]
    fn permanent_download_failure_is_not_retried() {
        let attempts = Cell::new(0);
        let delays = std::cell::RefCell::new(Vec::new());
        let error = retry_download(
            || {
                attempts.set(attempts.get() + 1);
                Err(DownloadFailure::Permanent("HTTP 404".into()))
            },
            |delay| delays.borrow_mut().push(delay),
        )
        .unwrap_err();
        assert_eq!(error, "HTTP 404");
        assert_eq!(attempts.get(), 1);
        assert!(delays.borrow().is_empty());
    }

    #[test]
    fn failed_download_does_not_leave_a_partial_file() {
        let pins = parse_font_lock(&lock_with(VALID)).unwrap();
        let directory =
            std::env::temp_dir().join(format!("nagi-font-failed-test-{}", std::process::id()));
        fs::create_dir_all(&directory).unwrap();
        let path = directory.join("font");
        let partial = directory.join("font.partial");
        let error = prepare_font_file(&path, &partial, &pins[0], |_pin, destination| {
            fs::write(destination, b"incomplete").unwrap();
            Err("HTTP 503".into())
        })
        .unwrap_err();
        assert_eq!(error, "HTTP 503");
        assert!(!path.exists());
        assert!(!partial.exists());
        fs::remove_dir_all(directory).unwrap();
    }

    #[test]
    fn checksum_mismatch_is_not_hidden_by_a_retry() {
        let pins = parse_font_lock(&lock_with(VALID)).unwrap();
        let directory =
            std::env::temp_dir().join(format!("nagi-font-retry-test-{}", std::process::id()));
        fs::create_dir_all(&directory).unwrap();
        let path = directory.join("font");
        let partial = directory.join("font.partial");
        let fetches = Cell::new(0);
        let error = prepare_font_file(&path, &partial, &pins[0], |_pin, destination| {
            fetches.set(fetches.get() + 1);
            let mut bytes = b"abc".to_vec();
            bytes[2] = b'd';
            fs::write(destination, bytes).unwrap();
            Ok(())
        })
        .unwrap_err();
        assert!(error.contains("SHA-256"));
        assert_eq!(fetches.get(), 1);
        assert!(!path.exists());
        assert!(!partial.exists());
        fs::remove_dir_all(directory).unwrap();
    }
}
