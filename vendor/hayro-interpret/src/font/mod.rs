//! Interacting with the different kinds of PDF fonts.

use crate::context::Context;
use crate::context::InterpreterCache;
use crate::device::Device;
use crate::interpret::state::State;
use crate::util::hash128;
use crate::{CacheKey, InterpreterSettings, Paint};
use hayro_cmap::{BfString, WritingMode};
use hayro_syntax::page::Resources;
use hayro_syntax::xref::XRef;
use kurbo::{Affine, Rect, Vec2};
use std::ops::Deref;

mod type3;

pub(crate) use hayro_font::{CharCode, Font, FontCache, FontGlyph, UNITS_PER_EM};
pub use hayro_font::{
    FallbackFontQuery, FontData, FontQuery, FontStretch, GlyphId, GlyphIdentifier, HintingCache,
    OutlineFontData, OutlineGlyph, StandardFont,
};

/// A glyph that can be drawn.
pub enum Glyph<'a> {
    /// A glyph defined by an outline.
    Outline(OutlineGlyph),
    /// A type3 glyph, defined by PDF drawing instructions.
    Type3(Box<Type3Glyph<'a>>),
}

impl Glyph<'_> {
    /// Return the Unicode text of the glyph, if it can be determined.
    pub fn as_unicode(&self) -> Option<BfString> {
        match self {
            Glyph::Outline(g) => g.as_unicode(),
            Glyph::Type3(g) => g.as_unicode(),
        }
    }

    /// Return the character code (not the CID) that selected this glyph.
    pub fn char_code(&self) -> u32 {
        match self {
            Glyph::Outline(g) => g.char_code(),
            Glyph::Type3(g) => g.char_code(),
        }
    }
}

/// A glyph and its position within a [`GlyphRun`].
pub struct PositionedGlyph<'a> {
    pub(crate) glyph: Glyph<'a>,
    pub(crate) transform: Affine,
    pub(crate) origin: Affine,
    pub(crate) advance: Vec2,
    pub(crate) source: Option<GlyphSource>,
}

/// The place in the content streams of a page that showed a glyph.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct GlyphSource {
    /// The invocation of a form XObject the glyph belongs to, as an index into
    /// [`Context::forms`], or `None` for the content stream of the page itself.
    pub form: Option<u32>,
    /// The index of the text-showing instruction in its content stream.
    pub instruction: u32,
    /// The index of the string in the array of `TJ`, or 0 for the other operators.
    pub element: u32,
    /// The offset of the character code in the string.
    pub start: u32,
    /// The number of bytes of the character code.
    pub len: u8,
    /// The number that moves the text position in a `TJ` array as far as the glyph does, including
    /// character and word spacing. Not finite if there is no such number (at a font size of 0).
    pub adjustment: f32,
}

impl PositionedGlyph<'_> {
    /// Return the transform that places this glyph in text space.
    pub fn transform(&self) -> Affine {
        self.transform
    }

    /// Return the transform from glyph units (1000 per em) at the text position to text space.
    ///
    /// Unlike [`Self::transform`], it does not include the displacement of vertical text or the
    /// scaling that fits a fallback font to the expected width.
    pub fn origin(&self) -> Affine {
        self.origin
    }

    /// Return the advance to the next glyph as given by the PDF, in the units of [`Self::origin`].
    /// Character and word spacing are not included.
    pub fn advance(&self) -> Vec2 {
        self.advance
    }

    /// Return where the glyph comes from, or `None` if it's not part of the page content (but of
    /// an annotation, for example).
    pub fn source(&self) -> Option<GlyphSource> {
        self.source
    }
}

impl<'a> Deref for PositionedGlyph<'a> {
    type Target = Glyph<'a>;

    fn deref(&self) -> &Self::Target {
        &self.glyph
    }
}

/// A fully materialized run of positioned glyphs.
pub struct GlyphRun<'run, 'a> {
    pub(crate) glyphs: &'run [PositionedGlyph<'a>],
    pub(crate) writing_mode: WritingMode,
    pub(crate) font: Option<&'run Font<'a>>,
}

impl<'run, 'a> GlyphRun<'run, 'a> {
    /// Return the glyphs in the run.
    pub fn glyphs(&self) -> &'run [PositionedGlyph<'a>] {
        self.glyphs
    }

    /// Return the writing mode of the font the run was shown with.
    pub fn writing_mode(&self) -> WritingMode {
        self.writing_mode
    }

    /// Return the name and the style that the PDF gives for the font of the run.
    pub fn font_description(&self) -> Option<&'run FallbackFontQuery> {
        self.font.and_then(Font::description)
    }
}

/// A type3 glyph.
#[derive(Clone)]
pub struct Type3Glyph<'a> {
    pub(crate) glyph: hayro_font::Type3Glyph<'a>,
    pub(crate) state: State<'a>,
    pub(crate) stroke_paint: Paint<'a>,
    pub(crate) bbox: Rect,
    pub(crate) parent_resources: Resources<'a>,
    pub(crate) cache: InterpreterCache<'a>,
    pub(crate) xref: &'a XRef,
    pub(crate) settings: InterpreterSettings,
    pub(crate) nesting_depth: u32,
}

impl<'a> Type3Glyph<'a> {
    /// Draw the type3 glyph to the given device.
    pub fn interpret(
        &self,
        device: &mut impl Device<'a>,
        transform: Affine,
        glyph_transform: Affine,
        paint: &Paint<'a>,
    ) {
        type3::render_glyph(self, transform, glyph_transform, paint, device);
    }

    /// Return the Unicode text of the glyph, if it can be determined.
    pub fn as_unicode(&self) -> Option<BfString> {
        self.glyph.as_unicode()
    }

    /// Get the original character code that selected this glyph.
    pub fn char_code(&self) -> u32 {
        self.glyph.char_code()
    }

    /// Return the advance width of the glyph.
    pub fn advance_width(&self) -> Option<f32> {
        Some(self.glyph.advance_width())
    }
}

impl CacheKey for Type3Glyph<'_> {
    fn cache_key(&self) -> u128 {
        hash128(&(
            self.glyph.cache_key(),
            self.bbox.cache_key(),
            self.stroke_paint.cache_key(),
        ))
    }
}

impl CacheKey for GlyphIdentifier {
    fn cache_key(&self) -> u128 {
        self.glyph_key()
    }
}

pub(crate) fn get_glyph<'a>(
    font: &Font<'a>,
    glyph: GlyphId,
    char_code: CharCode,
    ctx: &mut Context<'a>,
    resources: &Resources<'a>,
) -> Glyph<'a> {
    match font.glyph(glyph, char_code) {
        FontGlyph::Outline(outline) => Glyph::Outline(outline),
        FontGlyph::Type3(glyph) => {
            let nesting_depth = ctx.nesting_depth().saturating_add(1);

            Glyph::Type3(Box::new(Type3Glyph {
                stroke_paint: ctx.get_paint(true),
                glyph,
                state: ctx.snapshot(),
                bbox: ctx.bbox(),
                parent_resources: resources.clone(),
                cache: ctx.interpreter_cache.clone(),
                xref: ctx.xref,
                settings: ctx.settings.clone(),
                nesting_depth,
            }))
        }
    }
}
