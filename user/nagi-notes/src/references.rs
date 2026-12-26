use nagi_model::ObjectId;

use crate::domain::BlockKind;

pub(crate) fn sanitize_reference_kind(kind: &mut BlockKind) {
    match kind {
        BlockKind::WebReference { title, .. } => sanitize_reference_title(title),
        BlockKind::AlbertReference(reference) => sanitize_reference_title(&mut reference.title),
        // These name something the user can look up, so a name that already
        // reads back is kept exactly, brackets and spacing included.
        BlockKind::FileReference { label: name, .. }
        | BlockKind::ImageReference { alt: name, .. }
            if name.contains('\n') || name.contains("](") =>
        {
            sanitize_reference_title(name);
        }
        _ => {}
    }
}

/// A reference title is written between `[` and `]` in Markdown. Keep a
/// received title on one line and prevent it from ending the link early.
fn sanitize_reference_title(title: &mut String) {
    let mut line = String::with_capacity(title.len());
    for word in title
        .split(|character: char| character.is_whitespace() || character.is_control())
        .filter(|word| !word.is_empty())
    {
        if !line.is_empty() {
            line.push(' ');
        }
        line.extend(word.chars().map(|character| match character {
            '[' => '(',
            ']' => ')',
            other => other,
        }));
    }
    *title = line;
}

pub(crate) fn valid_web_url(url: &str) -> bool {
    let Some(authority_and_path) = url
        .strip_prefix("https://")
        .or_else(|| url.strip_prefix("http://"))
    else {
        return false;
    };
    let authority = authority_and_path
        .split(['/', '?', '#'])
        .next()
        .unwrap_or_default();
    !authority.is_empty()
        && !url.chars().any(char::is_control)
        && !url.chars().any(char::is_whitespace)
}

pub(crate) fn object_id_from_uri(target: &str) -> Option<ObjectId> {
    let value = target.strip_prefix("nagi-object://")?;
    if value.len() != 16 || !value.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return None;
    }
    u64::from_str_radix(value, 16).ok().map(ObjectId)
}

pub(crate) fn valid_image_target(target: &str) -> bool {
    valid_web_url(target) || object_id_from_uri(target).is_some()
}
