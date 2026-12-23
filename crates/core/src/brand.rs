use fluent_bundle::{FluentArgs, FluentResource, concurrent::FluentBundle};
use serde::{Deserialize, de::DeserializeOwned};
use std::{collections::BTreeMap, fs, io::Cursor, path::Path, sync::Arc};
use unicode_segmentation::UnicodeSegmentation;

#[derive(Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Vendor {
    pub name: String,
    pub tagline: String,
    pub website: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Identity {
    name: String,
    font: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Voice {
    labels: BTreeMap<String, String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub struct BrandOverride {
    pub display_name: Option<String>,
    pub accent_colour: Option<String>,
    pub logo_png: Option<Vec<u8>>,
    pub logo_removed: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PrintPalette {
    pub ink: [u8; 3],
    pub muted_ink: [u8; 3],
    pub rule_dark: [u8; 3],
    pub rule_light: [u8; 3],
}

#[derive(Clone)]
pub struct Kit {
    pub name: String,
    pub vendor: Vendor,
    pub css: String,
    pub logo: Option<Vec<u8>>,
    font: String,
    tokens: BTreeMap<String, String>,
    labels: BTreeMap<String, String>,
    messages: Arc<FluentBundle<FluentResource>>,
}

type Result<T> = std::result::Result<T, &'static str>;

fn read<T: DeserializeOwned>(path: &Path) -> Result<T> {
    let text = fs::read_to_string(path).map_err(|_| "brand-file")?;
    toml::from_str(&text).map_err(|_| "brand-file")
}

fn label(value: &str) -> Result<()> {
    if value.trim().is_empty()
        || value.graphemes(true).count() > 40
        || value.contains(char::is_control)
    {
        return Err("brand-label");
    }
    Ok(())
}

/// Validate a company display name override: no control characters before trimming,
/// and 1 to 40 grapheme clusters after trimming.
pub fn validate_display_name(value: &str) -> Result<String> {
    if value.contains(char::is_control) {
        return Err("brand-label");
    }
    let trimmed = value.trim();
    if trimmed.is_empty() || trimmed.graphemes(true).count() > 40 {
        return Err("brand-label");
    }
    Ok(trimmed.to_owned())
}

fn contrast_ratio(a: f64, b: f64) -> f64 {
    (a.max(b) + 0.05) / (a.min(b) + 0.05)
}

fn canonical_hex(value: &str) -> Result<String> {
    if value.len() != 7
        || !value.starts_with('#')
        || !value[1..].bytes().all(|b| b.is_ascii_hexdigit())
    {
        return Err("brand-colour");
    }
    Ok(format!("#{}", value[1..].to_ascii_lowercase()))
}

fn validate_accent_tokens(
    tokens: &BTreeMap<String, String>,
    font: &str,
    colour: &str,
) -> Result<(String, String)> {
    let canonical = canonical_hex(colour)?;
    let primary_lum = luminance(&canonical)?;
    let white_lum = luminance("#ffffff")?;
    if contrast_ratio(primary_lum, white_lum) < 4.5 {
        return Err("brand-contrast");
    }
    for bg in ["base-100", "base-200"] {
        let bg_hex = tokens.get(bg).ok_or("brand-colour")?;
        if contrast_ratio(primary_lum, luminance(bg_hex)?) < 4.5 {
            return Err("brand-contrast");
        }
    }
    let mut updated = tokens.clone();
    updated.insert("primary".to_owned(), canonical.clone());
    let css = theme(updated, font)?;
    Ok((canonical, css))
}

/// Validate an accent colour against the active kit's tokens, falling back to the
/// embedded default kit when running outside the workspace root (e.g. unit tests).
pub fn validate_default_accent(colour: &str) -> Result<String> {
    let id = std::env::var("BRAND_KIT").unwrap_or_else(|_| "default".to_owned());
    let dir = Path::new("brand").join(&id);
    if id
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
        && !id.is_empty()
        && dir.join("tokens.toml").is_file()
        && dir.join("brand.toml").is_file()
    {
        let tokens: BTreeMap<String, String> = read(&dir.join("tokens.toml"))?;
        let identity: Identity = read(&dir.join("brand.toml"))?;
        return validate_accent_tokens(&tokens, &identity.font, colour).map(|(hex, _)| hex);
    }
    let tokens: BTreeMap<String, String> =
        toml::from_str(include_str!("../../../brand/default/tokens.toml"))
            .map_err(|_| "brand-file")?;
    let identity: Identity = toml::from_str(include_str!("../../../brand/default/brand.toml"))
        .map_err(|_| "brand-file")?;
    validate_accent_tokens(&tokens, &identity.font, colour).map(|(hex, _)| hex)
}

fn luminance(value: &str) -> Result<f64> {
    Ok(rgb_luminance(parse_rgb(value)?))
}

fn validate_contrast(values: &BTreeMap<String, f64>) -> Result<()> {
    let check = |a: &str, b: &str, min: f64| -> Result<()> {
        let (x, y) = (values[a], values[b]);
        if (x.max(y) + 0.05) / (x.min(y) + 0.05) < min {
            return Err("brand-contrast");
        }
        Ok(())
    };
    let bases = ["base-100", "base-200", "base-300"];
    let controls = [
        "primary",
        "secondary",
        "accent",
        "neutral",
        "info",
        "success",
        "warning",
        "error",
    ];
    for base in bases {
        check(base, "base-content", 4.5)?;
        for control in controls {
            check(base, control, 3.0)?;
        }
    }
    for name in controls {
        check(name, &format!("{name}-content"), 4.5)?;
    }
    Ok(())
}

fn parse_rgb(value: &str) -> Result<[u8; 3]> {
    let rgb =
        hex::decode(value.strip_prefix('#').ok_or("brand-colour")?).map_err(|_| "brand-colour")?;
    rgb.try_into().map_err(|_| "brand-colour")
}

fn format_rgb(rgb: [u8; 3]) -> String {
    format!("#{:02x}{:02x}{:02x}", rgb[0], rgb[1], rgb[2])
}

fn rgb_luminance(rgb: [u8; 3]) -> f64 {
    let linear = |byte: u8| {
        let v = f64::from(byte) / 255.0;
        if v <= 0.04045 {
            v / 12.92
        } else {
            ((v + 0.055) / 1.055).powf(2.4)
        }
    };
    linear(rgb[0]) * 0.2126 + linear(rgb[1]) * 0.7152 + linear(rgb[2]) * 0.0722
}

fn scale_rgb(rgb: [u8; 3], factor: f64) -> [u8; 3] {
    let ch = |byte: u8| (f64::from(byte) * factor).round().clamp(0.0, 255.0) as u8;
    [ch(rgb[0]), ch(rgb[1]), ch(rgb[2])]
}

fn mix_rgb(a: [u8; 3], b: [u8; 3], t: f64) -> [u8; 3] {
    let ch = |x: u8, y: u8| {
        (f64::from(x) + (f64::from(y) - f64::from(x)) * t)
            .round()
            .clamp(0.0, 255.0) as u8
    };
    [ch(a[0], b[0]), ch(a[1], b[1]), ch(a[2], b[2])]
}

/// Derive a dark-theme palette purely from the active kit's validated tokens so both light
/// and dark modes preserve the brand palette and pass WCAG AA text (4.5:1) and control (3:1) checks.
fn dark_tokens(light: &BTreeMap<String, String>) -> Result<BTreeMap<String, String>> {
    let base_100 = parse_rgb(light.get("base-100").ok_or("brand-colour")?)?;
    let base_200 = parse_rgb(light.get("base-200").ok_or("brand-colour")?)?;
    let base_content = parse_rgb(light.get("base-content").ok_or("brand-colour")?)?;

    let (ink, paper, paper_subtle) = if rgb_luminance(base_100) >= rgb_luminance(base_content) {
        (base_content, base_100, base_200)
    } else {
        (base_100, base_content, base_content)
    };

    let dark_base_100 = if rgb_luminance(ink) <= 0.020 {
        ink
    } else {
        let mut lo = 0.0_f64;
        let mut hi = 1.0_f64;
        for _ in 0..24 {
            let mid = (lo + hi) * 0.5;
            if rgb_luminance(scale_rgb(ink, mid)) <= 0.020 {
                lo = mid;
            } else {
                hi = mid;
            }
        }
        scale_rgb(ink, lo)
    };
    let dark_base_200 = scale_rgb(dark_base_100, 0.72);
    let dark_base_300 = {
        let candidate = mix_rgb(dark_base_100, paper, 0.07);
        if rgb_luminance(candidate) <= 0.032 {
            candidate
        } else {
            let mut lo = 0.0_f64;
            let mut hi = 0.07_f64;
            for _ in 0..24 {
                let mid = (lo + hi) * 0.5;
                if rgb_luminance(mix_rgb(dark_base_100, paper, mid)) <= 0.032 {
                    lo = mid;
                } else {
                    hi = mid;
                }
            }
            mix_rgb(dark_base_100, paper, lo)
        }
    };
    let surface_lum = rgb_luminance(dark_base_300);
    let dark_base_content = if contrast_ratio(rgb_luminance(paper_subtle), surface_lum) >= 4.5 {
        paper_subtle
    } else {
        paper
    };
    let dark_control_content = scale_rgb(dark_base_100, 0.60);
    let content_lum = rgb_luminance(dark_control_content);

    let mut dark = BTreeMap::new();
    dark.insert("base-100".to_owned(), format_rgb(dark_base_100));
    dark.insert("base-200".to_owned(), format_rgb(dark_base_200));
    dark.insert("base-300".to_owned(), format_rgb(dark_base_300));
    dark.insert("base-content".to_owned(), format_rgb(dark_base_content));

    for name in [
        "primary",
        "secondary",
        "accent",
        "neutral",
        "info",
        "success",
        "warning",
        "error",
    ] {
        let rgb = parse_rgb(light.get(name).ok_or("brand-colour")?)?;
        let mut lo = 0.0_f64;
        let mut hi = 1.0_f64;
        for _ in 0..24 {
            let mid = (lo + hi) * 0.5;
            let lum = rgb_luminance(mix_rgb(rgb, paper, mid));
            if contrast_ratio(lum, surface_lum) >= 4.5 && contrast_ratio(lum, content_lum) >= 4.5 {
                hi = mid;
            } else {
                lo = mid;
            }
        }
        dark.insert(name.to_owned(), format_rgb(mix_rgb(rgb, paper, hi)));
        dark.insert(format!("{name}-content"), format_rgb(dark_control_content));
    }
    Ok(dark)
}

fn collect_token_css(tokens: &BTreeMap<String, String>, out: &mut String) -> Result<()> {
    let mut values = BTreeMap::new();
    let mut add = |name: &str| -> Result<()> {
        let colour = tokens.get(name).ok_or("brand-colour")?;
        values.insert(name.to_string(), luminance(colour)?);
        out.push_str(&format!("--color-{name}:{colour};"));
        Ok(())
    };
    let bases = ["base-100", "base-200", "base-300"];
    let controls = [
        "primary",
        "secondary",
        "accent",
        "neutral",
        "info",
        "success",
        "warning",
        "error",
    ];
    for name in bases {
        add(name)?;
    }
    add("base-content")?;
    for name in controls {
        add(name)?;
        add(&format!("{name}-content"))?;
    }
    if values.len() != tokens.len() {
        return Err("brand-colour");
    }
    validate_contrast(&values)
}

fn theme(tokens: BTreeMap<String, String>, font: &str) -> Result<String> {
    if !matches!(font, "system-ui" | "sans-serif" | "serif" | "monospace") {
        return Err("brand-font");
    }
    let mut css =
        format!(":root{{color-scheme:light;--font-sans:{font};font-family:var(--font-sans);");
    collect_token_css(&tokens, &mut css)?;
    css.push_str("--radius-selector:0.5rem;--radius-field:0.5rem;--radius-box:1rem;--size-selector:0.25rem;--size-field:0.25rem;--border:1px;--depth:0;--noise:0;}");
    css.push_str(":root[data-theme=\"light\"]{color-scheme:light;}");

    let dark = dark_tokens(&tokens)?;
    let mut dark_vars = String::new();
    collect_token_css(&dark, &mut dark_vars)?;
    css.push_str(&format!(
        "@media (prefers-color-scheme:dark){{:root:not([data-theme=\"light\"]){{color-scheme:dark;{dark_vars}}}}}:root[data-theme=\"dark\"]{{color-scheme:dark;{dark_vars}}}"
    ));
    Ok(css)
}

fn logo(data: &[u8]) -> Result<Vec<u8>> {
    if data.len() > 512 * 1024 {
        return Err("brand-logo");
    }
    let mut decoder = png::Decoder::new(Cursor::new(data));
    decoder.set_limits(png::Limits {
        bytes: 8 * 1024 * 1024,
    });
    decoder.set_transformations(png::Transformations::normalize_to_color8());
    let header = decoder.read_header_info().map_err(|_| "brand-logo")?;
    if header.width == 0 || header.height == 0 || header.width > 2048 || header.height > 512 {
        return Err("brand-logo");
    }
    let mut reader = decoder.read_info().map_err(|_| "brand-logo")?;
    if reader.info().animation_control.is_some() {
        return Err("brand-logo");
    }
    let mut pixels = vec![0; reader.output_buffer_size().ok_or("brand-logo")?];
    let info = reader.next_frame(&mut pixels).map_err(|_| "brand-logo")?;
    reader.finish().map_err(|_| "brand-logo")?;
    let mut output = Vec::new();
    let mut encoder = png::Encoder::new(&mut output, info.width, info.height);
    encoder.set_color(info.color_type);
    encoder.set_depth(info.bit_depth);
    let mut writer = encoder.write_header().map_err(|_| "brand-logo")?;
    writer
        .write_image_data(&pixels[..info.buffer_size()])
        .map_err(|_| "brand-logo")?;
    writer.finish().map_err(|_| "brand-logo")?;
    if output.len() > 512 * 1024 {
        return Err("brand-logo");
    }
    Ok(output)
}

/// Validate a PNG logo (size <= 512 KiB, dimensions <= 2048x512 before decode,
/// static image) and re-encode pixels without metadata.
pub fn clean_logo(data: &[u8]) -> Result<Vec<u8>> {
    logo(data)
}

impl Kit {
    pub fn load(root: &Path, id: &str, dictionary: &str) -> Result<Self> {
        if id.is_empty()
            || !id
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
        {
            return Err("brand-file");
        }
        let path = root.join(id);
        let vendor: Vendor = read(&root.join("vendor.toml"))?;
        let identity: Identity = read(&path.join("brand.toml"))?;
        label(&identity.name)?;
        label(&vendor.name)?;
        let voice: Voice = read(&path.join("voice.toml"))?;
        let tokens: BTreeMap<String, String> = read(&path.join("tokens.toml"))?;
        let css = theme(tokens.clone(), &identity.font)?;
        let mut messages = FluentBundle::new_concurrent(vec![
            "en-GB"
                .parse::<unic_langid::LanguageIdentifier>()
                .map_err(|_| "brand-label")?,
        ]);
        messages.set_use_isolating(false);
        messages
            .add_resource(FluentResource::try_new(dictionary.into()).map_err(|_| "brand-label")?)
            .map_err(|_| "brand-label")?;
        let registry = crate::plugin::registry()?;
        for (key, value) in &voice.labels {
            if !registry.values().any(|p| p.name == *key) {
                return Err("brand-label");
            }
            label(value)?;
        }
        let image = path.join("logo.png");
        let logo = match fs::metadata(&image) {
            Ok(meta) if meta.is_file() && meta.len() <= 512 * 1024 => {
                Some(logo(&fs::read(image).map_err(|_| "brand-logo")?)?)
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
            _ => return Err("brand-logo"),
        };
        let kit = Self {
            name: identity.name,
            vendor,
            css,
            logo,
            font: identity.font,
            tokens,
            labels: voice.labels,
            messages: Arc::new(messages),
        };
        for p in registry.values() {
            label(&kit.text(&p.name)?)?;
        }
        Ok(kit)
    }

    /// The same kit with other wording for some labels, given as TOML `key = "text"` lines. A
    /// name the brand chose for itself stays, and a key that names no label is an error.
    pub fn reworded(&self, wording: &str) -> Result<Self> {
        let wording: BTreeMap<String, String> =
            toml::from_str(wording).map_err(|_| "brand-label")?;
        let mut kit = self.clone();
        for (key, value) in wording {
            if self.messages.get_message(&key).is_none() {
                return Err("brand-label");
            }
            kit.labels.entry(key).or_insert(value);
        }
        Ok(kit)
    }

    pub fn primary_colour(&self) -> &str {
        self.tokens
            .get("primary")
            .map(String::as_str)
            .unwrap_or("#005b50")
    }

    pub fn validate_accent(&self, colour: &str) -> Result<String> {
        validate_accent_tokens(&self.tokens, &self.font, colour).map(|(hex, _)| hex)
    }

    /// Derive print colours for white paper from the kit's validated tokens
    /// (and optional company accent override) with guaranteed WCAG contrast.
    pub fn print_palette(&self, accent_override: Option<&str>) -> Result<PrintPalette> {
        let white = [255, 255, 255];
        let white_lum = rgb_luminance(white);
        let base_100 = parse_rgb(self.tokens.get("base-100").ok_or("brand-colour")?)?;
        let base_300 = parse_rgb(self.tokens.get("base-300").ok_or("brand-colour")?)?;
        let base_content = parse_rgb(self.tokens.get("base-content").ok_or("brand-colour")?)?;
        let base_ink = if rgb_luminance(base_content) <= rgb_luminance(base_100) {
            base_content
        } else {
            base_100
        };

        let ink = if contrast_ratio(rgb_luminance(base_ink), white_lum) >= 7.0 {
            base_ink
        } else {
            let mut lo = 0.0_f64;
            let mut hi = 1.0_f64;
            for _ in 0..24 {
                let mid = (lo + hi) * 0.5;
                if contrast_ratio(rgb_luminance(scale_rgb(base_ink, mid)), white_lum) >= 7.0 {
                    lo = mid;
                } else {
                    hi = mid;
                }
            }
            scale_rgb(base_ink, lo)
        };

        // Lighten `ink` toward white paper while keeping >= 4.6:1 readable AA contrast.
        let muted_ink = {
            let mut lo = 0.0_f64;
            let mut hi = 1.0_f64;
            for _ in 0..24 {
                let mid = (lo + hi) * 0.5;
                if contrast_ratio(rgb_luminance(mix_rgb(ink, white, mid)), white_lum) >= 4.6 {
                    lo = mid;
                } else {
                    hi = mid;
                }
            }
            mix_rgb(ink, white, lo)
        };

        let primary_hex = match accent_override {
            Some(colour) => self.validate_accent(colour)?,
            None => self.tokens.get("primary").ok_or("brand-colour")?.clone(),
        };
        let base_rule_dark = parse_rgb(&primary_hex)?;
        let rule_dark = if contrast_ratio(rgb_luminance(base_rule_dark), white_lum) >= 3.0 {
            base_rule_dark
        } else {
            ink
        };

        let rule_light = if contrast_ratio(rgb_luminance(base_300), white_lum) >= 1.3 {
            base_300
        } else {
            let mut lo = 0.0_f64;
            let mut hi = 1.0_f64;
            for _ in 0..24 {
                let mid = (lo + hi) * 0.5;
                if contrast_ratio(rgb_luminance(mix_rgb(base_300, ink, mid)), white_lum) >= 1.3 {
                    hi = mid;
                } else {
                    lo = mid;
                }
            }
            mix_rgb(base_300, ink, hi)
        };

        Ok(PrintPalette {
            ink,
            muted_ink,
            rule_dark,
            rule_light,
        })
    }

    pub fn theme_css(&self, accent_colour: Option<&str>) -> Result<String> {
        match accent_colour {
            Some(colour) => {
                validate_accent_tokens(&self.tokens, &self.font, colour).map(|(_, css)| css)
            }
            None => Ok(self.css.clone()),
        }
    }

    pub fn effective_name<'a>(&'a self, overrides: Option<&'a BrandOverride>) -> &'a str {
        overrides
            .and_then(|o| o.display_name.as_deref())
            .unwrap_or(&self.name)
    }

    pub fn effective_logo<'a>(&'a self, overrides: Option<&'a BrandOverride>) -> Option<&'a [u8]> {
        match overrides {
            Some(o) if o.logo_removed => None,
            Some(o) if o.logo_png.is_some() => o.logo_png.as_deref(),
            _ => self.logo.as_deref(),
        }
    }

    pub fn text(&self, key: &str) -> Result<String> {
        self.text_with(key, &[])
    }

    /// Resolve a translated label, interpolating any Fluent arguments in `vars`.
    pub fn text_with(&self, key: &str, vars: &[(&str, &str)]) -> Result<String> {
        if vars.is_empty()
            && let Some(value) = self.labels.get(key)
        {
            return Ok(value.clone());
        }
        let pattern = self
            .messages
            .get_message(key)
            .and_then(|msg| msg.value())
            .ok_or("brand-label")?;
        let mut args = FluentArgs::new();
        args.set("vendor", self.vendor.name.as_str());
        for &(name, value) in vars {
            args.set(name, value);
        }
        let mut errors = vec![];
        let result = self
            .messages
            .format_pattern(pattern, Some(&args), &mut errors);
        if !errors.is_empty() {
            return Err("brand-label");
        }
        Ok(result.into_owned())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_css_injection_and_invisible_controls() {
        let mut tokens: BTreeMap<String, String> =
            toml::from_str(include_str!("../../../brand/default/tokens.toml")).unwrap();
        let css = theme(tokens.clone(), "system-ui").unwrap();
        assert!(css.contains("--color-primary:"));
        assert!(css.contains("@media (prefers-color-scheme:dark)"));
        assert!(css.contains(":root[data-theme=\"dark\"]"));
        assert!(css.contains(":root[data-theme=\"light\"]"));
        let dark = dark_tokens(&tokens).unwrap();
        assert_ne!(dark["base-100"], tokens["base-100"]);
        assert_ne!(dark["primary"], tokens["primary"]);
        assert_eq!(theme(tokens.clone(), "url(remote)"), Err("brand-font"));
        tokens.insert("primary".into(), tokens["base-100"].clone());
        assert_eq!(theme(tokens.clone(), "system-ui"), Err("brand-contrast"));
        tokens.insert("primary".into(), "#000000;}body{".into());
        assert_eq!(theme(tokens, "system-ui"), Err("brand-colour"));
    }

    #[test]
    fn dark_theme_tokens_meet_contrast_with_default_and_custom_accents() {
        let tokens: BTreeMap<String, String> =
            toml::from_str(include_str!("../../../brand/default/tokens.toml")).unwrap();
        for accent in ["#005b50", "#1d4ed8", "#aa3c12", "#6b21a8"] {
            let mut updated = tokens.clone();
            updated.insert("primary".to_owned(), accent.to_owned());
            let css = theme(updated.clone(), "system-ui").unwrap();
            assert!(css.contains(&format!("--color-primary:{accent};")));
            let dark = dark_tokens(&updated).unwrap();
            let mut dark_values = BTreeMap::new();
            for (k, v) in &dark {
                dark_values.insert(k.clone(), luminance(v).unwrap());
            }
            validate_contrast(&dark_values).unwrap();
            assert!(contrast_ratio(dark_values["primary"], dark_values["base-300"],) >= 4.5);
            assert!(contrast_ratio(dark_values["primary"], dark_values["primary-content"],) >= 4.5);
        }
    }

    #[test]
    fn labels_count_graphemes_and_reject_controls() {
        assert!(label(&"e\u{301}".repeat(40)).is_ok());
        assert!(label(&"e\u{301}".repeat(41)).is_err());
        assert!(label("bad\nlabel").is_err());
    }

    fn png_data(width: u32) -> Vec<u8> {
        let mut data = Vec::new();
        let mut encoder = png::Encoder::new(&mut data, width, 1);
        encoder
            .add_text_chunk("Comment".into(), "untrusted metadata".into())
            .unwrap();
        let mut writer = encoder.write_header().unwrap();
        writer.write_image_data(&vec![0; width as usize]).unwrap();
        writer.finish().unwrap();
        data
    }

    #[test]
    fn logos_have_bounded_dimensions_and_no_metadata() {
        let image = logo(&png_data(32)).unwrap();
        assert!(!image.windows(4).any(|bytes| bytes == b"tEXt"));
        assert!(logo(&png_data(2049)).is_err());
        assert!(logo(&vec![0; 512 * 1024 + 1]).is_err());
        assert!(logo(b"invalid").is_err());
    }

    #[test]
    fn brand_override_validation_and_resolution() {
        assert_eq!(validate_display_name("  Acme Co  ").unwrap(), "Acme Co");
        assert_eq!(
            validate_display_name(&"e\u{301}".repeat(40)).unwrap(),
            "e\u{301}".repeat(40)
        );
        assert_eq!(
            validate_display_name(&"e\u{301}".repeat(41)),
            Err("brand-label")
        );
        assert_eq!(validate_display_name("   "), Err("brand-label"));
        assert_eq!(validate_display_name("Acme\n"), Err("brand-label"));

        assert_eq!(validate_default_accent("#1D4ED8").unwrap(), "#1d4ed8");
        assert_eq!(validate_default_accent("#fff"), Err("brand-colour"));
        assert_eq!(validate_default_accent("1d4ed8"), Err("brand-colour"));
        // Fails contrast against white text and page background.
        assert_eq!(validate_default_accent("#ff0000"), Err("brand-contrast"));
        // #767676 passes white (4.54:1) but fails against base-200 page background (4.07:1).
        assert_eq!(validate_default_accent("#767676"), Err("brand-contrast"));

        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../brand");
        let mut kit = Kit::load(
            &root,
            "default",
            include_str!("../../web/locales/en-GB.ftl"),
        )
        .unwrap();
        kit.logo = Some(vec![9, 9, 9]);
        let overrides = BrandOverride {
            display_name: Some("Northwind".to_owned()),
            accent_colour: Some("#1d4ed8".to_owned()),
            logo_png: None,
            logo_removed: true,
        };
        assert_eq!(kit.effective_name(Some(&overrides)), "Northwind");
        assert_eq!(kit.effective_logo(Some(&overrides)), None);
        assert!(
            kit.theme_css(overrides.accent_colour.as_deref())
                .unwrap()
                .contains("--color-primary:#1d4ed8;")
        );
    }

    #[test]
    fn dark_theme_derives_surfaces_and_foregrounds_from_a_second_synthetic_kit() {
        let default_tokens: BTreeMap<String, String> =
            toml::from_str(include_str!("../../../brand/default/tokens.toml")).unwrap();
        let default_dark = dark_tokens(&default_tokens).unwrap();

        let dir =
            std::env::temp_dir().join(format!("backbone-synthetic-kit-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let kit_dir = dir.join("plum");
        fs::create_dir_all(&kit_dir).unwrap();
        fs::write(
            dir.join("vendor.toml"),
            "name = \"Vendor\"\ntagline = \"Tagline\"\nwebsite = \"\"\n",
        )
        .unwrap();
        fs::write(
            kit_dir.join("brand.toml"),
            "name = \"Plum Co\"\nfont = \"serif\"\n",
        )
        .unwrap();
        fs::write(kit_dir.join("voice.toml"), "[labels]\n").unwrap();
        let synthetic_tokens = r##"
base-100 = "#fcf8f2"
base-200 = "#f2ebe0"
base-300 = "#e4d9c8"
base-content = "#241621"
primary = "#6d1b4b"
primary-content = "#fffaf5"
secondary = "#3c3056"
secondary-content = "#fffaf5"
accent = "#9a3412"
accent-content = "#fffaf5"
neutral = "#241621"
neutral-content = "#fffaf5"
info = "#1e4b7a"
info-content = "#fffaf5"
success = "#165c3a"
success-content = "#fffaf5"
warning = "#7c4700"
warning-content = "#fffaf5"
error = "#9e1c2e"
error-content = "#fffaf5"
"##;
        fs::write(kit_dir.join("tokens.toml"), synthetic_tokens).unwrap();

        let kit = Kit::load(&dir, "plum", include_str!("../../web/locales/en-GB.ftl")).unwrap();
        let _ = fs::remove_dir_all(&dir);

        let plum_tokens: BTreeMap<String, String> = toml::from_str(synthetic_tokens).unwrap();
        let plum_dark = dark_tokens(&plum_tokens).unwrap();

        // Dark surfaces, foregrounds and control text come from the active kit, not fixed defaults.
        for key in [
            "base-100",
            "base-200",
            "base-300",
            "base-content",
            "primary",
            "primary-content",
            "neutral",
            "neutral-content",
        ] {
            assert_ne!(
                plum_dark[key], default_dark[key],
                "{key} must derive from active kit tokens"
            );
        }
        assert_eq!(plum_dark["base-100"], "#241621");
        assert_eq!(plum_dark["base-content"], "#f2ebe0");

        let mut dark_values = BTreeMap::new();
        for (k, v) in &plum_dark {
            dark_values.insert(k.clone(), luminance(v).unwrap());
        }
        validate_contrast(&dark_values).unwrap();

        let overridden_css = kit.theme_css(Some("#1e4b7a")).unwrap();
        assert!(overridden_css.contains("--color-primary:#1e4b7a;"));
        assert!(overridden_css.contains("--color-base-100:#241621;"));
        assert!(overridden_css.contains("--color-base-content:#f2ebe0;"));

        let default_kit = Kit::load(
            &Path::new(env!("CARGO_MANIFEST_DIR")).join("../../brand"),
            "default",
            include_str!("../../web/locales/en-GB.ftl"),
        )
        .unwrap();
        let default_print = default_kit.print_palette(None).unwrap();
        let plum_print = kit.print_palette(Some("#1e4b7a")).unwrap();
        assert_ne!(default_print, plum_print);
        let white_lum = rgb_luminance([255, 255, 255]);
        for palette in [default_print, plum_print] {
            assert!(contrast_ratio(rgb_luminance(palette.ink), white_lum) >= 7.0);
            assert!(contrast_ratio(rgb_luminance(palette.muted_ink), white_lum) >= 4.5);
            assert!(contrast_ratio(rgb_luminance(palette.rule_dark), white_lum) >= 3.0);
            assert!(contrast_ratio(rgb_luminance(palette.rule_light), white_lum) >= 1.25);
        }
        assert_eq!(plum_print.rule_dark, [0x1e, 0x4b, 0x7a]);
    }
}
