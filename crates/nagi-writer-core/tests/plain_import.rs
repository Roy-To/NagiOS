use nagi_history::activity::{ActorId, ActorKind};
use nagi_writer_core::{formats::*, *};
use std::time::Instant;

fn read(input: &str, limits: Limits) -> Result<ImportResult, Error> {
    let mut next = 1;
    import(
        Format::PlainText,
        input,
        DocumentId(ObjectId(1)),
        || {
            next += 1;
            Ok(ObjectId(next))
        },
        limits,
        Provenance {
            actor: Actor::new(ActorId(1), ActorKind::User),
            source: String::new(),
            time: 1,
        },
    )
}

#[test]
fn mixed_newlines_match_the_line_based_paragraph_contract() {
    // Enumerate 5,461 inputs, including leading/trailing runs and whitespace-only lines.
    let tokens = ["\r", "\n", "あ", " "];
    for len in 0..=6 {
        for mut code in 0..tokens.len().pow(len) {
            let mut input = String::new();
            for _ in 0..len {
                input.push_str(tokens[code % tokens.len()]);
                code /= tokens.len();
            }
            let normalized = input.replace("\r\n", "\n").replace('\r', "\n");
            let lines: Vec<_> = normalized.split('\n').collect();
            let expected: Vec<_> = lines
                .split(|line| line.is_empty())
                .filter(|group| !group.is_empty())
                .map(|group| group.join("\n"))
                .collect();

            let result = read(&input, Limits::default()).unwrap();
            let blocks = &result.document.sections[0].blocks;
            assert_eq!(blocks.len(), expected.len(), "{input:?}");
            for (block, text) in blocks.iter().zip(&expected) {
                assert!(
                    matches!(&block.kind, BlockKind::Paragraph(t) if t == text),
                    "{input:?}"
                );
            }
            let lossy = expected.join("\n\n") != normalized;
            assert_eq!(result.warnings.len(), usize::from(lossy), "{input:?}");
            if lossy {
                assert_eq!(
                    result.warnings[0],
                    UnsupportedWarning {
                        kind: WarningKind::StructuralLoss,
                        line: None,
                        object: None
                    }
                );
            }
        }
    }
}

#[test]
fn raw_input_and_paragraph_limits_still_apply() {
    let limits = Limits {
        max_bytes: 512,
        ..Limits::default()
    };
    assert_eq!(read(&"\r\n".repeat(257), limits), Err(Error::LimitExceeded));
    let limits = Limits {
        max_objects: 10,
        ..Limits::default()
    };
    assert!(read(&["a"; 8].join("\n\n"), limits).is_ok());
    assert_eq!(
        read(&["a"; 9].join("\n\n"), limits),
        Err(Error::LimitExceeded)
    );
}

#[test]
#[ignore = "opt-in host timing for release builds"]
fn measure_plain_import() {
    let limits = Limits {
        max_objects: 10_002,
        ..Limits::default()
    };
    for (case, input, paragraphs) in [
        ("single", "海".repeat(262_144), 1),
        ("lf", vec!["春の記録 Writer"; 10_000].join("\n\n"), 10_000),
        (
            "crlf",
            vec!["春の記録 Writer"; 10_000].join("\r\n\r\n"),
            10_000,
        ),
        ("blank", "\n".repeat(262_144), 0),
    ] {
        let mut samples = Vec::new();
        for i in 0..24 {
            let start = Instant::now();
            let result = read(&input, limits);
            let elapsed = start.elapsed();
            let imported = result.unwrap();
            assert_eq!(imported.document.sections[0].blocks.len(), paragraphs);
            assert_eq!(imported.warnings.len(), usize::from(paragraphs == 0));
            if i >= 3 {
                samples.push(elapsed);
            }
        }
        samples.sort_unstable();
        println!("{case} median_ns={}", samples[samples.len() / 2].as_nanos());
    }
}
