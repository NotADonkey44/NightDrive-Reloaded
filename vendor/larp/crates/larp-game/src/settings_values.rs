// SPDX-License-Identifier: GPL-3.0-or-later
/// One value offered: its text in the file and the menu, and the number
/// stored (as the field's kind; for one of the layer's own options, as the
/// target says).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Choice {
    pub text: &'static str,
    pub value: f64,
}

const fn c(text: &'static str, value: f64) -> Choice {
    Choice { text, value }
}

/// Texture detail as the menu and the launcher read it, in levels dropped.
pub const TEXTURE_DETAIL_CHOICES: &[Choice] = &[
    c("full", 0.0),
    c("1 level down", 1.0),
    c("2 levels down", 2.0),
];

/// The title's selectable texture bias values, -2 to 1 in steps of 0.1, also read by the launcher.
pub const TEXTURE_LEVEL_BIAS_CHOICES: &[Choice] = &[
    c("-2", -2.0),
    c("-1.9", -1.9),
    c("-1.8", -1.8),
    c("-1.7", -1.7),
    c("-1.6", -1.6),
    c("-1.5", -1.5),
    c("-1.4", -1.4),
    c("-1.3", -1.3),
    c("-1.2", -1.2),
    c("-1.1", -1.1),
    c("-1", -1.0),
    c("-0.9", -0.9),
    c("-0.8", -0.8),
    c("-0.7", -0.7),
    c("-0.6", -0.6),
    c("-0.5", -0.5),
    c("-0.4", -0.4),
    c("-0.3", -0.3),
    c("-0.2", -0.2),
    c("-0.1", -0.1),
    c("0", 0.0),
    c("0.1", 0.1),
    c("0.2", 0.2),
    c("0.3", 0.3),
    c("0.4", 0.4),
    c("0.5", 0.5),
    c("0.6", 0.6),
    c("0.7", 0.7),
    c("0.8", 0.8),
    c("0.9", 0.9),
    c("1", 1.0),
];

/// Text choices take precedence over a number within the title's tolerance.
/// A caller handles default and setting-specific text aliases separately.
pub fn choice_index(choices: &[Choice], named: &str, numeric: &str) -> Option<usize> {
    if let Some(i) = choices
        .iter()
        .position(|c| c.text.eq_ignore_ascii_case(named))
    {
        return Some(i);
    }
    let n = numeric.parse::<f64>().ok()?;
    choices.iter().position(|c| (c.value - n).abs() < 1e-4)
}
