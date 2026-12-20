use fluent_bundle::{FluentArgs, FluentResource, concurrent::FluentBundle};
use serde::{Deserialize, de::DeserializeOwned};
use std::{collections::BTreeMap, fs, io::Cursor, path::Path};
use unicode_segmentation::UnicodeSegmentation;

#[derive(Deserialize)]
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

pub struct Kit {
    pub name: String,
    pub vendor: Vendor,
    pub css: String,
    pub logo: Option<Vec<u8>>,
    font: String,
    tokens: BTreeMap<String, String>,
    labels: BTreeMap<String, String>,
    messages: FluentBundle<FluentResource>,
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
    let rgb =
        hex::decode(value.strip_prefix('#').ok_or("brand-colour")?).map_err(|_| "brand-colour")?;
    if rgb.len() != 3 {
        return Err("brand-colour");
    }
    let linear = |byte: u8| {
        let v = f64::from(byte) / 255.0;
        if v <= 0.04045 {
            v / 12.92
        } else {
            ((v + 0.055) / 1.055).powf(2.4)
        }
    };
    Ok(linear(rgb[0]) * 0.2126 + linear(rgb[1]) * 0.7152 + linear(rgb[2]) * 0.0722)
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

fn mix_with_white(rgb: [u8; 3], t: f64) -> String {
    let ch = |byte: u8| {
        (f64::from(byte) + (255.0 - f64::from(byte)) * t)
            .round()
            .clamp(0.0, 255.0) as u8
    };
    format!("#{:02x}{:02x}{:02x}", ch(rgb[0]), ch(rgb[1]), ch(rgb[2]))
}

/// Derive a dark-theme palette from the kit's tokens so both light and dark modes preserve
/// the brand accent hue and pass WCAG AA text (4.5:1) and control (3:1) contrast checks.
fn dark_tokens(light: &BTreeMap<String, String>) -> Result<BTreeMap<String, String>> {
    const DARK_BASE_100: &str = "#162230";
    const DARK_BASE_200: &str = "#0f1924";
    const DARK_BASE_300: &str = "#213245";
    const DARK_BASE_CONTENT: &str = "#f5f2eb";
    const DARK_CONTROL_CONTENT: &str = "#0b141d";

    let mut dark = BTreeMap::new();
    dark.insert("base-100".to_owned(), DARK_BASE_100.to_owned());
    dark.insert("base-200".to_owned(), DARK_BASE_200.to_owned());
    dark.insert("base-300".to_owned(), DARK_BASE_300.to_owned());
    dark.insert("base-content".to_owned(), DARK_BASE_CONTENT.to_owned());

    let surface_lum = luminance(DARK_BASE_300)?;
    let content_lum = luminance(DARK_CONTROL_CONTENT)?;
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
            let lum = luminance(&mix_with_white(rgb, mid))?;
            if contrast_ratio(lum, surface_lum) >= 4.5 && contrast_ratio(lum, content_lum) >= 4.5 {
                hi = mid;
            } else {
                lo = mid;
            }
        }
        dark.insert(name.to_owned(), mix_with_white(rgb, hi));
        dark.insert(format!("{name}-content"), DARK_CONTROL_CONTENT.to_owned());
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
            messages,
        };
        for p in registry.values() {
            label(&kit.text(&p.name)?)?;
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
        if let Some(value) = self.labels.get(key) {
            return Ok(value.clone());
        }
        let pattern = self
            .messages
            .get_message(key)
            .and_then(|msg| msg.value())
            .ok_or("brand-label")?;
        let mut args = FluentArgs::new();
        args.set("vendor", self.vendor.name.as_str());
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
}
