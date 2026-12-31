//! Picks installed fonts that match the fonts used in a PDF.

use ab_glyph::{Font, FontRef};
use std::path::PathBuf;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Family {
    Arial,
    Times,
    Courier,
    Calibri,
    Verdana,
    Georgia,
    SegoeUi,
    Tahoma,
    Trebuchet,
}

impl Family {
    pub const ALL: [Family; 9] = [
        Family::Arial,
        Family::Times,
        Family::Courier,
        Family::Calibri,
        Family::Verdana,
        Family::Georgia,
        Family::SegoeUi,
        Family::Tahoma,
        Family::Trebuchet,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Family::Arial => "Arial",
            Family::Times => "Times New Roman",
            Family::Courier => "Courier New",
            Family::Calibri => "Calibri",
            Family::Verdana => "Verdana",
            Family::Georgia => "Georgia",
            Family::SegoeUi => "Segoe UI",
            Family::Tahoma => "Tahoma",
            Family::Trebuchet => "Trebuchet MS",
        }
    }

    /// Windows file names: regular, bold, italic, bold italic.
    fn files(self) -> [&'static str; 4] {
        match self {
            Family::Arial => ["arial.ttf", "arialbd.ttf", "ariali.ttf", "arialbi.ttf"],
            Family::Times => ["times.ttf", "timesbd.ttf", "timesi.ttf", "timesbi.ttf"],
            Family::Courier => ["cour.ttf", "courbd.ttf", "couri.ttf", "courbi.ttf"],
            Family::Calibri => ["calibri.ttf", "calibrib.ttf", "calibrii.ttf", "calibriz.ttf"],
            Family::Verdana => ["verdana.ttf", "verdanab.ttf", "verdanai.ttf", "verdanaz.ttf"],
            Family::Georgia => ["georgia.ttf", "georgiab.ttf", "georgiai.ttf", "georgiaz.ttf"],
            Family::SegoeUi => ["segoeui.ttf", "segoeuib.ttf", "segoeuii.ttf", "segoeuiz.ttf"],
            Family::Tahoma => ["tahoma.ttf", "tahomabd.ttf", "tahoma.ttf", "tahomabd.ttf"],
            Family::Trebuchet => ["trebuc.ttf", "trebucbd.ttf", "trebucit.ttf", "trebucbi.ttf"],
        }
    }

    /// Metric compatible stand-ins used on Linux (for development).
    fn fallback_files(self) -> [&'static str; 4] {
        match self {
            Family::Times | Family::Georgia => [
                "LiberationSerif-Regular.ttf",
                "LiberationSerif-Bold.ttf",
                "LiberationSerif-Italic.ttf",
                "LiberationSerif-BoldItalic.ttf",
            ],
            Family::Courier => [
                "LiberationMono-Regular.ttf",
                "LiberationMono-Bold.ttf",
                "LiberationMono-Italic.ttf",
                "LiberationMono-BoldItalic.ttf",
            ],
            _ => [
                "LiberationSans-Regular.ttf",
                "LiberationSans-Bold.ttf",
                "LiberationSans-Italic.ttf",
                "LiberationSans-BoldItalic.ttf",
            ],
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FontChoice {
    pub family: Family,
    pub bold: bool,
    pub italic: bool,
}

impl Default for FontChoice {
    fn default() -> Self {
        FontChoice { family: Family::Arial, bold: false, italic: false }
    }
}

/// Guesses the closest installed font from a PDF font name such as
/// `ABCDEF+TimesNewRomanPS-BoldItalicMT`.
pub fn match_name(name: &str) -> FontChoice {
    let n = strip_subset(name).to_ascii_lowercase().replace([' ', '-', '_', ','], "");
    let has = |s: &str| n.contains(s);
    let family = if has("courier") || has("mono") || has("consol") {
        Family::Courier
    } else if has("calibri") || has("carlito") {
        Family::Calibri
    } else if has("verdana") || has("dejavusans") {
        Family::Verdana
    } else if has("georgia") {
        Family::Georgia
    } else if has("segoe") {
        Family::SegoeUi
    } else if has("tahoma") {
        Family::Tahoma
    } else if has("trebuchet") {
        Family::Trebuchet
    } else if has("times") || has("cambria") || has("caladea") || has("roman") || has("garamond") || (has("serif") && !has("sans")) {
        Family::Times
    } else {
        Family::Arial
    };
    FontChoice {
        family,
        bold: has("bold") || has("black") || has("heavy") || has("semibd"),
        italic: has("italic") || has("oblique"),
    }
}

pub fn strip_subset(name: &str) -> &str {
    match name.split_once('+') {
        Some((tag, rest)) if tag.len() == 6 && tag.bytes().all(|b| b.is_ascii_uppercase()) => rest,
        _ => name,
    }
}

pub fn font_dirs() -> Vec<PathBuf> {
    let mut dirs = Vec::new();
    if cfg!(windows) {
        let windir = std::env::var_os("WINDIR").map(PathBuf::from).unwrap_or_else(|| "C:\\Windows".into());
        dirs.push(windir.join("Fonts"));
        if let Some(local) = std::env::var_os("LOCALAPPDATA") {
            dirs.push(PathBuf::from(local).join("Microsoft\\Windows\\Fonts"));
        }
    } else {
        dirs.push("/usr/share/fonts/truetype/liberation".into());
        dirs.push("/usr/share/fonts/truetype/liberation2".into());
        dirs.push("/usr/share/fonts/truetype/dejavu".into());
    }
    dirs
}

pub fn read_system_font(file: &str) -> Option<Vec<u8>> {
    font_dirs().iter().find_map(|d| std::fs::read(d.join(file)).ok())
}

fn covers(data: &[u8], text: &str) -> bool {
    FontRef::try_from_slice(data)
        .map(|f| text.chars().filter(|c| !c.is_whitespace() && !c.is_control()).all(|c| f.glyph_id(c).0 != 0))
        .unwrap_or(false)
}

/// Returns (cache key, font file) able to draw `text`, or `None` when no
/// installed TrueType font is available.
pub fn load(choice: FontChoice, text: &str) -> Option<(String, Vec<u8>)> {
    let slot = usize::from(choice.bold) + 2 * usize::from(choice.italic);
    let primary = [choice.family.files()[slot], choice.family.fallback_files()[slot]];
    // Extra fonts for symbols and scripts the main family does not include.
    let extra = ["seguisym.ttf", "arialuni.ttf", "Nirmala.ttf", "malgun.ttf", "simhei.ttf", "DejaVuSans.ttf"];
    let mut first = None;
    for file in primary.iter().chain(extra.iter()) {
        let Some(data) = read_system_font(file) else { continue };
        if covers(&data, text) {
            return Some((file.to_string(), data));
        }
        if first.is_none() && primary.contains(file) {
            first = Some((file.to_string(), data));
        }
    }
    first
}
