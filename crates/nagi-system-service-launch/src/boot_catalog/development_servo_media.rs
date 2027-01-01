//! Authenticated input for the isolated development Servo medium.

use super::system_metadata::{is_sha256, Image, Verity};
use super::{checked_product_key, verify_signed_payload, BootCatalogError, SIGNATURE_BYTES};
use serde::{Deserialize, Serialize};

const SCHEMA: &str = "nagi-development-servo-media-v1";
const DOMAIN: &[u8] = b"nagi-development-servo-media-v1\0";
pub const MAX_SIGNED_SERVO_MEDIA_BYTES: usize = 4096 + SIGNATURE_BYTES;

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Worker {
    sha256: String,
    size_bytes: u64,
}

// Field order matches the sorted JSON emitted by the Host preparer.
#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Record {
    architecture: String,
    generation: u64,
    image: Image,
    runtime_abi: u32,
    schema: String,
    system_image_sha256: String,
    verity: Verity,
    worker: Worker,
}

pub struct VerifiedDevelopmentServoMedia(Record);

impl VerifiedDevelopmentServoMedia {
    pub const WORKER_FILENAME: &'static str = "servo-worker-x86_64";

    /// Use the trusted Servo development key and the authenticated running
    /// System and generation selected at boot. The media owner must verify
    /// the actual device and opened worker before constructing a launch lease.
    pub fn verify(
        file: &[u8],
        servo_development_key: &[u8; 32],
        running_system_sha256: &str,
        selected_generation: u64,
    ) -> Result<Self, BootCatalogError> {
        if file.len() > MAX_SIGNED_SERVO_MEDIA_BYTES {
            return Err(BootCatalogError::InvalidLength);
        }
        let key =
            checked_product_key(servo_development_key).ok_or(BootCatalogError::UntrustedSigner)?;
        let payload = verify_signed_payload(file, DOMAIN, &key)?;
        let record: Record =
            serde_json::from_slice(payload).map_err(|_| BootCatalogError::InvalidRecord)?;
        let canonical =
            serde_json::to_string_pretty(&record).map_err(|_| BootCatalogError::InvalidRecord)?;
        if payload.strip_suffix(b"\n") != Some(canonical.as_bytes())
            || record.schema != SCHEMA
            || record.architecture != "x86_64"
            || record.runtime_abi != 1
            || record.generation == 0
            || record.generation != selected_generation
            || record.system_image_sha256 != running_system_sha256
            || !is_sha256(&record.system_image_sha256)
            || !record.verity.supports_image(&record.image)
            || !is_sha256(&record.worker.sha256)
            || !(1..=record.verity.sectors() * 512).contains(&record.worker.size_bytes)
        {
            return Err(BootCatalogError::InvalidRecord);
        }
        Ok(Self(record))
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

    pub fn worker_sha256(&self) -> &str {
        &self.0.worker.sha256
    }

    pub fn worker_size_bytes(&self) -> u64 {
        self.0.worker.size_bytes
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ed25519_dalek::{Signer, SigningKey};
    use serde_json::{json, Value};

    const AI_DOMAIN: &[u8] = b"nagi-development-model-media-v1\0";

    fn record() -> Value {
        json!({
            "architecture": "x86_64",
            "generation": 7,
            "image": {"data_sha256": "a".repeat(64), "sha256": "b".repeat(64), "size_bytes": 304373760},
            "runtime_abi": 1,
            "schema": SCHEMA,
            "system_image_sha256": "c".repeat(64),
            "verity": {
                "algorithm": "sha256", "data_block_size": 4096, "format_version": 1,
                "hash_block_size": 4096, "hash_start_block": 73728, "num_data_blocks": 73728,
                "root_digest": "d".repeat(64), "salt": "e".repeat(64), "tree_blocks": 582
            },
            "worker": {"sha256": "f".repeat(64), "size_bytes": 245827624}
        })
    }

    fn envelope(payload: &[u8], domain: &[u8], signer: &SigningKey) -> Vec<u8> {
        let message = [domain, payload].concat();
        [payload, &signer.sign(&message).to_bytes()].concat()
    }

    fn canonical(record: &Value) -> String {
        serde_json::to_string_pretty(record).unwrap() + "\n"
    }

    #[test]
    fn authenticates_servo_geometry_and_worker_for_the_selected_boot() {
        let signer = SigningKey::from_bytes(&[81; 32]);
        let key = signer.verifying_key();
        let running_system = "c".repeat(64);
        let signed = envelope(canonical(&record()).as_bytes(), DOMAIN, &signer);
        let verified =
            VerifiedDevelopmentServoMedia::verify(&signed, key.as_bytes(), &running_system, 7)
                .unwrap();
        assert_eq!(verified.sectors(), 589824);
        assert!(verified
            .verity_parameters(254, 8)
            .starts_with("1 254:8 254:8 4096 4096 73728 73728 sha256 "));
        assert_eq!(verified.image_sha256(), "b".repeat(64));
        assert_eq!(verified.image_size_bytes(), 304373760);
        assert_eq!(verified.worker_sha256(), "f".repeat(64));
        assert_eq!(verified.worker_size_bytes(), 245827624);
        assert_eq!(
            VerifiedDevelopmentServoMedia::WORKER_FILENAME,
            "servo-worker-x86_64"
        );
        assert!(
            VerifiedDevelopmentServoMedia::verify(&signed, key.as_bytes(), &running_system, 8)
                .is_err()
        );
        assert!(
            VerifiedDevelopmentServoMedia::verify(&signed, key.as_bytes(), &"d".repeat(64), 7)
                .is_err()
        );
    }

    #[test]
    fn verifies_the_exact_python_preimage_payload() {
        let payload = include_bytes!("testdata/development_servo_media.json");
        let signer = SigningKey::from_bytes(&[85; 32]);
        let signed = envelope(payload, b"nagi-development-servo-media-v1\0", &signer);
        let media = VerifiedDevelopmentServoMedia::verify(
            &signed,
            signer.verifying_key().as_bytes(),
            &"c".repeat(64),
            7,
        )
        .unwrap();
        assert_eq!(media.sectors(), 32768);
        assert_eq!(
            media.worker_size_bytes(),
            b"synthetic Servo worker for the shared fixture".len() as u64
        );
    }

    #[test]
    fn rejects_the_ai_domain_and_ai_key_independently() {
        let servo_signer = SigningKey::from_bytes(&[82; 32]);
        let ai_signer = SigningKey::from_bytes(&[83; 32]);
        let key = servo_signer.verifying_key();
        let serialized = canonical(&record());
        let payload = serialized.as_bytes();
        let running_system = "c".repeat(64);
        for (domain, signer) in [(AI_DOMAIN, &servo_signer), (DOMAIN, &ai_signer)] {
            let signed = envelope(payload, domain, signer);
            assert_eq!(
                VerifiedDevelopmentServoMedia::verify(&signed, key.as_bytes(), &running_system, 7)
                    .err(),
                Some(BootCatalogError::InvalidSignature)
            );
        }
    }

    #[test]
    fn rejects_tampering_noncanonical_payloads_and_invalid_geometry() {
        let signer = SigningKey::from_bytes(&[84; 32]);
        let key = signer.verifying_key();
        let running_system = "c".repeat(64);
        let verify = |file: &[u8]| {
            VerifiedDevelopmentServoMedia::verify(file, key.as_bytes(), &running_system, 7).err()
        };
        let mut tampered = envelope(canonical(&record()).as_bytes(), DOMAIN, &signer);
        tampered[0] ^= 1;
        assert_eq!(verify(&tampered), Some(BootCatalogError::InvalidSignature));
        for (path, value) in [
            ("/verity/tree_blocks", json!(581)),
            ("/image/size_bytes", json!(304373761)),
            ("/worker/size_bytes", json!(301989889)),
            ("/worker/sha256", json!("invalid")),
            ("/schema", json!("nagi-development-model-media-v1")),
        ] {
            let mut invalid = record();
            *invalid.pointer_mut(path).unwrap() = value;
            let signed = envelope(canonical(&invalid).as_bytes(), DOMAIN, &signer);
            assert_eq!(verify(&signed), Some(BootCatalogError::InvalidRecord));
        }
        let noncanonical = envelope(record().to_string().as_bytes(), DOMAIN, &signer);
        assert_eq!(verify(&noncanonical), Some(BootCatalogError::InvalidRecord));
    }
}
