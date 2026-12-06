// Lo que cuelga de la cuerda, ajustes y persistencia (independiente de Windows).
#![allow(dead_code)]
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

#[derive(Serialize, Deserialize, Clone, Copy, PartialEq, Eq, Debug)]
#[serde(rename_all = "lowercase")]
pub enum Kind {
    Image,
    Note,
    Link,
}

#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct Item {
    pub id: u64,
    pub kind: Kind,
    pub created: u64,
    #[serde(default)]
    pub pinned: bool,
    #[serde(default)]
    pub pinned_at: u64,
    /// Nombre del archivo dentro de `imagenes/` (solo imágenes). La miniatura es `miniaturas/<stem>.png`.
    #[serde(default)]
    pub file: String,
    /// Texto de la nota o dirección del enlace.
    #[serde(default)]
    pub text: String,
    /// Texto leído en la imagen (OCR de Windows). None = pendiente.
    #[serde(default)]
    pub ocr: Option<String>,
    /// "captura" o "portapapeles".
    #[serde(default)]
    pub source: String,
    #[serde(default)]
    pub hash: u64,
    /// Nombre original del archivo, si venía de uno.
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub w: u32,
    #[serde(default)]
    pub h: u32,
}

impl Item {
    pub fn stem(&self) -> String {
        Path::new(&self.file).file_stem().map(|s| s.to_string_lossy().to_string()).unwrap_or_default()
    }
    pub fn title(&self) -> String {
        match self.kind {
            Kind::Image => {
                if !self.name.is_empty() {
                    Path::new(&self.name).file_stem().map(|s| s.to_string_lossy().to_string()).unwrap_or(self.name.clone())
                } else if self.source == "captura" {
                    "Captura de pantalla".into()
                } else {
                    "Imagen copiada".into()
                }
            }
            Kind::Note => self.text.lines().map(|l| l.trim()).find(|l| !l.is_empty()).unwrap_or("Nota").to_string(),
            Kind::Link => split_url(&self.text).0,
        }
    }
    pub fn haystack(&self) -> String {
        let mut s = String::new();
        s.push_str(&self.title());
        s.push(' ');
        s.push_str(&self.text);
        s.push(' ');
        s.push_str(&self.name);
        if let Some(o) = &self.ocr {
            s.push(' ');
            s.push_str(o);
        }
        if self.kind == Kind::Image {
            s.push_str(if self.source == "captura" { " captura imagen" } else { " imagen" });
        }
        if self.kind == Kind::Link {
            s.push_str(" enlace");
        }
        if self.kind == Kind::Note {
            s.push_str(" nota texto");
        }
        normalize(&s)
    }
    pub fn matches(&self, query: &str) -> bool {
        let q = normalize(query);
        let hay = self.haystack();
        q.split_whitespace().all(|t| hay.contains(t))
    }
}

/// Minúsculas y sin tildes, para buscar sin preocuparse de acentos.
pub fn normalize(s: &str) -> String {
    s.chars()
        .flat_map(|c| c.to_lowercase())
        .map(|c| match c {
            'á' | 'à' | 'ä' | 'â' | 'ã' => 'a',
            'é' | 'è' | 'ë' | 'ê' => 'e',
            'í' | 'ì' | 'ï' | 'î' => 'i',
            'ó' | 'ò' | 'ö' | 'ô' | 'õ' => 'o',
            'ú' | 'ù' | 'ü' | 'û' => 'u',
            'ñ' => 'n',
            'ç' => 'c',
            '\n' | '\r' | '\t' => ' ',
            c => c,
        })
        .collect()
}

pub fn is_url(t: &str) -> bool {
    let t = t.trim();
    if t.is_empty() || t.len() > 2048 || t.chars().any(|c| c.is_whitespace()) {
        return false;
    }
    let l = t.to_ascii_lowercase();
    (l.starts_with("http://") || l.starts_with("https://") || l.starts_with("www.")) && l.contains('.')
}

/// (sitio, ruta) de una dirección web.
pub fn split_url(u: &str) -> (String, String) {
    let mut rest = u.trim();
    for p in ["https://", "http://", "HTTPS://", "HTTP://"] {
        if let Some(r) = rest.strip_prefix(p) {
            rest = r;
            break;
        }
    }
    let (host, path) = match rest.find(['/', '?', '#']) {
        Some(i) => (&rest[..i], &rest[i..]),
        None => (rest, ""),
    };
    let host = host.strip_prefix("www.").unwrap_or(host).to_string();
    let path = if path == "/" { String::new() } else { path.to_string() };
    (host, path)
}

#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct Settings {
    #[serde(default = "yes")]
    pub screenshots: bool,
    #[serde(default = "yes")]
    pub clip_images: bool,
    #[serde(default = "yes")]
    pub clip_text: bool,
    #[serde(default = "yes")]
    pub clip_links: bool,
    #[serde(default = "max_items")]
    pub max_items: usize,
    #[serde(default)]
    pub welcomed: bool,
}
fn yes() -> bool {
    true
}
fn max_items() -> usize {
    30
}
impl Default for Settings {
    fn default() -> Self {
        Settings { screenshots: true, clip_images: true, clip_text: true, clip_links: true, max_items: 30, welcomed: false }
    }
}

#[derive(Serialize, Deserialize, Default)]
pub struct Store {
    pub version: u32,
    pub items: Vec<Item>,
}

pub struct DataDir {
    pub root: PathBuf,
    pub images: PathBuf,
    pub thumbs: PathBuf,
    pub tmp: PathBuf,
    pub portable: bool,
}

impl DataDir {
    /// Junto al .exe (carpeta `Pinza datos`) si se puede escribir; si no, en %APPDATA%\Pinza.
    pub fn locate() -> DataDir {
        let mut cands: Vec<(PathBuf, bool)> = vec![];
        if let Ok(exe) = std::env::current_exe() {
            if let Some(d) = exe.parent() {
                cands.push((d.join("Pinza datos"), true));
            }
        }
        if let Ok(a) = std::env::var("APPDATA") {
            cands.push((PathBuf::from(a).join("Pinza"), false));
        }
        cands.push((std::env::temp_dir().join("Pinza"), false));
        for (root, portable) in cands {
            if std::fs::create_dir_all(&root).is_ok() {
                let probe = root.join(".escritura");
                if std::fs::write(&probe, b"ok").is_ok() {
                    let _ = std::fs::remove_file(&probe);
                    let d = DataDir {
                        images: root.join("imagenes"),
                        thumbs: root.join("miniaturas"),
                        tmp: root.join("temporal"),
                        root,
                        portable,
                    };
                    let _ = std::fs::create_dir_all(&d.images);
                    let _ = std::fs::create_dir_all(&d.thumbs);
                    let _ = std::fs::create_dir_all(&d.tmp);
                    return d;
                }
            }
        }
        panic!("No hay ninguna carpeta donde guardar los datos");
    }
    pub fn items_path(&self) -> PathBuf {
        self.root.join("cuerda.json")
    }
    pub fn settings_path(&self) -> PathBuf {
        self.root.join("ajustes.json")
    }
    pub fn log_path(&self) -> PathBuf {
        self.root.join("pinza.log")
    }
    pub fn load_items(&self) -> Vec<Item> {
        std::fs::read(self.items_path())
            .ok()
            .and_then(|b| serde_json::from_slice::<Store>(&b).ok())
            .map(|s| s.items)
            .unwrap_or_default()
    }
    pub fn save_items(&self, items: &[Item]) {
        let st = Store { version: 1, items: items.to_vec() };
        if let Ok(j) = serde_json::to_vec_pretty(&st) {
            atomic_write(&self.items_path(), &j);
        }
    }
    pub fn load_settings(&self) -> Settings {
        std::fs::read(self.settings_path()).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default()
    }
    pub fn save_settings(&self, s: &Settings) {
        if let Ok(j) = serde_json::to_vec_pretty(s) {
            atomic_write(&self.settings_path(), &j);
        }
    }
}

pub fn atomic_write(p: &Path, data: &[u8]) {
    let tmp = p.with_extension("tmp");
    if std::fs::write(&tmp, data).is_ok() {
        if std::fs::rename(&tmp, p).is_err() {
            let _ = std::fs::write(p, data);
            let _ = std::fs::remove_file(&tmp);
        }
    }
}

pub fn now_secs() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}
pub fn now_millis() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis() as u64).unwrap_or(0)
}

/// Orden en la cuerda: fijadas a la izquierda (por orden en que se fijaron), luego el resto, lo más nuevo primero.
pub fn display_order(items: &[Item], query: Option<&str>) -> Vec<usize> {
    let mut pinned: Vec<usize> = (0..items.len()).filter(|&i| items[i].pinned).collect();
    pinned.sort_by_key(|&i| items[i].pinned_at);
    let mut rest: Vec<usize> = (0..items.len()).filter(|&i| !items[i].pinned).collect();
    rest.sort_by(|&a, &b| items[b].created.cmp(&items[a].created).then(items[b].id.cmp(&items[a].id)));
    pinned.extend(rest);
    match query {
        Some(q) if !q.trim().is_empty() => pinned.into_iter().filter(|&i| items[i].matches(q)).collect(),
        _ => pinned,
    }
}

/// Texto legible de una fecha (hora local aproximada no disponible sin zona: se usa en nombres de archivo).
pub fn stamp_for_file(secs: u64) -> String {
    // días civiles desde 1970 (UTC); suficiente para nombres únicos y ordenables
    let days = (secs / 86400) as i64;
    let rem = secs % 86400;
    let (y, m, d) = civil_from_days(days);
    format!("{:04}-{:02}-{:02} {:02}.{:02}.{:02}", y, m, d, rem / 3600, (rem / 60) % 60, rem % 60)
}
fn civil_from_days(z: i64) -> (i64, u32, u32) {
    let z = z + 719468;
    let era = if z >= 0 { z } else { z - 146096 } / 146097;
    let doe = (z - era * 146097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let y = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    (if m <= 2 { y + 1 } else { y }, m, d)
}

pub fn sanitize_filename(s: &str) -> String {
    let t: String = s
        .chars()
        .map(|c| if "<>:\"/\\|?*".contains(c) || c.is_control() { ' ' } else { c })
        .collect();
    let t = t.split_whitespace().collect::<Vec<_>>().join(" ");
    let t: String = t.chars().take(60).collect();
    if t.is_empty() { "Pinza".into() } else { t }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn urls() {
        assert!(is_url("https://example.com/a?b"));
        assert!(!is_url("hola mundo"));
        assert_eq!(split_url("https://www.example.com/a/b"), ("example.com".into(), "/a/b".into()));
    }
    #[test]
    fn search() {
        let it = Item { id: 1, kind: Kind::Note, created: 0, pinned: false, pinned_at: 0, file: "".into(), text: "Reunión mañana\nCafé".into(), ocr: None, source: "portapapeles".into(), hash: 0, name: "".into(), w: 0, h: 0 };
        assert!(it.matches("reunion"));
        assert!(it.matches("MANANA cafe"));
        assert!(!it.matches("factura"));
    }
}
