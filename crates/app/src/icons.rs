//! 画面で使う絵。線の太さと大きさをそろえて自作した。

use gpui::{AssetSource, Image, ImageFormat, ImageSource, Result, SharedString};
use std::borrow::Cow;
use std::sync::{Arc, LazyLock};

macro_rules! icons {
    ($($name:ident $body:literal)*) => {
        #[derive(Clone, Copy, Debug, PartialEq)]
        pub enum Icon { $($name),* }

        impl Icon {
            const ALL: &[(&str, &str)] = &[$((stringify!($name), $body)),*];
        }
    };
}

icons! {
    Sidebar r#"<rect x="3" y="4" width="18" height="16" rx="3"/><path d="M9.5 4v16"/>"#
    Panel r#"<rect x="3" y="4" width="18" height="16" rx="3"/><path d="M14.5 4v16"/>"#
    Split r#"<rect x="3" y="4" width="18" height="16" rx="3"/><path d="M12 4v16"/>"#
    Search r#"<circle cx="10.5" cy="10.5" r="6.5"/><path d="M15.5 15.5 21 21"/>"#
    Plus r#"<path d="M12 5v14M5 12h14"/>"#
    Close r#"<path d="M6 6l12 12M18 6 6 18"/>"#
    Minimize r#"<path d="M6 12h12"/>"#
    Maximize r#"<rect x="6" y="6" width="12" height="12" rx="1.5"/>"#
    Restore r#"<rect x="5" y="8" width="11" height="11" rx="1.5"/><path d="M9 5h8.5A1.5 1.5 0 0 1 19 6.5V15"/>"#
    View r#"<path d="M12 6.5C10 4.8 7 4.2 3 4.5v13.5c4-.3 7 .3 9 2 2-1.7 5-2.3 9-2V4.5c-4-.3-7 .3-9 2zM12 6.5V20"/>"#
    Edit r#"<path d="M4 20l1.2-4.8L16.5 3.9a2 2 0 0 1 2.8 0l.8.8a2 2 0 0 1 0 2.8L8.8 18.8zM14.5 6l3.5 3.5"/>"#
    Arrange r#"<rect x="4" y="3.5" width="6.5" height="8" rx="1.5"/><rect x="13.5" y="3.5" width="6.5" height="8" rx="1.5"/><rect x="4" y="14.5" width="6.5" height="6" rx="1.5"/><path d="M13.5 17.5h6.5M17.5 15l2.5 2.5-2.5 2.5"/>"#
    Shelf r#"<path d="M4 4v16M9 4v16M4 20h16M4 4h5M12.5 6.2l3.9-1 3.6 14-3.9 1z"/>"#
    Print r#"<path d="M7 9V3.5h10V9M7 17H5a2 2 0 0 1-2-2v-4a2 2 0 0 1 2-2h14a2 2 0 0 1 2 2v4a2 2 0 0 1-2 2h-2"/><rect x="7" y="14" width="10" height="6.5" rx="1"/>"#
    Save r#"<path d="M12 3.5V15M7.5 10.5 12 15l4.5-4.5M4 16.5V18a2.5 2.5 0 0 0 2.5 2.5h11A2.5 2.5 0 0 0 20 18v-1.5"/>"#
    Left r#"<path d="M14.5 6l-6 6 6 6"/>"#
    Right r#"<path d="M9.5 6l6 6-6 6"/>"#
    Up r#"<path d="M6 14.5l6-6 6 6"/>"#
    Down r#"<path d="M6 9.5l6 6 6-6"/>"#
    Mark r#"<path d="M7 3.5h10a1 1 0 0 1 1 1V20.5l-6-4.5-6 4.5V4.5a1 1 0 0 1 1-1z"/>"#
    MarkAdd r#"<path d="M12.5 3.5H7a1 1 0 0 0-1 1v16l6-4.5 6 4.5V11M17.5 2.5v6M14.5 5.5h6"/>"#
    Outline r#"<path d="M4 5.5h16M8 10h12M8 14.5h12M4 19h16"/>"#
    Back r#"<path d="M10.5 5.5 4 12l6.5 6.5M4.5 12H20"/>"#
    Forward r#"<path d="M13.5 5.5 20 12l-6.5 6.5M19.5 12H4"/>"#
    TurnLeft r#"<path d="M4 4.5V10h5.5M4.5 10A8 8 0 1 1 4.5 15"/>"#
    TurnRight r#"<path d="M20 4.5V10h-5.5M19.5 10A8 8 0 1 0 19.5 15"/>"#
    Trash r#"<path d="M4.5 6.5h15M9.5 6.5V4h5v2.5M6.5 6.5l1 13.5h9l1-13.5M10.5 10.5v6M13.5 10.5v6"/>"#
    Twin r#"<rect x="8.5" y="8.5" width="12" height="12" rx="2"/><path d="M5.5 15.5h-.5a1.5 1.5 0 0 1-1.5-1.5V5A1.5 1.5 0 0 1 5 3.5h9A1.5 1.5 0 0 1 15.5 5v.5M14.5 11.5v6M11.5 14.5h6"/>"#
    Undo r#"<path d="M8.5 4.5 4 9l4.5 4.5M4 9h10a5.5 5.5 0 0 1 0 11h-4"/>"#
    Redo r#"<path d="M15.5 4.5 20 9l-4.5 4.5M20 9H10a5.5 5.5 0 0 0 0 11h4"/>"#
    More r#"<path d="M5.5 12h.01M12 12h.01M18.5 12h.01" stroke-width="2.6"/>"#
    File r#"<path d="M6.5 3h7.5l4.5 4.5V19a2 2 0 0 1-2 2h-10a2 2 0 0 1-2-2V5a2 2 0 0 1 2-2zM13.5 3v5h5"/>"#
}

impl Icon {
    pub fn path(self) -> SharedString {
        format!("{self:?}").into()
    }
}

/// アプリの絵（`app.svg`から作った）
fn png(bytes: &[u8]) -> Arc<Image> {
    Arc::new(Image::from_bytes(ImageFormat::Png, bytes.to_vec()))
}

pub fn app() -> ImageSource {
    static APP: LazyLock<Arc<Image>> = LazyLock::new(|| png(include_bytes!("../app.png")));
    APP.clone().into()
}

pub fn app_small() -> ImageSource {
    static APP: LazyLock<Arc<Image>> = LazyLock::new(|| png(include_bytes!("../app-small.png")));
    APP.clone().into()
}

pub struct Assets;

impl AssetSource for Assets {
    fn load(&self, path: &str) -> Result<Option<Cow<'static, [u8]>>> {
        let body = Icon::ALL.iter().find(|(name, _)| *name == path).map(|(_, body)| body);
        Ok(body.map(|body| {
            let head = r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="black" stroke-width="1.7" stroke-linecap="round" stroke-linejoin="round">"#;
            format!("{head}{body}</svg>").into_bytes().into()
        }))
    }

    fn list(&self, _: &str) -> Result<Vec<SharedString>> {
        Ok(Icon::ALL.iter().map(|(name, _)| (*name).into()).collect())
    }
}
