//! The drawing instructions of a page, recorded once and drawn as often as needed.

use crate::{GlobalState, OutlineCache, RenderCache, RenderSettings, Renderer, convert_blend_mode};
use hayro_interpret::font::{Glyph, GlyphRun, OutlineGlyph, Type3Glyph};
use hayro_interpret::hayro_cmap::WritingMode;
use hayro_interpret::hayro_syntax::page::Page;
use hayro_interpret::pattern::{Pattern, ShadingPattern, TilingPattern};
use hayro_interpret::util::{RectExt, TransformExt, x_y_advances};
use hayro_interpret::{
    BlendMode, CacheKey, ClipPath, Context, Device, DrawMode, DrawProps, FillRule, Image,
    ImageData, ImageDrawProps, InterpreterSettings, LumaData, SoftMask, StrokeProps,
    interpret_page,
};
use kurbo::{Affine, BezPath, PathEl, Rect, Shape as _};
use rustc_hash::FxHashMap;
use std::f64::consts::SQRT_2;
use std::sync::Arc;
use vello_cpu::RenderContext;
use vello_cpu::color::{AlphaColor, Srgb};

/// How far, in pixels, hinting, snapping and anti-aliasing can move the edges of an object.
const MARGIN: f64 = 2.0;
/// How far a clip may end before the edges of the target and still count as containing it.
const CLIP_TOLERANCE: f64 = 1.0 / 256.0;

/// The drawing instructions of a page.
///
/// A display list doesn't depend on the scale or the part of the page that is drawn, and can be
/// drawn by several threads at once.
pub struct DisplayList<'a> {
    list: List<'a>,
    crop_box: Rect,
    bytes: usize,
}

impl<'a> DisplayList<'a> {
    /// Record the drawing instructions of a page.
    pub fn new(
        page: &'a Page<'a>,
        cache: &RenderCache<'a>,
        settings: &InterpreterSettings,
    ) -> Self {
        let transform = page.initial_transform(true).to_kurbo();
        let crop_box = transform.transform_rect_bbox(page.intersected_crop_box().to_kurbo());
        let mut context = Context::new(
            transform,
            crop_box,
            &cache.interpreter_cache,
            page.xref(),
            settings.clone(),
        );
        let mut recorder = Recorder {
            outlines: &cache.outline_cache,
            list: List::default(),
            open: Vec::new(),
            in_type3_glyph: false,
            shapes: FxHashMap::default(),
            masks: FxHashMap::default(),
            tilings: FxHashMap::default(),
            bytes: 0,
        };
        interpret_page(page, &mut context, &mut recorder);

        Self {
            bytes: recorder.bytes + size_of_val(recorder.list.as_slice()),
            list: recorder.list,
            crop_box,
        }
    }

    /// Roughly how much memory the display list uses.
    pub fn bytes(&self) -> usize {
        self.bytes
    }

    /// Draw the page into the given [`RenderContext`]. `transform` maps from the page as it is
    /// displayed, with its top left corner at the origin and 72 units per inch.
    pub fn draw(
        &self,
        cache: &RenderCache<'a>,
        settings: &RenderSettings,
        ctx: &mut RenderContext,
        transform: Affine,
    ) {
        self.draw_band(cache, settings, ctx, transform, 0);
    }

    /// Like `draw`, with the integer row offset already subtracted in `transform`.
    pub fn draw_band(
        &self,
        cache: &RenderCache<'a>,
        settings: &RenderSettings,
        ctx: &mut RenderContext,
        transform: Affine,
        band_top: i32,
    ) {
        ctx.take_current_state();
        ctx.reset_mask();
        ctx.reset_filter_effect();
        ctx.set_aliasing_threshold(settings.aliasing_threshold);

        let global = GlobalState::new(cache, settings);
        let mut renderer = Renderer::new(ctx, &global, transform);
        renderer.band_top = band_top;
        let clip = !renderer.is_inside(&self.crop_box);

        if clip {
            renderer.push_clip_rect(&self.crop_box);
        }

        renderer.draw_list(&self.list);

        if clip {
            renderer.ctx.pop_clip();
        }
    }
}

pub(crate) type List<'a> = Vec<Item<'a>>;

pub(crate) struct Item<'a> {
    command: Command<'a>,
    bounds: Bounds,
    /// For commands that push something, the index of the one that pops it.
    end: Option<u32>,
}

/// The area that an object can touch.
#[derive(Clone, Copy)]
struct Bounds {
    rect: Rect,
    /// By how many times the width of the thinnest possible line the object can exceed `rect`. If
    /// this isn't finite, the object can be anywhere.
    miter: f64,
}

impl Bounds {
    const EMPTY: Self = Self {
        rect: Rect::new(
            f64::INFINITY,
            f64::INFINITY,
            f64::NEG_INFINITY,
            f64::NEG_INFINITY,
        ),
        miter: 0.0,
    };

    fn new(rect: Rect, miter: f64) -> Self {
        let miter = if rect.is_finite() { miter } else { f64::INFINITY };
        Self { rect, miter }
    }

    fn include(&mut self, other: Self) {
        self.rect = self.rect.union(other.rect);
        self.miter = self.miter.max(other.miter);
    }
}

enum Command<'a> {
    FillPath {
        path: BezPath,
        control_box: Rect,
        props: Props<'a>,
        fill_rule: FillRule,
    },
    FillRect(Rect, Props<'a>),
    StrokePath(BezPath, Props<'a>, StrokeProps),
    FillText(Arc<Text>, Props<'a>),
    StrokeText(Arc<Text>, Props<'a>, StrokeProps),
    Image(Box<Picture<'a>>),
    PushClipPath(ClipPath),
    PushClipRect(Rect),
    PushTransparencyGroup(f32, Option<Arc<MaskList<'a>>>, BlendMode),
    PopClip,
    PopTransparencyGroup,
}

#[derive(Clone)]
pub(crate) struct Props<'a> {
    pub(crate) transform: Affine,
    pub(crate) paint: Paint<'a>,
    pub(crate) mask: Option<Arc<MaskList<'a>>>,
    pub(crate) blend_mode: BlendMode,
}

#[derive(Clone)]
pub(crate) enum Paint<'a> {
    Color(AlphaColor<Srgb>),
    Shading(Box<ShadingPattern>),
    Tiling(Arc<Tiling<'a>>),
}

pub(crate) struct Tiling<'a> {
    pub(crate) pattern: TilingPattern<'a>,
    pub(crate) list: List<'a>,
}

pub(crate) struct MaskList<'a> {
    pub(crate) mask: SoftMask<'a>,
    pub(crate) list: List<'a>,
}

/// Glyphs that are drawn with the same properties.
pub(crate) struct Text {
    pub(crate) glyphs: Vec<(Arc<Shape>, Affine)>,
    pub(crate) horizontal: bool,
}

/// The outline of a glyph.
pub(crate) struct Shape {
    pub(crate) glyph: OutlineGlyph,
    pub(crate) id: u128,
    pub(crate) path: Arc<BezPath>,
    pub(crate) control_box: Rect,
}

pub(crate) struct Picture<'a> {
    pub(crate) pixels: Pixels<'a>,
    /// The paint of a stencil.
    pub(crate) paint: Option<Paint<'a>>,
    pub(crate) width: u32,
    pub(crate) height: u32,
    pub(crate) in_type3_glyph: bool,
    pub(crate) transform: Affine,
    pub(crate) mask: Option<Arc<MaskList<'a>>>,
    pub(crate) blend_mode: BlendMode,
}

pub(crate) enum Pixels<'a> {
    /// An image that is decoded for the resolution it is drawn at.
    Encoded(Image<'a, 'a>),
    /// Images in content streams are decoded right away, since their data doesn't live long enough.
    Stencil(LumaData),
    Raster(ImageData, Option<LumaData>),
}

struct Recorder<'r, 'a> {
    outlines: &'r OutlineCache,
    list: List<'a>,
    /// The commands that wait for being popped, and what was drawn since.
    open: Vec<(usize, Bounds)>,
    in_type3_glyph: bool,
    shapes: FxHashMap<u128, Arc<Shape>>,
    masks: FxHashMap<u128, Arc<MaskList<'a>>>,
    tilings: FxHashMap<u128, Arc<Tiling<'a>>>,
    bytes: usize,
}

impl<'a> Recorder<'_, 'a> {
    /// Record something that is drawn on its own.
    fn nested(&mut self, record: impl FnOnce(&mut Self)) -> List<'a> {
        let list = std::mem::take(&mut self.list);
        let open = std::mem::take(&mut self.open);
        let in_type3_glyph = std::mem::take(&mut self.in_type3_glyph);
        record(self);
        self.in_type3_glyph = in_type3_glyph;
        self.open = open;
        let nested = std::mem::replace(&mut self.list, list);
        self.bytes += size_of_val(nested.as_slice());

        nested
    }

    fn draw(&mut self, command: Command<'a>, bounds: Bounds) {
        if let Some((_, open)) = self.open.last_mut() {
            open.include(bounds);
        }
        self.list.push(Item {
            command,
            bounds,
            end: None,
        });
    }

    fn push(&mut self, command: Command<'a>, clip: Rect) {
        self.open.push((self.list.len(), Bounds::EMPTY));
        self.list.push(Item {
            command,
            bounds: Bounds::new(clip, 0.0),
            end: None,
        });
    }

    fn pop(&mut self, command: Command<'a>) {
        let end = self.list.len();
        if let Some((start, content)) = self.open.pop() {
            let start = &mut self.list[start];
            let is_group = |c: &Command<'_>| {
                matches!(
                    c,
                    Command::PushTransparencyGroup(..) | Command::PopTransparencyGroup
                )
            };
            if is_group(&start.command) == is_group(&command) {
                let mut bounds = content;
                if !is_group(&command) && start.bounds.miter.is_finite() {
                    bounds.rect = bounds.rect.intersect(start.bounds.rect);
                    // Nothing can be drawn outside of the clip, wherever the content is.
                    if !bounds.miter.is_finite() {
                        bounds = start.bounds;
                    }
                }
                start.bounds = bounds;
                start.end = Some(end as u32);
                if let Some((_, open)) = self.open.last_mut() {
                    open.include(bounds);
                }
            } else {
                // Not properly nested, so none of these can be skipped.
                self.open.clear();
            }
        }
        self.list.push(Item {
            command,
            bounds: Bounds::EMPTY,
            end: None,
        });
    }

    fn mask(&mut self, mask: Option<SoftMask<'a>>) -> Option<Arc<MaskList<'a>>> {
        let mask = mask?;
        let key = mask.cache_key();
        if let Some(mask) = self.masks.get(&key) {
            return Some(mask.clone());
        }

        let list = self.nested(|recorder| mask.interpret(recorder));
        let mask = Arc::new(MaskList { mask, list });
        self.masks.insert(key, mask.clone());

        Some(mask)
    }

    fn paint(&mut self, paint: hayro_interpret::Paint<'a>) -> Paint<'a> {
        let pattern = match paint {
            hayro_interpret::Paint::Color(color) => {
                let [r, g, b, a] = color.to_rgba().to_rgba8();
                return Paint::Color(AlphaColor::from_rgba8(r, g, b, a));
            }
            hayro_interpret::Paint::Pattern(pattern) => pattern,
        };
        let key = pattern.cache_key();
        match *pattern {
            Pattern::Shading(shading) => Paint::Shading(Box::new(shading)),
            Pattern::Tiling(pattern) => {
                if let Some(tiling) = self.tilings.get(&key) {
                    return Paint::Tiling(tiling.clone());
                }

                let list = self.nested(|recorder| {
                    pattern.interpret(recorder, Affine::IDENTITY);
                });
                let tiling = Arc::new(Tiling {
                    pattern: *pattern,
                    list,
                });
                self.tilings.insert(key, tiling.clone());

                Paint::Tiling(tiling)
            }
        }
    }

    fn props(&mut self, props: DrawProps<'a>) -> Props<'a> {
        Props {
            transform: props.transform,
            paint: self.paint(props.paint),
            mask: self.mask(props.soft_mask),
            blend_mode: props.blend_mode,
        }
    }

    fn fill_path(&mut self, path: &BezPath, props: Props<'a>, fill_rule: FillRule) {
        let control_box = control_box(path);
        let bounds = Bounds::new(props.transform.transform_rect_bbox(control_box), 1.0);
        self.bytes += path_bytes(path);
        self.draw(
            Command::FillPath {
                path: trimmed(path),
                control_box,
                props,
                fill_rule,
            },
            bounds,
        );
    }

    fn fill_rect(&mut self, rect: &Rect, props: Props<'a>) {
        let bounds = Bounds::new(props.transform.transform_rect_bbox(*rect), 1.0);
        self.draw(Command::FillRect(*rect, props), bounds);
    }

    fn stroke_path(&mut self, path: &BezPath, props: Props<'a>, stroke: &StrokeProps) {
        let bounds = stroke_bounds(control_box(path), &props.transform, stroke);
        self.bytes += path_bytes(path);
        self.draw(
            Command::StrokePath(trimmed(path), props, stroke.clone()),
            bounds,
        );
    }

    fn shape(&mut self, glyph: &OutlineGlyph) -> Arc<Shape> {
        let id = glyph.identifier().glyph_key();
        let outlines = self.outlines;
        self.shapes
            .entry(id)
            .or_insert_with(|| {
                let path = outlines
                    .get_or_insert_with((id, 0), || Some(Arc::new(glyph.outline())))
                    .unwrap_or_default();
                Arc::new(Shape {
                    glyph: glyph.clone(),
                    id,
                    control_box: path.control_box(),
                    path,
                })
            })
            .clone()
    }

    fn draw_text(&mut self, text: Text, props: Props<'a>, draw_mode: &DrawMode) {
        let bbox = text
            .glyphs
            .iter()
            .filter(|(shape, _)| !shape.path.elements().is_empty())
            .map(|(shape, transform)| transform.transform_rect_bbox(shape.control_box))
            .reduce(|a, b| a.union(b));
        // Glyphs like spaces have nothing to draw.
        let Some(bbox) = bbox else {
            return;
        };
        let text = Arc::new(text);
        self.bytes += size_of_val(text.glyphs.as_slice());

        if let DrawMode::Fill(_) | DrawMode::FillAndStroke(..) = draw_mode {
            let bounds = Bounds::new(props.transform.transform_rect_bbox(bbox), 0.0);
            self.draw(Command::FillText(text.clone(), props.clone()), bounds);
        }
        if let DrawMode::Stroke(stroke) | DrawMode::FillAndStroke(_, stroke) = draw_mode {
            let bounds = stroke_bounds(bbox, &props.transform, stroke);
            self.draw(Command::StrokeText(text, props, stroke.clone()), bounds);
        }
    }

    fn draw_type3_glyph(
        &mut self,
        glyph: &Type3Glyph<'a>,
        props: &DrawProps<'a>,
        transform: Affine,
        draw_mode: &DrawMode,
    ) {
        let fill = matches!(draw_mode, DrawMode::Fill(_) | DrawMode::FillAndStroke(..));
        let stroke = matches!(draw_mode, DrawMode::Stroke(_) | DrawMode::FillAndStroke(..));
        for (draw, in_type3_glyph) in [(fill, true), (stroke, self.in_type3_glyph)] {
            if draw {
                let outer = std::mem::replace(&mut self.in_type3_glyph, in_type3_glyph);
                glyph.interpret(self, props.transform, transform, &props.paint);
                self.in_type3_glyph = outer;
            }
        }
    }

    fn picture(
        &mut self,
        pixels: Pixels<'a>,
        paint: Option<hayro_interpret::Paint<'a>>,
        (width, height): (u32, u32),
        props: ImageDrawProps<'a>,
    ) {
        let size = Rect::new(0.0, 0.0, f64::from(width), f64::from(height));
        let picture = Picture {
            pixels,
            paint: paint.map(|paint| self.paint(paint)),
            width,
            height,
            in_type3_glyph: self.in_type3_glyph,
            transform: props.transform,
            mask: self.mask(props.soft_mask),
            blend_mode: props.blend_mode,
        };
        self.bytes += size_of_val(&picture);
        let bounds = Bounds::new(props.transform.transform_rect_bbox(size), 0.0);
        self.draw(Command::Image(Box::new(picture)), bounds);
    }
}

impl<'a> Device<'a> for Recorder<'_, 'a> {
    fn draw_path(&mut self, path: &BezPath, props: DrawProps<'a>, draw_mode: &DrawMode) {
        if matches!(draw_mode, DrawMode::Invisible) {
            return;
        }

        let props = self.props(props);
        match draw_mode {
            DrawMode::Fill(fill_rule) => self.fill_path(path, props, *fill_rule),
            DrawMode::Stroke(stroke) => self.stroke_path(path, props, stroke),
            DrawMode::FillAndStroke(fill_rule, stroke) => {
                self.fill_path(path, props.clone(), *fill_rule);
                self.stroke_path(path, props, stroke);
            }
            DrawMode::Invisible => {}
        }
    }

    fn draw_rect(&mut self, rect: &Rect, props: DrawProps<'a>, draw_mode: &DrawMode) {
        if matches!(draw_mode, DrawMode::Invisible) {
            return;
        }

        let props = self.props(props);
        if let DrawMode::Fill(_) | DrawMode::FillAndStroke(..) = draw_mode {
            self.fill_rect(rect, props.clone());
        }
        if let DrawMode::Stroke(stroke) | DrawMode::FillAndStroke(_, stroke) = draw_mode {
            self.stroke_path(&rect.to_path(0.1), props, stroke);
        }
    }

    fn draw_glyph_run(
        &mut self,
        glyph_run: &GlyphRun<'_, 'a>,
        props: DrawProps<'a>,
        draw_mode: &DrawMode,
    ) {
        if matches!(draw_mode, DrawMode::Invisible) {
            return;
        }

        let horizontal = glyph_run.writing_mode() == WritingMode::Horizontal;
        let mut glyphs = Vec::with_capacity(glyph_run.glyphs().len());
        let mut type3 = false;
        for glyph in glyph_run.glyphs() {
            match &**glyph {
                Glyph::Outline(outline) => glyphs.push((self.shape(outline), glyph.transform())),
                Glyph::Type3(_) => type3 = true,
            }
        }

        if !type3 {
            let props = self.props(props);
            self.draw_text(Text { glyphs, horizontal }, props, draw_mode);

            return;
        }

        for glyph in glyph_run.glyphs() {
            match &**glyph {
                Glyph::Outline(outline) => {
                    let glyphs = vec![(self.shape(outline), glyph.transform())];
                    let props = self.props(props.clone());
                    self.draw_text(Text { glyphs, horizontal }, props, draw_mode);
                }
                Glyph::Type3(type3) => {
                    self.draw_type3_glyph(type3, &props, glyph.transform(), draw_mode);
                }
            }
        }
    }

    fn draw_image(&mut self, image: Image<'a, '_>, props: ImageDrawProps<'a>) {
        let size = (image.width(), image.height());
        match image {
            Image::Stencil(image) => {
                let mut decoded = None;
                image.with_stencil(|stencil, _| decoded = Some(stencil), None);
                if let Some(stencil) = decoded {
                    self.bytes += stencil.data.len();
                    let paint = Some(image.paint().clone());
                    self.picture(Pixels::Stencil(stencil), paint, size, props);
                }
            }
            Image::Raster(image) => {
                let mut decoded = None;
                image.with_rgba(|image, alpha| decoded = Some((image, alpha)), None);
                if let Some((image, alpha)) = decoded {
                    self.bytes += match &image {
                        ImageData::Rgb(image) => image.data.len(),
                        ImageData::Luma(image) => image.data.len(),
                    };
                    self.bytes += alpha.as_ref().map_or(0, |alpha| alpha.data.len());
                    self.picture(Pixels::Raster(image, alpha), None, size, props);
                }
            }
        }
    }

    fn draw_x_object_image(&mut self, image: Image<'a, 'a>, props: ImageDrawProps<'a>) {
        let size = (image.width(), image.height());
        let paint = match &image {
            Image::Stencil(image) => Some(image.paint().clone()),
            Image::Raster(_) => None,
        };
        self.picture(Pixels::Encoded(image), paint, size, props);
    }

    fn push_clip_path(&mut self, clip_path: &ClipPath) {
        let clip = control_box(&clip_path.path);
        self.bytes += path_bytes(&clip_path.path);
        self.push(Command::PushClipPath(clip_path.clone()), clip);
    }

    fn push_clip_rect(&mut self, rect: &Rect) {
        self.push(Command::PushClipRect(*rect), *rect);
    }

    fn push_transparency_group(
        &mut self,
        opacity: f32,
        mask: Option<SoftMask<'a>>,
        blend_mode: BlendMode,
        _: bool,
        _: bool,
    ) {
        let mask = self.mask(mask);
        self.push(
            Command::PushTransparencyGroup(opacity, mask, blend_mode),
            Rect::ZERO,
        );
    }

    fn pop_clip(&mut self) {
        self.pop(Command::PopClip);
    }

    fn pop_transparency_group(&mut self) {
        self.pop(Command::PopTransparencyGroup);
    }
}

fn control_box(path: &BezPath) -> Rect {
    if path.elements().is_empty() {
        Rect::ZERO
    } else {
        path.control_box()
    }
}

/// A copy without unused capacity.
fn trimmed(path: &BezPath) -> BezPath {
    BezPath::from_vec(path.elements().to_vec())
}

fn path_bytes(path: &BezPath) -> usize {
    path.elements().len() * size_of::<PathEl>()
}

fn stroke_bounds(bbox: Rect, transform: &Affine, stroke: &StrokeProps) -> Bounds {
    let miter = f64::from(stroke.miter_limit).max(SQRT_2);
    let extent = f64::from(stroke.line_width) / 2.0 * miter;
    Bounds::new(
        transform.transform_rect_bbox(bbox.inflate(extent, extent)),
        miter,
    )
}

impl Renderer<'_> {
    /// Whether an object cannot touch the target.
    fn misses_target(&self, bounds: &Bounds) -> bool {
        if !bounds.miter.is_finite() {
            return false;
        }
        // Nothing was drawn at all.
        if bounds.rect.x0 > bounds.rect.x1 {
            return true;
        }

        let thinnest = f64::from(self.global.min_line_width).max(0.01) / 2.0;
        let margin = MARGIN + thinnest * bounds.miter;
        let bbox = self
            .base
            .transform_rect_bbox(bounds.rect)
            .inflate(margin, margin);
        !bbox.overlaps(self.target())
    }

    /// Whether the whole target lies in a rectangle, so that it isn't necessary to clip to it.
    fn is_inside(&self, rect: &Rect) -> bool {
        let [a, b, c, d, _, _] = self.base.as_coeffs();
        let axis_aligned = (b == 0.0 && c == 0.0) || (a == 0.0 && d == 0.0);

        axis_aligned
            && self
                .base
                .transform_rect_bbox(*rect)
                .inflate(CLIP_TOLERANCE, CLIP_TOLERANCE)
                .contains_rect(self.target())
    }

    pub(crate) fn draw_list(&mut self, list: &[Item<'_>]) {
        // Whether the clips that are currently open have been applied.
        let mut clips = Vec::new();
        let mut index = 0;
        while let Some(item) = list.get(index) {
            index += 1;
            let is_push = matches!(
                item.command,
                Command::PushClipPath(_)
                    | Command::PushClipRect(_)
                    | Command::PushTransparencyGroup(..)
            );
            let is_pop = matches!(
                item.command,
                Command::PopClip | Command::PopTransparencyGroup
            );
            if !is_pop && (!is_push || item.end.is_some()) && self.misses_target(&item.bounds) {
                if let Some(end) = item.end {
                    index = end as usize + 1;
                }
                continue;
            }

            match &item.command {
                Command::FillPath {
                    path,
                    control_box,
                    props,
                    fill_rule,
                } => self.fill_path(path, *control_box, props, *fill_rule),
                Command::FillRect(rect, props) => self.fill_rect(rect, props),
                Command::StrokePath(path, props, stroke) => self.stroke_path(path, props, stroke),
                Command::FillText(text, props) => self.fill_text(text, props),
                Command::StrokeText(text, props, stroke) => self.stroke_text(text, props, stroke),
                Command::Image(picture) => self.draw_picture(picture),
                Command::PushClipPath(clip_path) => {
                    self.push_clip_path(clip_path);
                    clips.push(true);
                }
                Command::PushClipRect(rect) => {
                    let clip = !self.is_inside(rect);
                    if clip {
                        self.push_clip_rect(rect);
                    }
                    clips.push(clip);
                }
                Command::PushTransparencyGroup(opacity, mask, blend_mode) => {
                    let mask = mask.as_ref().map(|mask| self.soft_mask(mask));
                    self.ctx.push_layer(
                        None,
                        Some(convert_blend_mode(*blend_mode)),
                        Some(*opacity),
                        mask,
                        None,
                    );
                }
                Command::PopClip => {
                    if clips.pop().unwrap_or(true) {
                        self.ctx.pop_clip();
                    }
                }
                Command::PopTransparencyGroup => self.ctx.pop_layer(),
            }
        }
    }
}

/// Return the line that is drawn instead of a filled object without any area.
pub(crate) fn hairline(bbox: Rect, transform: &Affine) -> Option<(BezPath, StrokeProps)> {
    use hayro_interpret::util::Float32Ext;

    // pdf.js issue 4260: Replace zero-sized paths with a small stroke instead.
    let (x_advance, y_advance) = x_y_advances(transform);
    let width = (bbox.width() * x_advance.length()) as f32;
    let height = (bbox.height() * y_advance.length()) as f32;
    if !width.is_nearly_zero() && !height.is_nearly_zero() {
        return None;
    }

    let mut path = BezPath::new();
    path.move_to((bbox.x0, bbox.y0));
    path.line_to((bbox.x1, bbox.y1));

    let scale = x_advance.length().max(y_advance.length()) as f32;
    let stroke = StrokeProps {
        line_width: if scale > 0.0 { 1.0 / scale } else { 0.001 },
        line_join: kurbo::Join::Bevel,
        line_cap: kurbo::Cap::Butt,
        ..Default::default()
    };

    Some((path, stroke))
}
