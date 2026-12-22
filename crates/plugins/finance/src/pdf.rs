//! Branded invoice and credit note PDFs, drawn in memory.
//!
//! Uses `krilla` with the fonts that `typst-assets` embeds at compile time. There is no
//! markup parser, no resource lookup and no file or network access. Pages and bytes are
//! capped. The brand name and accent colour come from the caller (the brand kit and the
//! company's overrides); nothing about a company or vendor is written here.
use crate::totals::Currency;
use backbone_core::actions::ActionError;
use backbone_core::brand::PrintPalette;
use krilla::Document;
use krilla::color::rgb;
use krilla::geom::{PathBuilder, Point};
use krilla::metadata::Metadata;
use krilla::num::NormalizedF32;
use krilla::page::PageSettings;
use krilla::paint::{Fill, Stroke};
use krilla::text::{Font, TextDirection};
use std::sync::OnceLock;

pub const MAX_PAGES: usize = 200;
pub const MAX_BYTES: usize = 8 * 1024 * 1024;

const PAGE_WIDTH: f32 = 595.28;
const PAGE_HEIGHT: f32 = 841.89;
const MARGIN_X: f32 = 42.0;
const RIGHT_X: f32 = PAGE_WIDTH - MARGIN_X;
const FULL_WIDTH: f32 = RIGHT_X - MARGIN_X;
const CONTENT_TOP: f32 = 56.0;
const CONTENT_BOTTOM: f32 = 780.0;
const FOOTER_RULE_Y: f32 = 804.0;
const FOOTER_TEXT_Y: f32 = 818.0;
const DESC_WIDTH: f32 = 214.0;
const QTY_RIGHT: f32 = 296.0;
const UNIT_RIGHT: f32 = 380.0;
const VAT_RIGHT: f32 = 430.0;
const NET_RIGHT: f32 = RIGHT_X;
const TOTAL_LABEL_X: f32 = 330.0;
const PAGE_TOKEN: &str = "\u{1}PAGE\u{1}";
const TOTAL_TOKEN: &str = "\u{1}TOTAL\u{1}";

/// Who is billing: the display name and print colours of the company and its brand kit.
#[derive(Clone, Debug)]
pub struct Brand {
    pub name: String,
    pub palette: PrintPalette,
    pub labels: Labels,
}

/// Every word printed on the document, so a translation or a rewording is one change.
#[derive(Clone, Debug)]
pub struct Labels {
    pub invoice_title: String,
    pub credit_title: String,
    pub number: String,
    pub issued: String,
    pub due: String,
    pub bill_to: String,
    pub description: String,
    pub quantity: String,
    pub unit_price: String,
    pub vat_rate: String,
    pub net: String,
    pub total_net: String,
    pub total_vat: String,
    pub total_gross: String,
    pub reverse_charge: String,
    pub notes: String,
    pub continued: String,
    /// `{page}` and `{total}` are replaced.
    pub page: String,
}

impl Labels {
    /// The printed words, from the brand kit's dictionary.
    pub fn from_kit(kit: &backbone_core::brand::Kit) -> Result<Self, ActionError> {
        let t = |key: &str| kit.text(key).map_err(|_| ActionError::Storage);
        Ok(Self {
            invoice_title: t("finance-pdf-invoice")?,
            credit_title: t("finance-pdf-credit")?,
            number: t("finance-pdf-number")?,
            issued: t("finance-pdf-issued")?,
            due: t("finance-pdf-due")?,
            bill_to: t("finance-pdf-bill-to")?,
            description: t("finance-pdf-description")?,
            quantity: t("finance-pdf-quantity")?,
            unit_price: t("finance-pdf-unit-price")?,
            vat_rate: t("finance-pdf-vat-rate")?,
            net: t("finance-pdf-net")?,
            total_net: t("finance-pdf-total-net")?,
            total_vat: t("finance-pdf-total-vat")?,
            total_gross: t("finance-pdf-total")?,
            reverse_charge: t("finance-pdf-reverse-charge")?,
            notes: t("finance-pdf-notes")?,
            continued: t("finance-pdf-continued")?,
            page: kit
                .text_with(
                    "finance-pdf-page",
                    &[("page", "{page}"), ("total", "{total}")],
                )
                .map_err(|_| ActionError::Storage)?,
        })
    }
}

/// English fixtures for tests; production words come from [`Labels::from_kit`].
#[cfg(test)]
impl Default for Labels {
    fn default() -> Self {
        let s = |t: &str| t.to_owned();
        Self {
            invoice_title: s("Invoice"),
            credit_title: s("Credit note"),
            number: s("Number"),
            issued: s("Issue date"),
            due: s("Due date"),
            bill_to: s("Bill to"),
            description: s("Description"),
            quantity: s("Qty"),
            unit_price: s("Unit price"),
            vat_rate: s("VAT"),
            net: s("Net"),
            total_net: s("Net total"),
            total_vat: s("VAT"),
            total_gross: s("Total"),
            reverse_charge: s("Reverse charge: the customer accounts for VAT."),
            notes: s("Notes"),
            continued: s("continued"),
            page: s("Page {page} of {total}"),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DocLine {
    pub description: String,
    pub quantity_milli: i64,
    pub unit_price_minor: i64,
    pub vat_bp: i32,
    pub net_minor: i64,
}

/// An issued invoice or credit record, as stored.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct InvoiceDoc {
    pub credit: bool,
    pub number: String,
    /// `YYYY-MM-DD`
    pub issued_on: String,
    /// `YYYY-MM-DD`
    pub due_on: String,
    pub currency: Currency,
    pub reverse_charge: bool,
    pub bill_to: String,
    pub note: String,
    pub lines: Vec<DocLine>,
    pub net_minor: i64,
    pub vat_minor: i64,
    pub gross_minor: i64,
}

struct EmbeddedFonts {
    regular: Font,
    bold: Font,
}

fn fonts() -> Result<&'static EmbeddedFonts, ActionError> {
    static FONTS: OnceLock<Option<EmbeddedFonts>> = OnceLock::new();
    FONTS
        .get_or_init(|| {
            let mut iter = typst_assets::fonts();
            let regular = Font::new(iter.next()?.into(), 0)?;
            let bold = Font::new(iter.next()?.into(), 0)?;
            Some(EmbeddedFonts { regular, bold })
        })
        .as_ref()
        .ok_or(ActionError::Storage)
}

/// `1234567` in GBP is `£12,345.67`; negative amounts (credit records) get a leading minus.
pub fn money(minor: i64, currency: Currency) -> String {
    let symbol = match currency {
        Currency::Gbp => '£',
        Currency::Eur => '€',
    };
    let abs = minor.unsigned_abs();
    let whole = (abs / 100).to_string();
    let mut grouped = String::new();
    for (i, c) in whole.chars().enumerate() {
        if i > 0 && (whole.len() - i).is_multiple_of(3) {
            grouped.push(',');
        }
        grouped.push(c);
    }
    let sign = if minor < 0 { "-" } else { "" };
    format!("{sign}{symbol}{grouped}.{:02}", abs % 100)
}

/// Thousandths as a plain number: `2500` is `2.5`, `1000` is `1`.
fn quantity(milli: i64) -> String {
    let whole = milli / 1000;
    let frac = (milli % 1000).abs();
    if frac == 0 {
        return whole.to_string();
    }
    let frac = format!("{frac:03}");
    format!("{whole}.{}", frac.trim_end_matches('0'))
}

/// Hundredths of a percent: `2000` is `20%`, `550` is `5.5%`.
fn percent(bp: i32) -> String {
    let (whole, frac) = (bp / 100, bp % 100);
    if frac == 0 {
        format!("{whole}%")
    } else {
        format!("{whole}.{}%", format!("{frac:02}").trim_end_matches('0'))
    }
}

/// Drop control characters and code points that font subsetting rejects.
fn sanitize(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for ch in input.chars() {
        let code = ch as u32;
        match ch {
            '\r' => {}
            '\n' => out.push('\n'),
            '\t' => out.push(' '),
            _ if ch.is_control()
                || matches!(code, 0xFEFF | 0xFFFE)
                || matches!(code, 0xE000..=0xF8FF | 0xF0000..=0x10FFFD) => {}
            _ => out.push(ch),
        }
    }
    out
}

pub(crate) fn one_line(input: &str) -> String {
    sanitize(input).replace('\n', " ")
}

fn units(ch: char) -> f32 {
    if ch.is_ascii() {
        match ch {
            'i' | 'l' | 'I' | '.' | ',' | ':' | ';' | '\'' | '!' | '|' | ' ' => 0.34,
            'W' | 'M' | '@' | '%' | '&' => 0.86,
            'A'..='Z' | '0'..='9' => 0.62,
            _ => 0.52,
        }
    } else if matches!(ch, '€' | '£') {
        0.62
    } else {
        0.66
    }
}

fn width(text: &str, size: f32) -> f32 {
    text.chars().map(units).sum::<f32>() * size
}

fn wrap(input: &str, max_width: f32, size: f32) -> Vec<String> {
    let max_units = (max_width / size).max(4.0);
    let mut lines = Vec::new();
    for para in sanitize(input).split('\n') {
        let mut current = String::new();
        let mut used = 0.0_f32;
        for word in para.split_whitespace() {
            for piece in split_long(word, max_units) {
                let w: f32 = piece.chars().map(units).sum();
                if !current.is_empty() && used + 0.34 + w > max_units {
                    lines.push(std::mem::take(&mut current));
                    used = 0.0;
                }
                if !current.is_empty() {
                    current.push(' ');
                    used += 0.34;
                }
                current.push_str(&piece);
                used += w;
            }
        }
        lines.push(current);
    }
    while lines.len() > 1 && lines.last().is_some_and(String::is_empty) {
        lines.pop();
    }
    lines
}

/// A word wider than a line is cut into line-sized pieces.
fn split_long(word: &str, max_units: f32) -> Vec<String> {
    let mut pieces = vec![String::new()];
    let mut used = 0.0_f32;
    for ch in word.chars() {
        let u = units(ch);
        if used + u > max_units && !pieces.last().is_some_and(String::is_empty) {
            pieces.push(String::new());
            used = 0.0;
        }
        if let Some(last) = pieces.last_mut() {
            last.push(ch);
        }
        used += u;
    }
    pieces
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Tone {
    Ink,
    Muted,
    Accent,
}

enum Op {
    Text {
        text: String,
        bold: bool,
        size: f32,
        x: f32,
        y: f32,
        tone: Tone,
    },
    Rule {
        y: f32,
        thickness: f32,
        light: bool,
    },
}

struct Layout<'a> {
    pages: Vec<Vec<Op>>,
    y: f32,
    max_pages: usize,
    brand: &'a str,
    labels: &'a Labels,
    number: String,
    /// Draw the column headings at the top of each new page.
    in_table: bool,
}

impl<'a> Layout<'a> {
    fn text(&mut self, text: &str, size: f32, x: f32, bold: bool, tone: Tone) {
        if text.is_empty() {
            return;
        }
        let y = self.y;
        if let Some(page) = self.pages.last_mut() {
            page.push(Op::Text {
                text: text.to_owned(),
                bold,
                size,
                x,
                y,
                tone,
            });
        }
    }

    fn text_right(&mut self, text: &str, size: f32, right: f32, bold: bool, tone: Tone) {
        let x = (right - width(text, size)).max(MARGIN_X);
        self.text(text, size, x, bold, tone);
    }

    fn rule(&mut self, thickness: f32, light: bool) {
        let y = self.y;
        if let Some(page) = self.pages.last_mut() {
            page.push(Op::Rule {
                y,
                thickness,
                light,
            });
        }
    }

    fn column_headings(&mut self) {
        let l = self.labels;
        self.text(&l.description, 8.8, MARGIN_X, true, Tone::Muted);
        self.text_right(&l.quantity, 8.8, QTY_RIGHT, true, Tone::Muted);
        self.text_right(&l.unit_price, 8.8, UNIT_RIGHT, true, Tone::Muted);
        self.text_right(&l.vat_rate, 8.8, VAT_RIGHT, true, Tone::Muted);
        self.text_right(&l.net, 8.8, NET_RIGHT, true, Tone::Muted);
        self.y += 5.0;
        self.rule(0.6, false);
        self.y += 12.0;
    }

    fn ensure(&mut self, height: f32) -> Result<(), ActionError> {
        if self.y + height <= CONTENT_BOTTOM {
            return Ok(());
        }
        if self.pages.len() >= self.max_pages {
            return Err(ActionError::TooLarge);
        }
        self.pages.push(Vec::new());
        self.y = CONTENT_TOP;
        let heading = format!(
            "{} - {} ({})",
            self.brand, self.number, self.labels.continued
        );
        let heading = one_line(&heading);
        self.text(&heading, 10.0, MARGIN_X, true, Tone::Accent);
        self.y += 8.0;
        self.rule(0.8, false);
        self.y += 18.0;
        if self.in_table {
            self.column_headings();
        }
        Ok(())
    }

    fn block(
        &mut self,
        text: &str,
        size: f32,
        line: f32,
        bold: bool,
        tone: Tone,
    ) -> Result<(), ActionError> {
        for l in wrap(text, FULL_WIDTH, size) {
            self.ensure(line)?;
            self.text(&l, size, MARGIN_X, bold, tone);
            self.y += line;
        }
        Ok(())
    }
}

fn build(
    inv: &InvoiceDoc,
    brand: &Brand,
    labels: &Labels,
    max_pages: usize,
) -> Result<Vec<Vec<Op>>, ActionError> {
    if max_pages == 0 {
        return Err(ActionError::TooLarge);
    }
    let title = if inv.credit {
        &labels.credit_title
    } else {
        &labels.invoice_title
    };
    let mut lay = Layout {
        pages: vec![Vec::new()],
        y: CONTENT_TOP,
        max_pages,
        brand: &brand.name,
        labels,
        number: one_line(&inv.number),
        in_table: false,
    };
    let cur = inv.currency;

    lay.text(&one_line(&brand.name), 17.0, MARGIN_X, true, Tone::Accent);
    lay.y += 8.0;
    lay.rule(1.2, false);
    lay.y += 28.0;
    lay.text(&one_line(title), 20.0, MARGIN_X, true, Tone::Ink);
    lay.y += 26.0;

    for (label, value) in [
        (&labels.number, inv.number.as_str()),
        (&labels.issued, inv.issued_on.as_str()),
        (&labels.due, inv.due_on.as_str()),
    ] {
        lay.text(&one_line(label), 9.5, MARGIN_X, true, Tone::Muted);
        lay.text(&one_line(value), 9.5, MARGIN_X + 90.0, false, Tone::Ink);
        lay.y += 14.0;
    }
    lay.y += 10.0;
    lay.text(&one_line(&labels.bill_to), 9.5, MARGIN_X, true, Tone::Muted);
    lay.y += 14.0;
    lay.block(&inv.bill_to, 10.0, 13.0, false, Tone::Ink)?;
    lay.y += 16.0;

    lay.column_headings();
    lay.in_table = true;
    for line in &inv.lines {
        let vat = if inv.reverse_charge {
            percent(0)
        } else {
            percent(line.vat_bp)
        };
        let desc = wrap(&line.description, DESC_WIDTH, 9.5);
        lay.ensure(13.0 * desc.len() as f32 + 4.0)?;
        lay.text_right(
            &quantity(line.quantity_milli),
            9.5,
            QTY_RIGHT,
            false,
            Tone::Ink,
        );
        lay.text_right(
            &money(line.unit_price_minor, cur),
            9.5,
            UNIT_RIGHT,
            false,
            Tone::Ink,
        );
        lay.text_right(&vat, 9.5, VAT_RIGHT, false, Tone::Ink);
        lay.text_right(
            &money(line.net_minor, cur),
            9.5,
            NET_RIGHT,
            false,
            Tone::Ink,
        );
        for d in &desc {
            lay.text(d, 9.5, MARGIN_X, false, Tone::Ink);
            lay.y += 13.0;
        }
        lay.y += 4.0;
    }
    lay.in_table = false;

    lay.ensure(70.0)?;
    lay.rule(0.5, true);
    lay.y += 16.0;
    for (label, amount, bold) in [
        (&labels.total_net, inv.net_minor, false),
        (&labels.total_vat, inv.vat_minor, false),
        (&labels.total_gross, inv.gross_minor, true),
    ] {
        lay.ensure(16.0)?;
        lay.text(&one_line(label), 10.0, TOTAL_LABEL_X, bold, Tone::Ink);
        lay.text_right(&money(amount, cur), 10.0, RIGHT_X, bold, Tone::Ink);
        lay.y += 16.0;
    }

    if inv.reverse_charge {
        lay.y += 10.0;
        lay.block(&labels.reverse_charge, 10.0, 14.0, true, Tone::Accent)?;
    }
    if !inv.note.trim().is_empty() {
        lay.y += 14.0;
        lay.ensure(40.0)?;
        lay.text(&one_line(&labels.notes), 9.5, MARGIN_X, true, Tone::Muted);
        lay.y += 14.0;
        lay.block(&inv.note, 9.5, 13.0, false, Tone::Ink)?;
    }
    Ok(lay.pages)
}

fn color(bytes: [u8; 3]) -> rgb::Color {
    rgb::Color::new(bytes[0], bytes[1], bytes[2])
}

fn draw_rule(surface: &mut krilla::surface::Surface<'_>, y: f32, thickness: f32, c: rgb::Color) {
    let mut pb = PathBuilder::new();
    pb.move_to(MARGIN_X, y);
    pb.line_to(RIGHT_X, y);
    if let Some(path) = pb.finish() {
        surface.set_fill(None);
        surface.set_stroke(Some(Stroke {
            paint: c.into(),
            width: thickness,
            ..Default::default()
        }));
        surface.draw_path(&path);
    }
}

/// Render an issued invoice or credit note. Refuses documents over the page or byte caps.
pub fn render_invoice(inv: &InvoiceDoc, brand: &Brand) -> Result<Vec<u8>, ActionError> {
    render_with(inv, brand, &brand.labels, MAX_PAGES, MAX_BYTES)
}

pub(crate) fn render_with(
    inv: &InvoiceDoc,
    brand: &Brand,
    labels: &Labels,
    max_pages: usize,
    max_bytes: usize,
) -> Result<Vec<u8>, ActionError> {
    let pages = build(inv, brand, labels, max_pages)?;
    let embedded = fonts()?;
    let total = pages.len();
    let title = if inv.credit {
        &labels.credit_title
    } else {
        &labels.invoice_title
    };
    let mut doc = Document::new();
    doc.set_metadata(
        Metadata::new()
            .title(one_line(&format!("{title} {}", inv.number)))
            .creator(one_line(&brand.name))
            .language("en-GB".to_owned()),
    );
    let ink = color(brand.palette.ink);
    let muted = color(brand.palette.muted_ink);
    let accent = color(brand.palette.rule_dark);
    let light = color(brand.palette.rule_light);
    let page_template = labels
        .page
        .replace("{page}", PAGE_TOKEN)
        .replace("{total}", TOTAL_TOKEN);

    for (index, ops) in pages.into_iter().enumerate() {
        let mut page = doc.start_page_with(
            PageSettings::from_wh(PAGE_WIDTH, PAGE_HEIGHT).ok_or(ActionError::Storage)?,
        );
        let mut surface = page.surface();
        let fill = |surface: &mut krilla::surface::Surface<'_>, c: rgb::Color| {
            surface.set_stroke(None);
            surface.set_fill(Some(Fill {
                paint: c.into(),
                opacity: NormalizedF32::ONE,
                rule: Default::default(),
            }));
        };
        for op in ops {
            match op {
                Op::Text {
                    text,
                    bold,
                    size,
                    x,
                    y,
                    tone,
                } => {
                    fill(
                        &mut surface,
                        match tone {
                            Tone::Ink => ink,
                            Tone::Muted => muted,
                            Tone::Accent => accent,
                        },
                    );
                    let font = if bold {
                        embedded.bold.clone()
                    } else {
                        embedded.regular.clone()
                    };
                    surface.draw_text(
                        Point::from_xy(x, y),
                        font,
                        size,
                        &text,
                        false,
                        TextDirection::Auto,
                    );
                }
                Op::Rule {
                    y,
                    thickness,
                    light: pale,
                } => draw_rule(
                    &mut surface,
                    y,
                    thickness,
                    if pale { light } else { accent },
                ),
            }
        }
        draw_rule(&mut surface, FOOTER_RULE_Y, 0.5, light);
        fill(&mut surface, muted);
        let footer = one_line(&brand.name);
        surface.draw_text(
            Point::from_xy(MARGIN_X, FOOTER_TEXT_Y),
            embedded.regular.clone(),
            8.2,
            &footer,
            false,
            TextDirection::Auto,
        );
        let label = one_line(
            &page_template
                .replace(PAGE_TOKEN, &(index + 1).to_string())
                .replace(TOTAL_TOKEN, &total.to_string()),
        );
        surface.draw_text(
            Point::from_xy(
                (RIGHT_X - width(&label, 8.2)).max(MARGIN_X + 200.0),
                FOOTER_TEXT_Y,
            ),
            embedded.regular.clone(),
            8.2,
            &label,
            false,
            TextDirection::Auto,
        );
        surface.finish();
        page.finish();
    }
    let bytes = doc.finish().map_err(|_| ActionError::Storage)?;
    if bytes.len() > max_bytes {
        return Err(ActionError::TooLarge);
    }
    Ok(bytes)
}

/// Every string the layout would draw, page by page. Lets tests read the content without
/// decoding the compressed PDF.
#[cfg(test)]
pub(crate) fn drawn_text(inv: &InvoiceDoc, brand: &Brand) -> Vec<Vec<String>> {
    build(inv, brand, &brand.labels, MAX_PAGES)
        .unwrap()
        .into_iter()
        .map(|ops| {
            ops.into_iter()
                .filter_map(|op| match op {
                    Op::Text { text, .. } => Some(text),
                    Op::Rule { .. } => None,
                })
                .collect()
        })
        .collect()
}

#[cfg(test)]
mod tests;
