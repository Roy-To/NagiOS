use std::str;

pub const DEVELOPMENT_LOGIN_ENTRY: &[u8] = b"task24-login.elf";
pub const PRODUCT_LOGIN_ID: &[u8] = b"org.nagi.login";
pub const PRODUCT_LOGIN_ENTRY: &[u8] = b"login.elf";
const DEVELOPMENT_LOGIN_ID: &[u8] = b"org.nagi.dev.task24-login";
const DEVELOPMENT_ID_PREFIX: &[u8] = b"org.nagi.dev.";
const MAX_MANIFEST_BYTES: usize = 1024;
const MAX_ID_BYTES: usize = 64;
const MAX_NAME_BYTES: usize = 64;
const MAX_VERSION_BYTES: usize = 32;
const MAX_ENTRY_BYTES: usize = 64;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ManifestError {
    InvalidLength,
    InvalidUtf8,
    InvalidLine,
    DuplicateField,
    UnsupportedField,
    MissingField,
    InvalidIdentity,
    UnexpectedProductIdentity,
    InvalidEntry,
    DevelopmentIdentityForProduct,
}

/// Return the package identity only after binding it to the login entry and
/// the no-grants manifest shape used by this credential-only child.
pub fn package_identity(bytes: &[u8], product: bool) -> Result<&str, ManifestError> {
    if bytes.is_empty() || bytes.len() > MAX_MANIFEST_BYTES {
        return Err(ManifestError::InvalidLength);
    }

    let mut id: Option<&[u8]> = None;
    let mut name: Option<&[u8]> = None;
    let mut version: Option<&[u8]> = None;
    let mut entry: Option<&[u8]> = None;
    for raw_line in bytes.split(|byte| *byte == b'\n') {
        let line = raw_line.strip_suffix(b"\r").unwrap_or(raw_line);
        if line.is_empty() {
            continue;
        }
        let separator = line
            .iter()
            .position(|byte| *byte == b'=')
            .ok_or(ManifestError::InvalidLine)?;
        let key = &line[..separator];
        let value = &line[separator + 1..];
        if value.is_empty() {
            return Err(ManifestError::InvalidLine);
        }
        match key {
            b"id" => {
                if id.replace(value).is_some() {
                    return Err(ManifestError::DuplicateField);
                }
            }
            b"name" => {
                if name.replace(value).is_some() {
                    return Err(ManifestError::DuplicateField);
                }
            }
            b"version" => {
                if version.replace(value).is_some() {
                    return Err(ManifestError::DuplicateField);
                }
            }
            b"entry" => {
                if entry.replace(value).is_some() {
                    return Err(ManifestError::DuplicateField);
                }
            }
            // The Login client has no app capability grants or UI surfaces.
            b"grant" | b"surfaces" => return Err(ManifestError::UnsupportedField),
            _ => return Err(ManifestError::UnsupportedField),
        }
    }

    let id = id.ok_or(ManifestError::MissingField)?;
    let name = name.ok_or(ManifestError::MissingField)?;
    let version = version.ok_or(ManifestError::MissingField)?;
    let entry = entry.ok_or(ManifestError::MissingField)?;
    if name.len() > MAX_NAME_BYTES
        || version.len() > MAX_VERSION_BYTES
        || entry.len() > MAX_ENTRY_BYTES
        || [name, version, entry]
            .into_iter()
            .any(|value| value.iter().any(|byte| matches!(byte, 0 | b'\r' | b'\n')))
    {
        return Err(ManifestError::InvalidLength);
    }
    if id.is_empty() {
        return Err(ManifestError::MissingField);
    }
    if id.len() > MAX_ID_BYTES || !valid_app_identifier(id) {
        return Err(ManifestError::InvalidIdentity);
    }
    if product {
        if id == DEVELOPMENT_LOGIN_ID || id.starts_with(DEVELOPMENT_ID_PREFIX) {
            return Err(ManifestError::DevelopmentIdentityForProduct);
        }
        if id != PRODUCT_LOGIN_ID {
            return Err(ManifestError::UnexpectedProductIdentity);
        }
    }
    let expected_entry = if product {
        PRODUCT_LOGIN_ENTRY
    } else {
        DEVELOPMENT_LOGIN_ENTRY
    };
    if entry != expected_entry {
        return Err(ManifestError::InvalidEntry);
    }
    str::from_utf8(id).map_err(|_| ManifestError::InvalidUtf8)
}

fn valid_app_identifier(value: &[u8]) -> bool {
    let mut labels = value.split(|byte| *byte == b'.');
    let Some(first) = labels.next() else {
        return false;
    };
    let mut count = 1;
    if !valid_label(first) {
        return false;
    }
    for label in labels {
        if !valid_label(label) {
            return false;
        }
        count += 1;
    }
    count >= 2
}

fn valid_label(label: &[u8]) -> bool {
    !label.is_empty()
        && !label.starts_with(b"-")
        && !label.ends_with(b"-")
        && label
            .iter()
            .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || *byte == b'-')
}

#[cfg(test)]
mod tests {
    use super::{package_identity, ManifestError, PRODUCT_LOGIN_ENTRY, PRODUCT_LOGIN_ID};

    const DEVELOPMENT: &[u8] =
        include_bytes!("../../../user/nagi-init/manifests/org.nagi.dev.task24-login.manifest");
    const PRODUCT: &[u8] =
        include_bytes!("../../../user/nagi-init/manifests/org.nagi.login.manifest");

    #[test]
    fn development_manifest_binds_its_identity_to_the_login_entry() {
        assert_eq!(
            package_identity(DEVELOPMENT, false),
            Ok("org.nagi.dev.task24-login")
        );
    }

    #[test]
    fn product_manifest_binds_the_selected_identity_and_entry() {
        assert_eq!(
            package_identity(PRODUCT, true),
            Ok(std::str::from_utf8(PRODUCT_LOGIN_ID).unwrap())
        );
        assert_eq!(PRODUCT_LOGIN_ENTRY, b"login.elf");
    }

    #[test]
    fn product_manifest_rejects_unselected_identity_and_development_entry() {
        let other_product_id = b"id=org.nagi.other\nname=Login\nversion=0.1.0\nentry=login.elf\n";
        let development_entry =
            b"id=org.nagi.login\nname=Nagi Login\nversion=0.1.0\nentry=task24-login.elf\n";
        assert_eq!(
            package_identity(other_product_id, true),
            Err(ManifestError::UnexpectedProductIdentity)
        );
        assert_eq!(
            package_identity(development_entry, true),
            Err(ManifestError::InvalidEntry)
        );
    }

    #[test]
    fn product_manifest_rejects_development_identity() {
        assert_eq!(
            package_identity(DEVELOPMENT, true),
            Err(ManifestError::DevelopmentIdentityForProduct)
        );
        let other_development_id =
            b"id=org.nagi.dev.other-login\nname=Login\nversion=1.0.0\nentry=login.elf\n";
        assert_eq!(
            package_identity(other_development_id, true),
            Err(ManifestError::DevelopmentIdentityForProduct)
        );
    }

    #[test]
    fn manifest_rejects_wrong_entry_grants_and_duplicate_identity() {
        let wrong_entry = b"id=org.nagi.login\nname=Login\nversion=1\nentry=other.elf\n";
        let grants =
            b"id=org.nagi.login\nname=Login\nversion=1\nentry=login.elf\ngrant=files.read\n";
        let surfaces =
            b"id=org.nagi.login\nname=Login\nversion=1\nentry=login.elf\nsurfaces=compact\n";
        let duplicate_id =
            b"id=org.nagi.login\nid=org.nagi.other\nname=Login\nversion=1\nentry=login.elf\n";
        assert_eq!(
            package_identity(wrong_entry, true),
            Err(ManifestError::InvalidEntry)
        );
        assert_eq!(
            package_identity(grants, true),
            Err(ManifestError::UnsupportedField)
        );
        assert_eq!(
            package_identity(surfaces, true),
            Err(ManifestError::UnsupportedField)
        );
        assert_eq!(
            package_identity(duplicate_id, true),
            Err(ManifestError::DuplicateField)
        );
    }

    #[test]
    fn product_identity_uses_the_sdk_reverse_domain_rules() {
        for invalid_id in [
            b"id=login\n".as_slice(),
            b"id=com..login\n",
            b"id=Com.example.login\n",
            b"id=com.example_login\n",
            b"id=-com.example.login\n",
            b"id=com.example-.login\n",
        ] {
            let mut manifest = invalid_id.to_vec();
            manifest.extend_from_slice(b"name=Login\nversion=1.0.0\nentry=login.elf\n");
            assert_eq!(
                package_identity(&manifest, true),
                Err(ManifestError::InvalidIdentity),
                "accepted invalid id line {invalid_id:?}"
            );
        }
    }
}
