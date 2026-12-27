use crate::Renderer;
use crate::display_list::MaskList;
use hayro_interpret::MaskType;
use kurbo::Rect;
use std::sync::Arc;
use vello_cpu::color::palette::css::BLACK;
use vello_cpu::color::{AlphaColor, Srgb};
use vello_cpu::{Mask, Pixmap};

impl Renderer<'_> {
    pub(super) fn soft_mask(&mut self, mask: &Arc<MaskList<'_>>) -> Mask {
        if let Some(mask) = self.soft_mask_cache.get(&Arc::as_ptr(mask).addr()) {
            return mask.clone();
        }

        let rendered = draw_soft_mask(self, mask);
        self.soft_mask_cache
            .insert(Arc::as_ptr(mask).addr(), rendered.clone());

        rendered
    }
}

fn draw_soft_mask(parent: &Renderer<'_>, MaskList { mask, list }: &MaskList<'_>) -> Mask {
    let (width, height) = (parent.ctx.width(), parent.ctx.height());
    let mut ctx = parent.child_context(width, height);
    let mut renderer = Renderer::new(&mut ctx, parent.global, parent.base);

    let bg_color = mask.background_color().to_rgba();
    let apply_bg = bg_color.to_rgba8() != BLACK.to_rgba8().to_u8_array();

    if apply_bg {
        renderer
            .ctx
            .set_paint(AlphaColor::<Srgb>::new(bg_color.components()));
        renderer
            .ctx
            .fill_rect(&Rect::new(0.0, 0.0, width as f64, height as f64));
        renderer.ctx.push_layer(None, None, None, None, None);
    }

    renderer.draw_list(list);

    if apply_bg {
        renderer.ctx.pop_layer();
    }

    let mut pix = Pixmap::new(width, height);
    renderer.ctx.flush();
    let mut resources = vello_cpu::Resources::default();
    renderer.ctx.render(&mut pix, &mut resources);

    let mut rendered_mask = match mask.mask_type() {
        MaskType::Luminosity => Mask::new_luminance(&pix),
        MaskType::Alpha => Mask::new_alpha(&pix),
    };

    if let Some(transfer_function) = mask.transfer_function() {
        // TODO: Allow deconstructing a mask in Vello CPU.
        let mut map = Vec::with_capacity(
            usize::from(rendered_mask.width()) * usize::from(rendered_mask.height()),
        );

        for y in 0..rendered_mask.height() {
            for x in 0..rendered_mask.width() {
                map.push(rendered_mask.sample(x, y));
            }
        }

        transfer_function.apply_to(&mut map);
        rendered_mask = Mask::from_parts(map, rendered_mask.width(), rendered_mask.height());
    }

    rendered_mask
}
