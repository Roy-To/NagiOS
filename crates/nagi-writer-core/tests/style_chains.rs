use nagi_writer_core::{
    Document, DocumentId, Error, Formatting, Limits, ObjectId, RevisionId, Style,
};
use std::hint::black_box;
use std::time::Instant;

fn document() -> Document {
    Document::new(DocumentId(ObjectId(1)), RevisionId(1), String::new()).unwrap()
}

fn inherited(parent: Option<String>) -> Style {
    Style {
        parent,
        formatting: Formatting::default(),
    }
}

#[test]
fn validation_agrees_with_individual_resolution_for_small_style_graphs() {
    // Four definitions. Each parent is one of the four, absent or undefined.
    let parents = [
        Some("A"),
        Some("B"),
        Some("C"),
        Some("D"),
        None,
        Some("missing"),
    ];
    let mut doc = document();
    doc.styles.clear();
    for pattern in 0..parents.len().pow(4) {
        let mut remaining = pattern;
        for name in ["A", "B", "C", "D"] {
            let parent = parents[remaining % parents.len()];
            doc.styles
                .insert(name.into(), inherited(parent.map(String::from)));
            remaining /= parents.len();
        }
        let expected = doc
            .styles
            .keys()
            .try_for_each(|name| doc.effective_style(name).map(drop));
        assert_eq!(
            doc.validate(Limits::default()),
            expected,
            "{:?}",
            doc.styles
        );
    }
}

fn styles(count: usize, deep: bool) -> Document {
    let mut doc = document();
    let mut parent = String::from("Body");
    for i in (0..count).rev() {
        let name = format!("Custom{i:04}");
        doc.styles
            .insert(name.clone(), inherited(Some(parent.clone())));
        if deep {
            parent = name;
        }
    }
    doc
}

#[test]
fn deep_shared_ancestry_is_rechecked_after_mutation() {
    let mut doc = styles(512, true);
    doc.styles
        .insert("Sibling".into(), inherited(Some("Custom0256".into())));
    let limits = Limits::default();
    assert_eq!(doc.validate(limits), Ok(()));
    doc.styles.get_mut("Custom0511").unwrap().parent = Some("Custom0256".into());
    assert_eq!(doc.validate(limits), Err(Error::StyleCycle));
    doc.styles.get_mut("Custom0511").unwrap().parent = Some("missing".into());
    assert_eq!(doc.validate(limits), Err(Error::InvalidStyle));
    doc.styles.get_mut("Custom0511").unwrap().parent = None;
    assert_eq!(doc.validate(limits), Ok(()));
}

#[test]
#[ignore = "opt-in host timing for release builds"]
fn measure_style_validation() {
    for count in [512, 1024] {
        for deep in [false, true] {
            let doc = styles(count, deep);
            let limits = Limits::default();
            doc.validate(limits).unwrap();
            let mut samples = Vec::new();
            for _ in 0..11 {
                let start = Instant::now();
                let result = black_box(&doc).validate(limits);
                samples.push(start.elapsed());
                result.unwrap();
            }
            samples.sort_unstable();
            println!(
                "styles={count} deep={deep} median_ns={}",
                samples[samples.len() / 2].as_nanos()
            );
        }
    }
}
