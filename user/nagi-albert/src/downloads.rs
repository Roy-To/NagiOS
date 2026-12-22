//! Browser download presentation state and a typed destination/runtime handoff.

use crate::history::bounded_text;

/// Listed downloads. A new one replaces the oldest that is no longer running.
pub const MAX_DOWNLOADS: usize = 256;
pub const MAX_DOWNLOAD_FILENAME_BYTES: usize = 255;

#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd, Hash)]
pub struct DownloadId(pub u64);

#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd, Hash)]
pub struct DownloadTicket(pub u64);

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum DownloadPhase {
    Pending,
    Active,
    Completed,
    Failed,
    Canceled,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct DownloadRequest {
    pub id: DownloadId,
    pub source_url: String,
    pub suggested_filename: String,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct DownloadItem {
    pub id: DownloadId,
    pub source_url: String,
    pub display_filename: String,
    pub phase: DownloadPhase,
    pub received_bytes: u64,
    pub total_bytes: Option<u64>,
    pub failure: Option<String>,
    pub(crate) ticket: Option<DownloadTicket>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum DownloadError {
    InvalidSource,
    CapacityReached,
    ItemNotFound,
    TicketNotFound,
    RuntimeRejected,
    IdsExhausted,
}

pub trait DownloadRuntime {
    fn start(&mut self, request: &DownloadRequest) -> Result<DownloadTicket, DownloadError>;
    fn cancel(&mut self, ticket: DownloadTicket) -> Result<(), DownloadError>;
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct DownloadsState {
    items: Vec<DownloadItem>,
    next_id: u64,
}

impl DownloadsState {
    pub fn new() -> Self {
        Self {
            items: Vec::new(),
            next_id: 1,
        }
    }

    pub fn items(&self) -> &[DownloadItem] {
        &self.items
    }

    pub fn request(
        &mut self,
        runtime: &mut impl DownloadRuntime,
        source_url: &str,
        suggested_filename: &str,
    ) -> Result<DownloadId, DownloadError> {
        let source_url = crate::address_bar::normalize_address(source_url)
            .map_err(|_| DownloadError::InvalidSource)?;
        if !source_url.starts_with("http://") && !source_url.starts_with("https://") {
            return Err(DownloadError::InvalidSource);
        }
        let id = DownloadId(self.next_id);
        let next_id = self
            .next_id
            .checked_add(1)
            .ok_or(DownloadError::IdsExhausted)?;
        if self.items.len() >= MAX_DOWNLOADS {
            let finished = self
                .items
                .iter()
                .position(|item| {
                    !matches!(item.phase, DownloadPhase::Pending | DownloadPhase::Active)
                })
                .ok_or(DownloadError::CapacityReached)?;
            self.items.remove(finished);
        }
        self.next_id = next_id;
        let filename = safe_filename(suggested_filename);
        let request = DownloadRequest {
            id,
            source_url,
            suggested_filename: filename.clone(),
        };
        self.items.push(DownloadItem {
            id,
            source_url: request.source_url.clone(),
            display_filename: filename,
            phase: DownloadPhase::Pending,
            received_bytes: 0,
            total_bytes: None,
            failure: None,
            ticket: None,
        });
        let item = self.items.last_mut().expect("item was just inserted");
        match runtime.start(&request) {
            Ok(ticket) => {
                item.ticket = Some(ticket);
                item.phase = DownloadPhase::Active;
            }
            Err(_) => {
                item.phase = DownloadPhase::Failed;
                item.failure = Some("download runtime rejected request".to_owned());
            }
        }
        Ok(id)
    }

    pub fn report_progress(
        &mut self,
        ticket: DownloadTicket,
        received_bytes: u64,
        total_bytes: Option<u64>,
    ) -> Result<(), DownloadError> {
        let item = self.by_ticket_mut(ticket)?;
        if item.phase != DownloadPhase::Active {
            return Err(DownloadError::TicketNotFound);
        }
        item.received_bytes = received_bytes;
        item.total_bytes = total_bytes;
        Ok(())
    }

    pub fn complete(&mut self, ticket: DownloadTicket) -> Result<(), DownloadError> {
        let item = self.by_ticket_mut(ticket)?;
        if item.phase != DownloadPhase::Active {
            return Err(DownloadError::TicketNotFound);
        }
        item.phase = DownloadPhase::Completed;
        Ok(())
    }

    pub fn fail(&mut self, ticket: DownloadTicket, message: &str) -> Result<(), DownloadError> {
        let item = self.by_ticket_mut(ticket)?;
        if item.phase != DownloadPhase::Active {
            return Err(DownloadError::TicketNotFound);
        }
        item.phase = DownloadPhase::Failed;
        item.failure = Some(bounded_text(message, 512));
        Ok(())
    }

    pub fn cancel(
        &mut self,
        runtime: &mut impl DownloadRuntime,
        id: DownloadId,
    ) -> Result<(), DownloadError> {
        let item = self
            .items
            .iter_mut()
            .find(|item| item.id == id)
            .ok_or(DownloadError::ItemNotFound)?;
        match item.phase {
            DownloadPhase::Pending => {
                item.phase = DownloadPhase::Canceled;
                Ok(())
            }
            DownloadPhase::Active => {
                let ticket = item.ticket.ok_or(DownloadError::TicketNotFound)?;
                runtime.cancel(ticket)?;
                item.phase = DownloadPhase::Canceled;
                Ok(())
            }
            DownloadPhase::Completed | DownloadPhase::Failed | DownloadPhase::Canceled => {
                Err(DownloadError::ItemNotFound)
            }
        }
    }

    fn by_ticket_mut(
        &mut self,
        ticket: DownloadTicket,
    ) -> Result<&mut DownloadItem, DownloadError> {
        self.items
            .iter_mut()
            .find(|item| item.ticket == Some(ticket))
            .ok_or(DownloadError::TicketNotFound)
    }
}

impl Default for DownloadsState {
    fn default() -> Self {
        Self::new()
    }
}

/// Folder downloads are saved to.
pub const DOWNLOAD_DIRECTORY: &str = "/Downloads";

/// Choose a file name for a download in a folder whose entries are limited
/// to `max_name_bytes`: sanitize the page's suggestion, keep its extension
/// when shortening, and add ` (n)` while `exists` reports a collision.
/// Returns `None` when no free name is found.
pub fn download_file_name(
    suggested: &str,
    max_name_bytes: usize,
    exists: impl Fn(&str) -> bool,
) -> Option<String> {
    let safe = sanitized(suggested);
    (0..10).find_map(|attempt| {
        let suffix = if attempt == 0 {
            String::new()
        } else {
            format!(" ({attempt})")
        };
        shortened(&safe, &suffix, max_name_bytes).filter(|name| !exists(name))
    })
}

/// Strip path syntax and characters that hide or reorder a name; the file
/// service selects a destination.
pub fn safe_filename(suggested: &str) -> String {
    let safe = sanitized(suggested);
    shortened(&safe, "", MAX_DOWNLOAD_FILENAME_BYTES)
        .unwrap_or_else(|| bounded_text(&safe, MAX_DOWNLOAD_FILENAME_BYTES))
}

/// Insert `suffix` before the extension and cut the text before it, so that
/// the name has at most `max_bytes`. An extension that leaves no room for any
/// of that text is cut like the rest of the name. `None` when nothing fits.
fn shortened(name: &str, suffix: &str, max_bytes: usize) -> Option<String> {
    let fit = |stem: &str, extension: &str| {
        let budget = max_bytes.checked_sub(suffix.len() + extension.len())?;
        let stem = bounded_text(stem, budget);
        let mut stem = stem.trim_end();
        if extension.is_empty() {
            stem = stem.trim_end_matches(|c: char| c.is_whitespace() || c == '.');
        }
        (!stem.is_empty()).then(|| format!("{stem}{suffix}{extension}"))
    };
    // Text with spaces after a dot is a sentence, not an extension.
    name.rfind('.')
        .filter(|&dot| dot > 0 && !name[dot..].contains(char::is_whitespace))
        .and_then(|dot| fit(&name[..dot], &name[dot..]))
        .or_else(|| fit(name, ""))
}

/// Direction controls can make `exe.txt` out of `txt.exe`; the others are
/// invisible. Joiners stay because some languages spell words with them.
fn is_deceptive(character: char) -> bool {
    matches!(
        character,
        '\u{061c}'
            | '\u{200b}'
            | '\u{200e}'
            | '\u{200f}'
            | '\u{202a}'..='\u{202e}'
            | '\u{2060}'..='\u{206f}'
            | '\u{feff}'
    )
}

fn sanitized(suggested: &str) -> String {
    let leaf = suggested.rsplit(['/', '\\']).next().unwrap_or_default();
    let safe: String = leaf
        .chars()
        .filter(|character| {
            !character.is_control() && *character != ':' && !is_deceptive(*character)
        })
        .collect();
    let safe = safe.trim_matches(|character: char| character.is_whitespace() || character == '.');
    if safe.is_empty() {
        "download".to_owned()
    } else {
        safe.to_owned()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct TestRuntime {
        canceled: Vec<DownloadTicket>,
    }

    impl DownloadRuntime for TestRuntime {
        fn start(&mut self, request: &DownloadRequest) -> Result<DownloadTicket, DownloadError> {
            Ok(DownloadTicket(request.id.0 + 100))
        }

        fn cancel(&mut self, ticket: DownloadTicket) -> Result<(), DownloadError> {
            self.canceled.push(ticket);
            Ok(())
        }
    }

    #[test]
    fn lifecycle_is_driven_by_typed_runtime_tickets() {
        let mut runtime = TestRuntime {
            canceled: Vec::new(),
        };
        let mut downloads = DownloadsState::new();
        let id = downloads
            .request(&mut runtime, "https://example.test/file", "../report.txt")
            .unwrap();
        assert_eq!(downloads.items()[0].display_filename, "report.txt");
        assert_eq!(downloads.items()[0].phase, DownloadPhase::Active);
        let ticket = downloads.items()[0].ticket.unwrap();
        downloads.report_progress(ticket, 8, Some(16)).unwrap();
        assert_eq!(downloads.items()[0].received_bytes, 8);
        downloads.complete(ticket).unwrap();
        assert_eq!(downloads.items()[0].phase, DownloadPhase::Completed);
        assert_eq!(
            downloads.cancel(&mut runtime, id),
            Err(DownloadError::ItemNotFound)
        );
    }

    #[test]
    fn cancellation_is_sent_to_the_runtime_and_paths_are_not_retained() {
        let mut runtime = TestRuntime {
            canceled: Vec::new(),
        };
        let mut downloads = DownloadsState::new();
        let id = downloads
            .request(
                &mut runtime,
                "https://example.test/file",
                "C:\\tmp\\file.bin",
            )
            .unwrap();
        downloads.cancel(&mut runtime, id).unwrap();
        assert_eq!(runtime.canceled, vec![DownloadTicket(101)]);
        assert_eq!(downloads.items()[0].phase, DownloadPhase::Canceled);
        assert_eq!(downloads.items()[0].display_filename, "file.bin");
    }

    #[test]
    fn a_long_name_keeps_its_extension_at_any_length() {
        for length in [200, 251, 252, 300, 5000] {
            for stem in ["x".repeat(length), "日".repeat(length)] {
                let suggested = format!("{stem}.pdf");
                let shown = safe_filename(&suggested);
                assert!(shown.len() <= MAX_DOWNLOAD_FILENAME_BYTES);
                assert!(shown.ends_with(".pdf"), "{length} {shown}");
                let saved = download_file_name(&suggested, 32, |_| false).unwrap();
                assert!(saved.len() <= 32 && saved.ends_with(".pdf"), "{saved}");
            }
        }
        let no_extension = safe_filename(&"x".repeat(300));
        assert_eq!(no_extension, "x".repeat(MAX_DOWNLOAD_FILENAME_BYTES));
    }

    #[test]
    fn a_long_extension_is_kept_when_the_name_is_cut_or_numbered() {
        for extension in [".markdown", ".torrent", ".sqlite3-journal", ".日本語"] {
            for stem in ["x".repeat(300), "日".repeat(100), "é".repeat(20)] {
                let suggested = format!("{stem}{extension}");
                assert!(safe_filename(&suggested).ends_with(extension));
                for limit in [32, MAX_DOWNLOAD_FILENAME_BYTES] {
                    let first = download_file_name(&suggested, limit, |_| false).unwrap();
                    let second = download_file_name(&suggested, limit, |name| name == first);
                    let second = second.unwrap();
                    for (name, end) in [
                        (&first, extension.to_owned()),
                        (&second, format!(" (1){extension}")),
                    ] {
                        assert!(name.len() <= limit, "{limit} {name}");
                        let kept = name.strip_suffix(&end).unwrap_or_else(|| panic!("{name}"));
                        assert!(!kept.is_empty() && stem.starts_with(kept), "{name}");
                    }
                }
            }
        }
        let numbered = download_file_name("readme.markdown", 32, |name| name == "readme.markdown");
        assert_eq!(numbered.as_deref(), Some("readme (1).markdown"));
    }

    #[test]
    fn text_after_a_dot_that_is_no_extension_is_cut_like_the_rest() {
        let sentence = "Dr. Smith on growing tomatoes";
        let numbered = download_file_name(sentence, 64, |name| name == sentence);
        assert_eq!(numbered, Some(format!("{sentence} (1)")));
        // No room for the text before the dot, the dot and all that follows.
        let endless = format!("a.{}", "y".repeat(300));
        let name = download_file_name(&endless, 32, |_| false);
        assert_eq!(name.as_deref(), Some(&endless[..32]));
        // A cut right after the dot does not leave the dot at the end.
        let cut_at_dot = format!("{}.{}", "x".repeat(31), "日".repeat(20));
        let name = download_file_name(&cut_at_dot, 32, |_| false);
        assert_eq!(name, Some("x".repeat(31)));
    }

    #[test]
    fn a_name_cannot_hide_or_reorder_its_extension() {
        for (suggested, name) in [
            ("invoice\u{202e}fdp.exe", "invoicefdp.exe"),
            ("\u{2066}report\u{2069}.t\u{200b}xt", "report.txt"),
            ("\u{feff}\u{200f}notes.md", "notes.md"),
            ("report.pdf\u{200e} . ", "report.pdf"),
            (" . .config", "config"),
            ("\u{202e}", "download"),
            ("旅行の予定.txt", "旅行の予定.txt"),
            // A joiner inside a word belongs to its spelling.
            ("می\u{200c}خواهم.txt", "می\u{200c}خواهم.txt"),
        ] {
            assert_eq!(safe_filename(suggested), name);
            let saved = download_file_name(suggested, 64, |_| false);
            assert_eq!(saved.as_deref(), Some(name));
        }
    }

    #[test]
    fn finished_downloads_make_room_and_running_ones_are_kept() {
        let mut runtime = TestRuntime {
            canceled: Vec::new(),
        };
        let mut downloads = DownloadsState::new();
        let mut add = |downloads: &mut DownloadsState| {
            downloads.request(&mut runtime, "https://example.test/file", "file")
        };
        let ids: Vec<_> = (0..MAX_DOWNLOADS)
            .map(|_| add(&mut downloads).unwrap())
            .collect();
        let before = downloads.clone();
        assert_eq!(add(&mut downloads), Err(DownloadError::CapacityReached));
        assert_eq!(downloads, before);

        let ticket = |index: usize| before.items()[index].ticket.unwrap();
        downloads.fail(ticket(5), "offline").unwrap();
        downloads.complete(ticket(2)).unwrap();
        for gone in [ids[2], ids[5]] {
            let new = add(&mut downloads).unwrap();
            assert_eq!(downloads.items().len(), MAX_DOWNLOADS);
            assert!(downloads.items().iter().all(|item| item.id != gone));
            assert_eq!(downloads.items().last().unwrap().id, new);
        }
        assert_eq!(add(&mut downloads), Err(DownloadError::CapacityReached));
        // The remaining downloads still answer to their tickets.
        downloads.complete(ticket(0)).unwrap();
        // A request that is refused anyway removes nothing.
        let refused = downloads.request(&mut runtime, "file:///etc/passwd", "file");
        assert_eq!(refused, Err(DownloadError::InvalidSource));
        assert_eq!(downloads.items()[0].id, ids[0]);
    }

    #[test]
    fn download_names_fit_the_folder_and_avoid_collisions() {
        use super::download_file_name;
        assert_eq!(
            download_file_name("../../etc/report.txt", 32, |_| false).as_deref(),
            Some("report.txt")
        );
        let long = "a-very-long-download-name-from-the-page.pdf";
        let name = download_file_name(long, 32, |_| false).unwrap();
        assert!(name.len() <= 32 && name.ends_with(".pdf"), "{name}");
        assert_eq!(
            download_file_name("x.txt", 32, |name| name == "x.txt").as_deref(),
            Some("x (1).txt")
        );
        assert_eq!(download_file_name("x.txt", 32, |_| true), None);
        assert_eq!(
            download_file_name("", 32, |_| false).as_deref(),
            Some("download")
        );
    }
}
