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

pub struct Kit {
    pub name: String,
    pub vendor: Vendor,
    pub css: String,
    pub logo: Option<Vec<u8>>,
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

fn theme(tokens: BTreeMap<String, String>, font: &str) -> Result<String> {
    if !matches!(font, "system-ui" | "sans-serif" | "serif" | "monospace") {
        return Err("brand-font");
    }
    let mut css =
        format!(":root{{color-scheme:light;--font-sans:{font};font-family:var(--font-sans);");
    let mut values = BTreeMap::new();
    let mut add = |name: &str| -> Result<()> {
        let colour = tokens.get(name).ok_or("brand-colour")?;
        values.insert(name.to_string(), luminance(colour)?);
        css.push_str(&format!("--color-{name}:{colour};"));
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
    let check = |a: &str, b: &str, min: f64| -> Result<()> {
        let (x, y) = (values[a], values[b]);
        if (x.max(y) + 0.05) / (x.min(y) + 0.05) < min {
            return Err("brand-contrast");
        }
        Ok(())
    };
    for base in bases {
        check(base, "base-content", 4.5)?;
        for control in controls {
            check(base, control, 3.0)?;
        }
    }
    for name in controls {
        check(name, &format!("{name}-content"), 4.5)?;
    }
    css.push_str("--radius-selector:0.5rem;--radius-field:0.5rem;--radius-box:1rem;--size-selector:0.25rem;--size-field:0.25rem;--border:1px;--depth:0;--noise:0;}");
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
    if header.width > 2048 || header.height > 512 {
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
    Ok(output)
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
        let css = theme(read(&path.join("tokens.toml"))?, &identity.font)?;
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
            labels: voice.labels,
            messages,
        };
        for p in registry.values() {
            label(&kit.text(&p.name)?)?;
        }
        Ok(kit)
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
        assert_eq!(theme(tokens.clone(), "url(remote)"), Err("brand-font"));
        tokens.insert("primary".into(), tokens["base-100"].clone());
        assert_eq!(theme(tokens.clone(), "system-ui"), Err("brand-contrast"));
        tokens.insert("primary".into(), "#000000;}body{".into());
        assert_eq!(theme(tokens, "system-ui"), Err("brand-colour"));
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
}
