//! Localization and text-layout adapter boundary.

use crate::layout::LogicalSize;
use crate::tokens::TypeRole;
use core::ops::Range;

/// Stable English-based localization key; displayed text is never used as identity.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct MessageKey(&'static str);

impl MessageKey {
    pub const fn new(key: &'static str) -> Self {
        Self(key)
    }

    pub const fn as_str(self) -> &'static str {
        self.0
    }
}

/// Text returned by an injected localization service for a stable message key.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ResolvedText<'a> {
    pub key: MessageKey,
    pub value: &'a str,
}

impl<'a> ResolvedText<'a> {
    pub const fn new(key: MessageKey, value: &'a str) -> Self {
        Self { key, value }
    }
}

/// Apps adapt the shared localization service through this small interface.
pub trait TextResolver {
    type Error;

    fn resolve(&self, key: MessageKey) -> Result<&str, Self::Error>;
}

pub fn resolve_text<R: TextResolver>(
    resolver: &R,
    key: MessageKey,
) -> Result<ResolvedText<'_>, R::Error> {
    resolver
        .resolve(key)
        .map(|value| ResolvedText { key, value })
}

/// Keep the longest UTF-8 prefix that fits a pixel budget. The renderer supplies
/// the nonnegative advance of each glyph.
pub fn fit_prefix_by_advance(value: &str, mut width: i32, advance: impl Fn(char) -> i32) -> &str {
    for (offset, character) in value.char_indices() {
        let next = advance(character);
        if next > width {
            return &value[..offset];
        }
        width -= next;
    }
    value
}

/// Keep the longest UTF-8 suffix that fits, using the same advances as drawing.
pub fn fit_suffix_by_advance(value: &str, mut width: i32, advance: impl Fn(char) -> i32) -> &str {
    for (offset, character) in value.char_indices().rev() {
        let next = advance(character);
        if next > width {
            return &value[offset + character.len_utf8()..];
        }
        width -= next;
    }
    value
}

/// Choose the visible portion of a one-line editor using its glyph advances.
/// Return the bounded UTF-8 caret and range, giving the next glyph room if it
/// can fit. A caret inside a UTF-8 sequence moves to the preceding boundary.
pub fn caret_window_by_advance(
    text: &str,
    caret: usize,
    width: i32,
    advance: impl Fn(char) -> i32,
) -> (usize, Range<usize>) {
    let mut caret = caret.min(text.len());
    while !text.is_char_boundary(caret) {
        caret -= 1;
    }
    let (before, after) = text.split_at(caret);
    let next_advance = after.chars().next().map_or(0, &advance);
    let ahead = if next_advance <= width {
        after
            .chars()
            .map(&advance)
            .sum::<i32>()
            .min(width / 3)
            .max(next_advance)
    } else {
        0
    };
    let before = fit_suffix_by_advance(before, width - ahead, &advance);
    let room = width - before.chars().map(&advance).sum::<i32>();
    let after = fit_prefix_by_advance(after, room, advance);
    (caret, caret - before.len()..caret + after.len())
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum TextWrap {
    None,
    AtAvailableLineBreaks,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum TextOverflow {
    Clip,
    Ellipsis,
    Reject,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct TextConstraints {
    pub max_width: u16,
    pub max_lines: u16,
    pub wrap: TextWrap,
    pub overflow: TextOverflow,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct TextLayoutMetrics {
    pub line_count: u16,
    pub max_line_width: u16,
    pub truncated: bool,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct TextSizeConstraints {
    pub min_width: u16,
    pub max_width: u16,
    pub min_height: u16,
    pub max_height: u16,
}

impl TextSizeConstraints {
    pub const fn new(min_width: u16, max_width: u16, min_height: u16, max_height: u16) -> Self {
        Self {
            min_width,
            max_width,
            min_height,
            max_height,
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum TextSizeError {
    InvalidWidthRange,
    InvalidHeightRange,
    ContentExceedsMaximum,
}

/// Resolve a box size from metrics for the actual selected locale. The caller
/// can reflow or report overflow rather than clipping text to a maximum.
pub const fn resolve_text_size(
    metrics: TextLayoutMetrics,
    line_height_px: u8,
    constraints: TextSizeConstraints,
) -> Result<LogicalSize, TextSizeError> {
    if constraints.min_width > constraints.max_width {
        return Err(TextSizeError::InvalidWidthRange);
    }
    if constraints.min_height > constraints.max_height {
        return Err(TextSizeError::InvalidHeightRange);
    }
    let measured_height = metrics.line_count as u32 * line_height_px as u32;
    if metrics.max_line_width > constraints.max_width
        || measured_height > constraints.max_height as u32
        || measured_height > u16::MAX as u32
    {
        return Err(TextSizeError::ContentExceedsMaximum);
    }
    Ok(LogicalSize {
        width: if metrics.max_line_width < constraints.min_width {
            constraints.min_width
        } else {
            metrics.max_line_width
        },
        height: if measured_height < constraints.min_height as u32 {
            constraints.min_height
        } else {
            measured_height as u16
        },
    })
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum TextLayoutError {
    ZeroWidth,
    ZeroLines,
    AdapterExceededConstraints,
    TruncationRejected,
}

/// Renderer/font adapter shapes the resolved locale and applies the requested policy.
pub trait TextLayoutAdapter {
    fn layout(&self, text: &str, role: TypeRole, constraints: TextConstraints)
        -> TextLayoutMetrics;
}

/// Layout always receives resolved locale text, never a key or English surrogate.
pub fn layout_resolved_text<A: TextLayoutAdapter>(
    adapter: &A,
    text: ResolvedText<'_>,
    role: TypeRole,
    constraints: TextConstraints,
) -> Result<TextLayoutMetrics, TextLayoutError> {
    if constraints.max_width == 0 {
        return Err(TextLayoutError::ZeroWidth);
    }
    if constraints.max_lines == 0 {
        return Err(TextLayoutError::ZeroLines);
    }
    let metrics = adapter.layout(text.value, role, constraints);
    if metrics.line_count > constraints.max_lines || metrics.max_line_width > constraints.max_width
    {
        return Err(TextLayoutError::AdapterExceededConstraints);
    }
    if metrics.truncated && constraints.overflow == TextOverflow::Reject {
        return Err(TextLayoutError::TruncationRejected);
    }
    Ok(metrics)
}

#[cfg(test)]
mod tests {

    #[test]
    fn pixel_budget_keeps_utf8_boundaries_and_the_actual_glyph_advances() {
        let advance = |c: char| if c.is_ascii() { 7 } else { 10 };
        let sample = "a日b本";
        for (width, prefix, suffix) in [
            (-1, "", ""),
            (0, "", ""),
            (6, "", ""),
            (7, "a", ""),
            (16, "a", "本"),
            (17, "a日", "b本"),
            (24, "a日b", "b本"),
            (27, "a日b", "日b本"),
            (34, sample, sample),
        ] {
            assert_eq!(super::fit_prefix_by_advance(sample, width, advance), prefix);
            assert_eq!(super::fit_suffix_by_advance(sample, width, advance), suffix);
        }
        assert_eq!(super::fit_suffix_by_advance("", 30, advance), "");
    }
    use super::*;
    use core::cell::Cell;

    struct CharacterCellLayout;

    impl TextLayoutAdapter for CharacterCellLayout {
        fn layout(
            &self,
            text: &str,
            _role: TypeRole,
            constraints: TextConstraints,
        ) -> TextLayoutMetrics {
            let line_count = if constraints.wrap == TextWrap::None {
                1
            } else {
                let cells_per_line = usize::from(constraints.max_width / 8).max(1);
                let chars = text.chars().count();
                chars.div_ceil(cells_per_line).max(1)
            };
            let line_count = line_count.min(usize::from(constraints.max_lines));
            TextLayoutMetrics {
                line_count: line_count as u16,
                max_line_width: constraints.max_width.min(40),
                truncated: text.chars().count() > line_count * 5,
            }
        }
    }

    struct JapaneseResolver;

    impl TextResolver for JapaneseResolver {
        type Error = ();

        fn resolve(&self, key: MessageKey) -> Result<&str, Self::Error> {
            match key.as_str() {
                "settings.display.title" => Ok("画面とアクセシビリティの設定"),
                _ => Err(()),
            }
        }
    }

    #[derive(Clone, Copy, Debug, Eq, PartialEq)]
    enum FixtureError {
        Missing,
    }

    struct TypedJapaneseResolver;

    impl TextResolver for TypedJapaneseResolver {
        type Error = FixtureError;

        fn resolve(&self, key: MessageKey) -> Result<&str, Self::Error> {
            match key.as_str() {
                "settings.display.title" => Ok("画面とアクセシビリティの設定"),
                _ => Err(FixtureError::Missing),
            }
        }
    }

    struct LocaleWidthLayout;

    impl TextLayoutAdapter for LocaleWidthLayout {
        fn layout(
            &self,
            text: &str,
            _role: TypeRole,
            constraints: TextConstraints,
        ) -> TextLayoutMetrics {
            let cells = text
                .chars()
                .map(|character| if character.is_ascii() { 1 } else { 2 })
                .sum::<usize>();
            let cells_per_line = usize::from(constraints.max_width / 8).max(1);
            let line_count = cells.div_ceil(cells_per_line).max(1);
            TextLayoutMetrics {
                line_count: line_count as u16,
                max_line_width: constraints.max_width.min((cells_per_line * 8) as u16),
                truncated: line_count > usize::from(constraints.max_lines),
            }
        }
    }

    struct TruncatingLayout;

    impl TextLayoutAdapter for TruncatingLayout {
        fn layout(
            &self,
            _text: &str,
            _role: TypeRole,
            constraints: TextConstraints,
        ) -> TextLayoutMetrics {
            TextLayoutMetrics {
                line_count: 1,
                max_line_width: constraints.max_width,
                truncated: true,
            }
        }
    }

    struct FixedMetricsLayout(TextLayoutMetrics);

    impl TextLayoutAdapter for FixedMetricsLayout {
        fn layout(
            &self,
            _text: &str,
            _role: TypeRole,
            _constraints: TextConstraints,
        ) -> TextLayoutMetrics {
            self.0
        }
    }

    #[test]
    fn localization_injects_japanese_text_before_measured_layout() {
        let key = MessageKey::new("settings.display.title");
        let resolved = resolve_text(&JapaneseResolver, key).unwrap();
        assert_eq!(resolved.key, key);
        assert!(resolved.value.contains("日本語") || resolved.value.contains('設'));
        let metrics = layout_resolved_text(
            &CharacterCellLayout,
            resolved,
            TypeRole::Body,
            TextConstraints {
                max_width: 40,
                max_lines: 3,
                wrap: TextWrap::AtAvailableLineBreaks,
                overflow: TextOverflow::Ellipsis,
            },
        )
        .unwrap();
        assert_eq!(metrics.line_count, 3);
        assert!(!metrics.truncated);
    }

    #[test]
    fn resolve_text_preserves_key_and_value_and_propagates_typed_errors() {
        let key = MessageKey::new("settings.display.title");
        let resolved = resolve_text(&TypedJapaneseResolver, key).unwrap();
        assert_eq!(resolved.key, key);
        assert_eq!(resolved.value, "画面とアクセシビリティの設定");

        let missing = MessageKey::new("settings.display.brightness");
        assert_eq!(
            resolve_text(&TypedJapaneseResolver, missing).unwrap_err(),
            FixtureError::Missing
        );
    }

    #[test]
    fn layout_rejects_invalid_constraints_and_adapter_overflow() {
        let resolved = ResolvedText::new(MessageKey::new("common.title"), "Nagi");
        let no_width = TextConstraints {
            max_width: 0,
            max_lines: 1,
            wrap: TextWrap::None,
            overflow: TextOverflow::Clip,
        };
        assert_eq!(
            layout_resolved_text(&CharacterCellLayout, resolved, TypeRole::Body, no_width),
            Err(TextLayoutError::ZeroWidth)
        );
        assert_eq!(
            layout_resolved_text(
                &CharacterCellLayout,
                resolved,
                TypeRole::Body,
                TextConstraints {
                    max_width: 40,
                    max_lines: 0,
                    wrap: TextWrap::None,
                    overflow: TextOverflow::Clip,
                }
            ),
            Err(TextLayoutError::ZeroLines)
        );
    }

    #[test]
    fn english_and_japanese_layout_use_resolved_text_and_bounded_sizes() {
        let constraints = TextConstraints {
            max_width: 64,
            max_lines: 4,
            wrap: TextWrap::AtAvailableLineBreaks,
            overflow: TextOverflow::Reject,
        };
        let english = layout_resolved_text(
            &LocaleWidthLayout,
            ResolvedText::new(MessageKey::new("display.title"), "Change display settings"),
            TypeRole::Body,
            constraints,
        )
        .unwrap();
        let japanese = layout_resolved_text(
            &LocaleWidthLayout,
            ResolvedText::new(MessageKey::new("display.title"), "設定の表示を調整"),
            TypeRole::Body,
            constraints,
        )
        .unwrap();
        assert!(english.line_count > japanese.line_count);

        let limits = TextSizeConstraints::new(80, 120, 40, 100);
        let english_size = resolve_text_size(english, 22, limits).unwrap();
        let japanese_size = resolve_text_size(japanese, 22, limits).unwrap();
        assert_eq!(english_size.width, 80);
        assert_eq!(japanese_size.width, 80);
        assert_eq!(english_size.height, english.line_count * 22);
        assert_eq!(japanese_size.height, japanese.line_count * 22);
    }

    #[test]
    fn resolved_text_boundary_accepts_exact_cells_and_rejects_one_cell_over() {
        let constraints = TextConstraints {
            max_width: 64,
            max_lines: 2,
            wrap: TextWrap::AtAvailableLineBreaks,
            overflow: TextOverflow::Reject,
        };

        // Exactly fills the 8-cells-per-line grid for both locales without
        // deriving display width from byte length.
        let english_exact = ResolvedText::new(MessageKey::new("display.title"), "abcdefghijklmnop");
        let japanese_exact =
            ResolvedText::new(MessageKey::new("display.title"), "日本語日本語日本");
        let english_metrics = layout_resolved_text(
            &LocaleWidthLayout,
            english_exact,
            TypeRole::Body,
            constraints,
        )
        .unwrap();
        let japanese_metrics = layout_resolved_text(
            &LocaleWidthLayout,
            japanese_exact,
            TypeRole::Body,
            constraints,
        )
        .unwrap();
        assert_eq!(english_metrics.line_count, 2);
        assert_eq!(english_metrics.max_line_width, 64);
        assert_eq!(japanese_metrics, english_metrics);

        // One additional ASCII cell (English) or one additional kana character
        // (Japanese) over the same grid is a typed rejection, not truncation.
        let english_over = ResolvedText::new(MessageKey::new("display.title"), "abcdefghijklmnopq");
        let japanese_over =
            ResolvedText::new(MessageKey::new("display.title"), "日本語日本語日本語");
        assert_eq!(
            layout_resolved_text(
                &LocaleWidthLayout,
                english_over,
                TypeRole::Body,
                constraints
            ),
            Err(TextLayoutError::AdapterExceededConstraints)
        );
        assert_eq!(
            layout_resolved_text(
                &LocaleWidthLayout,
                japanese_over,
                TypeRole::Body,
                constraints
            ),
            Err(TextLayoutError::AdapterExceededConstraints)
        );
    }

    #[test]
    fn adapter_constraint_boundary_rejects_one_over_without_truncation() {
        let text = ResolvedText::new(MessageKey::new("common.title"), "Nagi");
        let constraints = TextConstraints {
            max_width: 80,
            max_lines: 3,
            wrap: TextWrap::None,
            overflow: TextOverflow::Clip,
        };

        // Exactly at both limits succeeds even when the adapter does not set
        // the truncation flag.
        let exact = TextLayoutMetrics {
            line_count: 3,
            max_line_width: 80,
            truncated: false,
        };
        assert_eq!(
            layout_resolved_text(
                &FixedMetricsLayout(exact),
                text,
                TypeRole::Body,
                constraints
            ),
            Ok(exact)
        );

        // Width alone one cell over the maximum is a typed rejection.
        let wide = TextLayoutMetrics {
            line_count: 3,
            max_line_width: 81,
            truncated: false,
        };
        assert_eq!(
            layout_resolved_text(&FixedMetricsLayout(wide), text, TypeRole::Body, constraints),
            Err(TextLayoutError::AdapterExceededConstraints)
        );

        // Line count alone one line over the maximum is a typed rejection.
        let tall = TextLayoutMetrics {
            line_count: 4,
            max_line_width: 80,
            truncated: false,
        };
        assert_eq!(
            layout_resolved_text(&FixedMetricsLayout(tall), text, TypeRole::Body, constraints),
            Err(TextLayoutError::AdapterExceededConstraints)
        );
    }

    #[test]
    fn reject_overflow_refuses_truncated_critical_text() {
        let text = ResolvedText::new(MessageKey::new("permission.denied"), "Access denied");
        assert_eq!(
            layout_resolved_text(
                &TruncatingLayout,
                text,
                TypeRole::Body,
                TextConstraints {
                    max_width: 80,
                    max_lines: 1,
                    wrap: TextWrap::None,
                    overflow: TextOverflow::Reject,
                }
            ),
            Err(TextLayoutError::TruncationRejected)
        );
    }

    #[test]
    fn explicit_overflow_policy_preserves_clip_and_ellipsis_metrics_and_rejects() {
        let text = ResolvedText::new(MessageKey::new("common.title"), "Nagi");
        let constraints = TextConstraints {
            max_width: 80,
            max_lines: 3,
            wrap: TextWrap::None,
            overflow: TextOverflow::Clip,
        };
        // Synthetic adapter metrics stay inside the same limits, but the
        // adapter still reports truncation. Clip and Ellipsis must keep the
        // metrics and the truncation flag untouched.
        let truncated_in_bounds = TextLayoutMetrics {
            line_count: 1,
            max_line_width: 40,
            truncated: true,
        };
        assert_eq!(
            layout_resolved_text(
                &FixedMetricsLayout(truncated_in_bounds),
                text,
                TypeRole::Body,
                constraints,
            ),
            Ok(truncated_in_bounds)
        );
        assert_eq!(
            layout_resolved_text(
                &FixedMetricsLayout(truncated_in_bounds),
                text,
                TypeRole::Body,
                TextConstraints {
                    overflow: TextOverflow::Ellipsis,
                    ..constraints
                },
            ),
            Ok(truncated_in_bounds)
        );

        // Reject is the only policy that turns the same in-bounds truncated
        // metrics into a typed error.
        assert_eq!(
            layout_resolved_text(
                &FixedMetricsLayout(truncated_in_bounds),
                text,
                TypeRole::Body,
                TextConstraints {
                    overflow: TextOverflow::Reject,
                    ..constraints
                },
            ),
            Err(TextLayoutError::TruncationRejected)
        );
    }

    #[test]
    fn localized_size_constraints_reject_invalid_ranges_and_overflow() {
        let metrics = TextLayoutMetrics {
            line_count: 2,
            max_line_width: 96,
            truncated: false,
        };
        assert_eq!(
            resolve_text_size(metrics, 22, TextSizeConstraints::new(120, 160, 40, 60)),
            Ok(crate::layout::LogicalSize {
                width: 120,
                height: 44
            })
        );
        assert_eq!(
            resolve_text_size(metrics, 22, TextSizeConstraints::new(161, 160, 40, 60)),
            Err(TextSizeError::InvalidWidthRange)
        );
        assert_eq!(
            resolve_text_size(metrics, 22, TextSizeConstraints::new(0, 160, 61, 60)),
            Err(TextSizeError::InvalidHeightRange)
        );
        assert_eq!(
            resolve_text_size(metrics, 22, TextSizeConstraints::new(0, 80, 40, 60)),
            Err(TextSizeError::ContentExceedsMaximum)
        );
    }

    #[test]
    fn resolve_text_size_enforces_u16_height_maximum_without_truncation() {
        // 257 lines at 255 px is exactly u16::MAX (65,535) and must resolve to
        // the maximum. One more line must be rejected rather than rounded or
        // truncated back into a success. Width is pinned to a valid range.
        let width_fixed = TextSizeConstraints::new(0, 40, 0, u16::MAX);

        let at_maximum = TextLayoutMetrics {
            line_count: 257,
            max_line_width: 40,
            truncated: false,
        };
        assert_eq!(
            resolve_text_size(at_maximum, 255, width_fixed),
            Ok(crate::layout::LogicalSize {
                width: 40,
                height: u16::MAX,
            })
        );

        let over_maximum = TextLayoutMetrics {
            line_count: 258,
            max_line_width: 40,
            truncated: false,
        };
        assert_eq!(
            resolve_text_size(over_maximum, 255, width_fixed),
            Err(TextSizeError::ContentExceedsMaximum)
        );
    }

    #[test]
    fn resolve_text_size_applies_height_minimum_and_restores_measured_height() {
        // A synthetic 96 px × 2-line result (line height 22) measures 44 px
        // tall. The 48 px height minimum is the only active floor: the 96 px
        // width already satisfies the 80 px minimum, so width stays at 96.
        let constraints = TextSizeConstraints::new(80, 96, 48, 66);
        let two_lines = TextLayoutMetrics {
            line_count: 2,
            max_line_width: 96,
            truncated: false,
        };
        assert_eq!(
            resolve_text_size(two_lines, 22, constraints),
            Ok(crate::layout::LogicalSize {
                width: 96,
                height: 48
            })
        );

        // With a third line the measured height rises to 66 px, so the
        // minimum is no longer applied and the measured height is restored.
        let three_lines = TextLayoutMetrics {
            line_count: 3,
            max_line_width: 96,
            truncated: false,
        };
        assert_eq!(
            resolve_text_size(three_lines, 22, constraints),
            Ok(crate::layout::LogicalSize {
                width: 96,
                height: 66
            })
        );
    }

    const SETTINGS_DISPLAY_TITLE_JA: &str = "画面とアクセシビリティの設定";

    struct RecordingLayout {
        role: Cell<TypeRole>,
        constraints: Cell<TextConstraints>,
        received_translated_text: Cell<bool>,
        received_key_text: Cell<bool>,
    }

    impl RecordingLayout {
        fn new() -> Self {
            Self {
                role: Cell::new(TypeRole::Caption),
                constraints: Cell::new(TextConstraints {
                    max_width: 0,
                    max_lines: 0,
                    wrap: TextWrap::None,
                    overflow: TextOverflow::Clip,
                }),
                received_translated_text: Cell::new(false),
                received_key_text: Cell::new(false),
            }
        }
    }

    impl TextLayoutAdapter for RecordingLayout {
        fn layout(
            &self,
            text: &str,
            role: TypeRole,
            constraints: TextConstraints,
        ) -> TextLayoutMetrics {
            self.role.set(role);
            self.constraints.set(constraints);
            self.received_translated_text
                .set(text == SETTINGS_DISPLAY_TITLE_JA);
            self.received_key_text.set(text == "settings.display.title");
            TextLayoutMetrics {
                line_count: 2,
                max_line_width: 96,
                truncated: false,
            }
        }
    }

    #[test]
    fn localization_aware_layout_passes_translation_and_policy_to_adapter() {
        let key = MessageKey::new("settings.display.title");
        let resolved = resolve_text(&JapaneseResolver, key).unwrap();
        assert_eq!(resolved.key, key);
        assert_eq!(resolved.value, SETTINGS_DISPLAY_TITLE_JA);

        let adapter = RecordingLayout::new();
        let constraints = TextConstraints {
            max_width: 96,
            max_lines: 3,
            wrap: TextWrap::AtAvailableLineBreaks,
            overflow: TextOverflow::Ellipsis,
        };
        let metrics =
            layout_resolved_text(&adapter, resolved, TypeRole::Heading, constraints).unwrap();

        assert_eq!(
            metrics,
            TextLayoutMetrics {
                line_count: 2,
                max_line_width: 96,
                truncated: false,
            }
        );
        assert_eq!(adapter.role.get(), TypeRole::Heading);
        assert_eq!(adapter.constraints.get(), constraints);
        assert!(adapter.received_translated_text.get());
        assert!(!adapter.received_key_text.get());
    }

    struct CallCountingLayout {
        calls: Cell<u32>,
    }

    impl CallCountingLayout {
        fn new() -> Self {
            Self {
                calls: Cell::new(0),
            }
        }
    }

    impl TextLayoutAdapter for CallCountingLayout {
        fn layout(
            &self,
            _text: &str,
            _role: TypeRole,
            _constraints: TextConstraints,
        ) -> TextLayoutMetrics {
            self.calls.set(self.calls.get() + 1);
            TextLayoutMetrics {
                line_count: 2,
                max_line_width: 96,
                truncated: false,
            }
        }
    }

    #[test]
    fn layout_skips_adapter_for_zero_constraints_and_calls_once_when_valid() {
        let text = ResolvedText::new(MessageKey::new("common.title"), "Nagi");

        let no_width = TextConstraints {
            max_width: 0,
            max_lines: 1,
            wrap: TextWrap::None,
            overflow: TextOverflow::Clip,
        };
        let adapter = CallCountingLayout::new();
        assert_eq!(
            layout_resolved_text(&adapter, text, TypeRole::Body, no_width),
            Err(TextLayoutError::ZeroWidth)
        );
        assert_eq!(adapter.calls.get(), 0);

        let no_lines = TextConstraints {
            max_width: 40,
            max_lines: 0,
            wrap: TextWrap::None,
            overflow: TextOverflow::Clip,
        };
        let adapter = CallCountingLayout::new();
        assert_eq!(
            layout_resolved_text(&adapter, text, TypeRole::Body, no_lines),
            Err(TextLayoutError::ZeroLines)
        );
        assert_eq!(adapter.calls.get(), 0);

        let valid = TextConstraints {
            max_width: 96,
            max_lines: 3,
            wrap: TextWrap::None,
            overflow: TextOverflow::Clip,
        };
        let adapter = CallCountingLayout::new();
        let metrics = layout_resolved_text(&adapter, text, TypeRole::Body, valid).unwrap();
        assert_eq!(
            metrics,
            TextLayoutMetrics {
                line_count: 2,
                max_line_width: 96,
                truncated: false,
            }
        );
        assert_eq!(adapter.calls.get(), 1);
    }
}
