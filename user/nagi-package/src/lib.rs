#![no_std]

#[cfg(test)]
extern crate std;

use ed25519_dalek::{Signature, Verifier, VerifyingKey};
use nagi_model::AppId;

/// Bound on the complete serialized XAPP v1 package, including its header,
/// sections, and signature. Every builder, parser, and package consumer uses
/// this limit.
pub const MAX_PACKAGE_BYTES: usize = 1_048_576;
/// Capability grants a package manifest may declare (`grant=` lines).
pub const MAX_PACKAGE_GRANTS: usize = 8;
pub const MAX_GRANT_BYTES: usize = 32;
pub const MAX_MANIFEST_BYTES: usize = 1024;
pub const MAX_ID_BYTES: usize = 64;
pub const MAX_NAME_BYTES: usize = 64;
pub const MAX_VERSION_BYTES: usize = 32;
pub const MAX_ENTRY_BYTES: usize = 64;
pub const MAX_SLOTS: usize = 8;
pub const SIGNATURE_BYTES: usize = 64;
/// RFC 8032 test-vector public key, pinned as the Developer Preview signer.
/// Production trust-store provisioning remains a later milestone concern.
pub const TRUSTED_SIGNING_PUBLIC_KEY: [u8; 32] = [
    0xd7, 0x5a, 0x98, 0x01, 0x82, 0xb1, 0x0a, 0xb7, 0xd5, 0x4b, 0xfe, 0xd3, 0xc9, 0x64, 0x07, 0x3a,
    0x0e, 0xe1, 0x72, 0xf3, 0xda, 0xa6, 0x23, 0x25, 0xaf, 0x02, 0x1a, 0x68, 0xf7, 0x07, 0x51, 0x1a,
];

const HEADER_BYTES: usize = 24;
const FORMAT_VERSION: u16 = 1;
const SIGNED_FLAG: u16 = 1;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum PackageError {
    InvalidMagic,
    UnsupportedVersion,
    InvalidHeader,
    Truncated,
    Oversized,
    InvalidManifest,
    MissingManifestField,
    InvalidIdentity,
    PathTraversal,
    EmptyExecutable,
    SignatureRequired,
    InvalidSignature,
    StoreFull,
    AlreadyInstalled,
    NotInstalled,
    OutputTooSmall,
    InvalidGeneration,
    DuplicateGeneration,
    GenerationExhausted,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
struct Text<const N: usize> {
    bytes: [u8; N],
    length: u8,
}

impl<const N: usize> Text<N> {
    const EMPTY: Self = Self {
        bytes: [0; N],
        length: 0,
    };

    fn parse(value: &[u8]) -> Result<Self, PackageError> {
        if value.is_empty() || value.len() > N {
            return Err(PackageError::InvalidManifest);
        }
        if value
            .iter()
            .any(|byte| *byte == 0 || *byte == b'\r' || *byte == b'\n')
        {
            return Err(PackageError::InvalidManifest);
        }
        let mut text = Self::EMPTY;
        text.bytes[..value.len()].copy_from_slice(value);
        text.length = value.len() as u8;
        Ok(text)
    }

    fn as_slice(&self) -> &[u8] {
        &self.bytes[..self.length as usize]
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct PackageManifest {
    app_id: AppId,
    id: Text<MAX_ID_BYTES>,
    name: Text<MAX_NAME_BYTES>,
    version: Text<MAX_VERSION_BYTES>,
    entry: Text<MAX_ENTRY_BYTES>,
    surfaces: u8,
    grants: [Text<MAX_GRANT_BYTES>; MAX_PACKAGE_GRANTS],
    grant_count: u8,
}

impl PackageManifest {
    pub fn parse(text: &[u8]) -> Result<Self, PackageError> {
        if text.is_empty() || text.len() > MAX_MANIFEST_BYTES {
            return Err(PackageError::InvalidManifest);
        }
        let mut id = None;
        let mut name = None;
        let mut version = None;
        let mut entry = None;
        let mut surfaces = None;
        let mut grants = [Text::EMPTY; MAX_PACKAGE_GRANTS];
        let mut grant_count = 0;
        for line in text.split(|byte| *byte == b'\n') {
            let line = line.strip_suffix(b"\r").unwrap_or(line);
            if line.is_empty() {
                continue;
            }
            let Some(separator) = line.iter().position(|byte| *byte == b'=') else {
                return Err(PackageError::InvalidManifest);
            };
            let (key, value_with_separator) = line.split_at(separator);
            let value = &value_with_separator[1..];
            match key {
                b"id" => {
                    if id.is_some() {
                        return Err(PackageError::InvalidManifest);
                    }
                    id = Some(Text::parse(value)?);
                }
                b"name" => {
                    if name.is_some() {
                        return Err(PackageError::InvalidManifest);
                    }
                    name = Some(Text::parse(value)?);
                }
                b"version" => {
                    if version.is_some() {
                        return Err(PackageError::InvalidManifest);
                    }
                    version = Some(Text::parse(value)?);
                }
                b"entry" => {
                    if entry.is_some() {
                        return Err(PackageError::InvalidManifest);
                    }
                    if value.windows(2).any(|window| window == b"..")
                        || value.iter().any(|byte| *byte == b'/' || *byte == b'\\')
                    {
                        return Err(PackageError::PathTraversal);
                    }
                    entry = Some(Text::parse(value)?);
                }
                b"surfaces" => {
                    if surfaces.is_some() {
                        return Err(PackageError::InvalidManifest);
                    }
                    surfaces = Some(parse_surfaces(value)?);
                }
                b"grant" => {
                    let grant = Text::<MAX_GRANT_BYTES>::parse(value)?;
                    if !is_lower_identifier(grant.as_slice())
                        || grants[..grant_count].contains(&grant)
                        || grant_count == MAX_PACKAGE_GRANTS
                    {
                        return Err(PackageError::InvalidManifest);
                    }
                    grants[grant_count] = grant;
                    grant_count += 1;
                }
                _ => return Err(PackageError::InvalidManifest),
            }
        }
        let id = id.ok_or(PackageError::MissingManifestField)?;
        let name = name.ok_or(PackageError::MissingManifestField)?;
        let version = version.ok_or(PackageError::MissingManifestField)?;
        let entry = entry.ok_or(PackageError::MissingManifestField)?;
        if id
            .as_slice()
            .iter()
            .any(|byte| !matches!(byte, b'a'..=b'z' | b'0'..=b'9' | b'.' | b'-' | b'_'))
        {
            return Err(PackageError::InvalidIdentity);
        }
        Ok(Self {
            app_id: AppId::from_identifier(id.as_slice()),
            id,
            name,
            version,
            entry,
            surfaces: surfaces.unwrap_or(0),
            grants,
            grant_count: grant_count as u8,
        })
    }

    /// Capabilities this signed package asks the Supervisor to grant its
    /// launched sessions (ADR 0049).
    pub fn grants(&self) -> impl Iterator<Item = &[u8]> {
        self.grants[..usize::from(self.grant_count)]
            .iter()
            .map(|grant| grant.as_slice())
    }

    pub const fn app_id(self) -> AppId {
        self.app_id
    }

    pub fn id(&self) -> &[u8] {
        self.id.as_slice()
    }

    pub fn name(&self) -> &[u8] {
        self.name.as_slice()
    }

    pub fn version(&self) -> &[u8] {
        self.version.as_slice()
    }

    pub fn entry(&self) -> &[u8] {
        self.entry.as_slice()
    }

    pub const fn supports_surfaces(self) -> u8 {
        self.surfaces
    }
}

pub struct PackageView<'a> {
    manifest: PackageManifest,
    executable: &'a [u8],
    resources: &'a [u8],
    schemas: &'a [u8],
    license: &'a [u8],
    signature: &'a [u8],
    signed_region: &'a [u8],
}

impl<'a> PackageView<'a> {
    pub fn parse(bytes: &'a [u8]) -> Result<Self, PackageError> {
        // Reject an oversized input before inspecting its header or allowing
        // any caller to proceed to signature verification.
        if bytes.len() > MAX_PACKAGE_BYTES {
            return Err(PackageError::Oversized);
        }
        if bytes.len() < HEADER_BYTES {
            return Err(PackageError::Truncated);
        }
        if &bytes[..4] != b"XAPP" {
            return Err(PackageError::InvalidMagic);
        }
        if read_u16(bytes, 4)? != FORMAT_VERSION {
            return Err(PackageError::UnsupportedVersion);
        }
        let flags = read_u16(bytes, 6)?;
        if flags & !SIGNED_FLAG != 0 || bytes[22] != 0 || bytes[23] != 0 {
            return Err(PackageError::InvalidHeader);
        }
        let manifest_length = usize::from(read_u16(bytes, 8)?);
        let executable_length =
            usize::try_from(read_u32(bytes, 10)?).map_err(|_| PackageError::Oversized)?;
        let resources_length = usize::from(read_u16(bytes, 14)?);
        let schemas_length = usize::from(read_u16(bytes, 16)?);
        let license_length = usize::from(read_u16(bytes, 18)?);
        let signature_length = usize::from(read_u16(bytes, 20)?);
        let expected_flags = if signature_length == SIGNATURE_BYTES {
            SIGNED_FLAG
        } else {
            0
        };
        if !matches!(signature_length, 0 | SIGNATURE_BYTES) || flags != expected_flags {
            return Err(PackageError::InvalidHeader);
        }
        let total = HEADER_BYTES
            .checked_add(manifest_length)
            .and_then(|value| value.checked_add(executable_length))
            .and_then(|value| value.checked_add(resources_length))
            .and_then(|value| value.checked_add(schemas_length))
            .and_then(|value| value.checked_add(license_length))
            .and_then(|value| value.checked_add(signature_length))
            .ok_or(PackageError::Oversized)?;
        if total > MAX_PACKAGE_BYTES {
            return Err(PackageError::Oversized);
        }
        if total != bytes.len() {
            return Err(PackageError::Truncated);
        }
        if executable_length == 0 {
            return Err(PackageError::EmptyExecutable);
        }
        let mut offset = HEADER_BYTES;
        let manifest = PackageManifest::parse(&bytes[offset..offset + manifest_length])?;
        offset += manifest_length;
        let executable = &bytes[offset..offset + executable_length];
        offset += executable_length;
        let resources = &bytes[offset..offset + resources_length];
        offset += resources_length;
        let schemas = &bytes[offset..offset + schemas_length];
        offset += schemas_length;
        let license = &bytes[offset..offset + license_length];
        offset += license_length;
        let signed_region = &bytes[..offset];
        let signature = &bytes[offset..offset + signature_length];
        Ok(Self {
            manifest,
            executable,
            resources,
            schemas,
            license,
            signature,
            signed_region,
        })
    }

    pub const fn manifest(&self) -> PackageManifest {
        self.manifest
    }

    pub const fn executable(&self) -> &'a [u8] {
        self.executable
    }

    pub const fn resources(&self) -> &'a [u8] {
        self.resources
    }

    pub const fn schemas(&self) -> &'a [u8] {
        self.schemas
    }

    pub const fn license(&self) -> &'a [u8] {
        self.license
    }

    pub const fn signature(&self) -> &'a [u8] {
        self.signature
    }

    pub fn is_signed(&self) -> bool {
        self.is_signed_by(&TRUSTED_SIGNING_PUBLIC_KEY)
    }

    /// Verify the package bytes against a trust anchor selected by the caller.
    /// The embedded Developer Preview key is not consulted by this method.
    pub fn is_signed_by(&self, public_key: &[u8; 32]) -> bool {
        if self.signature.len() != SIGNATURE_BYTES {
            return false;
        }
        let Ok(public_key) = VerifyingKey::from_bytes(public_key) else {
            return false;
        };
        let Ok(signature) = Signature::from_slice(self.signature) else {
            return false;
        };
        public_key.verify(self.signed_region, &signature).is_ok()
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct InstallPolicy {
    pub developer_mode: bool,
    pub require_signature: bool,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct InstallReport {
    pub app_id: AppId,
    pub replaced: bool,
    pub unsigned_warning: bool,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct InstalledPackage {
    pub manifest: PackageManifest,
    pub generation: u64,
}

pub struct PackageStore {
    slots: [Option<InstalledPackage>; MAX_SLOTS],
    next_generation: u64,
}

impl Default for PackageStore {
    fn default() -> Self {
        Self::new()
    }
}

/// User-space Package Service boundary. The store is deliberately private to
/// this service so callers cannot mutate catalog slots without install policy.
pub struct PackageService {
    store: PackageStore,
}

impl Default for PackageService {
    fn default() -> Self {
        Self::new()
    }
}

impl PackageService {
    pub const fn new() -> Self {
        Self {
            store: PackageStore::new(),
        }
    }

    /// Rebuild a service from immutable package blobs and their persisted
    /// inventory generations. The returned service is published only after
    /// every blob, signature, identity, and generation has been validated.
    /// `entries` must contain the exact current blob for each installed app;
    /// removed generations are intentionally not reconstructed.
    pub fn restore_with_trusted_key(
        entries: &[(&[u8], u64)],
        policy: InstallPolicy,
        trusted_public_key: &[u8; 32],
    ) -> Result<Self, PackageError> {
        let store = PackageStore::restore_with_trusted_key(entries, policy, trusted_public_key)?;
        Ok(Self { store })
    }

    pub fn install(
        &mut self,
        package: &PackageView<'_>,
        policy: InstallPolicy,
    ) -> Result<InstallReport, PackageError> {
        self.store
            .install_with_trusted_key(package, policy, &TRUSTED_SIGNING_PUBLIC_KEY)
    }

    /// Install using a trust anchor provided by the authenticated caller.
    /// `install` remains the Developer Preview compatibility path.
    pub fn install_with_trusted_key(
        &mut self,
        package: &PackageView<'_>,
        policy: InstallPolicy,
        trusted_public_key: &[u8; 32],
    ) -> Result<InstallReport, PackageError> {
        self.store
            .install_with_trusted_key(package, policy, trusted_public_key)
    }

    pub fn remove(&mut self, app_id: AppId) -> Result<(), PackageError> {
        self.store.remove(app_id)
    }

    pub fn info(&self, app_id: AppId) -> Result<InstalledPackage, PackageError> {
        self.store.info(app_id)
    }

    pub fn list(&self, output: &mut [InstalledPackage]) -> Result<usize, PackageError> {
        self.store.list(output)
    }

    /// Read the live inventory without requiring callers to invent a
    /// placeholder `InstalledPackage` for an empty store.
    pub fn list_inventory(
        &self,
        output: &mut [Option<InstalledPackage>],
    ) -> Result<usize, PackageError> {
        self.store.list_inventory(output)
    }
}

impl PackageStore {
    pub const fn new() -> Self {
        Self {
            slots: [None; MAX_SLOTS],
            next_generation: 1,
        }
    }

    pub fn install(
        &mut self,
        package: &PackageView<'_>,
        policy: InstallPolicy,
    ) -> Result<InstallReport, PackageError> {
        self.install_with_trusted_key(package, policy, &TRUSTED_SIGNING_PUBLIC_KEY)
    }

    pub fn install_with_trusted_key(
        &mut self,
        package: &PackageView<'_>,
        policy: InstallPolicy,
        trusted_public_key: &[u8; 32],
    ) -> Result<InstallReport, PackageError> {
        let signed = validate_package_policy(package, policy, trusted_public_key)?;
        let unsigned_warning = !signed;
        let app_id = package.manifest.app_id();
        let existing = self
            .slots
            .iter()
            .position(|slot| slot.is_some_and(|installed| installed.manifest.app_id() == app_id));
        let index = match existing {
            Some(index) => index,
            None => self
                .slots
                .iter()
                .position(Option::is_none)
                .ok_or(PackageError::StoreFull)?,
        };
        if self.next_generation == u64::MAX {
            return Err(PackageError::GenerationExhausted);
        }
        let replaced = existing.is_some();
        let installed = InstalledPackage {
            manifest: package.manifest,
            generation: self.next_generation,
        };
        self.slots[index] = Some(installed);
        self.next_generation = self.next_generation.saturating_add(1);
        Ok(InstallReport {
            app_id,
            replaced,
            unsigned_warning,
        })
    }

    fn restore_with_trusted_key(
        entries: &[(&[u8], u64)],
        policy: InstallPolicy,
        trusted_public_key: &[u8; 32],
    ) -> Result<Self, PackageError> {
        if entries.len() > MAX_SLOTS {
            return Err(PackageError::StoreFull);
        }
        let mut restored = Self::new();
        let mut max_generation = 0;
        for (bytes, generation) in entries {
            if *generation == 0 || *generation == u64::MAX {
                return Err(PackageError::InvalidGeneration);
            }
            let package = PackageView::parse(bytes)?;
            validate_package_policy(&package, policy, trusted_public_key)?;
            let app_id = package.manifest.app_id();
            if restored
                .slots
                .iter()
                .flatten()
                .any(|installed| installed.manifest.app_id() == app_id)
            {
                return Err(PackageError::AlreadyInstalled);
            }
            if restored
                .slots
                .iter()
                .flatten()
                .any(|installed| installed.generation == *generation)
            {
                return Err(PackageError::DuplicateGeneration);
            }
            let index = restored
                .slots
                .iter()
                .position(Option::is_none)
                .ok_or(PackageError::StoreFull)?;
            restored.slots[index] = Some(InstalledPackage {
                manifest: package.manifest,
                generation: *generation,
            });
            max_generation = max_generation.max(*generation);
        }
        restored.next_generation = max_generation
            .checked_add(1)
            .ok_or(PackageError::GenerationExhausted)?;
        Ok(restored)
    }

    pub fn remove(&mut self, app_id: AppId) -> Result<(), PackageError> {
        let slot = self
            .slots
            .iter_mut()
            .find(|slot| slot.is_some_and(|installed| installed.manifest.app_id() == app_id))
            .ok_or(PackageError::NotInstalled)?;
        *slot = None;
        Ok(())
    }

    pub fn info(&self, app_id: AppId) -> Result<InstalledPackage, PackageError> {
        self.slots
            .iter()
            .flatten()
            .find(|installed| installed.manifest.app_id() == app_id)
            .copied()
            .ok_or(PackageError::NotInstalled)
    }

    pub fn list(&self, output: &mut [InstalledPackage]) -> Result<usize, PackageError> {
        let mut count = 0;
        for installed in self.slots.iter().flatten() {
            let Some(destination) = output.get_mut(count) else {
                return Err(PackageError::OutputTooSmall);
            };
            *destination = *installed;
            count += 1;
        }
        Ok(count)
    }

    pub fn list_inventory(
        &self,
        output: &mut [Option<InstalledPackage>],
    ) -> Result<usize, PackageError> {
        let mut count = 0;
        for installed in self.slots.iter().flatten() {
            let Some(destination) = output.get_mut(count) else {
                return Err(PackageError::OutputTooSmall);
            };
            *destination = Some(*installed);
            count += 1;
        }
        Ok(count)
    }
}

fn validate_package_policy(
    package: &PackageView<'_>,
    policy: InstallPolicy,
    trusted_public_key: &[u8; 32],
) -> Result<bool, PackageError> {
    let signed = package.is_signed_by(trusted_public_key);
    if !package.signature().is_empty() && !signed {
        return Err(PackageError::InvalidSignature);
    }
    if policy.require_signature && !signed {
        return Err(PackageError::SignatureRequired);
    }
    if !signed && !policy.developer_mode {
        return Err(PackageError::SignatureRequired);
    }
    Ok(signed)
}

pub fn build_xapp(
    manifest: &[u8],
    executable: &[u8],
    resources: &[u8],
    schemas: &[u8],
    license: &[u8],
    signature: &[u8],
    output: &mut [u8],
) -> Result<usize, PackageError> {
    let _ = PackageManifest::parse(manifest)?;
    if executable.is_empty() {
        return Err(PackageError::EmptyExecutable);
    }
    if manifest.len() > MAX_MANIFEST_BYTES
        || executable.len() > u32::MAX as usize
        || resources.len() > u16::MAX as usize
        || schemas.len() > u16::MAX as usize
        || license.len() > u16::MAX as usize
        || signature.len() > u16::MAX as usize
    {
        return Err(PackageError::Oversized);
    }
    if !signature.is_empty() && signature.len() != SIGNATURE_BYTES {
        return Err(PackageError::InvalidSignature);
    }
    let total = HEADER_BYTES
        .checked_add(manifest.len())
        .and_then(|value| value.checked_add(executable.len()))
        .and_then(|value| value.checked_add(resources.len()))
        .and_then(|value| value.checked_add(schemas.len()))
        .and_then(|value| value.checked_add(license.len()))
        .and_then(|value| value.checked_add(signature.len()))
        .ok_or(PackageError::Oversized)?;
    if total > MAX_PACKAGE_BYTES {
        return Err(PackageError::Oversized);
    }
    if output.len() < total {
        return Err(PackageError::OutputTooSmall);
    }
    output[..total].fill(0);
    output[..4].copy_from_slice(b"XAPP");
    write_u16(output, 4, FORMAT_VERSION);
    write_u16(
        output,
        6,
        if signature.is_empty() { 0 } else { SIGNED_FLAG },
    );
    write_u16(output, 8, manifest.len() as u16);
    write_u32(output, 10, executable.len() as u32);
    write_u16(output, 14, resources.len() as u16);
    write_u16(output, 16, schemas.len() as u16);
    write_u16(output, 18, license.len() as u16);
    write_u16(output, 20, signature.len() as u16);
    let mut offset = HEADER_BYTES;
    for section in [manifest, executable, resources, schemas, license, signature] {
        output[offset..offset + section.len()].copy_from_slice(section);
        offset += section.len();
    }
    Ok(total)
}

/// Lowercase capability names: `[a-z][a-z0-9._-]*`.
fn is_lower_identifier(value: &[u8]) -> bool {
    value.first().is_some_and(u8::is_ascii_lowercase)
        && value
            .iter()
            .all(|byte| matches!(byte, b'a'..=b'z' | b'0'..=b'9' | b'.' | b'-' | b'_'))
}

fn parse_surfaces(value: &[u8]) -> Result<u8, PackageError> {
    let mut flags = 0;
    for surface in value.split(|byte| *byte == b',') {
        let flag = match surface {
            b"compact" => 1,
            b"medium" => 2,
            b"expanded" => 4,
            _ => return Err(PackageError::InvalidManifest),
        };
        if flags & flag != 0 {
            return Err(PackageError::InvalidManifest);
        }
        flags |= flag;
    }
    if flags == 0 {
        return Err(PackageError::InvalidManifest);
    }
    Ok(flags)
}

fn read_u16(bytes: &[u8], offset: usize) -> Result<u16, PackageError> {
    let value = bytes
        .get(offset..offset + 2)
        .ok_or(PackageError::Truncated)?;
    Ok(u16::from_le_bytes([value[0], value[1]]))
}

fn read_u32(bytes: &[u8], offset: usize) -> Result<u32, PackageError> {
    let value = bytes
        .get(offset..offset + 4)
        .ok_or(PackageError::Truncated)?;
    Ok(u32::from_le_bytes([value[0], value[1], value[2], value[3]]))
}

fn write_u16(bytes: &mut [u8], offset: usize, value: u16) {
    bytes[offset..offset + 2].copy_from_slice(&value.to_le_bytes());
}

fn write_u32(bytes: &mut [u8], offset: usize, value: u32) {
    bytes[offset..offset + 4].copy_from_slice(&value.to_le_bytes());
}

#[cfg(test)]
mod tests {
    use super::{
        build_xapp, InstallPolicy, InstalledPackage, PackageError, PackageManifest, PackageService,
        PackageStore, PackageView, HEADER_BYTES, MAX_PACKAGE_BYTES, MAX_SLOTS, SIGNATURE_BYTES,
        TRUSTED_SIGNING_PUBLIC_KEY,
    };
    use ed25519_dalek::{Signer, SigningKey};
    use std::vec;
    use std::vec::Vec;

    const MANIFEST: &[u8] = b"id=com.example.hello\nname=Hello Nagi\nversion=0.1.0\nentry=hello.elf\nsurfaces=compact,expanded\n";
    const SAME_ID_REPLACEMENT_MANIFEST: &[u8] = b"id=com.example.hello\nname=Unsigned replacement\nversion=0.2.0\nentry=hello.elf\nsurfaces=compact,expanded\n";
    const OTHER_ID_MANIFEST: &[u8] =
        b"id=com.example.other\nname=Other app\nversion=0.1.0\nentry=other.elf\nsurfaces=compact\n";
    const PREVIEW_SIGNING_KEY: [u8; 32] = [
        0x9d, 0x61, 0xb1, 0x9d, 0xef, 0xfd, 0x5a, 0x60, 0xba, 0x84, 0x4a, 0xf4, 0x92, 0xec, 0x2c,
        0xc4, 0x44, 0x49, 0xc5, 0x69, 0x7b, 0x32, 0x69, 0x19, 0x70, 0x3b, 0xac, 0x03, 0x1c, 0xae,
        0x7f, 0x60,
    ];

    fn package(signature: &[u8]) -> Vec<u8> {
        let mut bytes = vec![0; MAX_PACKAGE_BYTES];
        build_xapp(
            MANIFEST,
            b"HELLO NAGI ELF",
            b"asset",
            b"schema",
            b"MIT",
            signature,
            &mut bytes,
        )
        .expect("package");
        bytes
    }

    fn package_for_manifest(manifest: &[u8], signed: bool) -> (Vec<u8>, usize) {
        let mut bytes = vec![0; MAX_PACKAGE_BYTES];
        let signature_placeholder = [0; SIGNATURE_BYTES];
        let signature = if signed {
            &signature_placeholder[..]
        } else {
            &[]
        };
        let length = build_xapp(
            manifest,
            b"HELLO NAGI ELF",
            b"asset",
            b"schema",
            b"MIT",
            signature,
            &mut bytes,
        )
        .expect("package");
        if signed {
            let signing_key = SigningKey::from_bytes(&PREVIEW_SIGNING_KEY);
            let signature = signing_key.sign(&bytes[..length - SIGNATURE_BYTES]);
            bytes[length - SIGNATURE_BYTES..length].copy_from_slice(&signature.to_bytes());
        }
        (bytes, length)
    }

    fn inventory_snapshot(service: &PackageService) -> [Option<InstalledPackage>; MAX_SLOTS] {
        let mut inventory = [None; MAX_SLOTS];
        service
            .list_inventory(&mut inventory)
            .expect("inventory fits the fixed slots");
        inventory
    }

    // Version 1 signed-region layout from the v0.1.1 XAPP writer, with
    // a synthetic manifest and a 64-byte signature slot.
    const V01_XAPP_REGION: &[u8] = concat!(
        "XAPP\x01\x00\x01\x00\x5d\x00\x0e\x00\x00\x00\x05\x00\x06\x00\x03\x00\x40\x00\x00\x00",
        "id=com.example.hello\nname=Hello Nagi\nversion=0.1.0\nentry=hello.elf\nsurfaces=compact,expanded\n",
        "HELLO NAGI ELFassetschemaMIT",
    )
    .as_bytes();

    fn signed_v01_fixture(format: u16) -> Vec<u8> {
        let mut bytes = V01_XAPP_REGION.to_vec();
        bytes[4..6].copy_from_slice(&format.to_le_bytes());
        let signature = SigningKey::from_bytes(&PREVIEW_SIGNING_KEY).sign(&bytes);
        bytes.extend_from_slice(&signature.to_bytes());
        bytes
    }

    #[test]
    fn accepts_v01_xapp_without_rewriting_the_signed_bytes() {
        let bytes = signed_v01_fixture(1);
        let (built, length) = package_for_manifest(MANIFEST, true);
        assert_eq!(bytes, built[..length]);
        let package = PackageView::parse(&bytes).expect("0.1.1 XAPP");
        let app_id = PackageManifest::parse(MANIFEST).unwrap().app_id();
        let mut service = PackageService::new();
        let installed = service
            .install(
                &package,
                InstallPolicy {
                    developer_mode: false,
                    require_signature: true,
                },
            )
            .expect("install 0.1.1 XAPP");
        assert_eq!(installed.app_id, app_id);
        assert_eq!(service.info(app_id).unwrap().manifest.app_id(), app_id);
    }

    #[test]
    fn rejects_noncanonical_xapp_v1_header_fields() {
        let signed = signed_v01_fixture(1);

        let mut unknown_flags = signed.clone();
        unknown_flags[6..8].copy_from_slice(&2_u16.to_le_bytes());

        let mut signature_without_signed_flag = signed.clone();
        signature_without_signed_flag[6..8].copy_from_slice(&0_u16.to_le_bytes());

        let (mut signed_flag_without_signature, unsigned_length) =
            package_for_manifest(MANIFEST, false);
        signed_flag_without_signature.truncate(unsigned_length);
        signed_flag_without_signature[6..8].copy_from_slice(&1_u16.to_le_bytes());

        let mut nonzero_reserved_byte = signed.clone();
        nonzero_reserved_byte[22] = 1;

        let mut short_signature = signed.clone();
        short_signature.truncate(short_signature.len() - SIGNATURE_BYTES + 1);
        short_signature[20..22].copy_from_slice(&1_u16.to_le_bytes());

        let mut long_signature = signed;
        long_signature.push(0);
        long_signature[20..22].copy_from_slice(&65_u16.to_le_bytes());

        for (name, bytes) in [
            ("unknown flags", unknown_flags),
            (
                "signature without signed flag",
                signature_without_signed_flag,
            ),
            (
                "signed flag without signature",
                signed_flag_without_signature,
            ),
            ("nonzero reserved byte", nonzero_reserved_byte),
            ("short signature", short_signature),
            ("long signature", long_signature),
        ] {
            assert_eq!(
                PackageView::parse(&bytes).map(|_| ()),
                Err(PackageError::InvalidHeader),
                "{name} must be rejected",
            );
        }
    }

    #[test]
    fn builder_rejects_noncanonical_signature_lengths_without_writing_output() {
        for signature in [&[0xa5][..], &[0xa5; 63][..], &[0xa5; 65][..]] {
            let mut output = vec![0xcc; 4096];
            assert_eq!(
                build_xapp(MANIFEST, b"ELF", b"", b"", b"", signature, &mut output),
                Err(PackageError::InvalidSignature),
            );
            assert!(output.iter().all(|byte| *byte == 0xcc));
        }
    }

    #[test]
    fn rejects_an_unknown_xapp_format_even_when_signed_by_the_fixture_key() {
        let bytes = signed_v01_fixture(2);
        assert!(matches!(
            PackageView::parse(&bytes),
            Err(PackageError::UnsupportedVersion)
        ));
    }

    #[test]
    fn parses_manifest_and_stable_logical_identity() {
        let manifest = PackageManifest::parse(MANIFEST).expect("manifest");
        assert_eq!(manifest.id(), b"com.example.hello");
        assert_eq!(manifest.entry(), b"hello.elf");
        assert_ne!(manifest.app_id().0, 0);
        assert_eq!(manifest.supports_surfaces(), 5);
    }

    #[test]
    fn package_limit_is_inclusive_and_oversize_precedes_header_and_signature_checks() {
        let signature = [0; SIGNATURE_BYTES];
        let executable_length = MAX_PACKAGE_BYTES - HEADER_BYTES - MANIFEST.len() - SIGNATURE_BYTES;
        let executable = vec![0; executable_length];
        let mut exact = vec![0; MAX_PACKAGE_BYTES];
        let length = build_xapp(MANIFEST, &executable, b"", b"", b"", &signature, &mut exact)
            .expect("the exact package limit is accepted");
        assert_eq!(length, MAX_PACKAGE_BYTES);
        let parsed = PackageView::parse(&exact[..length]).expect("exact-limit v1 package parses");
        assert_eq!(parsed.executable().len(), executable_length);

        let mut output = vec![0xa5; MAX_PACKAGE_BYTES];
        let oversized_executable = vec![0; executable_length + 1];
        assert_eq!(
            build_xapp(
                MANIFEST,
                &oversized_executable,
                b"",
                b"",
                b"",
                &signature,
                &mut output,
            ),
            Err(PackageError::Oversized)
        );
        assert!(output.iter().all(|byte| *byte == 0xa5));

        // Invalid magic would win for a smaller buffer. Oversize must win,
        // before parsing and therefore before any verifier can inspect a key.
        let oversized_input = vec![0; MAX_PACKAGE_BYTES + 1];
        assert!(matches!(
            PackageView::parse(&oversized_input),
            Err(PackageError::Oversized)
        ));
    }

    #[test]
    fn builds_and_parses_all_xapp_sections() {
        let bytes = package(b"");
        let view =
            PackageView::parse(&bytes[..bytes.iter().rposition(|byte| *byte != 0).unwrap() + 1])
                .expect("view");
        assert_eq!(view.manifest().name(), b"Hello Nagi");
        assert_eq!(view.executable(), b"HELLO NAGI ELF");
        assert_eq!(view.resources(), b"asset");
        assert_eq!(view.schemas(), b"schema");
        assert_eq!(view.license(), b"MIT");
        assert!(!view.is_signed());
    }

    #[test]
    fn rejects_traversal_and_unsigned_install_without_developer_mode() {
        let traversal =
            b"id=com.example.hello\nname=Hello\nversion=0.1\nentry=../evil\nsurfaces=compact\n";
        assert_eq!(
            PackageManifest::parse(traversal),
            Err(PackageError::PathTraversal)
        );
        let bytes = package(b"");
        let length = bytes.iter().rposition(|byte| *byte != 0).unwrap() + 1;
        let view = PackageView::parse(&bytes[..length]).expect("view");
        let mut store = PackageStore::new();
        assert_eq!(
            store.install(
                &view,
                InstallPolicy {
                    developer_mode: false,
                    require_signature: false
                }
            ),
            Err(PackageError::SignatureRequired)
        );
        let report = store
            .install(
                &view,
                InstallPolicy {
                    developer_mode: true,
                    require_signature: false,
                },
            )
            .expect("developer install");
        assert!(report.unsigned_warning);
    }

    #[test]
    fn replacement_is_atomic_and_list_info_remove_are_bounded() {
        let mut bytes = vec![0; MAX_PACKAGE_BYTES];
        let unsigned_signature = [0; SIGNATURE_BYTES];
        let length = build_xapp(
            MANIFEST,
            b"HELLO NAGI ELF",
            b"asset",
            b"schema",
            b"MIT",
            &unsigned_signature,
            &mut bytes,
        )
        .expect("package");
        let signing_key = SigningKey::from_bytes(&[
            0x9d, 0x61, 0xb1, 0x9d, 0xef, 0xfd, 0x5a, 0x60, 0xba, 0x84, 0x4a, 0xf4, 0x92, 0xec,
            0x2c, 0xc4, 0x44, 0x49, 0xc5, 0x69, 0x7b, 0x32, 0x69, 0x19, 0x70, 0x3b, 0xac, 0x03,
            0x1c, 0xae, 0x7f, 0x60,
        ]);
        let signature = signing_key.sign(&bytes[..length - SIGNATURE_BYTES]);
        bytes[length - SIGNATURE_BYTES..length].copy_from_slice(&signature.to_bytes());
        let view = PackageView::parse(&bytes[..length]).expect("view");
        assert_eq!(
            view.manifest().app_id().0,
            PackageManifest::parse(MANIFEST).unwrap().app_id().0
        );
        assert_eq!(
            TRUSTED_SIGNING_PUBLIC_KEY,
            signing_key.verifying_key().to_bytes()
        );
        let mut store = PackageStore::new();
        let first = store
            .install(
                &view,
                InstallPolicy {
                    developer_mode: false,
                    require_signature: true,
                },
            )
            .unwrap();
        assert!(!first.replaced);
        let second = store
            .install(
                &view,
                InstallPolicy {
                    developer_mode: false,
                    require_signature: true,
                },
            )
            .unwrap();
        assert!(second.replaced);
        let mut installed = [store.info(first.app_id).unwrap(); 2];
        assert_eq!(store.list(&mut installed).unwrap(), 1);
        store.remove(first.app_id).unwrap();
        assert_eq!(store.info(first.app_id), Err(PackageError::NotInstalled));
    }

    #[test]
    fn rejects_forged_and_tampered_signatures() {
        let mut bytes = vec![0; MAX_PACKAGE_BYTES];
        let signature = [0x5a; SIGNATURE_BYTES];
        let length = build_xapp(
            MANIFEST,
            b"HELLO NAGI ELF",
            b"asset",
            b"schema",
            b"MIT",
            &signature,
            &mut bytes,
        )
        .expect("package");
        let forged = PackageView::parse(&bytes[..length]).expect("parse forged package");
        let mut store = PackageStore::new();
        assert_eq!(
            store.install(
                &forged,
                InstallPolicy {
                    developer_mode: false,
                    require_signature: true,
                }
            ),
            Err(PackageError::InvalidSignature)
        );
    }

    #[test]
    fn manifest_grants_are_bounded_unique_and_signed_with_the_package() {
        let manifest = PackageManifest::parse(
            b"id=org.nagi.example\nname=Example\nversion=1\nentry=app\ngrant=files.search\ngrant=search.query\n",
        )
        .expect("manifest");
        let mut grants = manifest.grants();
        assert_eq!(grants.next(), Some(&b"files.search"[..]));
        assert_eq!(grants.next(), Some(&b"search.query"[..]));
        assert_eq!(grants.next(), None);
        for text in [
            &b"id=a\nname=A\nversion=1\nentry=a\ngrant=files.search\ngrant=files.search\n"[..],
            b"id=a\nname=A\nversion=1\nentry=a\ngrant=Files\n",
            b"id=a\nname=A\nversion=1\nentry=a\ngrant=files/x\n",
            b"id=a\nname=A\nversion=1\nentry=a\ngrant=\n",
        ] {
            assert_eq!(
                PackageManifest::parse(text),
                Err(PackageError::InvalidManifest)
            );
        }
        let no_grants = PackageManifest::parse(MANIFEST).expect("manifest");
        assert_eq!(no_grants.grants().count(), 0);
    }

    #[test]
    fn shipped_first_party_manifests_declare_only_explicit_authority() {
        fn assert_authority(expected_id: &[u8], bytes: &[u8], expected_grants: &[&[u8]]) {
            let manifest = PackageManifest::parse(bytes).expect("product manifest");
            assert_eq!(manifest.id(), expected_id);
            assert_eq!(
                manifest.grants().collect::<Vec<_>>().as_slice(),
                expected_grants
            );
        }

        assert_authority(
            b"org.nagi.login",
            include_bytes!("../../../user/nagi-init/manifests/org.nagi.login.manifest"),
            &[],
        );
        assert_authority(
            b"org.nagi.settings",
            include_bytes!("../../../apps/nagi-settings/manifests/org.nagi.settings.manifest"),
            &[],
        );
        assert_authority(
            b"org.nagi.notes",
            include_bytes!("../../../user/nagi-init/manifests/org.nagi.notes.manifest"),
            &[],
        );
        assert_authority(
            b"org.nagi.calendar",
            include_bytes!("../../../user/nagi-init/manifests/org.nagi.calendar.manifest"),
            &[],
        );
        assert_authority(
            b"org.nagi.files",
            concat!(
                include_str!("../../../user/nagi-isolated-app/manifests/org.nagi.files.manifest"),
                "entry=files.elf\n"
            )
            .as_bytes(),
            &[b"search.query", b"files.search"],
        );
    }

    #[test]
    fn rejects_duplicate_single_fields_duplicate_surfaces_and_missing_fields() {
        for text in [
            &b"id=a\nid=b\nname=A\nversion=1\nentry=a\n"[..],
            b"id=a\nname=A\nname=B\nversion=1\nentry=a\n",
            b"id=a\nname=A\nversion=1\nentry=a\nsurfaces=compact\nsurfaces=expanded\n",
            b"id=a\nname=A\nversion=1\nentry=a\nsurfaces=compact,compact\n",
        ] {
            assert_eq!(
                PackageManifest::parse(text),
                Err(PackageError::InvalidManifest)
            );
        }
        assert_eq!(
            PackageManifest::parse(b"id=a\nname=A\nentry=a\n"),
            Err(PackageError::MissingManifestField)
        );
    }

    #[test]
    fn inventory_lists_real_slots_and_empty_store_as_empty() {
        let mut service = super::PackageService::new();
        let mut output = [None; super::MAX_SLOTS];
        assert_eq!(service.list_inventory(&mut output), Ok(0));
        assert!(output.iter().all(Option::is_none));

        let bytes = package(b"");
        let length = bytes.iter().rposition(|byte| *byte != 0).unwrap() + 1;
        let view = PackageView::parse(&bytes[..length]).unwrap();
        let _ = service
            .install(
                &view,
                InstallPolicy {
                    developer_mode: true,
                    require_signature: false,
                },
            )
            .unwrap();
        assert_eq!(service.list_inventory(&mut output), Ok(1));
        assert_eq!(output[0].unwrap().manifest.id(), b"com.example.hello");
        assert!(output[1..].iter().all(Option::is_none));
    }

    #[test]
    fn restores_exact_generations_and_advances_the_next_install() {
        let (bytes, length) = package_for_manifest(MANIFEST, true);
        let restored = PackageService::restore_with_trusted_key(
            &[(&bytes[..length], 41)],
            InstallPolicy {
                developer_mode: false,
                require_signature: true,
            },
            &TRUSTED_SIGNING_PUBLIC_KEY,
        )
        .expect("signed inventory restores with its persisted generation");
        let app_id = PackageManifest::parse(MANIFEST).unwrap().app_id();
        assert_eq!(restored.info(app_id).unwrap().generation, 41);

        let (other_bytes, other_length) = package_for_manifest(OTHER_ID_MANIFEST, true);
        let mut restored = restored;
        let other = PackageView::parse(&other_bytes[..other_length]).unwrap();
        restored
            .install(
                &other,
                InstallPolicy {
                    developer_mode: false,
                    require_signature: true,
                },
            )
            .expect("the next generation follows the restored inventory");
        assert_eq!(
            restored.info(other.manifest().app_id()).unwrap().generation,
            42
        );
    }

    #[test]
    fn restore_rejects_invalid_or_duplicate_generations_and_identities() {
        let (first, first_length) = package_for_manifest(MANIFEST, true);
        let (other, other_length) = package_for_manifest(OTHER_ID_MANIFEST, true);
        let policy = InstallPolicy {
            developer_mode: false,
            require_signature: true,
        };
        for invalid in [0, u64::MAX] {
            assert_eq!(
                PackageService::restore_with_trusted_key(
                    &[(&first[..first_length], invalid)],
                    policy,
                    &TRUSTED_SIGNING_PUBLIC_KEY,
                )
                .err(),
                Some(PackageError::InvalidGeneration)
            );
        }
        assert_eq!(
            PackageService::restore_with_trusted_key(
                &[(&first[..first_length], 7), (&other[..other_length], 7)],
                policy,
                &TRUSTED_SIGNING_PUBLIC_KEY,
            )
            .err(),
            Some(PackageError::DuplicateGeneration)
        );
        assert_eq!(
            PackageService::restore_with_trusted_key(
                &[(&first[..first_length], 7), (&first[..first_length], 8)],
                policy,
                &TRUSTED_SIGNING_PUBLIC_KEY,
            )
            .err(),
            Some(PackageError::AlreadyInstalled)
        );
        assert_eq!(
            PackageService::restore_with_trusted_key(
                &[(&first[..first_length], 7)],
                policy,
                &[0x42; 32],
            )
            .err(),
            Some(PackageError::InvalidSignature)
        );
    }

    #[test]
    fn strict_signature_policy_rejects_unsigned_without_mutating_inventory() {
        let strict_policy = InstallPolicy {
            developer_mode: true,
            require_signature: true,
        };
        let mut service = PackageService::new();
        let empty_inventory = inventory_snapshot(&service);
        assert!(empty_inventory.iter().all(Option::is_none));

        for manifest in [MANIFEST, OTHER_ID_MANIFEST] {
            let (bytes, length) = package_for_manifest(manifest, false);
            let view = PackageView::parse(&bytes[..length]).expect("unsigned package parses");
            assert_eq!(
                service.install(&view, strict_policy),
                Err(PackageError::SignatureRequired)
            );
            assert_eq!(inventory_snapshot(&service), empty_inventory);
        }

        let (signed_bytes, signed_length) = package_for_manifest(MANIFEST, true);
        let signed_view =
            PackageView::parse(&signed_bytes[..signed_length]).expect("signed package parses");
        let first = service
            .install(&signed_view, strict_policy)
            .expect("valid signed package installs");
        assert!(!first.replaced);
        assert!(!first.unsigned_warning);
        assert_eq!(service.info(first.app_id).unwrap().generation, 1);
        let installed_inventory = inventory_snapshot(&service);

        for manifest in [SAME_ID_REPLACEMENT_MANIFEST, OTHER_ID_MANIFEST] {
            let (bytes, length) = package_for_manifest(manifest, false);
            let view = PackageView::parse(&bytes[..length]).expect("unsigned package parses");
            assert_eq!(
                service.install(&view, strict_policy),
                Err(PackageError::SignatureRequired)
            );
            assert_eq!(inventory_snapshot(&service), installed_inventory);
            assert_eq!(service.info(first.app_id).unwrap().generation, 1);
            assert_eq!(
                service.info(first.app_id).unwrap().manifest.id(),
                b"com.example.hello"
            );
        }

        let other_app_id = PackageManifest::parse(OTHER_ID_MANIFEST)
            .expect("other manifest parses")
            .app_id();
        assert_eq!(service.info(other_app_id), Err(PackageError::NotInstalled));

        let reinstall = service
            .install(&signed_view, strict_policy)
            .expect("valid signed reinstall succeeds");
        assert!(reinstall.replaced);
        assert_eq!(service.info(first.app_id).unwrap().generation, 2);
        assert_eq!(inventory_snapshot(&service).iter().flatten().count(), 1);
    }
}
