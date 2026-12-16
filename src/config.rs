use std::env;
use std::fs;
use std::path::PathBuf;
use std::time::SystemTime;

use resvg::tiny_skia::Color;
use serde::{Deserialize, Deserializer, Serialize, Serializer};

use crate::model::Urgency;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Rgba(pub u8, pub u8, pub u8, pub u8);

impl Rgba {
    pub fn to_skia(self) -> Color {
        Color::from_rgba8(self.0, self.1, self.2, self.3)
    }

    pub fn from_hex(raw: &str) -> Result<Self, String> {
        let hex = raw.trim().strip_prefix('#').unwrap_or(raw.trim());
        match hex.len() {
            6 => {
                let r = u8::from_str_radix(&hex[0..2], 16).map_err(|e| e.to_string())?;
                let g = u8::from_str_radix(&hex[2..4], 16).map_err(|e| e.to_string())?;
                let b = u8::from_str_radix(&hex[4..6], 16).map_err(|e| e.to_string())?;
                Ok(Self(r, g, b, 0xff))
            }
            8 => {
                let r = u8::from_str_radix(&hex[0..2], 16).map_err(|e| e.to_string())?;
                let g = u8::from_str_radix(&hex[2..4], 16).map_err(|e| e.to_string())?;
                let b = u8::from_str_radix(&hex[4..6], 16).map_err(|e| e.to_string())?;
                let a = u8::from_str_radix(&hex[6..8], 16).map_err(|e| e.to_string())?;
                Ok(Self(r, g, b, a))
            }
            _ => Err(format!(
                "Geçersiz renk değeri '{raw}' (#RRGGBB veya #RRGGBBAA bekleniyor)"
            )),
        }
    }

    pub fn to_hex(self) -> String {
        if self.3 == 0xff {
            format!("#{:02x}{:02x}{:02x}", self.0, self.1, self.2)
        } else {
            format!("#{:02x}{:02x}{:02x}{:02x}", self.0, self.1, self.2, self.3)
        }
    }
}

impl Serialize for Rgba {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&self.to_hex())
    }
}

impl<'de> Deserialize<'de> for Rgba {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let s = String::deserialize(deserializer)?;
        Self::from_hex(&s).map_err(serde::de::Error::custom)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum AnchorPos {
    #[default]
    TopRight,
    TopLeft,
    TopCenter,
    BottomRight,
    BottomLeft,
    BottomCenter,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Rule {
    pub app_name: Option<String>,
    pub summary: Option<String>,
    pub body: Option<String>,
    pub urgency: Option<Urgency>,
    pub set_urgency: Option<Urgency>,
    pub timeout_ms: Option<u64>,
    pub border_color: Option<Rgba>,
    pub background: Option<Rgba>,
    pub suppress: Option<bool>,
    pub skip_history: Option<bool>,
    pub bypass_dnd: Option<bool>,
}

impl Rule {
    pub fn matches(&self, app_name: &str, summary: &str, body: &str, urgency: Urgency) -> bool {
        if let Some(expected_u) = self.urgency
            && expected_u != urgency
        {
            return false;
        }
        if let Some(pat) = &self.app_name
            && !wildcard_match(pat, app_name)
        {
            return false;
        }
        if let Some(pat) = &self.summary
            && !text_match(pat, summary)
        {
            return false;
        }
        if let Some(pat) = &self.body
            && !text_match(pat, body)
        {
            return false;
        }
        true
    }
}

#[derive(Debug, Clone, Default)]
pub struct ResolvedRule {
    pub urgency: Option<Urgency>,
    pub timeout_ms: Option<u64>,
    pub border_color: Option<Rgba>,
    pub background: Option<Rgba>,
    pub suppress: bool,
    pub skip_history: bool,
    pub bypass_dnd: bool,
}

pub fn wildcard_match(pattern: &str, text: &str) -> bool {
    let p: Vec<char> = pattern.to_lowercase().chars().collect();
    let t: Vec<char> = text.to_lowercase().chars().collect();
    let (mut pi, mut ti) = (0usize, 0usize);
    let (mut star_idx, mut match_idx) = (None, 0usize);

    while ti < t.len() {
        if pi < p.len() && (p[pi] == '?' || p[pi] == t[ti]) {
            pi += 1;
            ti += 1;
        } else if pi < p.len() && p[pi] == '*' {
            star_idx = Some(pi);
            match_idx = ti;
            pi += 1;
        } else if let Some(si) = star_idx {
            pi = si + 1;
            match_idx += 1;
            ti = match_idx;
        } else {
            return false;
        }
    }

    while pi < p.len() && p[pi] == '*' {
        pi += 1;
    }
    pi == p.len()
}

fn text_match(pattern: &str, text: &str) -> bool {
    if pattern.contains('*') || pattern.contains('?') {
        wildcard_match(pattern, text)
    } else {
        text.to_lowercase().contains(&pattern.to_lowercase())
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct Config {
    pub anchor: AnchorPos,
    pub background: Rgba,
    pub surface_secondary: Rgba,
    pub text_primary: Rgba,
    pub text_secondary: Rgba,
    pub accent: Rgba,
    pub border_low: Rgba,
    pub border_normal: Rgba,
    pub border_critical: Rgba,
    pub card_width: u32,
    pub margin: i32,
    pub padding: f32,
    pub card_gap: f32,
    pub border_radius: f32,
    pub icon_size: u32,
    pub icon_theme: String,
    pub group_duplicates: bool,
    pub max_visible: usize,
    pub history_limit: usize,
    pub persist_history: bool,
    pub timeout_low_ms: u64,
    pub timeout_normal_ms: u64,
    pub timeout_critical_ms: u64,
    pub rules: Vec<Rule>,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            anchor: AnchorPos::TopRight,
            // Soft-Edge Koyu Tema
            background: Rgba(0x14, 0x16, 0x1a, 0xe0), // #14161ae0 (%88)
            surface_secondary: Rgba(0x1f, 0x22, 0x29, 0xff), // #1f2229
            text_primary: Rgba(0xe6, 0xe8, 0xec, 0xff), // #e6e8ec
            text_secondary: Rgba(0x9a, 0xa0, 0xaa, 0xff), // #9aa0aa
            accent: Rgba(0xd6, 0xb8, 0x8d, 0xff),     // #d6b88d
            border_low: Rgba(0x2d, 0x31, 0x3b, 0xff), // #2d313b
            border_normal: Rgba(0xd6, 0xb8, 0x8d, 0x66), // #d6b88d66
            border_critical: Rgba(0xe0, 0x6c, 0x75, 0xff), // #e06c75
            card_width: 320,
            margin: 12,
            padding: 14.0,
            card_gap: 8.0,
            border_radius: 12.0,
            icon_size: 36,
            icon_theme: "Papirus-Dark".to_string(),
            group_duplicates: true,
            max_visible: 5,
            history_limit: 50,
            persist_history: true,
            timeout_low_ms: 3000,
            timeout_normal_ms: 5000,
            timeout_critical_ms: 0,
            rules: Vec::new(),
        }
    }
}

impl Config {
    pub fn resolve_rules(
        &self,
        app_name: &str,
        summary: &str,
        body: &str,
        urgency: Urgency,
    ) -> ResolvedRule {
        let mut resolved = ResolvedRule::default();
        for rule in &self.rules {
            if rule.matches(app_name, summary, body, urgency) {
                if let Some(u) = rule.set_urgency {
                    resolved.urgency = Some(u);
                }
                if let Some(ms) = rule.timeout_ms {
                    resolved.timeout_ms = Some(ms);
                }
                if let Some(c) = rule.border_color {
                    resolved.border_color = Some(c);
                }
                if let Some(bg) = rule.background {
                    resolved.background = Some(bg);
                }
                if let Some(v) = rule.suppress {
                    resolved.suppress = v;
                }
                if let Some(v) = rule.skip_history {
                    resolved.skip_history = v;
                }
                if let Some(v) = rule.bypass_dnd {
                    resolved.bypass_dnd = v;
                }
            }
        }
        resolved
    }

    pub fn path() -> Option<PathBuf> {
        if let Ok(xdg) = env::var("XDG_CONFIG_HOME")
            && !xdg.is_empty()
        {
            return Some(PathBuf::from(xdg).join("lintel").join("config.toml"));
        }
        env::var("HOME").ok().filter(|h| !h.is_empty()).map(|home| {
            PathBuf::from(home)
                .join(".config")
                .join("lintel")
                .join("config.toml")
        })
    }

    pub fn history_path() -> Option<PathBuf> {
        if let Ok(xdg) = env::var("XDG_STATE_HOME")
            && !xdg.is_empty()
        {
            return Some(PathBuf::from(xdg).join("lintel").join("history.json"));
        }
        env::var("HOME").ok().filter(|h| !h.is_empty()).map(|home| {
            PathBuf::from(home)
                .join(".local")
                .join("state")
                .join("lintel")
                .join("history.json")
        })
    }

    pub fn current_mtime() -> Option<SystemTime> {
        let path = Self::path()?;
        fs::metadata(path).ok()?.modified().ok()
    }

    pub fn load_or_default() -> (Self, Option<SystemTime>) {
        let Some(path) = Self::path() else {
            return (Self::default(), None);
        };
        let mtime = fs::metadata(&path).ok().and_then(|m| m.modified().ok());
        let Ok(raw) = fs::read_to_string(&path) else {
            return (Self::default(), mtime);
        };
        match toml::from_str::<Self>(&raw) {
            Ok(cfg) => (cfg, mtime),
            Err(err) => {
                eprintln!(
                    "Uyarı: {} okunamadı ({err}); varsayılan ayarlar kullanılıyor.",
                    path.display()
                );
                (Self::default(), mtime)
            }
        }
    }

    pub fn try_reload() -> Result<(Self, Option<SystemTime>), String> {
        let Some(path) = Self::path() else {
            return Ok((Self::default(), None));
        };
        if !path.exists() {
            return Ok((Self::default(), None));
        }
        let raw = fs::read_to_string(&path)
            .map_err(|e| format!("Yapılandırma okunamadı ({}): {e}", path.display()))?;
        let cfg = toml::from_str::<Self>(&raw)
            .map_err(|e| format!("TOML sözdizimi hatası ({}): {e}", path.display()))?;
        let mtime = fs::metadata(&path).ok().and_then(|m| m.modified().ok());
        Ok((cfg, mtime))
    }

    pub fn write_default_file(force: bool) -> Result<PathBuf, String> {
        let path = Self::path().ok_or_else(|| "Yapılandırma dizini bulunamadı".to_string())?;
        if path.exists() && !force {
            return Err(format!(
                "Dosya zaten var: {} (üzerine yazmak için --force kullanın)",
                path.display()
            ));
        }
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)
                .map_err(|e| format!("Dizin oluşturulamadı ({}): {e}", parent.display()))?;
        }
        let body = toml::to_string_pretty(&Self::default())
            .map_err(|e| format!("TOML üretilemedi: {e}"))?;
        let example_rules = r##"
# Örnek kurallar (isteğe bağlı — başındaki '#' işaretlerini kaldırarak etkinleştirebilirsiniz):
#
# [[rules]]
# app_name = "Ses"
# timeout_ms = 1800
# skip_history = true
#
# [[rules]]
# app_name = "*chromium*"
# summary = "İndirme*"
# border_color = "#98c379"
#
# [[rules]]
# app_name = "Alarm"
# bypass_dnd = true
# timeout_ms = 0
"##;
        let content =
            format!("# lintel yapılandırma dosyası (Soft-Edge Koyu Tema)\n\n{body}{example_rules}");
        fs::write(&path, content)
            .map_err(|e| format!("Dosya yazılamadı ({}): {e}", path.display()))?;
        Ok(path)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hex_roundtrip() {
        let c = Rgba::from_hex("#14161ae0").expect("geçerli RGBA");
        assert_eq!(c, Rgba(0x14, 0x16, 0x1a, 0xe0));
        assert_eq!(c.to_hex(), "#14161ae0");

        let opaque = Rgba::from_hex("#d6b88d").expect("geçerli RGB");
        assert_eq!(opaque, Rgba(0xd6, 0xb8, 0x8d, 0xff));
        assert_eq!(opaque.to_hex(), "#d6b88d");
    }

    #[test]
    fn wildcard_and_rule_resolution() {
        assert!(wildcard_match("*chrom*", "Chromium"));
        assert!(wildcard_match("ses?", "Ses1"));
        assert!(!wildcard_match("mako", "lintel"));

        let toml_src = r##"
            anchor = "bottom-right"
            [[rules]]
            app_name = "Ses*"
            timeout_ms = 1500
            skip_history = true

            [[rules]]
            summary = "pil"
            bypass_dnd = true
            border_color = "#e06c75"
        "##;
        let cfg: Config = toml::from_str(toml_src).expect("TOML ayrıştırılmalı");
        assert_eq!(cfg.anchor, AnchorPos::BottomRight);

        let r1 = cfg.resolve_rules("Ses Seviyesi", "%60", "", Urgency::Normal);
        assert_eq!(r1.timeout_ms, Some(1500));
        assert!(r1.skip_history);
        assert!(!r1.bypass_dnd);

        let r2 = cfg.resolve_rules("Sistem", "Düşük Pil Uyarısı", "", Urgency::Normal);
        assert!(r2.bypass_dnd);
        assert_eq!(r2.border_color, Some(Rgba(0xe0, 0x6c, 0x75, 0xff)));
    }
}
