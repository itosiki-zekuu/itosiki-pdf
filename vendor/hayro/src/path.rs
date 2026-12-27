use crate::display_list::{Paint, Props, hairline};
use crate::{Renderer, convert_fill_rule};
use hayro_interpret::{FillRule, StrokeProps};
use kurbo::{Affine, BezPath, Point, Rect, Shape};

const MIN_DASH_PERIOD: f32 = 0.1;

impl Renderer<'_> {
    pub(super) fn set_stroke_properties(&mut self, stroke_props: &StrokeProps, is_text: bool) {
        let min_line_width = self.global.min_line_width;
        let threshold = if is_text { min_line_width.min(0.25) } else { min_line_width };

        // Text gets a lower minimum width, since 1.0 makes it look bold at low resolutions.
        let min_factor = max_factor(self.ctx.transform());
        let mut line_width = stroke_props.line_width.max(0.01 / min_factor);
        let transformed_width = line_width * min_factor;

        if transformed_width < threshold && !self.inside_pattern {
            line_width /= transformed_width;
            line_width *= threshold;
        }

        // At most one pixel wide, round caps/joins look like square/bevel and are cheaper.
        let is_thin = transformed_width <= 1.0;
        let cap = match stroke_props.line_cap {
            kurbo::Cap::Round if is_thin => kurbo::Cap::Square,
            cap => cap,
        };
        let join = match stroke_props.line_join {
            kurbo::Join::Round if is_thin => kurbo::Join::Bevel,
            join => join,
        };

        let dash_period: f32 = stroke_props.dash_array.iter().map(|n| n.abs()).sum();
        let dash_pattern = if dash_period * min_factor >= MIN_DASH_PERIOD {
            stroke_props.dash_array.iter().map(|n| *n as f64).collect()
        } else {
            kurbo::Dashes::new()
        };

        let stroke = kurbo::Stroke {
            width: line_width as f64,
            join,
            miter_limit: stroke_props.miter_limit as f64,
            start_cap: cap,
            end_cap: cap,
            dash_pattern,
            dash_offset: stroke_props.dash_offset as f64,
        };

        self.ctx.set_stroke(stroke);
    }

    /// Set the paint, and clip to the area of a shading if there is one.
    #[must_use]
    pub(super) fn begin_paint(
        &mut self,
        paint: &Paint<'_>,
        bbox: impl Fn() -> Rect,
        fill_rule: FillRule,
        is_stroke: bool,
    ) -> bool {
        let clip_path = self.set_paint(paint, bbox, is_stroke);
        if let Some(clip_path) = &clip_path {
            self.push_device_clip_path(clip_path, fill_rule);
        }

        clip_path.is_some()
    }

    pub(super) fn end_paint(&mut self, has_clip_path: bool) {
        if has_clip_path {
            self.ctx.pop_clip();
        }
    }

    pub(super) fn stroke_path(&mut self, path: &BezPath, props: &Props<'_>, stroke: &StrokeProps) {
        self.apply_props(props);
        self.set_stroke_properties(stroke, false);

        let clip_path =
            self.begin_paint(&props.paint, || path.bounding_box(), FillRule::NonZero, true);
        if let Some(outline) = single_segment_outline(path, self.ctx.stroke()) {
            self.ctx.set_fill_rule(convert_fill_rule(FillRule::NonZero));
            self.ctx.fill_path(&outline);
        } else {
            self.ctx.stroke_path(path);
        }
        self.end_paint(clip_path);
    }

    pub(super) fn fill_path(
        &mut self,
        path: &BezPath,
        control_box: Rect,
        props: &Props<'_>,
        fill_rule: FillRule,
    ) {
        if let Some((line, stroke)) = hairline(control_box, &(self.base * props.transform)) {
            return self.stroke_path(&line, props, &stroke);
        }

        self.ctx.set_fill_rule(convert_fill_rule(fill_rule));
        self.apply_props(props);

        let clip_path = self.begin_paint(&props.paint, || path.bounding_box(), fill_rule, false);
        self.ctx.fill_path(path);
        self.end_paint(clip_path);
    }

    pub(super) fn fill_rect(&mut self, rect: &Rect, props: &Props<'_>) {
        if let Some((line, stroke)) = hairline(*rect, &(self.base * props.transform)) {
            return self.stroke_path(&line, props, &stroke);
        }

        self.ctx.set_fill_rule(convert_fill_rule(FillRule::NonZero));
        self.apply_props(props);

        let clip_path = self.begin_paint(&props.paint, || *rect, FillRule::NonZero, false);
        // Vello converts rectangle edges to f32 before computing pixel coverage.
        // Round in page coordinates first, so a band gets the same edge as a full page.
        let transform = *self.ctx.transform();
        let [_, b, c, ..] = transform.as_coeffs();
        // Keep local precision for deeply zoomed crops beyond a single viewport.
        if self.band_top > 0
            && self.band_top <= i32::from(u16::MAX)
            && b == 0.0
            && c == 0.0
            && matches!(props.paint, Paint::Color(_))
            && self.global.aliasing_threshold.is_none()
        {
            let top = f64::from(self.band_top);
            let edge = |y: f64| f64::from((y + top) as f32) - top;
            let mut device = transform.transform_rect_bbox(*rect);
            device.y0 = edge(device.y0);
            device.y1 = edge(device.y1);
            self.ctx.reset_transform();
            self.ctx.fill_rect(&device);
            self.ctx.set_transform(transform);
        } else {
            self.ctx.fill_rect(rect);
        }
        self.end_paint(clip_path);
    }
}

pub(crate) fn max_factor(transform: &Affine) -> f32 {
    let scale_skew_transform = {
        let c = transform.as_coeffs();
        Affine::new([c[0], c[1], c[2], c[3], 0.0, 0.0])
    };

    let x_advance = scale_skew_transform * Point::new(1.0, 0.0);
    let y_advance = scale_skew_transform * Point::new(0.0, 1.0);

    x_advance
        .to_vec2()
        .length()
        .max(y_advance.to_vec2().length()) as f32
}

fn single_segment_outline(path: &BezPath, stroke: &kurbo::Stroke) -> Option<BezPath> {
    use kurbo::{Cap, PathEl};

    if !stroke.dash_pattern.is_empty() || stroke.start_cap != stroke.end_cap {
        return None;
    }

    let (p0, p1) = match path.elements() {
        [PathEl::MoveTo(p0), PathEl::LineTo(p1)] => (*p0, *p1),
        _ => return None,
    };

    let d = p1 - p0;
    let len = d.hypot();
    if len <= 0.0 || !len.is_finite() {
        return None;
    }

    let half = 0.5 * stroke.width;
    let dir = d / len;
    let n = kurbo::Vec2::new(-dir.y, dir.x) * half;
    let (a, b) = match stroke.start_cap {
        Cap::Butt => (p0, p1),
        Cap::Square => (p0 - dir * half, p1 + dir * half),
        Cap::Round => return None,
    };

    Some(BezPath::from_vec(vec![
        PathEl::MoveTo(a + n),
        PathEl::LineTo(b + n),
        PathEl::LineTo(b - n),
        PathEl::LineTo(a - n),
        PathEl::ClosePath,
    ]))
}
