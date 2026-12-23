//! The payslip preview PDF. Safe, bounded and in memory: it uses `krilla` directly with fonts
//! compiled in, has no markup parser and never reads a file or the network. Every formula,
//! the values it read and its result are printed, so the page shows how each figure arose.
use crate::calc::{Workings, money};
use backbone_core::actions::ActionError;
use krilla::Document;
use krilla::color::rgb;
use krilla::geom::Point;
use krilla::metadata::Metadata;
use krilla::num::NormalizedF32;
use krilla::page::PageSettings;
use krilla::paint::Fill;
use krilla::text::{Font, TextDirection};
use std::sync::OnceLock;

const PAGE_WIDTH: f32 = 595.28;
const PAGE_HEIGHT: f32 = 841.89;
const MARGIN_X: f32 = 48.0;
const TOP: f32 = 64.0;
const BOTTOM: f32 = 790.0;
const MAX_PAGES: usize = 20;
const MAX_BYTES: usize = 4 * 1024 * 1024;
/// Characters per line at the body size, with room to spare for the widest letters.
const WRAP: usize = 84;

/// One line of the page.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Line {
    pub text: String,
    pub bold: bool,
}

fn fonts() -> Result<&'static (Font, Font), ActionError> {
    static FONTS: OnceLock<Option<(Font, Font)>> = OnceLock::new();
    FONTS
        .get_or_init(|| {
            let mut iter = typst_assets::fonts();
            let regular = Font::new(iter.next()?.into(), 0)?;
            let bold = Font::new(iter.next()?.into(), 0)?;
            Some((regular, bold))
        })
        .as_ref()
        .ok_or(ActionError::Storage)
}

/// Drop control characters so font subsetting never rejects user text.
fn clean(text: &str) -> String {
    text.chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .filter(|c| !matches!(*c as u32, 0xFEFF | 0xFFFE | 0xE000..=0xF8FF))
        .collect()
}

fn wrap(text: &str, bold: bool, out: &mut Vec<Line>, indent: &str) {
    let mut line = String::from(indent);
    for word in clean(text).split_whitespace() {
        let word: Vec<char> = word.chars().collect();
        for chunk in word.chunks(WRAP - indent.len()) {
            let chunk: String = chunk.iter().collect();
            if line.chars().count() + chunk.chars().count() + 1 > WRAP && line.trim() != "" {
                out.push(Line {
                    text: std::mem::take(&mut line),
                    bold,
                });
                line.push_str(indent);
            }
            if line.trim() != "" {
                line.push(' ');
            }
            line.push_str(&chunk);
        }
    }
    out.push(Line { text: line, bold });
}

/// The words of one payslip, with its workings. Pure, so tests read them directly.
pub fn payslip_lines(
    company: &str,
    person: &str,
    period: &str,
    currency: &str,
    w: &Workings,
) -> Vec<Line> {
    let mut out = Vec::new();
    wrap(company, true, &mut out, "");
    wrap(&format!("Payslip preview for {period}"), true, &mut out, "");
    wrap(person, false, &mut out, "");
    wrap(
        &format!("Amounts are in {currency}. This is a preview, not a statutory document."),
        false,
        &mut out,
        "",
    );
    out.push(Line {
        text: String::new(),
        bold: false,
    });
    wrap(
        &format!("Monthly salary: {}", money(w.salary)),
        false,
        &mut out,
        "",
    );
    for (heading, deduction) in [("Earnings", false), ("Deductions", true)] {
        out.push(Line {
            text: String::new(),
            bold: false,
        });
        wrap(heading, true, &mut out, "");
        for step in w.steps.iter().filter(|s| s.deduction == deduction) {
            wrap(
                &format!("{}: {}", step.label, money(step.result)),
                false,
                &mut out,
                "",
            );
            wrap(
                &format!("Formula {}: {}", step.name, step.formula),
                false,
                &mut out,
                "    ",
            );
            let reads = if step.variables.is_empty() {
                "reads nothing".to_owned()
            } else {
                let vars: Vec<String> = step
                    .variables
                    .iter()
                    .map(|(n, v)| format!("{n} = {v}"))
                    .collect();
                format!("reads {}", vars.join(", "))
            };
            wrap(&reads, false, &mut out, "    ");
            wrap(
                &format!(
                    "result {} (whole minor units: {})",
                    money(step.result),
                    step.result
                ),
                false,
                &mut out,
                "    ",
            );
        }
    }
    out.push(Line {
        text: String::new(),
        bold: false,
    });
    wrap(
        &format!("Gross pay: {}", money(w.gross)),
        true,
        &mut out,
        "",
    );
    wrap(
        &format!("Total deductions: {}", money(w.deductions)),
        true,
        &mut out,
        "",
    );
    wrap(&format!("Net pay: {}", money(w.net)), true, &mut out, "");
    out
}

/// Render lines to a PDF, paginating at the page foot.
pub fn render(title: &str, lines: &[Line]) -> Result<Vec<u8>, ActionError> {
    let (regular, bold) = fonts()?;
    let mut doc = Document::new();
    doc.set_metadata(
        Metadata::new()
            .title(clean(title))
            .language("en-GB".to_owned()),
    );
    let ink = rgb::Color::new(20, 20, 20);
    let mut pages: Vec<Vec<(f32, &Line)>> = vec![Vec::new()];
    let mut y = TOP;
    for line in lines {
        if y > BOTTOM {
            if pages.len() >= MAX_PAGES {
                return Err(ActionError::TooLarge);
            }
            pages.push(Vec::new());
            y = TOP;
        }
        if let Some(page) = pages.last_mut() {
            page.push((y, line));
        }
        y += 15.0;
    }
    for ops in pages {
        let mut page = doc.start_page_with(
            PageSettings::from_wh(PAGE_WIDTH, PAGE_HEIGHT).ok_or(ActionError::Storage)?,
        );
        let mut surface = page.surface();
        surface.set_stroke(None);
        surface.set_fill(Some(Fill {
            paint: ink.into(),
            opacity: NormalizedF32::ONE,
            rule: Default::default(),
        }));
        for (y, line) in ops {
            if line.text.trim().is_empty() {
                continue;
            }
            surface.draw_text(
                Point::from_xy(MARGIN_X, y),
                if line.bold {
                    bold.clone()
                } else {
                    regular.clone()
                },
                if line.bold { 11.0 } else { 10.0 },
                &line.text,
                false,
                TextDirection::Auto,
            );
        }
        surface.finish();
        page.finish();
    }
    let bytes = doc.finish().map_err(|_| ActionError::Storage)?;
    if bytes.len() > MAX_BYTES {
        return Err(ActionError::TooLarge);
    }
    Ok(bytes)
}
