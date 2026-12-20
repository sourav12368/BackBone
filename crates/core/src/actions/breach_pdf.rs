//! Safe, bounded, in-memory PDF rendering for the company breach register.
//!
//! Uses `krilla` directly with compile-time embedded OpenType fonts from
//! `typst-assets`. There is no markup parser, no external resource resolution,
//! and no runtime file or network access.

use std::sync::OnceLock;

use krilla::Document;
use krilla::color::rgb;
use krilla::geom::{PathBuilder, Point};
use krilla::metadata::Metadata;
use krilla::num::NormalizedF32;
use krilla::page::PageSettings;
use krilla::paint::{Fill, Stroke};
use krilla::text::{Font, TextDirection};

use super::ActionError;
use super::breach::{BreachIncident, follow_ups_text};
use crate::brand::Kit;

pub(crate) const MAX_PDF_PAGES: usize = 5_000;
pub(crate) const MAX_PDF_BYTES: usize = 32 * 1024 * 1024;

const PAGE_WIDTH: f32 = 595.28;
const PAGE_HEIGHT: f32 = 841.89;
const MARGIN_X: f32 = 42.0;
const RIGHT_X: f32 = PAGE_WIDTH - MARGIN_X;
const VALUE_X: f32 = 194.0;
const VALUE_WIDTH: f32 = RIGHT_X - VALUE_X;
const FULL_WIDTH: f32 = RIGHT_X - MARGIN_X;
const CONTENT_TOP: f32 = 50.0;
const CONTENT_BOTTOM: f32 = 786.0;
const FOOTER_RULE_Y: f32 = 804.0;
const FOOTER_TEXT_Y: f32 = 818.0;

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

pub(crate) struct PdfLabels {
    title: String,
    subtitle: String,
    generated: String,
    vendor_credit: String,
    empty: String,
    incident_headings: Vec<String>,
    reference: String,
    status: String,
    aware_original: String,
    aware_current: String,
    recorded: String,
    review_due: String,
    late_entry: String,
    incident_window: String,
    updated: String,
    nature: String,
    description: String,
    systems: String,
    categories: String,
    subjects_count: String,
    records_count: String,
    consequences: String,
    containment: String,
    remediation: String,
    role: String,
    controller_contact: String,
    privacy_contact: String,
    risk: String,
    authority_decision: String,
    authority_rationale: String,
    authority_notified: String,
    authority_reference: String,
    individuals_decision: String,
    individuals_rationale: String,
    individuals_notified: String,
    individuals_reference: String,
    owner: String,
    review_on: String,
    follow_ups: String,
    yes: String,
    no: String,
    none: String,
    status_open: String,
    status_under_review: String,
    status_closed: String,
    role_controller: String,
    role_processor: String,
    role_joint_controller: String,
    risk_unlikely: String,
    risk_risk: String,
    risk_high: String,
    decision_pending: String,
    decision_notify: String,
    decision_no_notify: String,
    nature_confidentiality: String,
    nature_integrity: String,
    nature_availability: String,
}

fn label(kit: &Kit, key: &str) -> Result<String, ActionError> {
    kit.text(key).map_err(|_| ActionError::Storage)
}

impl PdfLabels {
    pub(crate) fn from_kit(
        kit: &Kit,
        generated_at: &str,
        incidents: &[BreachIncident],
    ) -> Result<Self, ActionError> {
        let count_str = incidents.len().to_string();
        let incident_headings = incidents
            .iter()
            .enumerate()
            .map(|(i, b)| {
                let idx = (i + 1).to_string();
                let title = sanitize_single_line(&b.title);
                kit.text_with(
                    "breach-pdf-incident-heading",
                    &[("index", &idx), ("title", &title)],
                )
                .map_err(|_| ActionError::Storage)
            })
            .collect::<Result<Vec<_>, _>>()?;

        Ok(Self {
            title: label(kit, "breach-pdf-title")?,
            subtitle: label(kit, "breach-pdf-subtitle")?,
            generated: kit
                .text_with(
                    "breach-pdf-generated",
                    &[("timestamp", generated_at), ("count", &count_str)],
                )
                .map_err(|_| ActionError::Storage)?,
            vendor_credit: label(kit, "vendor-credit")?,
            empty: label(kit, "breach-pdf-empty")?,
            incident_headings,
            reference: label(kit, "breach-pdf-reference")?,
            status: label(kit, "breach-pdf-status")?,
            aware_original: label(kit, "breach-pdf-aware-original")?,
            aware_current: label(kit, "breach-pdf-aware-current")?,
            recorded: label(kit, "breach-pdf-recorded")?,
            review_due: label(kit, "breach-pdf-review-due")?,
            late_entry: label(kit, "breach-pdf-late-entry")?,
            incident_window: label(kit, "breach-pdf-incident-window")?,
            updated: label(kit, "breach-pdf-updated")?,
            nature: label(kit, "breach-pdf-nature")?,
            description: label(kit, "breach-pdf-description")?,
            systems: label(kit, "breach-pdf-systems")?,
            categories: label(kit, "breach-pdf-categories")?,
            subjects_count: label(kit, "breach-pdf-subjects-count")?,
            records_count: label(kit, "breach-pdf-records-count")?,
            consequences: label(kit, "breach-pdf-consequences")?,
            containment: label(kit, "breach-pdf-containment")?,
            remediation: label(kit, "breach-pdf-remediation")?,
            role: label(kit, "breach-pdf-role")?,
            controller_contact: label(kit, "breach-pdf-controller-contact")?,
            privacy_contact: label(kit, "breach-pdf-privacy-contact")?,
            risk: label(kit, "breach-pdf-risk")?,
            authority_decision: label(kit, "breach-pdf-authority-decision")?,
            authority_rationale: label(kit, "breach-pdf-authority-rationale")?,
            authority_notified: label(kit, "breach-pdf-authority-notified")?,
            authority_reference: label(kit, "breach-pdf-authority-reference")?,
            individuals_decision: label(kit, "breach-pdf-individuals-decision")?,
            individuals_rationale: label(kit, "breach-pdf-individuals-rationale")?,
            individuals_notified: label(kit, "breach-pdf-individuals-notified")?,
            individuals_reference: label(kit, "breach-pdf-individuals-reference")?,
            owner: label(kit, "breach-pdf-owner")?,
            review_on: label(kit, "breach-pdf-review-on")?,
            follow_ups: label(kit, "breach-pdf-follow-ups")?,
            yes: label(kit, "breach-pdf-yes")?,
            no: label(kit, "breach-pdf-no")?,
            none: label(kit, "breach-pdf-none")?,
            status_open: label(kit, "breach-pdf-status-open")?,
            status_under_review: label(kit, "breach-pdf-status-under-review")?,
            status_closed: label(kit, "breach-pdf-status-closed")?,
            role_controller: label(kit, "breach-pdf-role-controller")?,
            role_processor: label(kit, "breach-pdf-role-processor")?,
            role_joint_controller: label(kit, "breach-pdf-role-joint-controller")?,
            risk_unlikely: label(kit, "breach-pdf-risk-unlikely")?,
            risk_risk: label(kit, "breach-pdf-risk-risk")?,
            risk_high: label(kit, "breach-pdf-risk-high")?,
            decision_pending: label(kit, "breach-pdf-decision-pending")?,
            decision_notify: label(kit, "breach-pdf-decision-notify")?,
            decision_no_notify: label(kit, "breach-pdf-decision-no-notify")?,
            nature_confidentiality: label(kit, "breach-pdf-nature-confidentiality")?,
            nature_integrity: label(kit, "breach-pdf-nature-integrity")?,
            nature_availability: label(kit, "breach-pdf-nature-availability")?,
        })
    }

    fn status_text<'a>(&'a self, value: &'a str) -> &'a str {
        match value {
            "open" => &self.status_open,
            "under_review" => &self.status_under_review,
            "closed" => &self.status_closed,
            other => other,
        }
    }

    fn role_text<'a>(&'a self, value: &'a str) -> &'a str {
        match value {
            "controller" => &self.role_controller,
            "processor" => &self.role_processor,
            "joint_controller" => &self.role_joint_controller,
            other => other,
        }
    }

    fn risk_text<'a>(&'a self, value: &'a str) -> &'a str {
        match value {
            "unlikely" => &self.risk_unlikely,
            "risk" => &self.risk_risk,
            "high_risk" => &self.risk_high,
            other => other,
        }
    }

    fn decision_text<'a>(&'a self, value: &'a str) -> &'a str {
        match value {
            "pending" => &self.decision_pending,
            "notify" => &self.decision_notify,
            "no_notify" => &self.decision_no_notify,
            other => other,
        }
    }

    fn nature_text(&self, values: &[String]) -> String {
        values
            .iter()
            .map(|v| match v.as_str() {
                "confidentiality" => self.nature_confidentiality.as_str(),
                "integrity" => self.nature_integrity.as_str(),
                "availability" => self.nature_availability.as_str(),
                other => other,
            })
            .collect::<Vec<_>>()
            .join(", ")
    }
}

/// Strip control characters and disallowed Unicode codepoints (`\0`, BOM, PUA)
/// so embedded font subsetting and CMap generation never reject valid input.
pub(crate) fn sanitize_pdf_text(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut prev_cr = false;
    for ch in input.chars() {
        if ch == '\r' {
            out.push('\n');
            prev_cr = true;
            continue;
        }
        if ch == '\n' {
            if !prev_cr {
                out.push('\n');
            }
            prev_cr = false;
            continue;
        }
        prev_cr = false;
        if ch == '\t' {
            out.push(' ');
            continue;
        }
        let code = ch as u32;
        let private_use = matches!(
            code,
            0xE000..=0xF8FF | 0xF0000..=0xFFFFD | 0x100000..=0x10FFFD
        );
        if ch.is_control() || matches!(code, 0x0 | 0xFEFF | 0xFFFE) || private_use {
            continue;
        }
        out.push(ch);
    }
    out
}

fn sanitize_single_line(input: &str) -> String {
    sanitize_pdf_text(input).replace('\n', " ")
}

fn approx_char_units(ch: char) -> f32 {
    if ch.is_ascii() {
        match ch {
            'i' | 'l' | 'I' | '.' | ',' | ':' | ';' | '\'' | '!' | '|' | ' ' => 0.34,
            'W' | 'M' | '@' | '%' | '&' => 0.86,
            'A'..='Z' | '0'..='9' => 0.62,
            _ => 0.52,
        }
    } else if matches!(ch, '—' | '€' | '£' | '¥') {
        0.86
    } else {
        0.66
    }
}

fn wrap_text(input: &str, max_width_pt: f32, font_size: f32) -> Vec<String> {
    let clean = sanitize_pdf_text(input);
    let max_units = (max_width_pt / font_size).max(4.0);
    let mut lines = Vec::new();
    for raw_para in clean.split('\n') {
        let trimmed = raw_para.trim();
        if trimmed.is_empty() {
            if !lines.is_empty() {
                lines.push(String::new());
            }
            continue;
        }
        let mut current = String::new();
        let mut current_units = 0.0_f32;
        for word in trimmed.split_whitespace() {
            let word_units: f32 = word.chars().map(approx_char_units).sum();
            if current.is_empty() {
                if word_units <= max_units {
                    current.push_str(word);
                    current_units = word_units;
                } else {
                    push_long_word(
                        &mut lines,
                        &mut current,
                        &mut current_units,
                        word,
                        max_units,
                    );
                }
            } else if current_units + 0.34 + word_units <= max_units {
                current.push(' ');
                current.push_str(word);
                current_units += 0.34 + word_units;
            } else {
                lines.push(std::mem::take(&mut current));
                current_units = 0.0;
                if word_units <= max_units {
                    current.push_str(word);
                    current_units = word_units;
                } else {
                    push_long_word(
                        &mut lines,
                        &mut current,
                        &mut current_units,
                        word,
                        max_units,
                    );
                }
            }
        }
        if !current.is_empty() {
            lines.push(current);
        }
    }
    if lines.is_empty() {
        lines.push(String::new());
    }
    lines
}

fn push_long_word(
    lines: &mut Vec<String>,
    current: &mut String,
    current_units: &mut f32,
    word: &str,
    max_units: f32,
) {
    for ch in word.chars() {
        let u = approx_char_units(ch);
        if !current.is_empty() && *current_units + u > max_units {
            lines.push(std::mem::take(current));
            *current_units = 0.0;
        }
        current.push(ch);
        *current_units += u;
    }
}

enum DrawOp {
    Text {
        text: String,
        bold: bool,
        size: f32,
        x: f32,
        y: f32,
        muted: bool,
    },
    Rule {
        y: f32,
        thickness: f32,
        muted: bool,
    },
}

struct Layout {
    pages: Vec<Vec<DrawOp>>,
    y: f32,
    max_pages: usize,
}

impl Layout {
    fn new(max_pages: usize) -> Result<Self, ActionError> {
        if max_pages == 0 {
            return Err(ActionError::TooLarge);
        }
        Ok(Self {
            pages: vec![Vec::new()],
            y: CONTENT_TOP,
            max_pages,
        })
    }

    fn ensure_space(&mut self, height: f32) -> Result<(), ActionError> {
        if self.y + height > CONTENT_BOTTOM {
            if self.pages.len() >= self.max_pages {
                return Err(ActionError::TooLarge);
            }
            self.pages.push(Vec::new());
            self.y = CONTENT_TOP;
        }
        Ok(())
    }

    fn push(&mut self, op: DrawOp) {
        if let Some(page) = self.pages.last_mut() {
            page.push(op);
        }
    }

    fn add_text_block(
        &mut self,
        text: &str,
        size: f32,
        line_height: f32,
        bold: bool,
        muted: bool,
    ) -> Result<(), ActionError> {
        for line in wrap_text(text, FULL_WIDTH, size) {
            self.ensure_space(line_height)?;
            if !line.is_empty() {
                self.push(DrawOp::Text {
                    text: line,
                    bold,
                    size,
                    x: MARGIN_X,
                    y: self.y,
                    muted,
                });
            }
            self.y += line_height;
        }
        Ok(())
    }

    fn add_field(&mut self, label: &str, value: &str) -> Result<(), ActionError> {
        let label_lines = wrap_text(label, VALUE_X - MARGIN_X - 8.0, 8.8);
        let value_lines = wrap_text(value, VALUE_WIDTH, 8.8);
        let rows = label_lines.len().max(value_lines.len());
        let line_height = 12.0;

        for i in 0..rows {
            self.ensure_space(line_height)?;
            if let Some(l) = label_lines.get(i)
                && !l.is_empty()
            {
                self.push(DrawOp::Text {
                    text: l.clone(),
                    bold: true,
                    size: 8.8,
                    x: MARGIN_X,
                    y: self.y,
                    muted: true,
                });
            }
            if let Some(v) = value_lines.get(i)
                && !v.is_empty()
            {
                self.push(DrawOp::Text {
                    text: v.clone(),
                    bold: false,
                    size: 8.8,
                    x: VALUE_X,
                    y: self.y,
                    muted: false,
                });
            }
            self.y += line_height;
        }
        self.y += 2.0;
        Ok(())
    }

    fn add_rule(&mut self, thickness: f32, muted: bool, gap_after: f32) -> Result<(), ActionError> {
        self.ensure_space(gap_after + 4.0)?;
        self.push(DrawOp::Rule {
            y: self.y,
            thickness,
            muted,
        });
        self.y += gap_after;
        Ok(())
    }
}

fn build_layout(
    company_name: &str,
    incidents: &[BreachIncident],
    labels: &PdfLabels,
    max_pages: usize,
) -> Result<Layout, ActionError> {
    let mut layout = Layout::new(max_pages)?;

    layout.add_text_block(&sanitize_single_line(company_name), 15.0, 19.0, true, false)?;
    layout.add_text_block(&labels.title, 13.0, 17.0, true, false)?;
    layout.add_text_block(&labels.subtitle, 9.5, 13.0, false, true)?;
    layout.add_text_block(&labels.generated, 9.0, 13.0, false, true)?;
    layout.y += 4.0;
    layout.add_rule(0.8, false, 14.0)?;

    if incidents.is_empty() {
        layout.add_text_block(&labels.empty, 10.0, 14.0, false, true)?;
        return Ok(layout);
    }

    for (idx, b) in incidents.iter().enumerate() {
        layout.ensure_space(42.0)?;
        let heading = labels
            .incident_headings
            .get(idx)
            .map(String::as_str)
            .unwrap_or(&b.title);
        layout.add_text_block(heading, 11.0, 15.0, true, false)?;
        layout.y += 2.0;

        let remediation = b.remediation.as_deref().unwrap_or(labels.none.as_str());
        let count = |n: Option<i32>| {
            n.map(|v| v.to_string())
                .unwrap_or_else(|| labels.none.clone())
        };
        let window = match (&b.incident_started_at, &b.incident_ended_at) {
            (Some(s), Some(e)) => format!("{s} — {e}"),
            (Some(s), None) => format!("{s} — {}", labels.none),
            (None, Some(e)) => format!("{} — {e}", labels.none),
            (None, None) => labels.none.clone(),
        };
        let follow_ups = follow_ups_text(&b.follow_ups);
        let follow_ups_display = if follow_ups.is_empty() {
            labels.none.as_str()
        } else {
            follow_ups.as_str()
        };

        layout.add_field(&labels.reference, &b.id)?;
        layout.add_field(&labels.status, labels.status_text(&b.status))?;
        layout.add_field(&labels.aware_original, &b.aware_at_original)?;
        layout.add_field(&labels.aware_current, &b.aware_at)?;
        layout.add_field(&labels.recorded, &b.recorded_at)?;
        layout.add_field(&labels.review_due, &b.review_due_at)?;
        layout.add_field(
            &labels.late_entry,
            if b.late_entry {
                &labels.yes
            } else {
                &labels.no
            },
        )?;
        layout.add_field(&labels.incident_window, &window)?;
        layout.add_field(&labels.updated, &b.updated_at)?;
        layout.add_field(&labels.nature, &labels.nature_text(&b.nature))?;
        layout.add_field(&labels.systems, &b.systems_affected.join(", "))?;
        layout.add_field(&labels.categories, &b.data_categories.join(", "))?;
        layout.add_field(&labels.subjects_count, &count(b.approx_data_subjects))?;
        layout.add_field(&labels.records_count, &count(b.approx_records))?;
        layout.add_field(&labels.description, &b.description)?;
        layout.add_field(&labels.consequences, &b.likely_consequences)?;
        layout.add_field(&labels.containment, &b.containment)?;
        layout.add_field(&labels.remediation, remediation)?;
        layout.add_field(&labels.role, labels.role_text(&b.processing_role))?;
        if let Some(controller) = b.controller_contact.as_deref() {
            layout.add_field(&labels.controller_contact, controller)?;
        }
        layout.add_field(&labels.privacy_contact, &b.privacy_contact)?;
        layout.add_field(&labels.risk, labels.risk_text(&b.risk_assessment))?;
        layout.add_field(
            &labels.authority_decision,
            labels.decision_text(&b.authority_decision),
        )?;
        if let Some(rationale) = b.authority_rationale.as_deref() {
            layout.add_field(&labels.authority_rationale, rationale)?;
        }
        if let Some(at) = b.authority_notified_at.as_deref() {
            layout.add_field(&labels.authority_notified, at)?;
        }
        if let Some(reference) = b.authority_reference.as_deref() {
            layout.add_field(&labels.authority_reference, reference)?;
        }
        layout.add_field(
            &labels.individuals_decision,
            labels.decision_text(&b.individuals_decision),
        )?;
        if let Some(rationale) = b.individuals_rationale.as_deref() {
            layout.add_field(&labels.individuals_rationale, rationale)?;
        }
        if let Some(at) = b.individuals_notified_at.as_deref() {
            layout.add_field(&labels.individuals_notified, at)?;
        }
        if let Some(reference) = b.individuals_reference.as_deref() {
            layout.add_field(&labels.individuals_reference, reference)?;
        }
        layout.add_field(&labels.owner, &b.owner_id)?;
        if let Some(review_due_on) = b.review_due_on.as_deref() {
            layout.add_field(&labels.review_on, review_due_on)?;
        }
        layout.add_field(&labels.follow_ups, follow_ups_display)?;

        layout.y += 4.0;
        layout.add_rule(0.5, true, 12.0)?;
    }

    Ok(layout)
}

fn format_page_labels(kit: &Kit, total: usize) -> Result<Vec<String>, ActionError> {
    let total_str = total.to_string();
    (1..=total)
        .map(|page| {
            let page_str = page.to_string();
            kit.text_with(
                "breach-pdf-page",
                &[("page", &page_str), ("total", &total_str)],
            )
            .map_err(|_| ActionError::Storage)
        })
        .collect()
}

pub(crate) struct PlannedPdf {
    layout: Layout,
    labels: PdfLabels,
    page_labels: Vec<String>,
    max_bytes: usize,
}

pub(crate) fn prepare(
    company_name: &str,
    generated_at: &str,
    incidents: &[BreachIncident],
    kit: &Kit,
) -> Result<PlannedPdf, ActionError> {
    prepare_with_limits(
        company_name,
        generated_at,
        incidents,
        kit,
        MAX_PDF_PAGES,
        MAX_PDF_BYTES,
    )
}

pub(crate) fn prepare_with_limits(
    company_name: &str,
    generated_at: &str,
    incidents: &[BreachIncident],
    kit: &Kit,
    max_pages: usize,
    max_bytes: usize,
) -> Result<PlannedPdf, ActionError> {
    let labels = PdfLabels::from_kit(kit, generated_at, incidents)?;
    let layout = build_layout(company_name, incidents, &labels, max_pages)?;
    let page_labels = format_page_labels(kit, layout.pages.len())?;
    Ok(PlannedPdf {
        layout,
        labels,
        page_labels,
        max_bytes,
    })
}

pub(crate) fn render_prepared(planned: PlannedPdf) -> Result<Vec<u8>, ActionError> {
    let embedded = fonts()?;
    let total_pages = planned.layout.pages.len();
    let mut doc = Document::new();
    doc.set_metadata(
        Metadata::new()
            .title(sanitize_single_line(&planned.labels.title))
            .creator(sanitize_single_line(&planned.labels.vendor_credit))
            .language("en-GB".to_owned()),
    );

    let ink = rgb::Color::new(24, 24, 27);
    let muted_ink = rgb::Color::new(82, 82, 91);
    let rule_dark = rgb::Color::new(161, 161, 170);
    let rule_light = rgb::Color::new(212, 212, 216);

    for (page_idx, ops) in planned.layout.pages.into_iter().enumerate() {
        let mut page = doc.start_page_with(
            PageSettings::from_wh(PAGE_WIDTH, PAGE_HEIGHT).ok_or(ActionError::Storage)?,
        );
        let mut surface = page.surface();

        for op in ops {
            match op {
                DrawOp::Text {
                    text,
                    bold,
                    size,
                    x,
                    y,
                    muted,
                } => {
                    let color = if muted { muted_ink } else { ink };
                    surface.set_stroke(None);
                    surface.set_fill(Some(Fill {
                        paint: color.into(),
                        opacity: NormalizedF32::ONE,
                        rule: Default::default(),
                    }));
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
                DrawOp::Rule {
                    y,
                    thickness,
                    muted,
                } => {
                    draw_rule(
                        &mut surface,
                        y,
                        thickness,
                        if muted { rule_light } else { rule_dark },
                    );
                }
            }
        }

        // Page footer.
        draw_rule(&mut surface, FOOTER_RULE_Y, 0.5, rule_light);
        surface.set_stroke(None);
        surface.set_fill(Some(Fill {
            paint: muted_ink.into(),
            opacity: NormalizedF32::ONE,
            rule: Default::default(),
        }));
        surface.draw_text(
            Point::from_xy(MARGIN_X, FOOTER_TEXT_Y),
            embedded.regular.clone(),
            8.2,
            &sanitize_single_line(&planned.labels.vendor_credit),
            false,
            TextDirection::Auto,
        );
        let fallback_page = format!("{} / {total_pages}", page_idx + 1);
        let page_text = planned
            .page_labels
            .get(page_idx)
            .map(String::as_str)
            .unwrap_or(&fallback_page);
        let approx_width = page_text
            .chars()
            .map(|c| approx_char_units(c) * 8.2)
            .sum::<f32>();
        surface.draw_text(
            Point::from_xy(
                (RIGHT_X - approx_width).max(MARGIN_X + 120.0),
                FOOTER_TEXT_Y,
            ),
            embedded.regular.clone(),
            8.2,
            &sanitize_single_line(page_text),
            false,
            TextDirection::Auto,
        );

        surface.finish();
        page.finish();
    }

    let bytes = doc.finish().map_err(|_| ActionError::Storage)?;
    if bytes.len() > planned.max_bytes {
        return Err(ActionError::TooLarge);
    }
    Ok(bytes)
}

fn draw_rule(
    surface: &mut krilla::surface::Surface<'_>,
    y: f32,
    thickness: f32,
    color: rgb::Color,
) {
    let mut pb = PathBuilder::new();
    pb.move_to(MARGIN_X, y);
    pb.line_to(RIGHT_X, y);
    if let Some(path) = pb.finish() {
        surface.set_fill(None);
        surface.set_stroke(Some(Stroke {
            paint: color.into(),
            width: thickness,
            ..Default::default()
        }));
        surface.draw_path(&path);
    }
}
