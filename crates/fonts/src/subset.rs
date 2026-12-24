//! A subset Type0/CIDFontType2 (Identity-H) font for the text of one generated appearance, cut
//! from a bundled craft-fonts face (Korean, or Japanese for what the Korean face lacks), with a
//! ToUnicode map for copy and search.
//!
//! Used when the text has characters the standard fonts can't encode (`?` in WinAnsi). The font
//! dictionary is built with its stream objects *nested* (FontFile2, ToUnicode): the appearance
//! builder has no document, so the caller moves them into indirect objects when it stores the
//! appearance ([`place_fonts`]).

use std::borrow::Cow;
use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::sync::OnceLock;

use pdfcraft_cos::{Dict, Document, ObjRef, Object, PdfString, Stream};
use skrifa::{
    FontRef, MetadataProvider,
    instance::{LocationRef, Size},
    raw::TableProvider,
};

use crate::CraftFont;

/// Whether [`build`] can cut a subset of `face`: a TrueType (`glyf`) program with outline bounds
/// and glyph ids that fit a CID. CFF faces aren't supported (their program needs FontFile3).
fn usable(face: &CraftFont) -> bool {
    FontRef::new(face.bytes).is_ok_and(|f| {
        f.glyf().is_ok() && f.metrics(Size::unscaled(), LocationRef::default()).bounds.is_some() && f.maxp().is_ok_and(|m| m.num_glyphs() < u16::MAX)
    })
}

/// The faces text outside WinAnsi is drawn in, in the order they are tried: the usable Korean
/// craft-fonts faces (they also have the Latin letters), then the Japanese ones, which have the
/// kana, kanji and CJK symbols (℃ ㎜ ㎡ ①) the Korean face lacks. Empty without craft-fonts.
pub fn faces() -> &'static [&'static CraftFont] {
    static FACES: OnceLock<Vec<&'static CraftFont>> = OnceLock::new();
    FACES.get_or_init(|| {
        let mut out: Vec<&'static CraftFont> = Vec::new();
        for f in crate::ui_korean_fonts().into_iter().chain(crate::ui_japanese_fonts()) {
            // A face for both scripts is listed once.
            if usable(f) && !out.iter().any(|g| std::ptr::eq(*g, f)) {
                out.push(f);
            }
        }
        out
    })
}

/// The first of [`faces`], if this build embeds one.
pub fn face() -> Option<&'static CraftFont> {
    faces().first().copied()
}

/// The first of [`faces`] with a glyph for every character of `text` (line breaks aside).
pub fn face_for(text: &str) -> Option<&'static CraftFont> {
    faces().iter().copied().find(|f| crate::embedding::covers(f.bytes, text))
}

/// Characters that show nothing and take no room: zero-width space, joiners and byte order mark,
/// direction marks, variation selectors (those of kanji too: the plain form is drawn). Text pasted
/// from the web or a messenger, or typed with a Japanese input method, carries them. Not here:
/// the Hangul fillers (U+115F, U+1160, U+3164), which take room.
fn invisible(c: char) -> bool {
    matches!(
        c,
        '\u{200B}'..='\u{200F}'
            | '\u{202A}'..='\u{202E}'
            | '\u{2060}'
            | '\u{2066}'..='\u{2069}'
            | '\u{FE00}'..='\u{FE0F}'
            | '\u{FEFF}'
            | '\u{E0100}'..='\u{E01EF}'
    )
}

/// Which of [`faces`] draws each character of one text: the first face with every character when
/// there is one (one face, one baseline), else each character in the first face that has it.
/// That is how Korean text with ℃ or ㎜, or Korean with kanji, is drawn: no one face has both.
/// A character none of them has is drawn as `?`, as WinAnsi writes it, and the rest stays in the
/// faces ([`Self::missing`] says which came first). An [`invisible`] one they lack is left out.
#[derive(Clone)]
pub struct Faces {
    /// The faces used, in the order the text first needs them.
    used: Vec<&'static CraftFont>,
    /// Each character's face, an index into `used` (line breaks aside).
    of: BTreeMap<char, usize>,
    /// What is drawn in place of a character no face has: `?`, a space for a tab, or nothing for
    /// an [`invisible`] one.
    stand_in: BTreeMap<char, Option<char>>,
    /// The first character of the text drawn as `?`.
    missing: Option<char>,
}

impl Faces {
    /// The faces for `text`, or `None` when they add nothing to the standard fonts: some of its
    /// characters are in none of [`faces`], and so is every one WinAnsi can't encode.
    pub fn of(text: &str) -> Option<Self> {
        if let Some(all) = Self::covering(text) {
            return Some(all);
        }
        let in_a_face = |c: char| faces().iter().any(|f| crate::embedding::covers(f.bytes, c.encode_utf8(&mut [0; 4])));
        let mut stand_in = BTreeMap::new();
        let (mut missing, mut worth) = (None, false);
        for c in text.chars() {
            if in_a_face(c) {
                worth |= !matches!(c, '\n' | '\r') && !crate::win_ansi_encodable(c);
            } else if c == '\t' {
                stand_in.insert(c, Some(' '));
            } else if invisible(c) {
                stand_in.insert(c, None);
            } else {
                stand_in.insert(c, Some('?'));
                missing = missing.or(Some(c));
            }
        }
        if !worth {
            return None;
        }
        // The faces are chosen for what is drawn, so `?` never moves the rest to another face.
        let shown: String = text.chars().filter_map(|c| stand_in.get(&c).copied().unwrap_or(Some(c))).collect();
        Some(Self { stand_in, missing, ..Self::covering(&shown)? })
    }

    /// The faces for `text` when they have every one of its characters (line breaks aside).
    fn covering(text: &str) -> Option<Self> {
        let chars = || text.chars().filter(|c| !matches!(c, '\n' | '\r'));
        if let Some(face) = face_for(text) {
            return Some(Self { used: vec![face], of: chars().map(|c| (c, 0)).collect(), stand_in: BTreeMap::new(), missing: None });
        }
        let mut used: Vec<&'static CraftFont> = Vec::new();
        let mut of = BTreeMap::new();
        for c in chars() {
            if of.contains_key(&c) {
                continue;
            }
            let face = faces().iter().copied().find(|f| crate::embedding::covers(f.bytes, c.encode_utf8(&mut [0; 4])))?;
            let i = used.iter().position(|u| std::ptr::eq(*u, face)).unwrap_or_else(|| {
                used.push(face);
                used.len() - 1
            });
            of.insert(c, i);
        }
        Some(Self { used, of, stand_in: BTreeMap::new(), missing: None })
    }

    /// The first character of the text that no face has, which is drawn as `?`.
    pub fn missing(&self) -> Option<char> {
        self.missing
    }

    /// The first character of `s`, a part of the text, that no face has.
    pub fn missing_in(&self, s: &str) -> Option<char> {
        s.chars().find(|c| self.stand_in.get(c) == Some(&Some('?')))
    }

    /// `s` as it is drawn: [`Self::stand_in`] in place of the characters no face has.
    fn shown<'a>(&self, s: &'a str) -> Cow<'a, str> {
        if self.stand_in.is_empty() {
            return Cow::Borrowed(s);
        }
        Cow::Owned(s.chars().filter_map(|c| self.stand_in.get(&c).copied().unwrap_or(Some(c))).collect())
    }

    /// The faces used, in the order the text first needs them (at least one, unless the text is
    /// only line breaks).
    pub fn used(&self) -> &[&'static CraftFont] {
        &self.used
    }

    /// `s` (a line of the text) as it is drawn, cut where the face changes: each run with its
    /// index into [`Self::used`]. Measuring and drawing both go through this, so the `?` that is
    /// drawn is the `?` that was measured. A character not in the text stays in the run it falls in.
    pub fn runs(&self, s: &str) -> Vec<(usize, String)> {
        let s = &*self.shown(s);
        let mut out = Vec::new();
        let (mut start, mut cur) = (0, None);
        for (at, c) in s.char_indices() {
            let face = self.of.get(&c).copied().or(cur).unwrap_or(0);
            match cur {
                Some(k) if k != face => {
                    out.push((k, s[start..at].to_string()));
                    start = at;
                    cur = Some(face);
                }
                Some(_) => {}
                None => cur = Some(face),
            }
        }
        if let Some(k) = cur {
            out.push((k, s[start..].to_string()));
        }
        out
    }

    /// Advance of `s` (a line of the text) at `size` points, each run in its face.
    pub fn width(&self, s: &str, size: f64) -> f64 {
        self.runs(s).into_iter().map(|(i, run)| width(self.used[i], &run, size)).sum()
    }

    /// One subset font per face used ([`Self::used`] order), holding the characters of `text` that
    /// face draws. `None` when one can't be cut. A `?` drawn for a character no face has is a
    /// plain `?` in the font, so it is copied and searched as `?` (as in the standard fonts).
    pub fn build(&self, text: &str) -> Option<Vec<SubsetFont>> {
        let text = self.shown(text);
        (0..self.used.len())
            .map(|i| {
                let mine: String = text.chars().filter(|c| self.of.get(c) == Some(&i)).collect();
                build(self.used[i], &mine)
            })
            .collect()
    }
}

/// Advance of `s` at `size` points in `face` (characters it lacks count as zero).
pub fn width(face: &CraftFont, s: &str, size: f64) -> f64 {
    let Ok(font) = FontRef::new(face.bytes) else { return 0.0 };
    let upem = f64::from(font.head().map_or(1000, |h| h.units_per_em()).max(1));
    let metrics = font.glyph_metrics(Size::unscaled(), LocationRef::default());
    let charmap = font.charmap();
    let sum: f64 = s.chars().map(|c| charmap.map(c).and_then(|g| metrics.advance_width(g)).map_or(0.0, f64::from)).sum();
    sum / upem * size
}

/// More than the ToUnicode map of any [`SubsetFont`] decodes to, with every character of the face in it.
pub const MAX_TO_UNICODE: usize = 1 << 20;

/// A subset font for one run of text.
#[derive(Clone)]
pub struct SubsetFont {
    /// The Type0 font dictionary (streams nested, see the module doc).
    pub dict: Dict,
    cids: BTreeMap<char, u16>,
}

impl SubsetFont {
    /// The text as 2-byte big-endian CIDs, a PDF hex string (`<…>`) for `Tj`. Characters the
    /// subset doesn't hold (none, when built from the same text) draw `.notdef`.
    pub fn show(&self, s: &str) -> Vec<u8> {
        let mut out = String::from("<");
        for c in s.chars() {
            let _ = write!(out, "{:04X}", self.cids.get(&c).copied().unwrap_or(0));
        }
        out.push('>');
        out.into_bytes()
    }
}

/// The subsets cut most recently, by glyph set, so the same characters are cut once.
const CACHE_LIMIT: usize = 32;

thread_local! {
    static CACHE: std::cell::RefCell<std::collections::HashMap<u64, SubsetFont>> = std::cell::RefCell::new(std::collections::HashMap::new());
}

/// [`build`], reusing a subset of the same characters cut before.
pub fn build(face: &CraftFont, text: &str) -> Option<SubsetFont> {
    let key = glyph_set_hash(face, text);
    if let Some(hit) = CACHE.with(|c| c.borrow().get(&key).cloned()) {
        return Some(hit);
    }
    let font = cut(face, text)?;
    CACHE.with(|c| {
        let mut c = c.borrow_mut();
        if c.len() >= CACHE_LIMIT {
            c.clear();
        }
        c.insert(key, font.clone());
    });
    Some(font)
}

/// A 64-bit hash of the face and the distinct characters of `text` (line breaks aside).
fn glyph_set_hash(face: &CraftFont, text: &str) -> u64 {
    let set: std::collections::BTreeSet<char> = text.chars().filter(|c| !matches!(c, '\n' | '\r')).collect();
    // FNV-1a over the face's size and name, then the characters in order.
    let mut h = 0xcbf2_9ce4_8422_2325u64;
    let mut mix = |v: u64| {
        for b in v.to_le_bytes() {
            h = (h ^ u64::from(b)).wrapping_mul(0x0100_0000_01b3);
        }
    };
    mix(face.bytes.len() as u64);
    face.family.bytes().for_each(|b| mix(u64::from(b)));
    set.into_iter().for_each(|c| mix(u64::from(c)));
    h
}

/// Cut a subset of `face` holding the glyphs of `text` (line breaks aside).
fn cut(face: &CraftFont, text: &str) -> Option<SubsetFont> {
    if !usable(face) {
        return None;
    }
    let font = FontRef::new(face.bytes).ok()?;
    let charmap = font.charmap();
    let mut remap = subsetter::GlyphRemapper::new();
    let mut chars: BTreeMap<char, u16> = BTreeMap::new();
    for c in text.chars().filter(|c| !matches!(c, '\n' | '\r')) {
        if chars.contains_key(&c) {
            continue;
        }
        let old = u16::try_from(charmap.map(c)?.to_u32()).ok().filter(|g| *g != 0)?;
        chars.insert(c, remap.remap(old));
    }
    let program = subsetter::subset(face.bytes, 0, &remap).ok()?;

    let m = font.metrics(Size::unscaled(), LocationRef::default());
    let scale = 1000.0 / f64::from(m.units_per_em.max(1));
    let advances = font.glyph_metrics(Size::unscaled(), LocationRef::default());
    // One /W entry per new glyph id (the CID), in order; ToUnicode maps each CID back to its char.
    let mut widths = vec![0.0; usize::from(remap.num_gids())];
    let mut cmap = String::from(
        "/CIDInit /ProcSet findresource begin\n12 dict begin\nbegincmap\n/CMapName /PCUnicode def\n/CMapType 2 def\n1 begincodespacerange\n<0000> <FFFF>\nendcodespacerange\n",
    );
    for new in 0..remap.num_gids() {
        let old = remap.remapped_gids().nth(usize::from(new))?;
        widths[usize::from(new)] = advances.advance_width(skrifa::GlyphId::new(u32::from(old))).map_or(0.0, f64::from) * scale;
    }
    let entries: Vec<(char, u16)> = chars.iter().map(|(c, g)| (*c, *g)).collect();
    // A CMap block holds at most 100 entries.
    for block in entries.chunks(100) {
        let _ = writeln!(cmap, "{} beginbfchar", block.len());
        for (c, cid) in block {
            let hex: String = c.to_string().encode_utf16().map(|u| format!("{u:04X}")).collect();
            let _ = writeln!(cmap, "<{cid:04X}> <{hex}>");
        }
        cmap.push_str("endbfchar\n");
    }
    cmap.push_str("endcmap\nCMapName currentdict /CMap defineresource pop\nend\nend\n");

    // ISO 32000-2 9.6.4: six capital letters, here from the face and the whole glyph set.
    let tag = |key: &str| {
        let mut h = glyph_set_hash(face, text);
        let letters: String = (0..6)
            .map(|_| {
                let l = char::from(b'A' + (h % 26) as u8);
                h /= 26;
                l
            })
            .collect();
        format!("{letters}+{key}")
    };
    let base = tag(&face.family.chars().filter(char::is_ascii_alphanumeric).collect::<String>());
    let mut file = Dict::new();
    file.set(b"Length1".to_vec(), Object::Int(program.len() as i64));
    let mut descriptor = Dict::new();
    descriptor.set(b"Type".to_vec(), Object::name("FontDescriptor"));
    descriptor.set(b"FontName".to_vec(), Object::name(&base));
    descriptor.set(b"Flags".to_vec(), Object::Int(4));
    descriptor.set(b"ItalicAngle".to_vec(), Object::Real(f64::from(m.italic_angle)));
    descriptor.set(b"Ascent".to_vec(), Object::Real(f64::from(m.ascent) * scale));
    descriptor.set(b"Descent".to_vec(), Object::Real(f64::from(m.descent) * scale));
    descriptor.set(b"CapHeight".to_vec(), Object::Real(f64::from(m.cap_height.unwrap_or(m.ascent)) * scale));
    descriptor.set(b"StemV".to_vec(), Object::Int(80));
    let b = m.bounds?;
    descriptor.set(b"FontBBox".to_vec(), Object::Array([b.x_min, b.y_min, b.x_max, b.y_max].map(|v| Object::Real(f64::from(v) * scale)).to_vec()));
    descriptor.set(b"FontFile2".to_vec(), Object::Stream(Stream::flate(file, &program)));

    let mut system = Dict::new();
    system.set(b"Registry".to_vec(), Object::String(PdfString::literal(b"Adobe".to_vec())));
    system.set(b"Ordering".to_vec(), Object::String(PdfString::literal(b"Identity".to_vec())));
    system.set(b"Supplement".to_vec(), Object::Int(0));
    let mut cid = Dict::new();
    cid.set(b"Type".to_vec(), Object::name("Font"));
    cid.set(b"Subtype".to_vec(), Object::name("CIDFontType2"));
    cid.set(b"BaseFont".to_vec(), Object::name(&base));
    cid.set(b"CIDSystemInfo".to_vec(), Object::Dict(system));
    cid.set(b"FontDescriptor".to_vec(), Object::Dict(descriptor));
    cid.set(b"CIDToGIDMap".to_vec(), Object::name("Identity"));
    cid.set(b"W".to_vec(), Object::Array(vec![Object::Int(0), Object::Array(widths.into_iter().map(Object::Real).collect())]));
    let mut top = Dict::new();
    top.set(b"Type".to_vec(), Object::name("Font"));
    top.set(b"Subtype".to_vec(), Object::name("Type0"));
    top.set(b"BaseFont".to_vec(), Object::name(&base));
    top.set(b"Encoding".to_vec(), Object::name("Identity-H"));
    top.set(b"DescendantFonts".to_vec(), Object::Array(vec![Object::Dict(cid)]));
    top.set(b"ToUnicode".to_vec(), Object::Stream(Stream::flate(Dict::new(), cmap.as_bytes())));
    Some(SubsetFont { dict: top, cids: chars })
}

/// The resource name of the `i`th subset font of a text drawn in the bundled faces: `Helv` for
/// the first (the name the standard font has), then `Helv1`, `Helv2`…
fn font_name(i: usize) -> String {
    if i == 0 { "Helv".into() } else { format!("Helv{i}") }
}

/// What to show for `line` in the subset fonts: the `Tj` operands, with a font change
/// (`/HelvN size Tf`) where a run in another face starts. `size` is written as given, and `font`
/// is the font selected so far.
pub fn show_runs(faces: &Faces, fonts: &[SubsetFont], line: &str, size: &str, font: &mut usize) -> Vec<u8> {
    let runs = faces.runs(line);
    if runs.is_empty() {
        return b"<>".to_vec();
    }
    let mut out = Vec::new();
    for (k, (i, run)) in runs.into_iter().enumerate() {
        if k > 0 {
            out.extend_from_slice(b" Tj ");
        }
        if i != *font {
            out.extend(format!("/{} {} Tf ", font_name(i), size).bytes());
            *font = i;
        }
        out.extend(fonts[i].show(&run));
    }
    out
}

/// The `/Font` resources of text drawn in the subset fonts (named by [`font_name`]).
pub fn subset_fonts(fonts: &mut Dict, subsets: Vec<SubsetFont>) {
    for (i, f) in subsets.into_iter().enumerate() {
        fonts.set(font_name(i).into_bytes(), Object::Dict(f.dict));
    }
}

/// Move every stream nested in `o` into its own indirect object (the built appearance's embedded
/// font program and ToUnicode map).
fn hoist_streams(doc: &mut Document, o: &mut Object) {
    match o {
        Object::Stream(_) => {
            let s = std::mem::replace(o, Object::Null);
            *o = Object::Ref(doc.add(s));
        }
        Object::Dict(d) => {
            let keys: Vec<_> = d.iter().map(|(k, _)| k.clone()).collect();
            for k in keys {
                if let Some(v) = d.get_mut(&k) {
                    hoist_streams(doc, v);
                }
            }
        }
        Object::Array(a) => a.iter_mut().for_each(|v| hoist_streams(doc, v)),
        _ => {}
    }
}

/// Bytes of the streams nested in `o` (an embedded font's program and ToUnicode map).
pub fn nested_stream_bytes(o: &Object) -> usize {
    match o {
        Object::Stream(s) => s.raw.len(),
        Object::Dict(d) => d.iter().map(|(_, v)| nested_stream_bytes(v)).sum(),
        Object::Array(a) => a.iter().map(nested_stream_bytes).sum(),
        _ => 0,
    }
}

/// The subset fonts one document (or one display copy) may get from [`place_fonts`]: the same
/// glyph set is embedded once and shared, and only so many are made, so a file full of comments
/// in many scripts can't make a copy as big as the font itself for each of them. Past the limit
/// text falls back to `?`, marked as such.
#[derive(Default)]
pub struct FontPool {
    /// Embedded fonts by [`font_key`].
    fonts: std::collections::HashMap<FontKey, Object>,
    /// The fonts [`Self::seed_from`] looked at: many fields share one, and its map is
    /// decompressed for the key.
    seen: std::collections::HashSet<ObjRef>,
    count: usize,
    bytes: usize,
}

impl FontPool {
    /// A text box may take two (Korean and Japanese).
    pub const MAX_FONTS: usize = 128;
    const MAX_BYTES: usize = 8 << 20;

    /// Whether the pool has every one of these fonts ([`embedded_keys`]).
    pub fn has_all(&self, keys: &[FontKey]) -> bool {
        keys.iter().all(|k| self.fonts.contains_key(k))
    }

    /// Start with the fonts `d`'s current appearance embeds under one of `names`
    /// ([`embedded_names`] of what is to be placed), if they are ours.
    pub fn seed_from(&mut self, doc: &Document, d: &Dict, names: &[Vec<u8>]) {
        if names.is_empty() {
            return;
        }
        let fonts = d
            .get(b"AP")
            .map(|a| doc.resolve(a))
            .and_then(|a| a.as_dict().and_then(|a| a.get(b"N").map(|n| doc.resolve(n))))
            .and_then(|n| match n.as_ref() {
                Object::Stream(s) => s.dict.get(b"Resources").map(|r| doc.resolve(r)),
                _ => None,
            })
            .and_then(|r| r.as_dict().and_then(|r| r.get(b"Font").map(|f| doc.resolve(f))));
        let Some(fonts) = fonts.as_ref().and_then(|f| f.as_dict()) else { return };
        // Text in several bundled faces has a subset font for each (`Helv`, `Helv1`…).
        for (_, font) in fonts.iter() {
            if let Object::Ref(r) = font
                && let Some(f) = doc.resolve(font).as_dict()
                && f.name(b"BaseFont").is_some_and(|n| names.iter().any(|m| m == n))
                && self.seen.insert(*r)
                && let Some(key) = font_key(doc, f)
            {
                self.fonts.insert(key, font.clone());
            }
        }
    }

    /// Whether `count` more fonts, `bytes` together, may be embedded.
    fn allows(&self, count: usize, bytes: usize) -> bool {
        self.count.saturating_add(count) <= Self::MAX_FONTS && self.bytes.saturating_add(bytes) <= Self::MAX_BYTES
    }
}

/// What makes two subset fonts the same one: `/BaseFont`, which carries the glyph-set tag, and the
/// decoded ToUnicode map. The tag is the same for the same characters in any order, but the codes
/// follow the order of the text the font was cut for, so text shown in a font with only the tag in
/// common reads as other characters.
pub type FontKey = (Vec<u8>, Vec<u8>);

/// The [`FontKey`] of a Type0 font, or `None` when it has no name or no map that can be read. The
/// font may be another program's: a map bigger than any of ours is not one of ours, and not read.
pub fn font_key(doc: &Document, font: &Dict) -> Option<FontKey> {
    let name = font.name(b"BaseFont").filter(|_| font.name(b"Subtype") == Some(b"Type0"))?.to_vec();
    match &*doc.resolve(font.get(b"ToUnicode")?) {
        Object::Stream(map) => Some((name, map.decoded_within(MAX_TO_UNICODE).ok()?)),
        _ => None,
    }
}

/// The `/BaseFont` of each font a built appearance embeds.
pub fn embedded_names(stream: &Stream) -> Vec<Vec<u8>> {
    let fonts = stream.dict.get(b"Resources").and_then(Object::as_dict).and_then(|r| r.get(b"Font")).and_then(Object::as_dict);
    let embedded = fonts.into_iter().flat_map(Dict::iter).filter_map(|(_, v)| v.as_dict().filter(|f| f.name(b"Subtype") == Some(b"Type0")));
    embedded.filter_map(|f| f.name(b"BaseFont").map(<[u8]>::to_vec)).collect()
}

/// The [`FontKey`] of each font a built appearance embeds.
pub fn embedded_keys(doc: &Document, stream: &Stream) -> Vec<FontKey> {
    embedded_fonts(doc, stream).into_iter().filter_map(|(_, key)| key).collect()
}

/// The embedded fonts of a built appearance (one per bundled face its text is drawn in): their
/// resource names and [`FontKey`]s.
fn embedded_fonts(doc: &Document, stream: &Stream) -> Vec<(Vec<u8>, Option<FontKey>)> {
    let Some(fonts) = stream.dict.get(b"Resources").and_then(Object::as_dict).and_then(|r| r.get(b"Font")).and_then(Object::as_dict) else {
        return Vec::new();
    };
    fonts
        .iter()
        .filter_map(|(k, v)| {
            let f = v.as_dict().filter(|f| f.name(b"Subtype") == Some(b"Type0"))?;
            Some((k.clone(), font_key(doc, f)))
        })
        .collect()
}

/// Make the built appearance's embedded fonts indirect objects shared through `pool` (streams
/// must be indirect; the same font is stored once). False when `pool` has no room for all of
/// them: none is stored then, so an appearance that falls back to `?` takes no room.
pub fn place_fonts(doc: &mut Document, stream: &mut Stream, pool: &mut FontPool) -> bool {
    let embedded = embedded_fonts(doc, stream);
    let Some(Object::Dict(res)) = stream.dict.get_mut(b"Resources") else { return true };
    let Some(Object::Dict(fonts)) = res.get_mut(b"Font") else { return true };
    let new: Vec<usize> = embedded
        .iter()
        .filter(|(_, key)| key.as_ref().is_none_or(|k| !pool.fonts.contains_key(k)))
        .map(|(resource, _)| fonts.get(resource).map_or(0, nested_stream_bytes))
        .collect();
    if !pool.allows(new.len(), new.iter().sum()) {
        return false;
    }
    for (resource, key) in embedded {
        let Some(slot) = fonts.get_mut(&resource) else { continue };
        if let Some(shared) = key.as_ref().and_then(|k| pool.fonts.get(k)) {
            *slot = shared.clone();
            continue;
        }
        let bytes = nested_stream_bytes(slot);
        hoist_streams(doc, slot);
        let font = std::mem::replace(slot, Object::Null);
        *slot = Object::Ref(doc.add(font));
        if let Some(key) = key {
            pool.fonts.insert(key, slot.clone());
        }
        pool.count += 1;
        pool.bytes += bytes;
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Whether this build bundles a Korean and a Japanese face (the PPM build does).
    fn korean_and_japanese() -> bool {
        faces().iter().any(|f| f.covers("Kore")) && faces().iter().any(|f| f.covers("Jpan"))
    }

    #[test]
    fn text_one_face_draws_stays_in_it_and_the_rest_is_split_between_faces() {
        if !korean_and_japanese() {
            return;
        }
        let ko = Faces::of("한글 Latin").unwrap();
        assert!(ko.used().len() == 1 && ko.used()[0].covers("Kore"));
        let ja = Faces::of("日本語のテキスト ℃ ㎜").unwrap();
        assert!(ja.used().len() == 1 && ja.used()[0].covers("Jpan"), "Japanese with its symbols is one face");
        assert_eq!(ja.runs("日本語のテキスト ℃ ㎜").len(), 1);

        // Korean with ℃: the Korean face lacks it, the Japanese face lacks Hangul.
        let text = "온도 25℃ 배관";
        let mixed = Faces::of(text).unwrap();
        assert_eq!(mixed.used().len(), 2);
        let runs = mixed.runs(text);
        assert_eq!(runs, [(0, "온도 25"), (1, "℃"), (0, " 배관")].map(|(i, r)| (i, r.to_string())));
        let fonts = mixed.build(text).unwrap();
        assert_eq!(fonts.len(), 2);
        assert_eq!(fonts[0].show("℃"), b"<0000>", "℃ is not in the Korean subset");
        assert_ne!(fonts[1].show("℃"), b"<0000>", "℃ is in the Japanese subset");
        let parts: f64 = runs.iter().map(|(i, r)| width(mixed.used()[*i], r, 10.0)).sum();
        assert!(parts > 0.0 && (mixed.width(text, 10.0) - parts).abs() < 1e-9);

        // Korean with kanji.
        assert_eq!(Faces::of("배관 配管").unwrap().used().len(), 2);
        assert!(Faces::of("\n").is_some_and(|f| f.runs("").is_empty()));
    }

    #[test]
    fn the_map_of_a_whole_face_is_within_the_limit() {
        for face in faces() {
            let all: String = FontRef::new(face.bytes)
                .unwrap()
                .charmap()
                .mappings()
                .filter_map(|(c, _)| char::from_u32(c))
                .filter(|c| crate::embedding::covers(face.bytes, c.encode_utf8(&mut [0; 4])))
                .collect();
            let font = cut(face, &all).unwrap();
            let Some(Object::Stream(map)) = font.dict.get(b"ToUnicode") else { panic!() };
            let size = map.decoded().unwrap().len();
            assert!(all.chars().count() > 5000 && size < MAX_TO_UNICODE / 2, "{}: {size}", face.family);
        }
    }

    #[test]
    fn a_character_no_face_has_is_a_question_mark_and_the_rest_stays_in_the_faces() {
        if !korean_and_japanese() {
            return;
        }
        let same = |text: &str, shown: &str| {
            let (a, b) = (Faces::of(text).unwrap(), Faces::of(shown).unwrap());
            assert_eq!(a.used().iter().map(|f| f.family).collect::<Vec<_>>(), b.used().iter().map(|f| f.family).collect::<Vec<_>>(), "{text}");
            assert_eq!(a.runs(text), b.runs(shown), "{text}");
            assert_eq!(a.width(text, 12.0), b.width(shown, 12.0), "{text}");
            let (fa, fb) = (a.build(text).unwrap(), b.build(shown).unwrap());
            assert!(fa.iter().zip(&fb).all(|(x, y)| x.dict == y.dict), "{text}: the font has a plain `?`");
            a.missing()
        };
        assert_eq!(same("한글 ㈜ ABC", "한글 ? ABC"), Some('㈜'));
        assert_eq!(same("㈜ 한글 签", "? 한글 ?"), Some('㈜'), "the first in the text's order");
        assert_eq!(same("日本語 Latin ㈜", "日本語 Latin ?"), Some('㈜'));
        assert_eq!(same("온도 25℃ ㈜ 배관", "온도 25℃ ? 배관"), Some('㈜'));
        assert_eq!(same("한글\tABC", "한글 ABC"), None, "a tab is a space, as in WinAnsi");
        assert_eq!(same("\u{FEFF}한\u{200B}글\u{200D} 25℃\u{FE0F}", "한글 25℃"), None, "nothing is drawn for an invisible character");
        for c in "\u{200B}\u{200C}\u{200D}\u{200E}\u{200F}\u{202A}\u{202E}\u{2060}\u{2066}\u{2069}\u{FE00}\u{FE0E}\u{FE0F}\u{FEFF}\u{E0100}\u{E01EF}"
            .chars()
        {
            assert_eq!(same(&format!("한글{c} 메모"), "한글 메모"), None, "{c:?}");
            assert!(Faces::of(&c.to_string()).is_none() && Faces::of(&format!("Latin{c} é")).is_none(), "{c:?}: no Korean, as before");
        }
        assert_eq!(same("葛\u{E0100}城", "葛城"), None);
        assert_eq!(same("한글\u{3164}", "한글?"), Some('\u{3164}'), "a filler takes room, so it is not left out");
        assert_eq!(Faces::of("한\u{AD}글").unwrap().runs("한\u{AD}글"), [(0, "한\u{AD}글".to_string())], "the faces have a soft hyphen");
        assert_eq!(same("한글\u{200B} ㈜", "한글 ?"), Some('㈜'));
        assert_eq!(Faces::of("한글\u{200B}").unwrap().width("\u{200B}", 12.0), 0.0);
        assert_eq!(Faces::of("한글 ?").unwrap().missing(), None, "a typed `?` is not a missing character");
        // Nothing the standard fonts lack can be drawn: they draw it, as before.
        assert!(Faces::of("㈜").is_none() && Faces::of("㈜ Latin").is_none() && Faces::of("\tLatin").is_none());
        assert!(Faces::of("Latin\u{200B}").is_none() && Faces::of("\u{FEFF}").is_none());
    }
}
