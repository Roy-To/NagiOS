//! Authenticated media input for the isolated development Local AI route.

use super::system_metadata::{is_sha256, Image, Verity};
use super::{checked_product_key, verify_signed_payload, BootCatalogError, SIGNATURE_BYTES};
use serde::{Deserialize, Serialize};

const DOMAIN: &[u8] = b"nagi-development-model-media-v1\0";
const SCHEMA: &str = "nagi-development-model-media-v1";
const MAX_SIGNED_BYTES: usize = 4096 + SIGNATURE_BYTES;

/// The fixed x86-64 worker profiles. The launch owner checks CPU and OS
/// support before selecting a profile.
pub enum DevelopmentModelWorker {
    Baseline,
    Avx2,
}

impl DevelopmentModelWorker {
    pub fn filename(&self) -> &'static str {
        match self {
            Self::Baseline => "engine-x86_64",
            Self::Avx2 => "engine-x86_64-avx2",
        }
    }
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct DevelopmentModelFile {
    sha256: String,
    size_bytes: u64,
}

impl DevelopmentModelFile {
    pub fn sha256(&self) -> &str {
        &self.sha256
    }

    pub fn size_bytes(&self) -> u64 {
        self.size_bytes
    }

    fn fits(&self, data_bytes: u64) -> bool {
        (1..=data_bytes).contains(&self.size_bytes) && is_sha256(&self.sha256)
    }
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Model {
    file: DevelopmentModelFile,
    id: String,
    revision: String,
    terms_ref: String,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Workers {
    avx2: DevelopmentModelFile,
    baseline: DevelopmentModelFile,
}

// Field order is the signed, sorted JSON representation.
#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Record {
    architecture: String,
    generation: u64,
    image: Image,
    model: Model,
    runtime_abi: u32,
    schema: String,
    system_image_sha256: String,
    verity: Verity,
    workers: Workers,
}

pub struct VerifiedDevelopmentModelMedia(Record);

impl VerifiedDevelopmentModelMedia {
    pub const MODEL_FILENAME: &'static str = "model.gguf";

    /// The trusted development boot caller supplies the verification key,
    /// authenticated running System image digest, and selected generation.
    /// The file is canonical JSON plus a raw Ed25519 signature. Verification
    /// authenticates the descriptor. The media owner must verify the actual
    /// device and payloads before constructing a launch lease.
    pub fn verify(
        file: &[u8],
        development_key: &[u8; 32],
        running_system_sha256: &str,
        selected_generation: u64,
    ) -> Result<Self, BootCatalogError> {
        if file.len() > MAX_SIGNED_BYTES {
            return Err(BootCatalogError::InvalidLength);
        }
        let key = checked_product_key(development_key).ok_or(BootCatalogError::UntrustedSigner)?;
        let payload = verify_signed_payload(file, DOMAIN, &key)?;
        let record: Record =
            serde_json::from_slice(payload).map_err(|_| BootCatalogError::InvalidRecord)?;
        let canonical =
            serde_json::to_string_pretty(&record).map_err(|_| BootCatalogError::InvalidRecord)?;
        if payload.strip_suffix(b"\n") != Some(canonical.as_bytes())
            || !record.matches_boot(running_system_sha256, selected_generation)
        {
            return Err(BootCatalogError::InvalidRecord);
        }
        Ok(Self(record))
    }

    pub fn generation(&self) -> u64 {
        self.0.generation
    }

    pub fn image_sha256(&self) -> &str {
        &self.0.image.sha256
    }

    pub fn image_size_bytes(&self) -> u64 {
        self.0.image.size_bytes
    }

    pub fn sectors(&self) -> u64 {
        self.0.verity.sectors()
    }

    pub fn verity_parameters(&self, major: u32, minor: u32) -> String {
        self.0.verity.parameters(major, minor)
    }

    pub fn model_file(&self) -> &DevelopmentModelFile {
        &self.0.model.file
    }

    pub fn model_id(&self) -> &str {
        &self.0.model.id
    }

    pub fn model_revision(&self) -> &str {
        &self.0.model.revision
    }

    pub fn terms_ref(&self) -> &str {
        &self.0.model.terms_ref
    }

    pub fn worker_file(&self, profile: DevelopmentModelWorker) -> &DevelopmentModelFile {
        match profile {
            DevelopmentModelWorker::Baseline => &self.0.workers.baseline,
            DevelopmentModelWorker::Avx2 => &self.0.workers.avx2,
        }
    }
}

impl Record {
    fn matches_boot(&self, running_system_sha256: &str, selected_generation: u64) -> bool {
        if self.schema != SCHEMA
            || self.architecture != "x86_64"
            || self.runtime_abi != 1
            || self.generation == 0
            || self.generation != selected_generation
            || self.system_image_sha256 != running_system_sha256
            || !is_sha256(&self.system_image_sha256)
            || !self.verity.supports_image(&self.image)
        {
            return false;
        }

        let data_bytes = self.verity.sectors() * 512;
        [&self.model.file, &self.workers.avx2, &self.workers.baseline]
            .into_iter()
            .all(|file| file.fits(data_bytes))
            && [&self.model.id, &self.model.revision, &self.model.terms_ref]
                .into_iter()
                .all(|value| !value.trim().is_empty() && !value.chars().any(char::is_control))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ed25519_dalek::{Signer, SigningKey};
    use serde_json::{json, Value};

    fn record() -> Value {
        let media_file = |size| json!({"sha256": "b".repeat(64), "size_bytes": size});
        json!({
            "architecture": "x86_64",
            "generation": 5,
            "image": {"data_sha256": "a".repeat(64), "sha256": "e".repeat(64), "size_bytes": 16912384},
            "model": {
                "file": media_file(1200), "id": "granite", "revision": "dev-fixture",
                "terms_ref": "example-license"
            },
            "runtime_abi": 1,
            "schema": "nagi-development-model-media-v1",
            "system_image_sha256": "f".repeat(64),
            "verity": {
                "algorithm": "sha256", "data_block_size": 4096, "format_version": 1,
                "hash_block_size": 4096, "hash_start_block": 4096, "num_data_blocks": 4096,
                "root_digest": "c".repeat(64), "salt": "d".repeat(64), "tree_blocks": 33
            },
            "workers": {"avx2": media_file(1800), "baseline": media_file(1600)}
        })
    }

    fn envelope(json: &[u8], domain: &[u8], signer: &SigningKey) -> Vec<u8> {
        let mut signed = domain.to_vec();
        signed.extend_from_slice(json);
        let mut file = json.to_vec();
        file.extend_from_slice(&signer.sign(&signed).to_bytes());
        file
    }

    fn canonical(record: &Value) -> String {
        serde_json::to_string_pretty(record).unwrap() + "\n"
    }

    #[test]
    fn authenticates_one_system_and_the_expected_generation_with_fixed_paths() {
        let signer = SigningKey::from_bytes(&[21; 32]);
        let file = envelope(canonical(&record()).as_bytes(), DOMAIN, &signer);
        let key = signer.verifying_key();
        let system = "f".repeat(64);
        let media =
            VerifiedDevelopmentModelMedia::verify(&file, key.as_bytes(), &system, 5).unwrap();
        assert_eq!(media.model_file().size_bytes(), 1200);
        assert_eq!(
            media
                .worker_file(DevelopmentModelWorker::Baseline)
                .size_bytes(),
            1600
        );
        assert_eq!(
            media.worker_file(DevelopmentModelWorker::Avx2).size_bytes(),
            1800
        );
        assert_eq!(DevelopmentModelWorker::Baseline.filename(), "engine-x86_64");
        assert_eq!(
            DevelopmentModelWorker::Avx2.filename(),
            "engine-x86_64-avx2"
        );
        assert_eq!(media.image_size_bytes(), 16912384);
        assert_eq!(media.sectors(), 32768);
        assert!(media
            .verity_parameters(254, 8)
            .starts_with("1 254:8 254:8 4096 4096 4096 4096 sha256 "));
        assert!(VerifiedDevelopmentModelMedia::verify(&file, key.as_bytes(), &system, 6).is_err());
        assert!(
            VerifiedDevelopmentModelMedia::verify(&file, key.as_bytes(), &"0".repeat(64), 5)
                .is_err()
        );
    }

    #[test]
    fn rejects_wrong_envelope_and_signed_malformed_records() {
        let signer = SigningKey::from_bytes(&[21; 32]);
        let key = signer.verifying_key();
        let record = record();
        let verify = |text: &str, domain| {
            VerifiedDevelopmentModelMedia::verify(
                &envelope(text.as_bytes(), domain, &signer),
                key.as_bytes(),
                &"f".repeat(64),
                5,
            )
            .err()
            .expect("reject descriptor")
        };
        let json = canonical(&record);
        assert_eq!(
            verify(&json, b"nagi-system-boot-metadata-v1\0"),
            BootCatalogError::InvalidSignature
        );
        assert_eq!(
            verify(json.trim_end(), DOMAIN),
            BootCatalogError::InvalidRecord
        );
        for (pointer, invalid) in [
            ("/schema", json!("nagi-system-verity-unsigned-v1")),
            ("/architecture", json!("aarch64")),
            ("/runtime_abi", json!(2)),
            ("/model/id", json!("")),
            ("/workers/avx2/size_bytes", json!(0)),
            (
                "/workers/baseline",
                json!({"path": "../system/worker", "sha256": "b".repeat(64), "size_bytes": 1600}),
            ),
            ("/verity/tree_blocks", json!(32)),
        ] {
            let mut invalid_record = record.clone();
            *invalid_record.pointer_mut(pointer).unwrap() = invalid;
            assert_eq!(
                verify(&canonical(&invalid_record), DOMAIN),
                BootCatalogError::InvalidRecord
            );
        }
    }
}
