//! 表のコピー。Windowsでは、Excelが読む書式付きの表も一緒に入れる（GPUIは文字と画像しか入れられない）。
//!
//! unsafeは、クリップボードのAPIを呼ぶ`win`だけに置く。

use gpui::{App, ClipboardItem};

/// `tabs`はタブ区切り、`html`は同じ内容の`<table>`
pub fn write_table(tabs: String, html: &str, cx: &mut App) {
    #[cfg(windows)]
    if win::write(&tabs, &itosiki_core::sheet::clipboard_html(html)).is_ok() {
        return;
    }
    let _ = html;
    cx.write_to_clipboard(ClipboardItem::new_string(tabs));
}

#[cfg(windows)]
mod win {
    use windows::Win32::Foundation::{GlobalFree, HANDLE};
    use windows::Win32::System::DataExchange::{CloseClipboard, EmptyClipboard, OpenClipboard, RegisterClipboardFormatW, SetClipboardData};
    use windows::Win32::System::Memory::{GMEM_MOVEABLE, GlobalAlloc, GlobalLock, GlobalUnlock};
    use windows::core::{Error, Result, w};

    const UNICODE_TEXT: u32 = 13;

    struct Open;

    impl Drop for Open {
        fn drop(&mut self) {
            // SAFETY: `write`で開けたときだけ作る
            let _ = unsafe { CloseClipboard() };
        }
    }

    pub fn write(text: &str, html: &str) -> Result<()> {
        let wide: Vec<u8> = text.replace('\n', "\r\n").encode_utf16().chain([0]).flat_map(u16::to_le_bytes).collect();
        let html: Vec<u8> = html.bytes().chain([0]).collect();
        // SAFETY: 開いている間だけ書き、閉じるのは`Open`に任せる
        let format = unsafe {
            OpenClipboard(None)?;
            RegisterClipboardFormatW(w!("HTML Format"))
        };
        let _open = Open;
        if format == 0 {
            return Err(Error::from_thread());
        }
        // SAFETY: 上で開いた
        unsafe { EmptyClipboard()? };
        put(UNICODE_TEXT, &wide)?;
        put(format, &html)
    }

    fn put(format: u32, data: &[u8]) -> Result<()> {
        // SAFETY: 確保した大きさだけ書く。渡せたらWindowsの物になるので、失敗したときだけ放す
        unsafe {
            let memory = GlobalAlloc(GMEM_MOVEABLE, data.len())?;
            let to = GlobalLock(memory);
            if to.is_null() {
                let error = Error::from_thread();
                let _ = GlobalFree(Some(memory));
                return Err(error);
            }
            std::ptr::copy_nonoverlapping(data.as_ptr(), to.cast(), data.len());
            let _ = GlobalUnlock(memory);
            if let Err(error) = SetClipboardData(format, Some(HANDLE(memory.0))) {
                let _ = GlobalFree(Some(memory));
                return Err(error);
            }
        }
        Ok(())
    }

    #[cfg(test)]
    mod tests {
        use windows::Win32::Foundation::HGLOBAL;
        use windows::Win32::System::DataExchange::GetClipboardData;

        use super::*;

        #[test]
        fn 文字と書式付きの表を両方入れる() {
            write("品番\t001\n", "Version:0.9 表").unwrap();
            let read = |format, len: usize| {
                // SAFETY: 書いた長さだけ読む
                unsafe {
                    OpenClipboard(None).unwrap();
                    let _open = Open;
                    let memory = HGLOBAL(GetClipboardData(format).unwrap().0);
                    let data = std::slice::from_raw_parts(GlobalLock(memory).cast::<u8>(), len).to_vec();
                    let _ = GlobalUnlock(memory);
                    data
                }
            };
            let text: Vec<u8> = "品番\t001\r\n\0".encode_utf16().flat_map(u16::to_le_bytes).collect();
            assert_eq!(read(UNICODE_TEXT, text.len()), text);
            let html = "Version:0.9 表\0".as_bytes();
            assert_eq!(read(unsafe { RegisterClipboardFormatW(w!("HTML Format")) }, html.len()), html);
        }
    }
}
