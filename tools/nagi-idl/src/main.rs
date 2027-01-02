use std::env;
use std::fs;
use std::path::{Path, PathBuf};

// This generator ships fixed bindings for application@1. Keep the accepted
// declaration independent of the source input so ABI drift fails generation.
const APPLICATION_V1_IDL: &str = r#"
service application@1 {
    fn application_open(app_id: u64, session_id: u64) -> Application;
    fn application_surface(application: Application, context: PresentationContext) -> Surface;
}

enum PresentationClass { Compact = 0, Medium = 1, Expanded = 2 }
struct PresentationContext {
    logical_width: u16;
    logical_height: u16;
    dpi: u16;
    touch: bool;
    keyboard: bool;
    pointer: bool;
    class_id: PresentationClass;
}
"#;

const RUST_BINDINGS: &str = r#"// Generated from idl/application.nidl; do not edit by hand.
pub const APPLICATION_SERVICE_NAME: &str = "application";
pub const APPLICATION_SERVICE_VERSION: u16 = 1;
pub const APPLICATION_OPEN_OPERATION: u16 = 1;
pub const APPLICATION_SURFACE_OPERATION: u16 = 2;
"#;

const C_HEADER: &str = r#"/* Generated from idl/application.nidl; do not edit by hand. */
#ifndef NAGI_SDK_H
#define NAGI_SDK_H

#include <stdint.h>

#define NAGI_APPLICATION_SERVICE_VERSION 1u

typedef struct { uint64_t value; } nagi_app_id_t;
typedef struct { uint64_t value; } nagi_app_session_id_t;
typedef struct { uint64_t value; } nagi_surface_id_t;
typedef struct { uint64_t value; } nagi_node_id_t;

typedef enum {
    NAGI_PRESENTATION_COMPACT = 0,
    NAGI_PRESENTATION_MEDIUM = 1,
    NAGI_PRESENTATION_EXPANDED = 2
} nagi_presentation_class_t;

typedef struct {
    uint16_t logical_width;
    uint16_t logical_height;
    uint16_t dpi;
    uint8_t touch;
    uint8_t keyboard;
    uint8_t pointer;
    nagi_presentation_class_t class_id;
} nagi_presentation_context_t;

typedef struct {
    nagi_app_id_t app_id;
    nagi_app_session_id_t session_id;
} nagi_application_t;

nagi_application_t nagi_application_open(nagi_app_id_t app_id, nagi_app_session_id_t session_id);
int nagi_application_surface(const nagi_application_t *application,
                             nagi_presentation_context_t context,
                             nagi_surface_id_t *surface_id,
                             nagi_node_id_t *node_id);

#endif
"#;

const C_SOURCE: &str = r#"/* Generated from idl/application.nidl; do not edit by hand. */
#include "nagi_sdk.h"

nagi_application_t nagi_application_open(nagi_app_id_t app_id,
                                         nagi_app_session_id_t session_id) {
    nagi_application_t application = { app_id, session_id };
    return application;
}

int nagi_application_surface(const nagi_application_t *application,
                             nagi_presentation_context_t context,
                             nagi_surface_id_t *surface_id,
                             nagi_node_id_t *node_id) {
    if (application == 0 || surface_id == 0 || node_id == 0 ||
        context.logical_width == 0 || context.logical_height == 0) {
        return -1;
    }
    switch (context.class_id) {
    case NAGI_PRESENTATION_COMPACT:
    case NAGI_PRESENTATION_MEDIUM:
    case NAGI_PRESENTATION_EXPANDED:
        break;
    default:
        return -1;
    }
    surface_id->value = application->session_id.value;
    node_id->value = 1;
    return 0;
}
"#;

fn main() {
    let mut args = env::args().skip(1);
    match args.next().as_deref() {
        Some("generate") => {
            let source = PathBuf::from(args.next().unwrap_or_else(|| usage("missing IDL path")));
            let output = PathBuf::from(
                args.next()
                    .unwrap_or_else(|| usage("missing output directory")),
            );
            if args.next().is_some() {
                usage("too many arguments");
            }
            generate(&source, &output);
            println!("PASS nagi-idl generate: {}", output.display());
        }
        _ => usage("usage: nagi-idl generate <idl> <output-directory>"),
    }
}

fn generate(source: &Path, output: &Path) {
    let text = fs::read_to_string(source).unwrap_or_else(|error| panic!("read IDL: {error}"));
    if !declaration_tokens(&text).eq(declaration_tokens(APPLICATION_V1_IDL)) {
        usage("IDL differs from the frozen application@1 declaration; version the change and update the bindings");
    }

    fs::create_dir_all(output.join("rust")).expect("create Rust output directory");
    fs::create_dir_all(output.join("c")).expect("create C output directory");
    fs::write(output.join("rust").join("application.rs"), RUST_BINDINGS)
        .expect("write Rust bindings");
    fs::write(output.join("c").join("nagi_sdk.h"), C_HEADER).expect("write C header");
    fs::write(output.join("c").join("nagi_sdk.c"), C_SOURCE).expect("write C source");
}

fn usage(message: &str) -> ! {
    eprintln!("{message}");
    std::process::exit(2);
}

fn declaration_tokens(text: &str) -> impl Iterator<Item = &str> {
    const PUNCTUATION: [char; 8] = ['{', '}', '(', ')', ',', ':', ';', '='];
    text.lines().flat_map(|line| {
        let mut remaining = line.split_once("//").map_or(line, |(code, _)| code);
        std::iter::from_fn(move || {
            remaining = remaining.trim_ascii_start();
            if remaining.is_empty() {
                return None;
            }
            let end = match remaining
                .find(|ch: char| ch.is_ascii_whitespace() || PUNCTUATION.contains(&ch))
            {
                Some(0) => 1,
                Some(index) => index,
                None => remaining.len(),
            };
            let (token, rest) = remaining.split_at(end);
            remaining = rest;
            Some(token)
        })
    })
}

#[cfg(test)]
mod tests {
    use super::{declaration_tokens, APPLICATION_V1_IDL};

    const SOURCE_IDL: &str = include_str!("../../../idl/application.nidl");

    #[test]
    fn accepts_the_checked_in_declaration_and_ignores_comments_and_indentation() {
        let decorated = SOURCE_IDL
            .lines()
            .map(|line| format!("  {line} // example\r\n"))
            .collect::<String>();
        assert!(declaration_tokens(SOURCE_IDL).eq(declaration_tokens(APPLICATION_V1_IDL)));
        assert!(declaration_tokens(&decorated).eq(declaration_tokens(APPLICATION_V1_IDL)));
    }

    #[test]
    fn accepts_spacing_around_punctuation_without_changing_the_declaration() {
        let reformatted = SOURCE_IDL
            .replace("fn application_open(", "fn application_open ( ")
            .replace(": ", " : ")
            .replace(", ", " , ")
            .replace(" = ", "=")
            .replace(";", " ;");
        assert_ne!(reformatted, SOURCE_IDL);
        assert!(declaration_tokens(&reformatted).eq(declaration_tokens(APPLICATION_V1_IDL)));
    }

    #[test]
    fn rejects_changes_that_the_fixed_bindings_do_not_encode() {
        for (previous, changed) in [
            ("application@1", "application@10"),
            ("app_id: u64", "app_id: u32"),
            ("app_id: u64", "app_id u64"),
            ("app_id: u64", "app _id: u64"),
            ("logical_width: u16", "logical_width: u32"),
            ("Expanded = 2", "Expanded = 3"),
            ("touch: bool;", "touch: bool;\n    extra: bool;"),
        ] {
            let modified = SOURCE_IDL.replace(previous, changed);
            assert_ne!(modified, SOURCE_IDL);
            assert!(!declaration_tokens(&modified).eq(declaration_tokens(APPLICATION_V1_IDL)));
        }
    }
}
