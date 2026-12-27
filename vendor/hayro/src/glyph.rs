use crate::display_list::{Paint, Props, Shape, Text};
use crate::{Renderer, convert_fill_rule};
use hayro_interpret::{FillRule, StrokeProps};
use kurbo::{Affine, BezPath, Rect, Shape as _};
use std::sync::Arc;

const MIN_HINTING_PPEM: f64 = 4.0;
const MAX_HINTING_PPEM: f64 = 128.0;

impl Renderer<'_> {
    // TODO: Also hint stroked and clipping text, which can be off from hinted fills.
    // TODO: Don't hint text that is filled with a pattern.
    fn fill_outline(
        &self,
        shape: &Shape,
        transform: Affine,
        horizontal: bool,
    ) -> (Arc<BezPath>, Affine, bool) {
        let [a, b, c, d, e, f] = transform.as_coeffs();
        let ppem = d.abs() * 1000.0;
        let hint = self.global.hinting && horizontal && b == 0.0;

        if hint && (MIN_HINTING_PPEM..=MAX_HINTING_PPEM).contains(&ppem) {
            let ppem = ppem as f32;
            let key = (shape.id, ppem.to_bits());
            let hinted = self.global.outline_cache.get_or_insert_with(key, || {
                shape
                    .glyph
                    .hinted_outline(ppem, &self.global.hinting_cache)
                    .map(Arc::new)
            });

            if let Some(hinted) = hinted {
                return (hinted, Affine::new([a, b, c, d, e, f.round()]), true);
            }
        }

        (shape.path.clone(), transform, false)
    }

    /// Whether a filled glyph cannot touch the target, so that it does not need to be hinted and
    /// rasterized. This matters when a page is rendered in several parts.
    fn is_outside(&self, shape: &Shape, transform: Affine) -> bool {
        // Hinting and pixel snapping can move the edges a little.
        const MARGIN: f64 = 2.0;

        let target = self.target().inflate(MARGIN, MARGIN);
        if target.contains(transform.translation().to_point()) {
            return false;
        }

        !transform
            .transform_rect_bbox(shape.control_box)
            .overlaps(target)
    }

    fn outline_bbox(outlines: &[BezPath]) -> Rect {
        outlines
            .iter()
            .filter(|outline| !outline.elements().is_empty())
            .map(BezPath::bounding_box)
            .reduce(|bbox, glyph_bbox| bbox.union(glyph_bbox))
            .unwrap_or(Rect::ZERO)
    }

    pub(super) fn fill_text(&mut self, text: &Text, props: &Props<'_>) {
        self.ctx.set_fill_rule(convert_fill_rule(FillRule::NonZero));
        let run_transform = self.apply_props(props);

        let Paint::Color(color) = props.paint else {
            let inverse = run_transform.inverse();
            let outlines = text
                .glyphs
                .iter()
                .map(|(shape, transform)| {
                    let (path, transform, _) =
                        self.fill_outline(shape, run_transform * *transform, text.horizontal);
                    inverse * transform * path.as_ref().clone()
                })
                .collect::<Vec<_>>();
            let bbox = Self::outline_bbox(&outlines);
            let clip_path = self.begin_paint(&props.paint, || bbox, FillRule::NonZero, false);
            for outline in &outlines {
                self.ctx.fill_path(outline);
            }
            self.end_paint(clip_path);

            return;
        };

        let use_cache = self.global.glyph_caching
            && self.global.aliasing_threshold.is_none()
            && text.horizontal;
        self.ctx.set_paint_transform(Affine::IDENTITY);
        for (shape, transform) in &text.glyphs {
            let transform = run_transform * *transform;
            if self.is_outside(shape, transform) {
                continue;
            }

            let (path, transform, hinted) = self.fill_outline(shape, transform, text.horizontal);

            if !use_cache || !self.fill_cached_glyph(shape.id, hinted, &path, transform, color) {
                self.ctx.set_paint(color);
                self.ctx.set_transform(transform);
                self.ctx.fill_path(path.as_ref());
            }
        }
    }

    pub(super) fn stroke_text(&mut self, text: &Text, props: &Props<'_>, stroke: &StrokeProps) {
        self.apply_props(props);
        self.set_stroke_properties(stroke, true);

        let outlines = text
            .glyphs
            .iter()
            .map(|(shape, transform)| *transform * shape.path.as_ref().clone())
            .collect::<Vec<_>>();
        let bbox = || Self::outline_bbox(&outlines);
        let clip_path = self.begin_paint(&props.paint, bbox, FillRule::NonZero, true);
        for outline in &outlines {
            self.ctx.stroke_path(outline);
        }
        self.end_paint(clip_path);
    }
}
